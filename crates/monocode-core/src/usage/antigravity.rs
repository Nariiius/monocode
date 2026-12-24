//! Read Antigravity's own plan limits. The `agy` CLI owns authentication, so
//! this asks it for `/usage` in print mode, which starts no agent turn, spends
//! no quota and leaves no conversation behind.
use super::{now_ms, FetchError, NativeQuota, QuotaMeter, Snapshot, Window, WindowDetail};
use crate::provider::Kind;
use serde_json::Value;
use std::path::PathBuf;

pub(super) fn fetch() -> Result<Snapshot, FetchError> {
    let binary = cli().ok_or_else(|| {
        FetchError::unavailable(
            "Install the Antigravity CLI (agy), sign in with it once, then refresh usage.",
        )
    })?;
    let output = crate::accounts::login::cli_output_at(
        binary,
        Kind::Antigravity,
        &["-p", "/usage", "--output-format", "json"],
        &Default::default(),
    )
    .map_err(|message| {
        FetchError::failed(format!("Could not read Antigravity usage: {message}"))
    })?;
    parse(&output)
}

/// `agy_acp_server.par` cannot answer `-p`; only the `agy` CLI can.
fn cli() -> Option<PathBuf> {
    let found = crate::provider::resolve(Kind::Antigravity)?;
    if crate::provider::is_agy_cli(&found) {
        return Some(found);
    }
    let sibling = found.parent()?.join("agy");
    sibling.is_file().then_some(sibling)
}

