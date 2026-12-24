//! Receipt recording belongs to the worker, including after a window closes.
use super::*;
use monocode_core::{
    catalog,
    usage_history::{
        CostKind, Ledger, ReceiptProvenance, UsageReceipt, estimate_cost_with_pricing,
    },
};

/// Tokens in a piece of text, at the usual four characters to the token.
pub(super) fn text_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// New context a row adds, and what the model generated in it.
fn row_tokens(row: &Row) -> (u64, u64) {
    match row.role.as_str() {
        "assistant" | "reasoning" => (0, text_tokens(&row.text)),
        "tool" => match serde_json::from_str::<monocode_core::tool::ToolCall>(&row.text) {
            // The call's arguments are generated; its output is new context.
            Ok(call) => (text_tokens(&call.output), text_tokens(&call.input)),
            Err(_) => (text_tokens(&row.text), 0),
        },
        _ => (text_tokens(&row.text), 0),
    }
}

#[derive(Clone, Copy)]
pub(super) struct KiroPrompt {
    pub tokens: u64,
    pub resumed: bool,
}

fn kiro_row_tokens(row: &Row) -> (u64, u64) {
    match row.role.as_str() {
        "assistant" | "reasoning" | "user" => row_tokens(row),
        "tool" => {
            let Ok(call) = serde_json::from_str::<monocode_core::tool::ToolCall>(&row.text) else {
                return (0, 0);
            };
            if call.is_milestone() || call.id.starts_with("monocode-tasks:") {
                return (0, 0);
            }
            (
                text_tokens(&call.output),
                text_tokens(&call.input_detail()) + text_tokens(&call.name),
            )
        }
        _ => (0, 0),
    }
}

/// For providers that report no token counts: a copy of `info` carrying
/// estimates drawn from the conversation text, for the usage ledger only.
/// Earlier history counts as cache reads, since it is resent each turn. A turn
/// that produced nothing stays unmeasured.
pub(super) fn with_estimated_metrics(
    info: &monocode_core::agent::TurnInfo,
    rows: &[Row],
    turn_start: usize,
    kiro_prompt: Option<KiroPrompt>,
) -> monocode_core::agent::TurnInfo {
    let mut estimated = info.clone();
    if estimated.metrics.is_some_and(|metrics| {
        monocode_core::agent::TurnMetrics {
            kiro_credits: None,
            ..metrics
        }
        .reported()
    }) || Kind::from_id(&estimated.provider).reports_token_usage()
        || turn_start > rows.len()
    {
        return estimated;
    }
    let count = if info.provider == "kiro" {
        kiro_row_tokens
    } else {
        row_tokens
    };
    let (prior, current) = rows.split_at(turn_start);
    // A new Kiro session receives any replayed history inside the prepared
    // prompt. Only a resumed session can have reusable prior context.
    let history: u64 = if kiro_prompt.is_some_and(|prompt| !prompt.resumed) {
        0
    } else {
        prior
            .iter()
            .map(|row| {
                let (input, output) = count(row);
                input + output
            })
            .sum()
    };
    let mut prompt_tokens = kiro_prompt.map(|prompt| prompt.tokens);
    let (mut input, mut output) = (0, 0);
    for row in current {
        let (new_context, generated) = count(row);
        // Subsequent user rows can be accepted steers and still add input.
        input += if row.role == "user" {
            prompt_tokens.take().unwrap_or(new_context)
        } else {
            new_context
        };
        output += generated;
    }
    input += prompt_tokens.unwrap_or(0);
    if output == 0 {
        return estimated;
    }
    estimated.metrics = Some(monocode_core::agent::TurnMetrics {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: history,
        kiro_credits: estimated.metrics.and_then(|metrics| metrics.kiro_credits),
        ..Default::default()
    });
    estimated
}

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
                let sources = monocode_core::usage_import::default_sources(&store).ok()?;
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

    #[test]
    fn kiro_estimates_prepared_prompt_tools_and_resumed_context() {
        let row = |role: &str, text: &str| Row {
            role: role.into(),
            text: text.into(),
            first: false,
            sent_at: None,
        };
        let mut tool = monocode_core::tool::ToolCall::new("search-1", "read");
        tool.input = "path".into();
        tool.output = "file contents!!!".into();
        let mut app_tool = tool.clone();
        app_tool.id = "monocode-tasks:1".into();
        let rows = [
            row("assistant", "previous"),
            row("system", "Monocode status text"),
            row("user", "typed"),
            row("tool", &serde_json::to_string(&tool).unwrap()),
            row("tool", &serde_json::to_string(&app_tool).unwrap()),
            row("user", "steer"),
            row("assistant", "done"),
        ];
        let turn = monocode_core::agent::TurnInfo {
            provider: "kiro".into(),
            metrics: Some(monocode_core::agent::TurnMetrics {
                kiro_credits: Some(0.125),
                ..Default::default()
            }),
            ..Default::default()
        };
        for (resumed, cache) in [(false, 0), (true, 2)] {
            let estimated = with_estimated_metrics(
                &turn,
                &rows,
                2,
                Some(KiroPrompt {
                    tokens: 100,
                    resumed,
                }),
            )
            .metrics
            .unwrap();
            assert_eq!(estimated.input_tokens, 106);
            assert_eq!(estimated.output_tokens, 3);
            assert_eq!(estimated.cache_read_tokens, cache);
            assert_eq!(estimated.kiro_credits, Some(0.125));
        }
    }

    #[test]
    fn providers_without_token_reports_get_ledger_estimates_only() {
        let row = |role: &str, text: &str| Row {
            role: role.into(),
            text: text.into(),
            first: false,
            sent_at: None,
        };
        let rows = vec![
            row("user", &"a".repeat(400)),
            row("assistant", &"b".repeat(800)),
            row("user", &"c".repeat(40)),
            row("assistant", &"d".repeat(120)),
        ];
        let kiro = monocode_core::agent::TurnInfo {
            provider: "kiro".into(),
            ..Default::default()
        };
        let estimated = with_estimated_metrics(&kiro, &rows, 2, None);
        let metrics = estimated.metrics.expect("Kiro reports no tokens");
        assert_eq!(metrics.cache_read_tokens, 300, "earlier history is re-read");
        assert_eq!(metrics.input_tokens, 10);
        assert_eq!(metrics.output_tokens, 30);
        assert!(kiro.metrics.is_none(), "the saved turn stays unmeasured");

        // A provider that reports tokens is never overwritten with a guess.
        let codex = monocode_core::agent::TurnInfo {
            provider: "codex".into(),
            ..Default::default()
        };
        assert!(
            with_estimated_metrics(&codex, &rows, 2, None)
                .metrics
                .is_none()
        );

        // A turn that produced nothing stays unmeasured.
        assert!(
            with_estimated_metrics(&kiro, &rows[..3], 2, None)
                .metrics
                .is_none()
        );
    }
}
