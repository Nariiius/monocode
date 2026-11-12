//! OMP's UsageProvider API is the read-only primitive below AuthStorage's
//! refreshing, rotating, persistent usage facade. See native.mjs for the bridge.
use super::{FetchError, NativeQuota, QuotaMeter, Snapshot, Window, WindowDetail};
use crate::{accounts::Profile, provider::Kind};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

/// Exact session source. Environment values may be secrets: never Debug/log it.
/// An explicit home or account is authoritative; failures never fall back.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Source {
    /// Remote sessions must query their remote source; never inspect local auth.
    pub remote: bool,
    pub environment: HashMap<String, String>,
    pub agent_dir: Option<PathBuf>,
    pub credential_id: Option<i64>,
    pub session_id: Option<String>,
}
impl Source {
    pub fn for_settings(settings: &crate::agent::Settings) -> Self {
        let mut source = Self {
            environment: settings.environment.clone(),
            ..Default::default()
        };
        if let Some(binding) = &settings.external_session {
            if binding.source.harness == "omp" || binding.source.harness == "pi" {
                source.agent_dir = Some(binding.source.root.clone());
                source.session_id = Some(binding.session_id.clone());
            }
        }
        source
    }
}

fn model_parts(kind: Kind, model: Option<&str>) -> Result<(&str, &str), FetchError> {
    let model = model.unwrap_or("");
    let model = model
        .strip_prefix(&format!("{}:", kind.id()))
        .unwrap_or(model);
    model
        .split_once('/')
        .filter(|(p, m)| !p.is_empty() && !m.is_empty())
        .ok_or_else(|| {
            FetchError::unavailable("Select a provider and model to check native quota.")
        })
}

