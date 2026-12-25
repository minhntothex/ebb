use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{checked_reply, summarize};
use crate::error::{AppError, Result};
use crate::model::{Provider::Agy, QuotaSnapshot};

const LIMIT: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

// Finder and LaunchAgents typically have a minimal PATH.
pub(crate) fn resolve_binary() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/bin"));
    std::env::split_paths(&path)
        .chain(home)
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("agy"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("agy"))
}

fn failure(message: &str) -> AppError {
    AppError::Subprocess {
        provider: Agy,
        message: message.into(),
    }
}

fn usage_command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.args(["usage", "--output-format", "json"]);
    cmd
}

fn supported(version: &str) -> bool {
    let mut parts = version.trim().split('.').map(str::parse::<u32>);
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) if (a,b,c) >= (1,5,22))
}

pub(crate) fn fetch(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<QuotaSnapshot> {
    fetch_with(path, |cmd, timeout| run(cmd, timeout, cancelled))
}

fn fetch_with(
    path: &Path,
    mut execute: impl FnMut(Command, Duration) -> Result<String>,
) -> Result<QuotaSnapshot> {
    let start = Instant::now();
    let mut version = Command::new(path);
    version.arg("--version");
    if !supported(&execute(version, Duration::from_secs(5))?) {
        return Err(AppError::ProviderUnavailable {
            provider: Agy,
            reason: "agy 1.5.22 or later required".into(),
        });
    }
    let stdout = execute(usage_command(path), TIMEOUT.saturating_sub(start.elapsed()))?;
    let buckets = checked_reply(&stdout)?.ok_or_else(|| AppError::Protocol {
        provider: Agy,
        message: "missing or invalid usage reply".into(),
    })?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Ok(summarize(&buckets, now))
}

fn pipe() -> io::Result<(UnixStream, Stdio)> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    Ok((reader, OwnedFd::from(writer).into()))
}

