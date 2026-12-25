use super::*;
use crate::config::{AppConfig, AppPaths};
use crate::model::{Provider, ProviderHealth, UsageCache};
use crate::providers::agy_usage::{parse_stdout, summarize};
use crate::refresh::{QuotaFetcher, RefreshConfig, RefreshScheduler};
use std::sync::mpsc;

fn snapshot(at: u64) -> QuotaSnapshot {
    summarize(
        &parse_stdout(include_str!("../../../tests/fixtures/agy_usage.json")).unwrap(),
        at,
    )
}

fn state(cache: UsageCache, source: AgySource) -> AppState {
    let cfg = AppConfig {
        show_agy: true,
        agy_source: source,
        ..AppConfig::default()
    };
    AppState::from_persisted(cfg, cache, None, Some(snapshot(500)), 501)
}

#[test]
fn legacy_cache_and_newer_hook_never_replace_usage_or_vice_versa() {
    assert_eq!(AppConfig::default().agy_source, AgySource::Usage);
    let legacy = serde_json::json!({"version":1, "agy":snapshot(100), "agy_usage":snapshot(400)});
    let mut ui = state(serde_json::from_value(legacy).unwrap(), AgySource::Usage);
    assert!(ui.agy.snapshot.is_none());
    let mut poll = Poll::new();
    let accepted = ui.apply_usage(UsageResult {
        valid: poll.begin(),
        result: Ok(snapshot(200)),
        completed_at: 201,
    });
    assert_eq!(accepted, Some(snapshot(200)));
    let cache = ui.to_usage_cache();
    assert_eq!(cache.agy, Some(snapshot(100)));
    assert_eq!(cache.agy_usage, Some(snapshot(200)));
    let restored = serde_json::from_str(&serde_json::to_string(&cache).unwrap()).unwrap();
    let hook = state(restored, AgySource::Statusline);
    assert_eq!(hook.agy.snapshot, Some(snapshot(500)));
    assert_eq!(
        state(hook.to_usage_cache(), AgySource::Usage).agy.snapshot,
        Some(snapshot(200))
    );
}

fn timeout() -> AppError {
    AppError::Timeout {
        provider: Provider::Agy,
        timeout_secs: 30,
    }
}

#[test]
fn stale_on_failure_no_cache_write_or_alert_on_late_reply() {
    let mut ui = state(UsageCache::empty(), AgySource::Usage);
    let mut poll = Poll::new();
    let old = poll.begin();
    let new = poll.begin();
    assert!(
        ui.apply_usage(UsageResult {
            valid: new,
            result: Ok(snapshot(300)),
            completed_at: 300
        })
        .is_some()
    );
    let before = ui.to_usage_cache();
    for (valid, result) in [(old, Ok(snapshot(400))), (poll.begin(), Ok(snapshot(200)))] {
        assert!(
            ui.apply_usage(UsageResult {
                valid,
                result,
                completed_at: 401
            })
            .is_none()
        );
    }
    assert!(
        ui.apply_usage(UsageResult {
            valid: poll.begin(),
            result: Err(timeout()),
            completed_at: 402
        })
        .is_none()
    );
    assert_eq!(ui.agy.health, ProviderHealth::Stale);
    assert_eq!(ui.to_usage_cache(), before);
}

#[test]
fn independent_deadline_backoff_and_auth_stop() {
    let mut poll = Poll::new();
    poll.begin();
    poll.finish(&Ok(snapshot(100)), 100);
    for reason in [
        RefreshReason::LocalCacheChanged,
        RefreshReason::Wake,
        RefreshReason::Periodic,
    ] {
        poll.request(reason);
        assert_eq!(poll.next, 1000);
    }
    poll.request(RefreshReason::Manual);
    assert_eq!(poll.next, 0);
    poll.begin();
    poll.invalidate();
    poll.finish(&Err(timeout()), 150);
    assert_eq!(poll.next, 1000);
    for delay in [1800, 3600, 3600] {
        poll.begin();
        poll.finish(&Err(timeout()), 200);
        poll.request(RefreshReason::Manual);
        assert_eq!(poll.next, 200 + delay);
    }
    poll.begin();
    poll.finish(&Ok(snapshot(300)), 300);
    assert_eq!(poll.next, 1200);
    poll.begin();
    poll.finish(
        &Err(AppError::Unauthenticated {
            provider: Provider::Agy,
        }),
        400,
    );
    assert!(poll.blocked);
}