pub(super) fn fetch(
    kind: Kind,
    profile: &Profile,
    model: Option<&str>,
    source: &Source,
) -> Result<Snapshot, FetchError> {
    if source.remote {
        return Err(FetchError::unavailable(
            "Quota is unavailable for this remote native session.",
        ));
    }
    let (provider, model_id) = model_parts(kind, model)?;
    // OMP/Pi do not currently have Monocode-managed account profiles. An exact
    // imported home can still bind one; never substitute the global home.
    if profile.id != crate::accounts::DEFAULT && source.agent_dir.is_none() {
        return Err(FetchError::unavailable(
            "The selected native account needs an explicit agent directory.",
        ));
    }
    if source.agent_dir.as_ref().is_some_and(|p| !p.is_absolute()) {
        return Err(FetchError::unavailable(
            "The selected native agent directory must be absolute.",
        ));
    }
    let pi_dir = (kind == Kind::Pi)
        .then(|| pi_directory(source))
        .transpose()?;
    let registry = crate::provider::resolve(Kind::Omp).and_then(|p| registry_path(&p));
    let Some(registry) = registry else {
        // Standalone Pi retains its existing direct read-only endpoints, now
        // scoped to the selected home rather than the GUI process's global home.
        return if kind == Kind::Pi && source.credential_id.is_none() {
            super::fetch_pi_at(model, pi_dir.as_deref().unwrap())
        } else {
            Err(FetchError::unavailable(
                "The installed OMP read-only usage module is unavailable. Install an OMP package with the native usage API, then refresh.",
            ))
        };
    };
    let bun = crate::scm::shell::resolve_gui_binary("bun").ok_or_else(|| {
        FetchError::unavailable("Bun is needed to read the installed OMP usage API.")
    })?;
    let mut script = tempfile::Builder::new()
        .prefix("monocode-native-usage-")
        .suffix(".mjs")
        .tempfile()
        .map_err(|_| FetchError::failed("Could not prepare the native usage reader."))?;
    script
        .write_all(include_bytes!("native.mjs"))
        .map_err(|_| FetchError::failed("Could not prepare the native usage reader."))?;
    let input = json!({
        "kind": kind.id(), "registry": registry, "provider": provider, "modelId": model_id,
        "agentDir": source.agent_dir.as_ref().or(pi_dir.as_ref()),
        "credentialId": source.credential_id, "sessionId": source.session_id,
        "environmentNames": source.environment.keys().collect::<Vec<_>>(),
    });
    let mut command = Command::new(bun);
    crate::scm::shell::apply_gui_env(&mut command);
    command.envs(&source.environment);
    if let Some(dir) = &source.agent_dir {
        command
            .env("PI_CODING_AGENT_DIR", dir)
            .env("OMP_PROFILE", "")
            .env("PI_PROFILE", "");
    }
    command
        .arg(script.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let response = run(&mut command, &input, Duration::from_secs(25))?;
    parse_response(&response, provider, model_id)
}

fn pi_directory(source: &Source) -> Result<PathBuf, FetchError> {
    if let Some(dir) = &source.agent_dir {
        return Ok(dir.clone());
    }
    let home = source
        .environment
        .get("HOME")
        .map(PathBuf::from)
        .or_else(crate::accounts::home);
    let explicit = source
        .environment
        .get("PI_CODING_AGENT_DIR")
        .cloned()
        .or_else(|| std::env::var("PI_CODING_AGENT_DIR").ok());
    if let Some(dir) = explicit.filter(|s| !s.is_empty()) {
        let dir = PathBuf::from(dir);
        if let Ok(suffix) = dir.strip_prefix("~") {
            return home
                .map(|h| h.join(suffix))
                .ok_or_else(|| FetchError::unavailable("Pi home is unavailable."));
        }
        return dir
            .is_absolute()
            .then_some(dir)
            .ok_or_else(|| FetchError::unavailable("Pi agent directory must be absolute."));
    }
    home.map(|h| h.join(".pi/agent"))
        .ok_or_else(|| FetchError::unavailable("Pi home is unavailable."))
}

fn registry_path(binary: &Path) -> Option<PathBuf> {
    let binary = binary.canonicalize().ok()?;
    for dir in binary.ancestors().skip(1).take(7) {
        for relative in [
            "ai/src/usage/registry.ts",
            "node_modules/@oh-my-pi/pi-ai/src/usage/registry.ts",
            "@oh-my-pi/pi-ai/src/usage/registry.ts",
        ] {
            let path = dir.join(relative);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn run(command: &mut Command, input: &Value, timeout: Duration) -> Result<Value, FetchError> {
    crate::process::isolate(command);
    let mut child = command
        .spawn()
        .map_err(|_| FetchError::unavailable("Could not start the native usage reader."))?;
    let _registration = crate::process::register(child.id());
    let write = child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes());
    if write.is_err() {
        crate::process::terminate(&mut child);
        return Err(FetchError::failed(
            "Could not send the native usage request.",
        ));
    }
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout.take(1024 * 1024 + 1).read_to_end(&mut bytes);
        let _ = tx.send(result.map(|_| bytes));
    });
    let result = (|| {
        let bytes = rx
            .recv_timeout(timeout)
            .map_err(|_| FetchError::failed("Native quota request timed out."))?
            .map_err(|_| FetchError::failed("Could not read native quota response."))?;
        if bytes.len() > 1024 * 1024 {
            return Err(FetchError::failed("Native quota response was too large."));
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| FetchError::failed("Native quota reader returned an invalid response."))
    })();
    crate::process::terminate(&mut child);
    drop(rx);
    let _ = reader.join();
    result
}

fn display(value: &Value, max: usize) -> Option<String> {
    static CONTROLS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let controls =
        CONTROLS.get_or_init(|| regex::Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]").unwrap());
    let clean = controls.replace_all(value.as_str()?, "");
    let clean: String = clean.trim().chars().take(max).collect();
    (!clean.is_empty()).then_some(clean)
}

fn notes(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .take(16)
        .filter_map(|v| display(v, 256))
        .collect()
}

fn meter(limit: &Value, applies_to_current_model: bool) -> QuotaMeter {
    let amount = &limit["amount"];
    let used = super::number(amount, &["used"]);
    let total = super::number(amount, &["limit"]);
    let remaining = super::number(amount, &["remaining"]);
    let fraction = super::number(amount, &["usedFraction"])
        .or_else(|| Some(used? / total.filter(|n| *n > 0.)?))
        .or_else(|| {
            (amount["unit"] == "percent")
                .then(|| used.map(|n| n / 100.))
                .flatten()
        })
        .or_else(|| super::number(amount, &["remainingFraction"]).map(|n| 1. - n))
        .or_else(|| Some(1. - remaining? / total.filter(|n| *n > 0.)?))
        .or_else(|| {
            (amount["unit"] == "percent")
                .then(|| remaining.map(|n| 1. - n / 100.))
                .flatten()
        })
        .filter(|n| n.is_finite());
    let native_window = &limit["window"];
    let resets_at = native_window["resetsAt"].as_i64().filter(|n| *n > 0);
    let reset_label = display(&native_window["resetLabel"], 80);
    let incremental = reset_label.as_deref().is_some_and(|s| s != "resets");
    QuotaMeter {
        id: display(&limit["id"], 512).unwrap_or_default(),
        label: display(&limit["label"], 160).unwrap_or_else(|| "Quota".into()),
        window_label: display(&native_window["label"], 160),
        window: fraction.map(|fraction| Window {
            used_percent: (fraction * 100.).clamp(0., 100.),
            // Native time values are milliseconds. A regen/tick timestamp is
            // display data only; it cannot lift exhaustion as a full reset.
            minutes: native_window["durationMs"]
                .as_u64()
                .filter(|n| *n >= 60_000)
                .map(|n| n / 60_000)
                .unwrap_or(0),
            resets_at: if incremental { None } else { resets_at },
        }),
        model_id: display(&limit["scope"]["modelId"], 512),
        tier: display(&limit["scope"]["tier"], 160),
        shared: limit["scope"]["shared"] == true
            || display(&limit["scope"]["sharedGroup"], 512).is_some(),
        unit: display(&amount["unit"], 32).unwrap_or_else(|| "unknown".into()),
        used,
        limit: total,
        remaining,
        status: display(&limit["status"], 80),
        notes: notes(&limit["notes"]),
        description: display(&limit["description"], 512),
        reset_label,
        resets_at,
        applies_to_current_model,
    }
}

fn parse_response(value: &Value, provider: &str, model_id: &str) -> Result<Snapshot, FetchError> {
    if value["status"] != "ok" {
        let (unavailable, message) = match value["code"].as_str().unwrap_or("") {
            "unsupported" | "unsupported_auth" => (
                true,
                "Quota reporting not supported for this native provider or authentication type.",
            ),
            "signed_out" | "expired" => (
                true,
                "The selected native account is signed out or expired. Sign in through its CLI, then refresh quota.",
            ),
            "account_ambiguous" => (
                true,
                "Several native accounts are available. Select an account or bind the current native session to check its quota.",
            ),
            "account_missing" => (
                true,
                "The selected native account is unavailable in this source.",
            ),
            "account_changed" => (
                true,
                "The selected native account changed during quota refresh. Refresh again.",
            ),
            "custom_auth" => (
                true,
                "Quota is unavailable for custom native authentication or endpoints.",
            ),
            "remote_source" => (
                true,
                "Quota is unavailable for this native broker or gateway source.",
            ),
            "no_usage" => (
                true,
                "The selected native account did not report quota usage.",
            ),
            "configuration" | "credential_invalid" => (
                false,
                "The selected native configuration or credential is invalid.",
            ),
            "network" => (
                false,
                "Could not refresh native quota. The usage endpoint is unavailable or rate limited.",
            ),
            "unsafe_request" => (
                false,
                "The native usage reader attempted an operation outside quota reporting.",
            ),
            _ => (
                false,
                "Could not read native quota from the selected source.",
            ),
        };
        return Err(if unavailable {
            FetchError::unavailable(message)
        } else {
            FetchError::failed(message)
        });
    }
    let report = &value["report"];
    if report["provider"] != provider || report["modelId"].as_str().is_some_and(|id| id != model_id)
    {
        return Err(FetchError::failed(
            "Native quota response did not match the selected provider and model.",
        ));
    }
    let limits = report["limits"]
        .as_array()
        .ok_or_else(|| FetchError::failed("Native quota limits were malformed."))?;
    let mut snapshot = Snapshot {
        updated_at: report["fetchedAt"]
            .as_i64()
            .filter(|n| *n > 0)
            .unwrap_or_else(super::now_ms),
        ..Default::default()
    };
    let selected: Vec<_> = limits
        .iter()
        .filter(|l| {
            l["scope"]["modelId"]
                .as_str()
                .is_none_or(|id| id == model_id)
        })
        .collect();
    for limit in &selected {
        let meter = meter(limit, true);
        let Some(window) = meter.window else { continue };
        snapshot.windows.push(window);
        snapshot.window_details.push(WindowDetail {
            label: meter.label,
            resets_at: meter.resets_at,
            reset_label: meter.reset_label.filter(|s| s != "resets"),
        });
    }
    // Older bridges only sent selected limits. Their snapshots still deserialize
    // and parse; a new bridge additionally supplies the complete provider report.
    let all_limits = match report.get("allLimits") {
        Some(value) => value
            .as_array()
            .ok_or_else(|| FetchError::failed("Native quota limits were malformed."))?,
        None => limits,
    };
    let mut native = NativeQuota {
        provider: provider.into(),
        model_id: model_id.into(),
        notes: notes(&report["notes"]),
        ..Default::default()
    };
    let mut shared_groups: HashMap<(String, String), usize> = HashMap::new();
    for limit in all_limits.iter().filter(|l| l.is_object()) {
        let applies = selected
            .iter()
            .any(|l| *l == limit || (l["id"].as_str().is_some() && l["id"] == limit["id"]));
        let meter = meter(limit, applies);
        if let Some(group) = display(&limit["scope"]["sharedGroup"], 512) {
            let window_id = display(&limit["window"]["id"], 512)
                .or_else(|| display(&limit["scope"]["windowId"], 512))
                .unwrap_or_default();
            if let Some(&index) = shared_groups.get(&(group.clone(), window_id.clone())) {
                let existing = &mut native.meters[index];
                existing.applies_to_current_model |= meter.applies_to_current_model;
                // Routing copies describe a shared pool, never a precise model
                // allocation. Retain model/tier only when the copies agree.
                if existing.model_id != meter.model_id {
                    existing.model_id = None;
                }
                if existing.tier != meter.tier {
                    existing.tier = None;
                }
                continue;
            }
            shared_groups.insert((group, window_id), native.meters.len());
        }
        native.meters.push(meter);
    }
    if native.meters.is_empty() && native.notes.is_empty() {
        return Err(FetchError::unavailable(
            "The selected native account did not report quota usage.",
        ));
    }
    snapshot.native = Some(native);
    let meta = &report["metadata"];
    snapshot.identity = Some(crate::accounts::Identity {
        name: None,
        email: display(&meta["email"], 256),
        plan: display(&meta["planType"], 256),
        organization: display(&meta["orgName"], 256),
    });
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_dispatch_does_not_permanently_reject_omp() {
        assert!(Kind::Omp.subscription_usage());
        assert!(Kind::Pi.subscription_usage());
        let error = super::super::fetch_for(Kind::Omp, &Profile::default(), None).unwrap_err();
        assert!(error.message.contains("Select a provider and model"));
    }
    #[test]
    fn model_context_and_account_fail_closed() {
        assert_eq!(
            model_parts(Kind::Omp, Some("omp:google-antigravity/claude-opus")).unwrap(),
            ("google-antigravity", "claude-opus")
        );
        assert!(model_parts(Kind::Omp, Some("anthropic/")).is_err());
        let error = fetch(
            Kind::Omp,
            &Profile::new("bound", Path::new("/fixture")),
            Some("anthropic/opus"),
            &Source::default(),
        )
        .unwrap_err();
        assert!(error.message.contains("explicit agent directory"));
    }
    #[test]
    fn native_fraction_reset_and_duration_semantics() {
        let snapshot = parse_response(&json!({"status":"ok","report":{"provider":"google-antigravity","fetchedAt":1800000000000_i64,"limits":[
            {"label":"Daily Claude","amount":{"remainingFraction":0.2},"window":{"durationMs":86400000,"resetsAt":1800000600000_i64}},
            {"label":"Rolling","amount":{"used":20,"limit":40},"window":{"resetsAt":1800000300000_i64,"resetLabel":"regen"}},
            {"amount":{"unit":"percent","used":25}},
            {"amount":{"remaining":60,"limit":80}},
            {"amount":{"used":10}}
        ]}}), "google-antigravity", "claude-opus").unwrap();
        assert_eq!(snapshot.windows.len(), 4);
        assert!((snapshot.windows[0].used_percent - 80.).abs() < 0.001);
        assert_eq!(snapshot.windows[0].minutes, 1440);
        assert_eq!(snapshot.windows[0].resets_at, Some(1800000600000));
        assert_eq!(snapshot.windows[1].used_percent, 50.);
        assert_eq!(snapshot.windows[1].minutes, 0);
        assert_eq!(snapshot.windows[1].label(), "quota");
        assert_eq!(snapshot.windows[1].resets_at, None);
        assert_eq!(
            snapshot.window_details[1].reset_label.as_deref(),
            Some("regen")
        );
        assert_eq!(snapshot.windows[2].used_percent, 25.);
        assert_eq!(snapshot.windows[3].used_percent, 25.);
    }
    #[test]
    fn unsupported_auth_and_transient_errors_are_distinct() {
        let unsupported =
            parse_response(&json!({"code":"unsupported"}), "anthropic", "opus").unwrap_err();
        let network = parse_response(&json!({"code":"network"}), "anthropic", "opus").unwrap_err();
        assert!(unsupported.unavailable);
        assert!(!network.unavailable);
        assert!(
            !parse_response(
                &json!({"status":"ok","report":{"provider":"other"}}),
                "anthropic",
                "opus"
            )
            .unwrap_err()
            .unavailable
        );
    }
    #[test]
    fn explicit_pi_home_never_falls_back() {
        let source = Source {
            agent_dir: Some("/missing/selected-pi-home".into()),
            ..Default::default()
        };
        assert_eq!(
            pi_directory(&source).unwrap(),
            Path::new("/missing/selected-pi-home")
        );
    }
    #[test]
    fn remote_sessions_fail_before_model_or_local_auth_resolution() {
        let error = fetch(
            Kind::Omp,
            &Profile::default(),
            None,
            &Source {
                remote: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(error.unavailable);
        assert!(error.message.contains("remote native session"));
    }

    #[test]
    fn native_schema_loads_legacy_snapshots_and_defaults_new_fields() {
        let legacy: Snapshot = serde_json::from_value(json!({
            "windows":[{"used_percent":25.,"minutes":300,"resets_at":null}],
            "updated_at":1800000000000_i64
        }))
        .unwrap();
        assert!(legacy.native.is_none());
        assert!(legacy.window_details.is_empty());
        assert_eq!(legacy.headroom(0), Some(75.));
        let quota: NativeQuota =
            serde_json::from_value(json!({"provider":"fixture","meters":[{"label":"Partial"}]}))
                .unwrap();
        assert!(quota.model_id.is_empty());
        assert!(quota.notes.is_empty());
        assert!(quota.meters[0].window.is_none());
        assert!(!quota.meters[0].applies_to_current_model);
        let roundtrip: NativeQuota =
            serde_json::from_value(serde_json::to_value(quota).unwrap()).unwrap();
        assert_eq!(roundtrip.meters[0].label, "Partial");
    }

    #[test]
    fn full_report_never_changes_selected_headroom_or_exhaustion() {
        let selected = json!({"id":"opus","label":"Opus weekly","scope":{"tier":"opus"},
            "amount":{"unit":"tokens","used":200,"remaining":800,"limit":1000},
            "window":{"id":"7d","label":"7 Day","durationMs":604800000,"resetsAt":1800000600000_i64},
            "status":"ok","notes":["Shared with Opus requests"]});
        let other = json!({"id":"sonnet","label":"Sonnet weekly","scope":{"tier":"sonnet","modelId":"sonnet"},
            "amount":{"unit":"tokens","used":1000,"limit":1000},"status":"exhausted",
            "window":{"resetsAt":1800000900000_i64}});
        let snapshot = parse_response(&json!({"status":"ok","report":{
            "provider":"anthropic","modelId":"opus","limits":[selected.clone()],"allLimits":[selected,other],
            "notes":["Provider-wide caveat"],"metadata":{"email":"user@example.invalid","planType":"Max","orgName":"Example","token":"discard"}
        }}), "anthropic", "opus").unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.window_details.len(), 1);
        assert_eq!(snapshot.headroom(0), Some(80.));
        assert_eq!(snapshot.exhausted_reset(), None);
        let native = snapshot.native.unwrap();
        assert_eq!(native.provider, "anthropic");
        assert_eq!(native.model_id, "opus");
        assert_eq!(native.notes, ["Provider-wide caveat"]);
        assert_eq!(native.meters.len(), 2);
        let meter = &native.meters[0];
        assert!(meter.applies_to_current_model);
        assert!(!native.meters[1].applies_to_current_model);
        assert_eq!(meter.unit, "tokens");
        assert_eq!(
            (meter.used, meter.limit, meter.remaining),
            (Some(200.), Some(1000.), Some(800.))
        );
        assert_eq!(meter.window_label.as_deref(), Some("7 Day"));
        assert_eq!(meter.tier.as_deref(), Some("opus"));
        assert_eq!(meter.status.as_deref(), Some("ok"));
        assert_eq!(meter.notes, ["Shared with Opus requests"]);
        let identity = snapshot.identity.unwrap();
        assert_eq!(identity.email.as_deref(), Some("user@example.invalid"));
        assert_eq!(identity.plan.as_deref(), Some("Max"));
        assert_eq!(identity.organization.as_deref(), Some("Example"));
    }

    #[test]
    fn remaining_only_and_percentage_only_quotas_do_not_invent_amounts() {
        let snapshot = parse_response(&json!({"status":"ok","report":{"provider":"fixture","limits":[
            {"id":"requests","amount":{"unit":"requests","remaining":42},"window":{"label":"Rolling","resetsAt":1800000000000_i64}},
            {"id":"credits","amount":{"unit":"credits","used":5}},
            {"id":"zero","amount":{"unit":"unknown","remaining":0},"status":"exhausted"},
            {"id":"fraction","amount":{"unit":"usd","usedFraction":0.3}},
            {"id":"percent","amount":{"unit":"percent","remaining":75}},
            {"id":"remaining-fraction","amount":{"remainingFraction":0.6}}
        ]}}), "fixture", "model").unwrap();
        assert_eq!(snapshot.windows.len(), 3);
        assert_eq!(snapshot.windows[0].used_percent, 30.);
        assert_eq!(snapshot.windows[1].used_percent, 25.);
        assert_eq!(snapshot.windows[2].used_percent, 40.);
        let meters = snapshot.native.unwrap().meters;
        for meter in &meters[..3] {
            assert!(meter.window.is_none());
        }
        assert_eq!(meters[0].remaining, Some(42.));
        assert_eq!(meters[0].used, None);
        assert_eq!(meters[0].resets_at, Some(1800000000000));
        assert_eq!(meters[0].window_label.as_deref(), Some("Rolling"));
        assert_eq!(meters[2].status.as_deref(), Some("exhausted"));
        assert_eq!(
            (meters[3].used, meters[3].limit, meters[3].remaining),
            (None, None, None)
        );
        assert_eq!(meters[3].unit, "usd");
        assert_eq!(meters[5].unit, "unknown");
    }

    #[test]
    fn amount_only_and_provider_note_only_reports_are_successful_without_headroom() {
        for report in [
            json!({"provider":"fixture","limits":[{"amount":{"unit":"credits","remaining":12}}]}),
            json!({"provider":"fixture","limits":[],"notes":["No quota windows on this plan"]}),
            json!({"provider":"fixture","limits":[],"allLimits":[{"id":"other","scope":{"modelId":"other"},"amount":{"usedFraction":1.}}]}),
        ] {
            let snapshot =
                parse_response(&json!({"status":"ok","report":report}), "fixture", "model")
                    .unwrap();
            assert!(snapshot.windows.is_empty());
            assert_eq!(snapshot.headroom(0), None);
            assert_eq!(snapshot.exhausted_reset(), None);
            assert!(snapshot.native.is_some());
            assert!(snapshot.identity.unwrap().plan.is_none());
        }
    }

    #[test]
    fn precise_reset_labels_preserve_regen_without_releasing_exhaustion() {
        let snapshot = parse_response(&json!({"status":"ok","report":{"provider":"fixture","limits":[
            {"label":"Full reset","amount":{"usedFraction":1.},"window":{"durationMs":18000000,"resetsAt":1800000000000_i64,"resetLabel":"resets"}},
            {"label":"Regeneration","amount":{"usedFraction":1.},"window":{"label":"7d · regen $2/tick","resetsAt":1800000300000_i64,"resetLabel":"regen"}},
            {"label":"Tick","amount":{"usedFraction":1.},"window":{"resetsAt":1800000600000_i64,"resetLabel":"tick"}}
        ]}}), "fixture", "model").unwrap();
        assert_eq!(snapshot.windows[0].resets_at, Some(1800000000000));
        assert_eq!(snapshot.window_details[0].reset_label, None);
        assert_eq!(snapshot.windows[1].resets_at, None);
        assert_eq!(snapshot.windows[2].resets_at, None);
        assert_eq!(snapshot.exhausted_reset(), None);
        assert_eq!(snapshot.headroom(1800000900000), Some(0.));
        let meters = snapshot.native.unwrap().meters;
        assert_eq!(meters[0].reset_label.as_deref(), Some("resets"));
        assert_eq!(meters[1].reset_label.as_deref(), Some("regen"));
        assert_eq!(meters[1].resets_at, Some(1800000300000));
        assert_eq!(
            meters[1].window_label.as_deref(),
            Some("7d · regen $2/tick")
        );
        assert_eq!(meters[2].reset_label.as_deref(), Some("tick"));
    }

    #[test]
    fn shared_group_routing_copies_merge_selection_but_keep_distinct_windows() {
        let claude = json!({"id":"google-antigravity:anthropic:default:3p-5h","label":"Claude & GPT (shared)",
            "description":"One pool for third party models","scope":{"shared":true,"sharedGroup":"3p:5h","modelId":"claude"},
            "amount":{"unit":"percent","remainingFraction":0.2},"window":{"id":"5h","label":"5 Hour","durationMs":18000000}});
        let mut gpt = claude.clone();
        gpt["id"] = "google-antigravity:openai:default:3p-5h".into();
        gpt["scope"]["modelId"] = "gpt".into();
        let mut weekly = claude.clone();
        weekly["window"]["id"] = "weekly".into();
        weekly["window"]["label"] = "Weekly".into();
        let snapshot = parse_response(
            &json!({"status":"ok","report":{"provider":"google-antigravity","modelId":"gpt",
            "limits":[gpt.clone()],"allLimits":[claude,gpt,weekly]}}),
            "google-antigravity",
            "gpt",
        )
        .unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        let meters = snapshot.native.unwrap().meters;
        assert_eq!(meters.len(), 2);
        assert!(meters[0].shared);
        assert!(meters[0].applies_to_current_model);
        assert_eq!(meters[0].model_id, None);
        assert_eq!(
            meters[0].description.as_deref(),
            Some("One pool for third party models")
        );
        assert!(!meters[1].applies_to_current_model);
    }

    #[test]
    fn parser_bounds_display_data_and_rejects_wrong_model_or_malformed_full_report() {
        let snapshot = parse_response(&json!({"status":"ok","report":{"provider":"fixture","limits":[{
            "label":format!("\u{202e}{}\n", "x".repeat(300)),"amount":{"unit":"requests","used":-2,"limit":0},
            "notes":vec!["\tbounded\u{202e}";30],"description":"y".repeat(1000)
        }],"metadata":{"email":"\u{202e}user@example.invalid\n","accessToken":"never-serialize"}}}), "fixture", "requested").unwrap();
        let native = snapshot.native.unwrap();
        assert_eq!(native.model_id, "requested");
        assert_eq!(native.meters[0].label.chars().count(), 160);
        assert_eq!(native.meters[0].notes.len(), 16);
        assert_eq!(native.meters[0].notes[0], "bounded");
        assert_eq!(native.meters[0].description.as_ref().unwrap().len(), 512);
        assert!(native.meters[0].window.is_none());
        assert_eq!(
            snapshot.identity.unwrap().email.as_deref(),
            Some("user@example.invalid")
        );
        for report in [
            json!({"provider":"fixture","modelId":"other","limits":[]}),
            json!({"provider":"fixture","limits":[],"allLimits":{}}),
        ] {
            assert!(
                !parse_response(
                    &json!({"status":"ok","report":report}),
                    "fixture",
                    "requested"
                )
                .unwrap_err()
                .unavailable
            );
        }
    }
}
