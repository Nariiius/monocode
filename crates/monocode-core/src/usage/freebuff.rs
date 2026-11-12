//! Read-only Freebuff account allowance. Never admit or renew a session here.
use super::*;

pub(crate) fn fetch(source: &Source, model: Option<&str>) -> Result<Snapshot, FetchError> {
    if source.remote {
        return Err(FetchError::unavailable(
            "Freebuff usage is unavailable for remote sessions.",
        ));
    }
    let config = source
        .environment
        .get("FREEBUFF_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("FREEBUFF_CONFIG_DIR").map(Into::into))
        .or_else(|| crate::accounts::home().map(|home| home.join(".config/manicode")))
        .ok_or_else(|| FetchError::unavailable("Cannot locate Freebuff configuration"))?;
    let token = crate::catalog::freebuff::token(&config).map_err(FetchError::unavailable)?;
    #[cfg(unix)]
    let admission = crate::provider::freebuff::live_admission(
        &crate::provider::freebuff::runtime_directory(&config, model),
    );
    let request = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(5))
        .timeout_read(std::time::Duration::from_secs(10))
        .build()
        .get("https://www.codebuff.com/api/v1/freebuff/session")
        .set("Authorization", &format!("Bearer {token}"))
        .set("x-freebuff-client", "cli")
        .set("x-freebuff-catalog-protocol", "1")
        .set("x-freebuff-multi-session", "1")
        .set("x-freebuff-include-unused-rate-limits", "1");
    #[cfg(unix)]
    let request = if let Some((id, _)) = admission {
        request.set("x-freebuff-instance-id", &id)
    } else {
        request
    };
    let response = request.call().map_err(|error| match error {
        ureq::Error::Status(code, _) => {
            FetchError::failed(format!("Freebuff usage returned HTTP {code}"))
        }
        _ => FetchError::failed("Cannot connect to Freebuff usage"),
    })?;
    use std::io::Read;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FetchError::failed("Cannot read Freebuff usage"))?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(FetchError::failed("Freebuff usage response is too large"));
    }
    let value = serde_json::from_slice(&bytes)
        .map_err(|_| FetchError::failed("Invalid Freebuff usage response"))?;
    parse(&value, model, crate::time::now_ms() as i64)
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.)
}

fn meter(
    id: &str,
    label: &str,
    unit: &str,
    used: f64,
    limit: f64,
    reset: Option<i64>,
) -> QuotaMeter {
    QuotaMeter {
        id: id.into(),
        label: label.into(),
        unit: unit.into(),
        used: Some(used),
        limit: Some(limit),
        remaining: Some((limit - used).max(0.)),
        resets_at: reset,
        window: Some(Window {
            used_percent: if limit > 0. {
                (used / limit * 100.).clamp(0., 100.)
            } else {
                100.
            },
            minutes: 0,
            resets_at: reset,
        }),
        applies_to_current_model: true,
        ..Default::default()
    }
}

