//! Receipt recording belongs to the worker, including after a window closes.
use super::*;
use monocode_core::{
    catalog,
    usage_history::{
        CostKind, Ledger, ReceiptProvenance, UsageReceipt, estimate_cost_with_pricing,
    },
};

pub(super) fn record_turn(
    store: &Database,
    summary: &Session,
    settings: &Settings,
    native_session: Option<&str>,
    turn: usize,
    info: &monocode_core::agent::TurnInfo,
) -> Result<(), String> {
    monocode_core::usage_import::with_accounting_lock(&AtomicBool::new(false), || {
        record_turn_locked(store, summary, settings, native_session, turn, info)
    })
    .unwrap_or(Ok(()))
}

fn record_turn_locked(
    store: &Database,
    summary: &Session,
    settings: &Settings,
    native_session: Option<&str>,
    turn: usize,
    info: &monocode_core::agent::TurnInfo,
) -> Result<(), String> {
    if info.joined_turn.is_some() || info.metrics.is_none() {
        return Ok(());
    }
    let (path, local_session, source) = {
        let store = locked(store)?;
        if !store.has_persistent_store() {
            return Ok(());
        }
        let source = settings
            .external_session
            .as_ref()
            .map(|binding| binding.source.clone())
            .or_else(|| {
                let sources = monocode_core::session_discovery::default_sources(&store).ok()?;
                let explicit = match summary.provider.as_str() {
                    "omp" | "pi" => settings.environment.get("PI_CODING_AGENT_DIR"),
                    "codex" => settings.environment.get("CODEX_HOME"),
                    "claude" => settings.environment.get("CLAUDE_CONFIG_DIR"),
                    _ => None,
                };
                if let Some(root) = explicit {
                    return Some(monocode_core::session_discovery::Source {
                        harness: summary.provider.clone(),
                        root: root.into(),
                        account: settings.account.id.clone(),
                        label: summary.provider.clone(),
                    });
                }
                let expected = settings
                    .account
                    .directory(Kind::from_id(&summary.provider))
                    .ok()
                    .flatten();
                sources.into_iter().find(|source| {
                    source.harness == summary.provider
                        && source.account == settings.account.id
                        && expected.as_ref().is_none_or(|root| source.root == *root)
                })
            });
        (
            store.discovery_data_dir().join("usage-history.sqlite"),
            store.persisted_session_id(summary.id)?,
            source,
        )
    };
    // Stable across callbacks/replay, distinct from inherited fork rows (which
    // never execute this completion path). Accepted steers share the root run.
    let id = format!(
        "live:{}:{}:{}:{}",
        info.provider,
        local_session,
        turn,
        info.started_at.unwrap_or(0)
    );
    let mut receipt = UsageReceipt::from_turn(
        id,
        Some(native_session.unwrap_or(&local_session).to_owned()),
        Some(summary.cwd.clone()),
        Some(settings.account.id.clone()),
        info,
    )
    .map_err(|e| e.to_string())?;
    if let Some(id) = &info.model_id {
        receipt.model = id.clone();
    }
    let kind = Kind::from_id(&info.provider);
    if settings.external_session.is_none()
        && let Some(models) = catalog::cached_models_for(kind, &settings.account)
        && let Some(model) = models
            .iter()
            .find(|model| Some(model.id.as_str()) == info.model_id.as_deref())
        && let Some(pricing) = model
            .metadata
            .as_ref()
            .filter(|metadata| !metadata.is_unknown_pricing())
            .and_then(|metadata| metadata.pricing.as_ref())
    {
        receipt.cost_usd = estimate_cost_with_pricing(
            pricing,
            receipt.input_tokens,
            receipt.output_tokens.saturating_add(receipt.other_tokens),
            receipt.cache_read_tokens,
            receipt.cache_write_tokens,
        );
    }
    let provenance = ReceiptProvenance {
        receipt_id: receipt.id.clone(),
        source_session_id: source
            .as_ref()
            .zip(native_session)
            .map(|(source, id)| monocode_core::usage_import::source_session_key(source, id)),
        provider_turn_id: info.provider_turn_id.clone(),
        source_turn_id: info.provider_turn_id.clone(),
        cost_kind: receipt.cost_usd.map(|_| CostKind::Estimated),
        ..Default::default()
    };
    let ledger = Ledger::open(&path).map_err(|e| e.to_string())?;
    let imported_overlap = if let (Some(source), Some(session), Some(start), Some(end)) =
        (&source, native_session, info.started_at, info.completed_at)
    {
        monocode_core::usage_import::native_usage_overlaps_live(&path, source, session, start, end)?
    } else {
        false
    };
    let inserted = if imported_overlap {
        if let Some(source) = source.clone() {
            let ledger_path = path.clone();
            std::thread::spawn(move || {
                let _ = monocode_core::usage_import::refresh(
                    &ledger_path,
                    &[source],
                    &AtomicBool::new(false),
                );
            });
        }
        true
    } else {
        ledger
            .record_with_provenance(&receipt, Some(&provenance))
            .map_err(|e| e.to_string())?
    };
    if !inserted {
        return Ok(());
    }
    if let Some(metrics) = info.metrics
        && let Some(model) = &info.model_id
    {
        catalog::insights::record_local_performance_with_ttft(
            kind,
            model,
            &settings.account,
            metrics.output_tokens,
            Duration::from_millis(info.duration_ms),
            info.first_token_ms.map(Duration::from_millis),
        );
        let performance_path = path.with_file_name("model-performance.json");
        catalog::insights::persist_observations_to_path(&performance_path)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::{
        agent::{TurnInfo, TurnMetrics},
        session_discovery::{Binding, Source},
        usage_history::UsageFilter,
    };

    #[test]
    fn live_receipts_are_idempotent_ignore_joined_steers_and_reconcile_native_history() {
        let dir = std::env::temp_dir().join(format!(
            "monocode-live-usage-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open_monocode(&dir.join("sessions.db")).unwrap();
        let summary = store.create("omp", "/project").unwrap();
        let source = Source {
            harness: "omp".into(),
            root: dir.join("native"),
            account: "default".into(),
            label: "Fixture".into(),
        };
        let settings = Settings {
            external_session: Some(Binding {
                source: source.clone(),
                session_id: "native-session".into(),
                resume_id: "unused".into(),
                resumable: true,
            }),
            ..Default::default()
        };
        let db = Arc::new(Mutex::new(store));
        let info = TurnInfo {
            provider: "omp".into(),
            model: "display label".into(),
            started_at: Some(1_700_000_000_000),
            completed_at: Some(1_700_000_001_000),
            duration_ms: 1000,
            metrics: Some(TurnMetrics {
                input_tokens: 100,
                output_tokens: 20,
                cache_read_tokens: 80,
                ..Default::default()
            }),
            ..Default::default()
        };
        record_turn(&db, &summary, &settings, Some("native-session"), 1, &info).unwrap();
        record_turn(&db, &summary, &settings, Some("native-session"), 1, &info).unwrap();
        let mut joined = info.clone();
        joined.joined_turn = Some(1);
        record_turn(&db, &summary, &settings, Some("native-session"), 3, &joined).unwrap();
        let file = source.root.join("sessions/project/session.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, [
            serde_json::json!({"type":"session","id":"native-session","cwd":"/project"}).to_string(),
            serde_json::json!({"type":"message","id":"immutable-entry","timestamp":1_700_000_000_500u64,"message":{"role":"assistant","usage":{"input":100,"output":20,"cacheRead":80}}}).to_string()
        ].join("\n")).unwrap();
        let path = dir.join("usage-history.sqlite");
        let imported =
            monocode_core::usage_import::refresh(&path, &[source], &AtomicBool::new(false));
        assert_eq!(imported.total_imported, 0);
        assert_eq!(
            imported.total_ambiguous, 1,
            "missing native request ID is disclosed, not double counted"
        );
        let totals = Ledger::open(&path)
            .unwrap()
            .query(&UsageFilter::new())
            .unwrap();
        assert_eq!(totals.receipt_count, 1);
        assert_eq!(totals.total_tokens, 200);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
