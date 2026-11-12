//! Read-only Cursor allowance using the existing CLI/IDE login. Never refresh tokens.
use super::{
    now_ms, timestamp, FetchError, NativeQuota, QuotaMeter, Snapshot, Window, WindowDetail,
};
use base64::Engine;
use serde_json::Value;
use std::{io::Read, path::Path, time::Duration};

struct Session {
    token: String,
    subject: String,
}
fn session(raw: &str) -> Option<Session> {
    let raw = raw.trim();
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return None;
    }
    let payload = raw.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let subject = value["sub"].as_str()?.trim();
    if subject.is_empty()
        || value["exp"]
            .as_f64()
            .is_some_and(|at| at * 1000. <= now_ms() as f64)
    {
        return None;
    }
    Some(Session {
        token: raw.into(),
        subject: subject.into(),
    })
}
fn json_file(path: &Path) -> Option<Value> {
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_reader(file.take(1024 * 1024)).ok()
}
fn credentials() -> Result<(Session, Value), FetchError> {
    let home = crate::accounts::home()
        .ok_or_else(|| FetchError::unavailable("Cursor home unavailable."))?;
    #[cfg(target_os = "macos")]
    let cli = home.join(".cursor");
    #[cfg(target_os = "windows")]
    let cli = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join("AppData/Roaming"))
        .join("Cursor");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cli = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("cursor");
    let identity = json_file(&cli.join("cli-config.json")).unwrap_or_default();
    if let Ok(raw) =
        keyring::Entry::new("cursor-access-token", "cursor-user").and_then(|e| e.get_password())
    {
        if let Some(session) = session(&raw) {
            return Ok((session, identity));
        }
    }
    if let Some(value) = json_file(&cli.join("auth.json")) {
        if let Some(session) = value["accessToken"].as_str().and_then(session) {
            return Ok((session, identity));
        }
    }
    #[cfg(target_os = "macos")]
    let desktop = home.join("Library/Application Support/Cursor");
    #[cfg(target_os = "windows")]
    let desktop = cli.clone();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let desktop = cli.parent().unwrap().join("Cursor");
    if let Ok(db) = rusqlite::Connection::open_with_flags(
        desktop.join("User/globalStorage/state.vscdb"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        let _ = db.busy_timeout(Duration::from_millis(300));
        if let Ok(raw) = db.query_row(
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken'",
            [],
            |r| r.get::<_, String>(0),
        ) {
            let raw = serde_json::from_str::<String>(&raw).unwrap_or(raw);
            if let Some(session) = session(&raw) {
                return Ok((session, Value::Null));
            }
        }
    }
    Err(FetchError::unavailable(
        "Cursor sign-in missing or expired. Run cursor-agent login, then refresh usage.",
    ))
}
fn cookie(session: &Session) -> String {
    let subject: String =
        url::form_urlencoded::byte_serialize(session.subject.as_bytes()).collect();
    format!("WorkosCursorSessionToken={subject}%3A%3A{}", session.token)
}
fn request(
    agent: &ureq::Agent,
    route: &str,
    cookie: &str,
    post: bool,
) -> Result<Option<Value>, FetchError> {
    let url = format!("https://cursor.com/api/{route}");
    let req = if post {
        agent.post(&url)
    } else {
        agent.get(&url)
    }
    .set("Cookie", cookie)
    .set("Accept", "application/json")
    .set("Origin", "https://cursor.com")
    .set("Referer", "https://cursor.com/dashboard");
    let result = if post {
        req.set("Content-Type", "application/json")
            .send_string("{}")
    } else {
        req.call()
    };
    let response = match result {
        Ok(response) if response.status() == 200 => response,
        Ok(_) => {
            return Err(FetchError::failed(
                "Cursor usage redirected to sign-in. Run cursor-agent login and refresh.",
            ));
        }
        Err(ureq::Error::Status(401 | 403, _)) => {
            return Err(FetchError::unavailable(
                "Cursor sign-in expired or usage access denied. Run cursor-agent login and refresh.",
            ));
        }
        Err(ureq::Error::Status(404 | 405 | 501, _)) => return Ok(None),
        Err(ureq::Error::Status(429, _)) => {
            return Err(FetchError::failed(
                "Cursor usage is rate limited. Try refreshing later.",
            ));
        }
        Err(ureq::Error::Status(status, _)) => {
            return Err(FetchError::failed(format!(
                "Cursor usage request failed (HTTP {status})."
            )));
        }
        Err(_) => {
            return Err(FetchError::failed(
                "Could not reach Cursor usage. Try refreshing again.",
            ));
        }
    };
    serde_json::from_reader(response.into_reader().take(1024 * 1024))
        .map(Some)
        .map_err(|_| FetchError::failed("Cursor usage response was not JSON."))
}
pub(super) fn fetch() -> Result<Snapshot, FetchError> {
    let (session, identity) = credentials()?;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build();
    let cookie = cookie(&session);
    let summary = request(&agent, "usage-summary", &cookie, false)?
        .ok_or_else(|| FetchError::failed("Cursor account usage endpoint unavailable."))?;
    let current = request(&agent, "dashboard/get-current-period-usage", &cookie, true);
    let unified = summary["membershipType"]
        .as_str()
        .is_some_and(|s| s.starts_with("unified"));
    let current = match current {
        Ok(current) => current,
        Err(error) if unified || error.unavailable => return Err(error),
        Err(_) => None,
    };
    let mut snapshot = parse(&summary, current.as_ref())?;
    if let Some(account) = &mut snapshot.identity {
        account.email = identity["authInfo"]["email"].as_str().map(str::to_owned);
        account.name = identity["authInfo"]["displayName"]
            .as_str()
            .map(str::to_owned);
    }
    Ok(snapshot)
}
fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite() && *n >= 0.)
}
fn period(value: &Value) -> Option<(u64, i64)> {
    let start = timestamp(&value["billingCycleStart"])?;
    let end = timestamp(&value["billingCycleEnd"])?;
    (end > start).then_some((((end - start) / 60_000).max(1) as u64, end))
}
fn parse(summary: &Value, current: Option<&Value>) -> Result<Snapshot, FetchError> {
    let plan = &summary["individualUsage"]["plan"];
    let overall = &summary["individualUsage"]["overall"];
    let mut plan = if plan.is_null() || (plan["enabled"] == false && overall["enabled"] == true) {
        overall
    } else {
        plan
    };
    let mut cycle = period(summary);
    let unified = summary["membershipType"]
        .as_str()
        .is_some_and(|s| s.starts_with("unified"));
    if let Some(current) = current {
        if let Some(period) = period(current) {
            if (unified || period.0 < 27 * 1440) && current["planUsage"].is_object() {
                plan = &current["planUsage"];
                cycle = Some(period);
            }
        }
    }
    let (minutes, resets_at) = cycle.map(|(m, r)| (m, Some(r))).unwrap_or((43_200, None));
    let mut snapshot = Snapshot {
        updated_at: now_ms(),
        identity: Some(crate::accounts::Identity {
            plan: summary["membershipType"].as_str().map(str::to_owned),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut meters = Vec::new();
    let mut add = |id: &str, label: &str, percent: f64| {
        let window = Window {
            used_percent: percent.clamp(0., 100.),
            minutes,
            resets_at,
        };
        snapshot.windows.push(window.clone());
        snapshot.window_details.push(WindowDetail {
            label: label.into(),
            resets_at,
            reset_label: Some("resets".into()),
        });
        meters.push(QuotaMeter {
            id: id.into(),
            label: label.into(),
            unit: "percent".into(),
            window: Some(window),
            resets_at,
            reset_label: Some("resets".into()),
            applies_to_current_model: true,
            ..Default::default()
        });
    };
    if plan["enabled"] != false && summary["isUnlimited"] != true {
        let auto = number(&plan["autoPercentUsed"]);
        let api = number(&plan["apiPercentUsed"]);
        if let Some(percent) = auto {
            add("cursor-models", "Cursor Models", percent);
        }
        if let Some(percent) = api {
            add("other-models", "Other Models", percent);
        }
        if auto.is_none() && api.is_none() {
            if let Some(percent) = number(&plan["totalPercentUsed"]).or_else(|| {
                number(&plan["used"])
                    .zip(number(&plan["limit"]).filter(|l| *l > 0.))
                    .map(|(u, l)| u / l * 100.)
            }) {
                add("included", "Included usage", percent);
            }
        }
    }
    let on_demand = &summary["individualUsage"]["onDemand"];
    if on_demand["enabled"] == true {
        if let Some(percent) = number(&on_demand["used"])
            .zip(number(&on_demand["limit"]).filter(|l| *l > 0.))
            .map(|(u, l)| u / l * 100.)
            .or_else(|| number(&on_demand["totalPercentUsed"]))
        {
            add("on-demand", "On-demand", percent);
        }
    }
    let notes = if summary["isUnlimited"] == true {
        vec!["Unlimited plan".into()]
    } else {
        vec![]
    };
    if meters.is_empty() && notes.is_empty() {
        return Err(FetchError::failed(
            "Cursor returned no allowance data for this account.",
        ));
    }
    snapshot.native = Some(NativeQuota {
        provider: "cursor".into(),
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
    #[test]
    fn current_weekly_pools_replace_stale_summary_and_keep_reset() {
        let summary = json!({"membershipType":"unified_ultra", "individualUsage":{"plan":{"enabled":true,"autoPercentUsed":0,"apiPercentUsed":0}}});
        let current = json!({"billingCycleStart":"2026-11-01T00:00:00Z","billingCycleEnd":"2026-11-08T00:00:00Z",
            "planUsage":{"autoPercentUsed":12.5,"apiPercentUsed":34.5}});
        let result = parse(&summary, Some(&current)).unwrap();
        assert_eq!(result.windows.len(), 2);
        assert_eq!(result.windows[0].used_percent, 12.5);
        assert_eq!(result.windows[1].used_percent, 34.5);
        assert_eq!(result.windows[0].minutes, 10080);
        assert!(result.windows[0].resets_at.is_some());
    }
    #[test]
    fn pools_are_not_fabricated_from_missing_disabled_or_team_allowances() {
        assert!(parse(
            &json!({"individualUsage":{"plan":{"enabled":false,"used":0,"limit":100}}}),
            None
        )
        .is_err());
        let result = parse(&json!({"individualUsage":{"plan":null,"overall":{"enabled":true,"used":25,"limit":100}}}),None).unwrap();
        assert_eq!(result.windows[0].used_percent, 25.);
        assert!(parse(
            &json!({"teamUsage":{"onDemand":{"used":1,"limit":2}}}),
            None
        )
        .is_err());
        let unlimited = parse(&json!({"isUnlimited":true}), None).unwrap();
        assert!(unlimited.windows.is_empty());
    }
    #[test]
    fn jwt_cookie_is_encoded_and_expired_or_header_injected_tokens_are_rejected() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"sub":"auth0|user_test","exp":4000000000}"#);
        let jwt = format!("header.{payload}.signature");
        let result = session(&jwt).unwrap();
        assert!(cookie(&result).starts_with("WorkosCursorSessionToken=auth0%7Cuser_test%3A%3A"));
        assert!(session(&(jwt + "\r\nInjected")).is_none());
        let payload =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"sub":"test","exp":1}"#);
        assert!(session(&format!("h.{payload}.s")).is_none());
    }
}
