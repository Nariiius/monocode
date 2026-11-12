//! Read Kiro's own credit accounting over ACP. The CLI owns all authentication.
use super::{now_ms, FetchError, NativeQuota, QuotaMeter, Snapshot, Window, WindowDetail};
use crate::{accounts::Profile, provider::Kind};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn fetch(profile: &Profile) -> Result<Snapshot, FetchError> {
    let binary = crate::provider::resolve(Kind::Kiro)
        .ok_or_else(|| FetchError::unavailable("Install Kiro CLI, then refresh usage."))?;
    let mut command = Command::new(binary);
    crate::scm::shell::apply_gui_env(&mut command);
    profile
        .apply(Kind::Kiro, &mut command)
        .map_err(FetchError::failed)?;
    command
        .args(["acp", "--agent-engine=v3", "--auth-method=cli"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(home) = crate::accounts::home() {
        command.current_dir(home);
    }
    crate::process::isolate(&mut command);
    let mut child = command
        .spawn()
        .map_err(|_| FetchError::failed("Could not start Kiro usage reader."))?;
    let _registration = crate::process::register(child.id());
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::sync_channel(32);
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout.take(4 * 1024 * 1024)).lines() {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if tx.send(value).is_err() {
                    break;
                }
            }
        }
    });
    let result = (|| {
        rpc(
            &mut stdin,
            &rx,
            1,
            "initialize",
            json!({"protocolVersion":1,
            "clientInfo":{"name":"monocode-usage","version":env!("CARGO_PKG_VERSION")},
            "clientCapabilities":{}}),
        )?;
        // Kiro 3.1 implements this documented read-only method without listing
        // it in extensionMethods. Accept -32601 as a version limitation.
        let usage = rpc(&mut stdin, &rx, 2, "_kiro/account/getUsage", json!({}))?;
        parse(&usage)
    })();
    crate::process::terminate(&mut child);
    drop(stdin);
    drop(rx);
    let _ = reader.join();
    result
}
fn rpc(
    stdin: &mut impl Write,
    rx: &std::sync::mpsc::Receiver<Value>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, FetchError> {
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    )
    .and_then(|_| stdin.flush())
    .map_err(|_| FetchError::failed("Kiro usage connection closed."))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let value = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| FetchError::failed("Kiro usage request timed out or disconnected."))?;
        if value["id"] == id && value.get("method").is_none() {
            if let Some(error) = value.get("error") {
                return Err(if error["code"] == -32601 {
                    FetchError::unavailable(
                        "This Kiro CLI does not expose account usage. Update Kiro CLI and refresh.",
                    )
                } else {
                    FetchError::failed(
                        "Kiro could not read account usage. Check kiro-cli whoami and refresh.",
                    )
                });
            }
            return value
                .get("result")
                .cloned()
                .ok_or_else(|| FetchError::failed("Kiro usage response was incomplete."));
        }
        if value.get("id").is_some() && value.get("method").is_some() {
            writeln!(
                stdin,
                "{}",
                json!({"jsonrpc":"2.0","id":value["id"],
                "error":{"code":-32601,"message":"Read-only usage client"}})
            )
            .and_then(|_| stdin.flush())
            .map_err(|_| FetchError::failed("Kiro usage connection closed."))?;
        }
    }
}
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.)
}
fn reset(value: &Value) -> Option<i64> {
    let raw = value.as_str()?;
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|d| d.timestamp_millis())
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|d| d.and_utc().timestamp_millis())
        })
}
fn parse(value: &Value) -> Result<Snapshot, FetchError> {
    if value["success"] == false {
        return Err(FetchError::failed(
            "Kiro could not read usage. Check kiro-cli whoami and refresh.",
        ));
    }
    let data = value.get("data").unwrap_or(value);
    let resets_at = reset(&data["billingCycleReset"]);
    let mut snapshot = Snapshot {
        updated_at: now_ms(),
        ..Default::default()
    };
    let mut meters = Vec::new();
    for (ix, row) in data["usageBreakdowns"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let label = row["displayName"].as_str().unwrap_or("Credits").to_owned();
        let used = number(&row["used"]);
        let limit = number(&row["limit"]).filter(|n| *n > 0. && row["hasLimit"] != false);
        let window = used.zip(limit).map(|(used, limit)| Window {
            used_percent: (used / limit * 100.).clamp(0., 100.),
            minutes: 43_200,
            resets_at,
        });
        if let Some(window) = &window {
            snapshot.windows.push(window.clone());
            snapshot.window_details.push(WindowDetail {
                label: label.clone(),
                resets_at,
                reset_label: Some("resets".into()),
            });
        }
        if used.is_none() && limit.is_none() {
            continue;
        }
        meters.push(QuotaMeter {
            id: format!("{}-{ix}", row["resourceType"].as_str().unwrap_or("credits")),
            label,
            unit: "credits".into(),
            shared: true,
            used,
            limit,
            remaining: used.zip(limit).map(|(u, l)| (l - u).max(0.)),
            window,
            resets_at,
            reset_label: Some("resets".into()),
            applies_to_current_model: true,
            ..Default::default()
        });
    }
    if meters.is_empty() {
        return Err(FetchError::failed(
            "Kiro returned no credit accounting data.",
        ));
    }
    let mut notes = Vec::new();
    if let Some(enabled) = data["overagesEnabled"].as_bool() {
        notes.push(
            if enabled {
                "Overages enabled"
            } else {
                "Overages disabled"
            }
            .into(),
        );
    }
    snapshot.identity = Some(crate::accounts::Identity {
        plan: data["planName"].as_str().map(str::to_owned),
        ..Default::default()
    });
    snapshot.native = Some(NativeQuota {
        provider: "kiro".into(),
        meters,
        notes,
        ..Default::default()
    });
    Ok(snapshot)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credits_keep_fractional_usage_and_never_become_dollars() {
        let result = parse(&json!({"success":true,"data":{"planName":"Student","billingCycleReset":"2026-12-01",
            "overagesEnabled":false,"usageBreakdowns":[{"resourceType":"CREDIT","displayName":"Credits",
            "used":0.95,"limit":1000,"percentage":0,"hasLimit":true}]}})).unwrap();
        assert!((result.windows[0].used_percent - 0.095).abs() < 1e-9);
        assert_eq!(result.windows[0].resets_at, Some(1796083200000));
        let meter = &result.native.as_ref().unwrap().meters[0];
        assert_eq!(meter.unit, "credits");
        assert_eq!(meter.remaining, Some(999.05));
        assert_eq!(result.identity.unwrap().plan.as_deref(), Some("Student"));
        assert!(parse(&json!({"success":false})).is_err());
        assert!(parse(&json!({"success":true,"data":{}})).is_err());
    }
}
