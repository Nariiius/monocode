//! Read-only, same-origin Claude website quota. This is independent of the
//! Claude Code OAuth meter and never estimates token or monetary allowances.
use crate::usage::{NativeQuota, QuotaMeter, Snapshot, Window, WindowDetail};
use serde_json::Value;

pub const SCRIPT: &str = include_str!("claude_web_usage.js");
pub fn source(action: &str, input: &Value) -> String {
    let action = serde_json::to_string(action).expect("serialize usage action");
    format!("JSON.stringify((()=>{{try{{const run={SCRIPT};return {{result:run({action},{input})}}}}catch(e){{return {{error:String(e.message||e)}}}}}})())")
}

/// Parse only fields actually supplied by the selected website account.
/// Empty/free-plan responses stay unavailable; missing figures never become 0.
pub fn parse_reported(value: &Value) -> Result<Snapshot, String> {
    if !value.is_object() {
        return Err("Claude Web usage response was not an object".into());
    }
    let mut meters = Vec::new();
    if let Some(limits) = value["limits"].as_array().filter(|rows| !rows.is_empty()) {
        for row in limits.iter().take(30) {
            let (id, label, minutes, model) = match row["kind"].as_str() {
                Some("session") => ("session".into(), "Session".into(), 300, None),
                Some("weekly_all") => ("weekly".into(), "Weekly · all models".into(), 10080, None),
                Some("weekly_scoped") => {
                    let Some(model) = row["scope"]["model"]["display_name"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                    else {
                        continue;
                    };
                    let model = model.chars().take(80).collect::<String>();
                    (
                        format!("weekly-{model}"),
                        format!("Weekly · {model}"),
                        10080,
                        Some(model),
                    )
                }
                _ => continue,
            };
            if let Some(meter) = meter(
                id,
                label,
                minutes,
                model,
                &row["percent"],
                &row["resets_at"],
            ) {
                meters.push(meter);
            }
        }
    } else {
        for (id, label, minutes, model) in [
            ("five_hour", "Session", 300, None),
            ("seven_day", "Weekly · all models", 10080, None),
            ("seven_day_sonnet", "Weekly · Sonnet", 10080, Some("Sonnet")),
            ("seven_day_opus", "Weekly · Opus", 10080, Some("Opus")),
        ] {
            let row = &value[id];
            if let Some(meter) = meter(
                id.into(),
                label.into(),
                minutes,
                model.map(str::to_owned),
                &row["utilization"],
                &row["resets_at"],
            ) {
                meters.push(meter);
            }
        }
    }
    if meters.is_empty() {
        return Err("Claude Web did not report quota percentages for this account. Free accounts may have no pollable quota; token allowance, cost and context size remain unknown.".into());
    }
    // Model-scoped limits do not establish that the whole account or the
    // currently selected website model is exhausted. Preserve them in native
    // details without feeding account recovery or automatic suggestions.
    let windows = meters
        .iter()
        .filter(|m| m.model_id.is_none())
        .filter_map(|m| m.window.clone())
        .collect::<Vec<_>>();
    let details = meters
        .iter()
        .filter(|m| m.model_id.is_none())
        .map(|m| WindowDetail {
            label: m.label.clone(),
            resets_at: m.resets_at,
            reset_label: None,
        })
        .collect();
    Ok(Snapshot { windows,window_details:details,updated_at:crate::usage::now_ms(),native:Some(NativeQuota {
        provider:"claude-web".into(),meters,
        notes:vec!["Reported by the selected Claude website account. No Claude Code/API credentials or estimates are used.".into(),"A percentage is not a token count, context size, price or prepaid credit balance.".into()],
        ..Default::default()
    }),..Default::default() })
}
fn meter(
    id: String,
    label: String,
    minutes: u64,
    model: Option<String>,
    percent: &Value,
    reset: &Value,
) -> Option<QuotaMeter> {
    let percent = percent
        .as_f64()
        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))?;
    let resets_at = reset
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis());
    let window = Window {
        used_percent: percent,
        minutes,
        resets_at,
    };
    let applies_to_current_model = model.is_none();
    Some(QuotaMeter {
        id,
        label,
        window_label: Some(window.label()),
        window: Some(window),
        model_id: model,
        unit: "percent".into(),
        used: Some(percent),
        limit: Some(100.),
        remaining: Some(100. - percent),
        resets_at,
        applies_to_current_model,
        ..Default::default()
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reported_zero_is_preserved_but_missing_and_invalid_percentages_are_not_invented() {
        let value = json!({"five_hour":{"utilization":0,"resets_at":"2026-11-06T12:00:00Z"},"seven_day":null,"extra_usage":{"is_enabled":true,"used_credits":99}});
        let snapshot = parse_reported(&value).unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.windows[0].used_percent, 0.);
        assert!(snapshot.windows[0].resets_at.is_some());
        assert!(snapshot.extra_usage_balance.is_none());
        for v in [
            json!({}),
            json!({"five_hour":{"utilization":null}}),
            json!({"five_hour":{"utilization":101}}),
            json!({"five_hour":{"utilization":-1}}),
        ] {
            assert!(parse_reported(&v).is_err());
        }
    }
    #[test]
    fn newer_limits_preserve_model_scope_and_override_legacy_fields() {
        let s=parse_reported(&json!({"five_hour":{"utilization":99},"limits":[{"kind":"session","percent":12},{"kind":"weekly_all","percent":24},{"kind":"weekly_scoped","percent":39,"scope":{"model":{"display_name":"Opus"}}},{"kind":"future","percent":50}]})).unwrap();
        assert_eq!(
            s.windows.iter().map(|w| w.used_percent).collect::<Vec<_>>(),
            vec![12., 24.]
        );
        assert_eq!(
            s.native.unwrap().meters[2].model_id.as_deref(),
            Some("Opus")
        );
    }
    #[test]
    fn empty_free_plan_and_unrecognized_limits_remain_unavailable() {
        assert!(parse_reported(&json!({"limits":[],"five_hour":null,"seven_day":null})).is_err());
        assert!(parse_reported(
            &json!({"limits":[{"kind":"unknown","percent":50}],"five_hour":{"utilization":42}})
        )
        .is_err());
    }
    #[test]
    fn model_specific_exhaustion_does_not_exhaust_the_whole_account() {
        let snapshot=parse_reported(&json!({"five_hour":{"utilization":12},"seven_day_opus":{"utilization":100,"resets_at":"2030-01-01T00:00:00Z"}})).unwrap();
        assert_eq!(snapshot.headroom(0), Some(88.));
        assert!(snapshot.exhausted_reset().is_none());
        let meters = snapshot.native.unwrap().meters;
        assert_eq!(meters.len(), 2);
        assert!(!meters[1].applies_to_current_model);
    }
}