fn parse(value: &Value, model: Option<&str>, now: i64) -> Result<Snapshot, FetchError> {
    let mut quota = NativeQuota {
        provider: "freebuff".into(),
        model_id: model.unwrap_or_default().into(),
        ..Default::default()
    };
    let mut pools = std::collections::HashSet::new();
    if let Some(rows) = value["rateLimitsByModel"].as_object() {
        for (key, row) in rows {
            let (Some(used), Some(limit)) = (number(&row["recentCount"]), number(&row["limit"]))
            else {
                continue;
            };
            let pool = row["pool"].as_str().unwrap_or(key);
            if !pools.insert(pool) {
                continue;
            }
            // Fractional session units are not guaranteed to be hours. Do not
            // turn five admissions into an invented five-hour balance.
            let mut m = meter(
                pool,
                row["poolLabel"].as_str().unwrap_or(key),
                if row["countsAdmissions"] == true {
                    "session starts"
                } else {
                    "session units"
                },
                used,
                limit,
                timestamp(&row["resetAt"]),
            );
            m.shared = true;
            m.model_id = Some(key.clone());
            m.applies_to_current_model = rows
                .iter()
                .any(|(k, r)| Some(k.as_str()) == model && r["pool"].as_str().unwrap_or(k) == pool);
            quota.meters.push(m);
        }
    }
    if quota.meters.is_empty() {
        let row = &value["rateLimit"];
        if let (Some(used), Some(limit)) = (number(&row["recentCount"]), number(&row["limit"])) {
            quota.meters.push(meter(
                "current-pool",
                row["poolLabel"]
                    .as_str()
                    .unwrap_or("Current model allowance"),
                if row["countsAdmissions"] == true {
                    "session starts"
                } else {
                    "session units"
                },
                used,
                limit,
                timestamp(&row["resetAt"]),
            ));
        }
    }
    let daily = &value["freebucks"]["daily"];
    if let (Some(spent), Some(limit)) = (number(&daily["spent"]), number(&daily["limit"])) {
        quota.meters.push(meter(
            "freebucks-daily",
            "Daily allowance",
            "Freebucks",
            spent,
            limit,
            timestamp(&daily["resetAt"]),
        ));
    }
    if let Some(balance) = number(&value["freebucks"]["wallet"]["balance"]) {
        quota.meters.push(QuotaMeter {
            id: "wallet".into(),
            label: "Wallet balance".into(),
            unit: "Freebucks".into(),
            remaining: Some(balance),
            applies_to_current_model: true,
            ..Default::default()
        });
    }
    if value["status"] == "active" {
        if let Some(expiry) = timestamp(&value["expiresAt"]) {
            quota.meters.push(QuotaMeter {
                id: "active-hour".into(),
                label: "Active session time left".into(),
                unit: "minutes".into(),
                remaining: Some((expiry - now).max(0) as f64 / 60_000.),
                resets_at: Some(expiry),
                reset_label: Some("Expires".into()),
                applies_to_current_model: true,
                ..Default::default()
            });
        }
    }
    if quota.meters.is_empty() {
        return Err(FetchError::unavailable(
            "Freebuff did not report an allowance. No remaining time can be inferred.",
        ));
    }
    quota.notes.push("Allowance and resets come from Freebuff. Session units and Freebucks are not a daily hour balance; active session time is shown separately when reported.".into());
    Ok(Snapshot {
        windows: quota
            .meters
            .iter()
            .filter_map(|m| m.window.clone())
            .collect(),
        updated_at: now,
        native: Some(quota),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn distinguishes_shared_starts_from_time_and_wallet() {
        let snapshot = parse(&json!({"status":"active", "expiresAt":"2026-11-11T01:00:00Z", "rateLimitsByModel":{
            "m-a":{"pool":"shared","poolLabel":"Daily","recentCount":5,"limit":5,"countsAdmissions":true,"resetAt":"2026-11-12T00:00:00Z"},
            "m-b":{"pool":"shared","recentCount":5,"limit":5,"countsAdmissions":true}
        },"freebucks":{"daily":{"spent":8,"limit":10,"resetAt":"2026-11-12T00:00:00Z"},"wallet":{"balance":7}}}), Some("m-b"), timestamp(&json!("2026-11-11T00:30:00Z")).unwrap()).unwrap();
        let meters = snapshot.native.unwrap().meters;
        assert_eq!(meters.len(), 4);
        assert_eq!(meters[0].remaining, Some(0.));
        assert_eq!(meters[0].unit, "session starts");
        assert!(meters[0].applies_to_current_model);
        assert_eq!(meters[1].remaining, Some(2.));
        assert_eq!(meters[2].remaining, Some(7.));
        assert_eq!(meters[3].remaining, Some(30.));
    }
    #[test]
    fn absent_or_invalid_quota_is_unknown() {
        assert!(parse(&json!({"status":"none"}), None, 0).is_err());
        assert!(parse(
            &json!({"rateLimitsByModel":{"a":{"limit":-5,"recentCount":0}}}),
            None,
            0
        )
        .is_err());
    }
}