fn minutes(window: &str) -> u64 {
    match window {
        "5h" => 300,
        "weekly" => 10_080,
        other => {
            let split = other.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
            let (n, unit) = other.split_at(split);
            let n: u64 = n.parse().unwrap_or(0);
            match unit {
                "m" => n,
                "h" => n * 60,
                "d" => n * 1_440,
                _ => 0,
            }
        }
    }
}
/// "Claude and GPT models" -> "Claude/GPT", short enough for the footer chip.
fn short_group(name: &str) -> String {
    let name = name.trim();
    let name = name
        .strip_suffix(" models")
        .or_else(|| name.strip_suffix(" Models"))
        .unwrap_or(name);
    name.replace(" and ", "/")
}
fn parse(output: &str) -> Result<Snapshot, FetchError> {
    let start = output
        .find('{')
        .ok_or_else(|| FetchError::failed("Antigravity usage response was not JSON."))?;
    let value: Value = serde_json::from_str(&output[start..])
        .map_err(|_| FetchError::failed("Antigravity usage response was not JSON."))?;
    let groups = value["command"]["data"]["groups"].as_array();
    let Some(groups) = groups else {
        let text = format!(
            "{} {}",
            value["response"].as_str().unwrap_or(""),
            value["error"].as_str().unwrap_or("")
        )
        .to_lowercase();
        return Err(
            if text.contains("eligibility check failed")
                || text.contains("not eligible for antigravity")
            {
                FetchError::unavailable(if text.contains("verify your account") {
                    "Google requires account verification. Run agy in Terminal and follow its verification prompt, then refresh Limits."
                } else {
                    "Google’s eligibility check blocked this account. Run agy in Terminal to review the account prompt, then refresh Limits."
                })
            } else if [
                "not logged in",
                "log in",
                "sign in",
                "authentication required",
            ]
            .iter()
            .any(|needle| text.contains(needle))
            {
                FetchError::unavailable("Sign in with agy, then refresh usage.")
            } else {
                FetchError::failed(
                    "Antigravity did not return live quota. Run /usage in agy to check this account.",
                )
            },
        );
    };
    let mut snapshot = Snapshot {
        updated_at: now_ms(),
        ..Default::default()
    };
    let mut meters = Vec::new();
    for group in groups {
        let group_name = group["name"].as_str().unwrap_or("Models").to_owned();
        let short = short_group(&group_name);
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let Some(remaining) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|n| n.is_finite())
            else {
                continue;
            };
            let window_name = bucket["window"].as_str().unwrap_or("");
            let minutes = minutes(window_name);
            let resets_at = bucket["reset_time"]
                .as_str()
                .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
                .map(|d| d.timestamp_millis());
            let window = Window {
                used_percent: ((1. - remaining) * 100.).clamp(0., 100.),
                minutes,
                resets_at,
            };
            let window_label = Window {
                minutes,
                ..window.clone()
            }
            .label();
            let label = format!("{short} {window_label}");
            snapshot.windows.push(window.clone());
            snapshot.window_details.push(WindowDetail {
                label: label.clone(),
                resets_at,
                reset_label: Some("resets".into()),
            });
            meters.push(QuotaMeter {
                id: bucket["id"].as_str().unwrap_or(&label).to_owned(),
                label: format!(
                    "{group_name}: {}",
                    bucket["name"].as_str().unwrap_or("Limit")
                ),
                window_label: Some(window_label),
                window: Some(window),
                shared: true,
                unit: "percent".into(),
                used: Some(((1. - remaining) * 100.).clamp(0., 100.)),
                limit: Some(100.),
                remaining: Some((remaining * 100.).clamp(0., 100.)),
                description: group["description"].as_str().map(str::to_owned),
                reset_label: Some("resets".into()),
                resets_at,
                applies_to_current_model: true,
                ..Default::default()
            });
        }
    }
    if meters.is_empty() {
        return Err(FetchError::failed(
            "Antigravity reported no usage limits for this account.",
        ));
    }
    let notes = value["command"]["data"]["description"]
        .as_str()
        .map(|text| vec![text.to_owned()])
        .unwrap_or_default();
    snapshot.native = Some(NativeQuota {
        provider: "antigravity".into(),
        meters,
        notes,
        ..Default::default()
    });
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> String {
        json!({"status":"SUCCESS","command":{"name":"usage","data":{
            "description":"Within each group, models share a weekly limit and a 5-hour limit.",
            "groups":[
              {"name":"Gemini Models","description":"Gemini 3.8 Flash","buckets":[
                {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly",
                 "remaining_fraction":0.75,"reset_time":"2026-11-21T07:28:23Z"},
                {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h",
                 "remaining_fraction":0.5,"reset_time":"2026-11-15T15:38:34Z"}]},
              {"name":"Claude and GPT models","buckets":[
                {"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h",
                 "remaining_fraction":1,"reset_time":"2026-11-15T15:41:36Z"}]}]}}})
        .to_string()
    }

    #[test]
    fn buckets_become_used_percent_windows_with_group_labels() {
        let snapshot = parse(&sample()).unwrap();
        assert_eq!(snapshot.windows.len(), 3);
        assert_eq!(snapshot.windows[0].minutes, 10_080);
        assert!((snapshot.windows[0].used_percent - 25.).abs() < 1e-9);
        assert!((snapshot.windows[1].used_percent - 50.).abs() < 1e-9);
        assert_eq!(snapshot.windows[2].used_percent, 0.);
        assert_eq!(snapshot.windows[0].resets_at, Some(1_795_246_103_000));
        let labels: Vec<_> = snapshot
            .window_details
            .iter()
            .map(|d| d.label.as_str())
            .collect();
        assert_eq!(labels, ["Gemini wk", "Gemini 5h", "Claude/GPT 5h"]);
        let native = snapshot.native.unwrap();
        assert_eq!(native.provider, "antigravity");
        assert_eq!(native.meters.len(), 3);
        assert_eq!(native.meters[0].remaining, Some(75.));
        assert_eq!(native.notes.len(), 1);
    }

    #[test]
    fn out_of_range_fractions_are_clamped_and_missing_ones_skipped() {
        let value = json!({"command":{"data":{"groups":[{"name":"X models","buckets":[
            {"window":"5h","remaining_fraction":-0.2},
            {"window":"weekly","remaining_fraction":1.4},
            {"window":"5h"}]}]}}})
        .to_string();
        let snapshot = parse(&value).unwrap();
        assert_eq!(snapshot.windows.len(), 2);
        assert_eq!(snapshot.windows[0].used_percent, 100.);
        assert_eq!(snapshot.windows[1].used_percent, 0.);
    }

    #[test]
    fn log_noise_before_the_json_is_ignored() {
        let noisy = format!("warning: update available\n{}", sample());
        assert_eq!(parse(&noisy).unwrap().windows.len(), 3);
    }

    #[test]
    fn signed_out_and_unknown_responses_are_distinct_errors() {
        let signed_out =
            parse(r#"{"status":"ERROR","response":"You are not logged in."}"#).unwrap_err();
        assert!(signed_out.unavailable);
        let old = parse(r#"{"status":"SUCCESS","response":"Unknown command"}"#).unwrap_err();
        assert!(!old.unavailable);
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"command":{"data":{"groups":[]}}}"#).is_err());
    }

    #[test]
    fn eligibility_error_explains_verification_without_exposing_the_cli_output() {
        let output = json!({
            "status": "ERROR",
            "response": "",
            "error": "Eligibility check failed: Your current account is not eligible for Antigravity. Try signing in with another personal Google account. Please verify your account in the browser to continue: https://example.test/private-verification",
        });
        let error = parse(&output.to_string()).unwrap_err();
        assert!(error.unavailable);
        assert_eq!(
            error.message,
            "Google requires account verification. Run agy in Terminal and follow its verification prompt, then refresh Limits."
        );

        let rejected = parse(
            r#"{"status":"ERROR","error":"Your current account is not eligible for Antigravity."}"#,
        )
        .unwrap_err();
        assert!(rejected.unavailable);
        assert!(rejected.message.contains("eligibility check"));
    }

    #[test]
    fn window_names_map_to_minutes() {
        assert_eq!(minutes("5h"), 300);
        assert_eq!(minutes("weekly"), 10_080);
        assert_eq!(minutes("30m"), 30);
        assert_eq!(minutes("2d"), 2_880);
        assert_eq!(minutes("monthly"), 0);
        assert_eq!(short_group("Claude and GPT models"), "Claude/GPT");
        assert_eq!(short_group("Gemini Models"), "Gemini");
    }
}