fn run(mut cmd: Command, timeout: Duration, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let (mut out, stdout) = pipe().map_err(|_| failure("stdout pipe"))?;
    let (mut err, stderr) = pipe().map_err(|_| failure("stderr pipe"))?;
    if cancelled() {
        return Err(failure("cancelled"));
    }
    if Instant::now() >= deadline {
        return Err(AppError::Timeout {
            provider: Agy,
            timeout_secs: timeout.as_secs_f64().ceil() as u64,
        });
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0)
        .spawn()
        .map_err(|_| failure("cannot start usage command"))?;
    drop(cmd);
    // Keep the leader unreaped until group cleanup. A child MCP may retain either
    // descriptor after the leader exits, so never block waiting for EOF.
    let pid = child.id() as libc::pid_t;
    let result = (|| {
        let mut output = Vec::new();
        let mut diagnostics = Vec::new();
        let mut exited = false;
        let mut remaining = LIMIT;
        loop {
            if cancelled() {
                return Err(failure("cancelled"));
            }
            if Instant::now() >= deadline {
                return Err(AppError::Timeout {
                    provider: Agy,
                    timeout_secs: timeout.as_secs_f64().ceil() as u64,
                });
            }
            let mut progress = false;
            for (reader, buf) in [(&mut out, &mut output), (&mut err, &mut diagnostics)] {
                let mut bytes = [0; 8192];
                let capacity = bytes.len().min(remaining + 1);
                match reader.read(&mut bytes[..capacity]) {
                    Ok(n) if n > remaining => return Err(failure("output exceeds 512 KiB")),
                    Ok(n) => {
                        remaining -= n;
                        progress |= n > 0;
                        buf.extend_from_slice(&bytes[..n]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => return Err(failure("output read failed")),
                }
            }
            if exited && !progress {
                return Ok((output, diagnostics));
            }
            // SAFETY: pid belongs to this child, info is writable and WNOWAIT
            // keeps the process group id reserved until the final wait below.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as _,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc < 0 {
                return Err(failure("wait failed"));
            }
            exited = info.si_pid == pid;
            if !progress && !exited {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    })();
    // SAFETY: this isolated group was created by process_group(0) above.
    unsafe {
        libc::killpg(pid, libc::SIGKILL);
    }
    let status = child.wait().map_err(|_| failure("wait failed"))?;
    let (stdout, stderr) = result?;
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    for stream in [&stdout, &stderr] {
        let text = stream.to_ascii_lowercase();
        if [
            "not logged in",
            "not logged into antigravity",
            "invalid credentials",
            "authentication failed",
            "login required",
            "oauth token expired",
            "sign-in required",
            "not signed in",
            "not authenticated",
            "unauthenticated",
            "run agy login",
            "please sign in",
            "please log in",
            "no credentials",
            "authentication required",
            "invalid_grant",
            "invalid_token",
            "unauthorized",
            "not-authenticated",
            "sign in to antigravity",
            "token expired",
        ]
        .iter()
        .any(|s| text.contains(s))
        {
            return Err(AppError::Unauthenticated { provider: Agy });
        }
    }
    if !status.success() {
        checked_reply(&stdout)?;
        return Err(failure("usage command failed"));
    }
    Ok(stdout.into_owned())
}

#[cfg(test)]
mod tests {
    use super::super::parse_stdout;
    use super::*;

    #[test]
    fn cleans_up_subprocess_holding_output_open() {
        if std::env::var_os("EBB_MOCK_AGY_PARENT").is_some() {
            let child = Command::new("/bin/sleep").arg("8").spawn().unwrap();
            println!("child={}", child.id());
            std::thread::sleep(Duration::from_millis(400));
            std::process::exit(0);
        }
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "providers::agy_usage::cli::tests::cleans_up_subprocess_holding_output_open",
            "--nocapture",
        ])
        .env("EBB_MOCK_AGY_PARENT", "1");
        let result = run(cmd, Duration::from_secs(3), &|| false).unwrap();
        let pid = result
            .split_once("child=")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap();
        for _ in 0..20 {
            if !Command::new("/bin/ps")
                .args(["-p", pid, "-o", "ucomm="])
                .output()
                .unwrap()
                .status
                .success()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("mock MCP child survived group cleanup");
    }

    #[test]
    fn mock_fetch_checks_version_then_issues_at_most_one_usage_command() {
        for (version, expected_calls) in [("1.5.21", 1), ("1.6.4", 2)] {
            let mut calls = 0;
            let result = fetch_with(Path::new("/fixture/agy"), |cmd, timeout| {
                calls += 1;
                assert!(timeout <= TIMEOUT);
                assert_eq!(cmd.get_program(), "/fixture/agy");
                let args = cmd.get_args().collect::<Vec<_>>();
                if calls == 1 {
                    assert_eq!(args, ["--version"]);
                    Ok(version.into())
                } else {
                    assert_eq!(args, ["usage", "--output-format", "json"]);
                    Ok(include_str!("../../../tests/fixtures/agy_usage.json").into())
                }
            });
            assert_eq!(calls, expected_calls);
            if expected_calls == 1 {
                assert!(matches!(result, Err(AppError::ProviderUnavailable { .. })));
            } else {
                assert_eq!(result.unwrap().weekly.unwrap().remaining_percent, 73);
            }
        }
    }

    #[test]
    fn version_gate_fails_closed() {
        for v in ["1.5.21", "1.4.99", "1.5", "1.5.22-beta", "unknown"] {
            assert!(!supported(v));
        }
        for v in ["1.5.22", "1.6.4\n", "2.0.0"] {
            assert!(supported(v));
        }
    }

    #[test]
    fn fixed_arguments_and_fixture_pipe() {
        let cmd = usage_command(Path::new("/mock/agy"));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["usage", "--output-format", "json"]
        );
        let mut cat = Command::new("/bin/cat");
        cat.arg("tests/fixtures/agy_usage.json");
        assert_eq!(
            parse_stdout(&run(cat, TIMEOUT, &|| false).unwrap())
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn timeout_and_cancellation_do_not_wait_for_exit() {
        let start = Instant::now();
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("10");
        assert!(matches!(
            run(sleep, Duration::from_millis(80), &|| false),
            Err(AppError::Timeout { .. })
        ));
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("10");
        assert!(
            run(sleep, TIMEOUT, &|| start.elapsed()
                >= Duration::from_millis(160))
            .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn caps_output_and_hides_diagnostics() {
        let err = run(Command::new("/usr/bin/yes"), TIMEOUT, &|| false).unwrap_err();
        assert!(err.to_string().contains("512 KiB"));
        let mut cmd = Command::new("/bin/echo");
        cmd.arg("UNAUTHENTICATED secret");
        assert!(matches!(
            run(cmd, TIMEOUT, &|| false),
            Err(AppError::Unauthenticated { .. })
        ));
        assert!(run(Command::new("/usr/bin/false"), TIMEOUT, &|| false).is_err());
    }
}
