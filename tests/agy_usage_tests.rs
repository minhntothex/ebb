//! Synthetic and sanitized AGY payloads checked against Orca 7045b8e.
use ebb::model::WindowKind;
use ebb::providers::agy_usage::{parse_stdout, summarize};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/agy_usage.json");

#[test]
fn observed_1_6_4_exhausted_third_party_weekly_does_not_override_gemini() {
    // Captured schema with synthetic timestamps and free-form text removed.
    let raw = include_str!("fixtures/agy_usage_1_6_4.json");
    let buckets = parse_stdout(raw).unwrap();
    assert_eq!(buckets.len(), 2);
    assert!(buckets.iter().all(|b| b.group == "Gemini Models"));
    let summary = summarize(&buckets, 1_767_225_600);
    assert_eq!(summary.format_menu_bar(), "100/100");
    let weekly = summary.weekly.unwrap();
    assert_eq!(weekly.remaining_percent, 100);
    assert_eq!(weekly.resets_at, Some(1_767_484_800));
    let session = summary.five_hour.unwrap();
    assert_eq!(session.remaining_percent, 100);
    assert_eq!(session.resets_at, Some(1_767_243_600));
}

#[test]
fn multiline_between_logs_uses_only_gemini_for_both_windows() {
    let buckets = parse_stdout(&format!("log\n{FIXTURE}\nend")).unwrap();
    let snapshot = summarize(&buckets, 42);
    assert_eq!(snapshot.fetched_at, 42);
    assert_eq!(snapshot.five_hour.as_ref().unwrap().remaining_percent, 25);
    assert_eq!(snapshot.five_hour.unwrap().resets_at, None);
    assert_eq!(snapshot.weekly.unwrap().remaining_percent, 73);
}

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

#[test]
fn reads_standalone_document_and_skips_disabled_only_reply() {
    assert_eq!(parse_stdout(FIXTURE).unwrap().len(), 2);
    let mut reply = fixture();
    for group in reply["command"]["data"]["groups"].as_array_mut().unwrap() {
        for bucket in group["buckets"].as_array_mut().unwrap() {
            bucket["disabled"] = json!(true);
        }
    }
    assert!(parse_stdout(&reply.to_string()).is_none());
}

#[test]
fn reads_groups_between_logs_without_merging_or_inverting_percentages() {
    let stdout = format!("starting\n{{broken\n{{\"log\":1}}\n{}\ndone", fixture());
    let buckets = parse_stdout(&stdout).unwrap();
    assert_eq!(buckets.len(), 2);
    let weekly = &buckets[0];
    assert_eq!(weekly.group, "Gemini models");
    assert_eq!(weekly.kind, WindowKind::Weekly);
    assert_eq!(weekly.quota.remaining_percent, 73);
    assert_eq!(weekly.quota.resets_at, Some(1796601600));
    assert_eq!(buckets[1].kind, WindowKind::FiveHour);
    assert_eq!(buckets[1].quota.remaining_percent, 25);
    assert_eq!(buckets[1].quota.resets_at, None);
}

#[test]
fn missing_gemini_never_falls_back_and_invalid_other_groups_are_ignored() {
    let mut reply = fixture();
    let groups = reply["command"]["data"]["groups"].as_array_mut().unwrap();
    let mut gemini = groups.remove(0);
    assert!(parse_stdout(&reply.to_string()).is_none());
    gemini["name"] = json!(" GEMINI MODELS ");
    gemini["buckets"][0]["disabled"] = json!(true);
    reply["command"]["data"]["groups"] = json!([
        {"name":"CLAUDE AND GPT MODELS","buckets":"invalid"},gemini
    ]);
    let buckets = parse_stdout(&reply.to_string()).unwrap();
    assert_eq!(buckets.len(), 1);
    assert!(summarize(&buckets, 42).weekly.is_none());
}

#[test]
fn rejects_other_commands_errors_and_missing_or_empty_groups() {
    for (pointer, value) in [
        ("/status", json!("ERROR")),
        ("/command/name", json!("chat")),
        ("/command/data", json!({})),
        ("/command/data/groups", json!([])),
    ] {
        let mut reply = fixture();
        *reply.pointer_mut(pointer).unwrap() = value;
        assert!(parse_stdout(&reply.to_string()).is_none());
    }
    assert!(parse_stdout("log only\n{").is_none());
}

#[test]
fn only_explicit_windows_count_even_when_reset_is_soon() {
    let mut reply = fixture();
    let bucket = &mut reply["command"]["data"]["groups"][0]["buckets"][0];
    bucket["reset_in_seconds"] = json!(60);
    bucket["window"] = json!("5h");
    assert_eq!(
        parse_stdout(&reply.to_string()).unwrap()[0].kind,
        WindowKind::FiveHour
    );
    for window in [json!("daily"), Value::Null] {
        reply["command"]["data"]["groups"][0]["buckets"][0]["window"] = window;
        assert_eq!(parse_stdout(&reply.to_string()).unwrap().len(), 1);
    }
}

#[test]
fn invalid_fraction_cannot_hide_exhaustion_or_invent_headroom() {
    for value in [json!(-0.1), json!(1.1), json!("0.25"), Value::Null] {
        let mut reply = fixture();
        reply["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = value;
        assert!(parse_stdout(&reply.to_string()).is_none());
    }
}