#[test]
fn model_activity_stops_polling_even_with_valid_usage_in_same_output() {
    use crate::providers::agy_usage::checked_reply;
    let fixture = include_str!("../../../tests/fixtures/agy_usage_1_6_4.json");
    for evidence in [
        r#"{"num_turns":1}"#,
        r#"{"conversation_id":"abc"}"#,
        r#"{"usage":{"total_tokens":1}}"#,
        r#"{"denied_actions":[{}]}"#,
    ] {
        let err = checked_reply(&format!("{fixture}\n{evidence}")).unwrap_err();
        let mut poll = Poll::new();
        poll.begin();
        poll.finish(&Err(err), 100);
        poll.request(RefreshReason::Manual);
        assert!(poll.blocked);
    }
}

struct NoOtherProviders;
impl QuotaFetcher for NoOtherProviders {
    fn fetch_claude(&self, _: &RefreshConfig) -> Result<Option<QuotaSnapshot>> {
        unreachable!()
    }
    fn fetch_codex(&self, _: &RefreshConfig) -> Result<QuotaSnapshot> {
        unreachable!()
    }
    fn fetch_agy(&self, _: &RefreshConfig) -> Result<Option<QuotaSnapshot>> {
        panic!("hook read in usage mode")
    }
}

fn config() -> RefreshConfig {
    RefreshConfig::from_app_config(
        &AppConfig {
            show_claude: false,
            show_codex: false,
            show_agy: true,
            ..AppConfig::default()
        },
        &AppPaths::from_base_dir("/unused".into()),
    )
}

const WAIT: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(100);

#[test]
fn mock_worker_coalesces_and_invalidates_at_dispatch_and_during_fetch() {
    let (events, rx) = mpsc::channel();
    let (calls, called) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let fetch = move |cancel: &dyn Fn() -> bool| {
        calls.send(()).unwrap();
        gate.recv_timeout(WAIT).unwrap();
        if cancel() {
            return Err(timeout());
        }
        Ok(snapshot(100))
    };
    let mut cfg = config();
    let scheduler = RefreshScheduler::start_inner(
        cfg.clone(),
        NoOtherProviders,
        move |event| {
            if let RefreshEvent::AgyUsage(reply) = event {
                events.send(reply).unwrap();
            }
        },
        Some(Box::new(fetch)),
    );
    scheduler.request_refresh(RefreshReason::LocalCacheChanged);
    assert!(called.recv_timeout(QUIET).is_err());
    scheduler.request_refresh(RefreshReason::Startup);
    called.recv_timeout(WAIT).unwrap();
    for _ in 0..20 {
        scheduler.request_refresh(RefreshReason::Manual);
    }
    release.send(()).unwrap();
    let queued = rx.recv_timeout(WAIT).unwrap();
    scheduler.set_sleeping(true);
    scheduler.set_sleeping(false);
    let mut ui = state(UsageCache::empty(), AgySource::Usage);
    assert!(ui.apply_usage(queued).is_none());
    assert!(called.recv_timeout(QUIET).is_err());

    // Advance only the usage deadline while asleep. No timer should run until wake.
    scheduler.set_sleeping(true);
    scheduler
        .shared
        .0
        .lock()
        .unwrap()
        .usage
        .as_mut()
        .unwrap()
        .next = unix_now_secs() - 1;
    assert!(called.recv_timeout(QUIET).is_err());
    scheduler.set_sleeping(false);
    called.recv_timeout(WAIT).unwrap();
    release.send(()).unwrap();
    assert!(ui.apply_usage(rx.recv_timeout(WAIT).unwrap()).is_some());
    let before = ui.to_usage_cache();

    scheduler.request_refresh(RefreshReason::Manual);
    called.recv_timeout(WAIT).unwrap();
    cfg.show_agy = false;
    scheduler.update_config(cfg.clone());
    release.send(()).unwrap();
    assert!(rx.recv_timeout(QUIET).is_err());
    scheduler.set_sleeping(true);
    cfg.show_agy = true;
    scheduler.update_config(cfg);
    assert!(called.recv_timeout(QUIET).is_err());
    scheduler.set_sleeping(false);
    called.recv_timeout(WAIT).unwrap();
    release.send(()).unwrap();
    let queued = rx.recv_timeout(WAIT).unwrap();
    scheduler.shutdown();
    assert!(ui.apply_usage(queued).is_none());
    assert_eq!(ui.to_usage_cache(), before);
}
