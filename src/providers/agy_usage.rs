//! Quota reported by the non-interactive usage subcommand, separate from statusLine.
use super::agy::parse_rfc3339_utc_secs;
use crate::model::{Provider, QuotaSnapshot, QuotaWindow, WindowKind};
use serde_json::Value;

#[cfg(target_os = "macos")]
pub mod cli;

/// Chosen at launch so cache and alert history stay bound to one source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgySource {
    Statusline,
    #[default]
    Usage,
}

/// Local-only status and diagnostics must use the same source as the menu.
pub fn cached(
    paths: &crate::config::AppPaths,
    source: AgySource,
) -> crate::error::Result<Option<QuotaSnapshot>> {
    match source {
        AgySource::Statusline => {
            super::agy::AgyAdapter::new(paths.agy_cache_path.clone()).read_snapshot()
        }
        AgySource::Usage => Ok(paths.load_cache_or_empty()?.agy_usage),
    }
}

#[derive(Debug)]
pub struct Bucket {
    pub group: String,
    pub id: String,
    pub kind: WindowKind,
    pub quota: QuotaWindow,
}

// Consume whole objects so a nested usage-shaped log field cannot become a reply.
pub fn parse_stdout(stdout: &str) -> Option<Vec<Bucket>> {
    checked_reply(stdout).ok().flatten()
}

pub(crate) fn checked_reply(stdout: &str) -> crate::error::Result<Option<Vec<Bucket>>> {
    let mut rest = stdout;
    let mut reply = None;
    loop {
        rest = rest.trim_start();
        if rest.starts_with('{') {
            let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            if let Some(Ok(v)) = stream.next() {
                if v["num_turns"].as_u64().is_some_and(|n| n > 0)
                    || v["conversation_id"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                    || v["denied_actions"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty())
                    || [
                        "total_tokens",
                        "input_tokens",
                        "output_tokens",
                        "thinking_tokens",
                        "cache_read_tokens",
                    ]
                    .iter()
                    .any(|key| v["usage"][key].as_u64().is_some_and(|n| n > 0))
                {
                    return Err(crate::error::AppError::AgyModelActivity);
                }
                if v["status"] == "SUCCESS" && v["command"]["name"] == "usage" {
                    reply = Some(v);
                }
                rest = &rest[stream.byte_offset()..];
                continue;
            }
        }
        let Some((_, next)) = rest.split_once('\n') else {
            break;
        };
        rest = next;
    }
    Ok(reply.as_ref().and_then(parse_buckets))
}

fn parse_buckets(reply: &Value) -> Option<Vec<Bucket>> {
    let mut result = Vec::new();
    for group in reply["command"]["data"]["groups"].as_array()? {
        let name = group["name"].as_str().unwrap_or_default().trim();
        if !name.eq_ignore_ascii_case("Gemini Models") {
            continue;
        }
        for raw in group["buckets"].as_array()? {
            if raw["disabled"] == true {
                continue;
            }
            let kind = match raw["window"].as_str() {
                Some("5h") => WindowKind::FiveHour,
                Some("weekly") => WindowKind::Weekly,
                _ => continue,
            };
            let id = raw["id"].as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let fraction = raw["remaining_fraction"].as_f64()?;
            let reset = raw["reset_time"]
                .as_str()
                .filter(|s| s.is_ascii())
                .and_then(parse_rfc3339_utc_secs)
                .filter(|&t| t > 0);
            let quota =
                QuotaWindow::from_remaining_percent(Provider::Agy, kind, fraction * 100.0, reset)
                    .ok()?;
            result.push(Bucket {
                group: name.into(),
                id: id.into(),
                kind,
                quota,
            });
        }
    }
    (!result.is_empty()).then_some(result)
}

// The current menu has one slot per window. Keep the tightest pool and its own reset.
pub fn summarize(buckets: &[Bucket], fetched_at: u64) -> QuotaSnapshot {
    let tightest = |kind| {
        buckets
            .iter()
            .filter(|b| b.kind == kind)
            .min_by_key(|b| b.quota.remaining_percent)
            .map(|b| b.quota)
    };
    QuotaSnapshot {
        provider: Provider::Agy,
        five_hour: tightest(WindowKind::FiveHour),
        weekly: tightest(WindowKind::Weekly),
        fetched_at,
    }
}
