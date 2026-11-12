//! Provider-reported cache evidence. A host-side TTL is never a residency query.
use super::*;
use crate::provider::Kind;

fn key(session: i64, provider: &str, account: &str, cwd: &Path, native: Option<&str>) -> String {
    digest(
        json!([session, provider, account, cwd, native])
            .to_string()
            .as_bytes(),
    )
}
fn connection(root: &Path) -> Result<Connection, String> {
    let db = database(root)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cache_evidence(scope TEXT PRIMARY KEY,data TEXT NOT NULL)",
    )
    .map_err(|e| e.to_string())?;
    Ok(db)
}
pub fn cache_evidence(
    root: &Path,
    session: i64,
    provider: &str,
    account: &str,
    cwd: &Path,
    native: Option<&str>,
) -> Result<Value, String> {
    use rusqlite::OptionalExtension;
    let db = connection(root)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM cache_evidence WHERE scope=?1",
            [key(session, provider, account, cwd, native)],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    raw.map(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
        .transpose()
        .map(|v| v.unwrap_or_else(|| json!({})))
}
fn update(request: &Request, change: impl FnOnce(&mut Value)) {
    let Some(context) = &request.settings.diagnostics else {
        return;
    };
    let Some(session) = context.session else {
        return;
    };
    let Ok(mut db) = connection(&context.root) else {
        return;
    };
    let Ok(tx) = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else {
        return;
    };
    let scope = key(
        session,
        request.kind.id(),
        &request.settings.account.id,
        &request.cwd,
        request.provider_id.as_deref(),
    );
    let mut data = tx
        .query_row(
            "SELECT data FROM cache_evidence WHERE scope=?1",
            [&scope],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    change(&mut data);
    let _ = tx.execute(
        "INSERT OR REPLACE INTO cache_evidence VALUES(?1,?2)",
        params![scope, data.to_string()],
    );
    let _ = tx.commit();
}
pub fn record_cache_mode(request: &Request, mode: &str) {
    if request.kind != Kind::Omp || !matches!(mode, "off" | "streaming" | "idle") {
        return;
    }
    update(request, |data| {
        data["mode"] = json!(mode);
        data["mode_acknowledged_at"] = json!(crate::time::now_ms());
    });
}
pub fn record_cache_model(request: &Request, model: &Value) {
    if request.kind != Kind::Omp {
        return;
    }
    let mut tiers = serde_json::Map::new();
    for tier in ["short", "long"] {
        // OMP's model catalog stores retention tiers in seconds.
        if let Some(seconds) = model["promptCache"][tier]
            .as_u64()
            .filter(|n| *n > 0 && *n <= 7 * 24 * 60 * 60)
        {
            tiers.insert(tier.into(), json!(seconds * 1000));
        }
    }
    update(request, |data| {
        data["declared_ttl_ms"] = Value::Object(tiers);
        data["model"] = model["id"].clone();
        data["provider"] = model["provider"].clone();
    });
}
/// True only for recognized off-transcript warm events; no transcript frames
/// are consumed by an idle worker. Persist only whitelisted, bounded telemetry.
pub fn record_cache_frame(request: &Request, frame: &Value) -> bool {
    if request.kind != Kind::Omp {
        return false;
    }
    let kind = frame["type"].as_str().unwrap_or("");
    if !matches!(kind, "cache_warming_start" | "cache_warming_end") {
        return false;
    }
    let now = crate::time::now_ms();
    let clip = |key: &str| {
        frame[key]
            .as_str()
            .map(|s| s.chars().take(128).collect::<String>())
    };
    let phase = clip("phase");
    let model = clip("model");
    let provider = clip("provider");
    let mut refresh_started = now;
    update(request, |data| {
        refresh_started = data["refresh_started_at"]
            .as_u64()
            .filter(|at| *at <= now)
            .unwrap_or(now);
        data["phase"] = json!(phase);
        data["provider"] = json!(provider);
        data["model"] = json!(model);
        if kind == "cache_warming_start" {
            data["warming_state"] = json!("refreshing");
            data["refresh_started_at"] = json!(now);
        } else {
            let outcome = frame["outcome"]
                .as_str()
                .filter(|v| matches!(*v, "hit" | "miss" | "error" | "aborted"))
                .unwrap_or("unknown");
            let usage = &frame["usage"];
            let metrics = TurnMetrics {
                input_tokens: usage["input"].as_u64().unwrap_or(0),
                output_tokens: usage["output"].as_u64().unwrap_or(0),
                cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
                cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
                ..Default::default()
            };
            data["last_outcome"] = json!(outcome);
            data["last_refresh_at"] = json!(now);
            data["last_metrics"] = json!(metrics);
            data["warming_state"] = json!(if frame["warmingStopReason"].is_string() {
                "stopped"
            } else {
                "provider-managed"
            });
            data["stop_reason"] = json!(clip("warmingStopReason"));
            // A hit proves residency only at the time of that response.
            if outcome == "hit" {
                data["last_confirmed_hit_at"] = json!(now);
            }
        }
    });
    if kind == "cache_warming_end" {
        let outcome = frame["outcome"].as_str().unwrap_or("unknown");
        let usage = &frame["usage"];
        let metrics = TurnMetrics {
            input_tokens: usage["input"].as_u64().unwrap_or(0),
            output_tokens: usage["output"].as_u64().unwrap_or(0),
            cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
            cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
            ..Default::default()
        };
        if let Some(context) = &request.settings.diagnostics {
            if let Ok(db) = database(&context.root) {
                let id = uuid::Uuid::new_v4().to_string();
                let started = refresh_started;
                let mut detail = json!({"provider":request.kind.id(),"resolved_model":model,"resolved_api_provider":provider,"metrics":metrics,"cache_outcome":outcome,"purpose":"native exact-prefix cache warming; off transcript"});
                if let Some(cost) = usage["cost"]["total"]
                    .as_f64()
                    .filter(|c| c.is_finite() && *c >= 0.)
                {
                    detail["reported_cost_usd"] = json!(cost);
                }
                let _ = db.execute(
                    "INSERT INTO requests VALUES(?1,?2,'cache-warming',?3,?4,NULL,?5,?6,?7,?8)",
                    params![
                        id,
                        context.session,
                        request.kind.id(),
                        model,
                        started as i64,
                        now as i64,
                        if outcome == "hit" || outcome == "miss" {
                            "completed"
                        } else {
                            "failed"
                        },
                        detail.to_string()
                    ],
                );
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(root: &Path) -> Request {
        Request {
            kind: Kind::Omp,
            binary: "unused".into(),
            cwd: "/work".into(),
            prompt: "never sent".into(),
            provider_id: Some("native-session".into()),
            model: Some("provider/model".into()),
            settings: Settings {
                diagnostics: Some(RunContext {
                    root: root.into(),
                    session: Some(7),
                    lane: "conversation".into(),
                }),
                ..Default::default()
            },
        }
    }
    #[test]
    fn real_warm_evidence_is_scoped_and_never_implies_current_residency() {
        let dir = tempfile::tempdir().unwrap();
        let request = request(dir.path());
        record_cache_mode(&request, "idle");
        record_cache_model(
            &request,
            &json!({"id":"model","provider":"provider","promptCache":{"short":300,"long":3600}}),
        );
        assert!(record_cache_frame(
            &request,
            &json!({"type":"cache_warming_start","phase":"idle","model":"model","provider":"provider"})
        ));
        assert!(record_cache_frame(
            &request,
            &json!({"type":"cache_warming_end","phase":"idle","model":"model","provider":"provider","outcome":"hit","usage":{"input":10,"output":0,"cacheRead":90,"cacheWrite":0,"cost":{"total":0.0001}},"secret":"never-persist-me"})
        ));
        let data = cache_evidence(
            dir.path(),
            7,
            "omp",
            crate::accounts::DEFAULT,
            Path::new("/work"),
            Some("native-session"),
        )
        .unwrap();
        assert_eq!(data["mode"], "idle");
        assert_eq!(data["last_outcome"], "hit");
        assert_eq!(data["last_metrics"]["cache_read_tokens"], 90);
        assert!(data["last_confirmed_hit_at"].as_u64().is_some());
        assert!(data.get("resident").is_none());
        assert!(!data.to_string().contains("never-persist-me"));
        assert_eq!(data["declared_ttl_ms"]["short"], 300000);
        assert!(cache_evidence(
            dir.path(),
            7,
            "omp",
            "other-account",
            Path::new("/work"),
            Some("native-session")
        )
        .unwrap()
        .as_object()
        .unwrap()
        .is_empty());
        assert!(cache_evidence(
            dir.path(),
            7,
            "omp",
            crate::accounts::DEFAULT,
            Path::new("/other"),
            Some("native-session")
        )
        .unwrap()
        .as_object()
        .unwrap()
        .is_empty());
        let db = database(dir.path()).unwrap();
        let (lane, raw): (String, String) = db
            .query_row("SELECT lane,data FROM requests", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(lane, "cache-warming");
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap()["reported_cost_usd"],
            0.0001
        );
        assert!(!record_cache_frame(
            &request,
            &json!({"type":"message_update","secret":"do not swallow"})
        ));
    }
}
