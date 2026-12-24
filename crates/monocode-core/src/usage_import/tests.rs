use super::*;
use crate::{session_discovery::Source, usage_history::CostKind};
use serde_json::json;
use std::{fs, path::Path, sync::atomic::AtomicBool};

fn temp_source(dir: &Path, harness: &str) -> Source {
    Source {
        harness: harness.into(),
        root: dir.into(),
        account: "default".into(),
        label: harness.into(),
    }
}

#[cfg(unix)]
#[test]
fn first_use_account_roots_keep_their_identity_through_symlinked_parents() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let source = temp_source(&alias.join("new-account"), "omp");
    let before = source_namespace(&source);
    fs::create_dir(&source.root).unwrap();
    assert_eq!(before, source_namespace(&source));
    assert_eq!(
        before,
        source_namespace(&temp_source(&real.join("new-account"), "omp"))
    );
}

fn write_jsonl(path: &Path, lines: &[serde_json::Value]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let body = lines
        .iter()
        .map(|v| format!("{v}\n"))
        .collect::<Vec<_>>()
        .join("");
    fs::write(path, body).unwrap();
}

#[test]
fn cancelling_a_write_preserves_commits_and_retries_without_duplicates() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.sqlite");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let mut lines = vec![json!({"type":"session","id":"source","cwd":"/repo"})];
    for index in 0..600 {
        lines.push(
            json!({"type":"message","id":format!("entry-{index}"),"message":{
                "role":"assistant","model":"test-model","timestamp":1730000000000u64 + index,
                "usage":{"input":2,"output":1}
            }}),
        );
    }
    write_jsonl(&source.root.join("sessions/project/source.jsonl"), &lines);
    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let first = refresh_with_progress(&path, std::slice::from_ref(&source), &cancel, |progress| {
        phases.push(progress.phase);
        if progress.phase == ImportPhase::Writing && progress.receipts_imported >= WRITE_BATCH_SIZE
        {
            cancel.store(true, Ordering::Release);
        }
    });
    assert!(first.cancelled);
    assert_eq!(first.total_imported, WRITE_BATCH_SIZE);
    assert!(first.sources[0].is_partial());
    assert_eq!(phases.first(), Some(&ImportPhase::WaitingLock));
    assert!(phases.contains(&ImportPhase::Parsing));
    assert_eq!(phases.last(), Some(&ImportPhase::Cancelled));
    cancel.store(false, Ordering::Release);
    let retry = refresh(&path, std::slice::from_ref(&source), &cancel);
    assert!(!retry.cancelled);
    assert_eq!(retry.total_errors, 0);
    assert_eq!(retry.total_imported, 600 - WRITE_BATCH_SIZE);
    assert_eq!(retry.total_duplicate, WRITE_BATCH_SIZE);
    assert_eq!(
        Ledger::open(&path)
            .unwrap()
            .query(&crate::usage_history::UsageFilter::new())
            .unwrap()
            .receipt_count,
        600
    );
    let unchanged = refresh(&path, &[source], &cancel);
    assert_eq!(unchanged.total_imported, 0);
    assert_eq!(unchanged.total_duplicate, 0);
}

#[test]
fn test_omp_and_pi_import() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let omp_source = temp_source(&tmp.path().join("omp"), "omp");
    let pi_source = temp_source(&tmp.path().join("pi"), "pi");

    let omp_file = omp_source.root.join("sessions/proj/session1.jsonl");
    write_jsonl(
        &omp_file,
        &[
            json!({"type":"session","id":"sess-omp-1","cwd":"/repo/my-app","timestamp":"2026-11-03T10:00:00Z"}),
            json!({"type":"model_change","model":"claude-3-5-sonnet","provider":"anthropic"}),
            json!({"type":"message","id":"msg-user-1","message":{"role":"user","content":"hello"}}),
            json!({"type":"message","id":"msg-asst-1","message":{"role":"assistant","content":"hi","model":"claude-3-5-sonnet","usage":{"input":120,"output":35,"cacheRead":500,"cacheWrite":20,"cost":0.005}}}),
        ],
    );

    let pi_file = pi_source.root.join("sessions/proj/session2.jsonl");
    write_jsonl(
        &pi_file,
        &[
            json!({"type":"session","id":"sess-pi-1","cwd":"/repo/pi-app","timestamp":"2026-11-03T11:00:00Z"}),
            json!({"type":"turn_end","id":"pi-turn-1","message":{"role":"assistant","model":"gpt-4o","usage":{"inputTokens":200,"outputTokens":50,"cachedInputTokens":100,"cacheWriteInputTokens":0}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[omp_source, pi_source], &cancel);

    assert_eq!(report.total_imported, 2);
    assert_eq!(report.total_errors, 0);
    assert!(!report.cancelled);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let filter = crate::usage_history::UsageFilter::new();
    let summary = ledger.query(&filter).unwrap();
    assert_eq!(summary.receipt_count, 2);
    assert_eq!(summary.input_tokens, 120 + 200);
    assert_eq!(summary.output_tokens, 35 + 50);
    assert_eq!(summary.cache_read_tokens, 500 + 100);
}

#[test]
fn test_claude_import() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("claude"), "claude");

    let file = source.root.join("projects/repo/session.jsonl");
    write_jsonl(
        &file,
        &[
            json!({"type":"user","sessionId":"claude-thread","cwd":"/repo/app","uuid":"u1","message":{"role":"user","content":"task"}}),
            json!({"type":"assistant","sessionId":"claude-thread","uuid":"u2","requestId":"req-native-1","message":{"id":"msg_0123","model":"claude-3-5-sonnet-20241022","usage":{"input_tokens":150,"output_tokens":40,"cache_read_input_tokens":800,"cache_creation_input_tokens":100},"costUSD":0.012}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source], &cancel);

    assert_eq!(report.total_imported, 1);
    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger
        .query(&crate::usage_history::UsageFilter::new().provider("claude"))
        .unwrap();
    assert_eq!(summary.receipt_count, 1);
    assert_eq!(summary.input_tokens, 150);
    assert_eq!(summary.output_tokens, 40);
    assert_eq!(summary.cache_read_tokens, 800);
    assert_eq!(summary.cache_write_tokens, 100);
}

#[test]
fn test_codex_inclusive_normalization_and_cumulative_deltas() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("codex"), "codex");

    let file = source.root.join("sessions/repo/session.jsonl");
    // Turn 1: inclusive input 1000, cache read 800 -> normalized uncached input = 200
    // Turn 2: cumulative total input 1600 (delta 600), cumulative cache read 1200 (delta 400) -> normalized input = 200
    write_jsonl(
        &file,
        &[
            json!({"type":"session_meta","payload":{"id":"codex-sess-1","cwd":"/repo/codex-app"}}),
            json!({"type":"event_msg","payload":{"turn_id":"t1","tokenUsage":{"last":{"inputTokens":1000,"outputTokens":150,"cachedInputTokens":800,"cacheWriteInputTokens":50}}}}),
            json!({"type":"event_msg","payload":{"turn_id":"t2","tokenUsage":{"total":{"inputTokens":1600,"outputTokens":250,"cachedInputTokens":1200,"cacheWriteInputTokens":50,"totalTokens":1850}}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source], &cancel);

    assert_eq!(report.total_imported, 2);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger
        .query(&crate::usage_history::UsageFilter::new().provider("codex"))
        .unwrap();
    assert_eq!(summary.receipt_count, 2);
    // Turn 1 uncached = 1000 - 800 = 200.
    // Turn 2 uncached = (1600 - 1000) - (1200 - 800) = 600 - 400 = 200.
    assert_eq!(summary.input_tokens, 400);
    // Output: Turn 1 = 150. Turn 2 delta = 250 - 150 = 100. Total = 250.
    assert_eq!(summary.output_tokens, 250);
    // Cache read: Turn 1 = 800. Turn 2 delta = 400. Total = 1200.
    assert_eq!(summary.cache_read_tokens, 1200);
}

#[test]
fn test_opencode_sqlite_readonly_and_legacy_json() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("opencode"), "opencode");
    fs::create_dir_all(&source.root).unwrap();

    // 1) Readonly SQLite db
    let db_path = source.root.join("opencode.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, title TEXT, directory TEXT);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);",
        ).unwrap();
        conn.execute(
            "INSERT INTO session VALUES ('op-sess-1', 'App', '/repo/opencode-app')",
            [],
        )
        .unwrap();
        let m_data = json!({
            "role": "assistant",
            "modelID": "claude-3-7-sonnet",
            "providerID": "anthropic",
            "tokens": {
                "input": 300,
                "output": 75,
                "reasoning": 25,
                "cache": {"read": 1000, "write": 150},
                "cost": 0.02
            }
        });
        conn.execute(
            "INSERT INTO message VALUES ('msg_op_1', 'op-sess-1', 1700000000000, ?1)",
            [m_data.to_string()],
        )
        .unwrap();
    }

    // 2) Legacy JSON storage
    let legacy_file = source.root.join("storage/session_legacy.json");
    let legacy_data = json!({
        "id": "legacy-sess",
        "directory": "/repo/legacy-app",
        "messages": [
            {
                "id": "leg_msg_1",
                "role": "assistant",
                "modelID": "gpt-4o",
                "tokens": {
                    "input": 50,
                    "output": 20,
                    "cache": {"read": 0, "write": 0}
                }
            }
        ]
    });
    fs::create_dir_all(legacy_file.parent().unwrap()).unwrap();
    fs::write(&legacy_file, legacy_data.to_string()).unwrap();

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source], &cancel);

    assert_eq!(report.total_imported, 2);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger
        .query(
            &crate::usage_history::UsageFilter::new()
                .provider("opencode")
                .model("anthropic/claude-3-7-sonnet"),
        )
        .unwrap();
    assert_eq!(summary.receipt_count, 1);
    assert_eq!(summary.input_tokens, 300);
    // output + reasoning = 75 + 25 = 100
    assert_eq!(summary.output_tokens, 100);
    assert_eq!(summary.cache_read_tokens, 1000);
    assert_eq!(summary.cache_write_tokens, 150);
}

#[test]
fn test_repeated_scan_idempotence_and_checkpoints() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");

    let file = source.root.join("sessions/proj/session.jsonl");
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"sess-idem","cwd":"/repo"}),
            json!({"type":"message","id":"msg-1","message":{"role":"assistant","usage":{"input":100,"output":50}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let r1 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r1.total_imported, 1);
    assert_eq!(r1.total_duplicate, 0);

    // Verify checkpoint file exists beside ledger
    let cp_path = CheckpointStore::path_for_ledger(&ledger_path);
    assert!(cp_path.is_file());

    // Second scan on unchanged file
    let r2 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r2.total_imported, 0);
    assert_eq!(r2.total_duplicate, 0);

    // Appending a new message:
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"sess-idem","cwd":"/repo"}),
            json!({"type":"message","id":"msg-1","message":{"role":"assistant","usage":{"input":100,"output":50}}}),
            json!({"type":"message","id":"msg-2","message":{"role":"assistant","usage":{"input":80,"output":40}}}),
        ],
    );

    let r3 = refresh(&ledger_path, &[source], &cancel);
    assert_eq!(r3.total_imported, 1);
    assert_eq!(r3.total_duplicate, 0);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger
        .query(&crate::usage_history::UsageFilter::new())
        .unwrap();
    assert_eq!(summary.receipt_count, 2);
}

#[test]
fn test_forked_and_copied_native_records_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("claude"), "claude");

    let file = source.root.join("projects/repo/fork.jsonl");
    write_jsonl(
        &file,
        &[
            json!({"type":"user","sessionId":"fork-thread","cwd":"/repo","uuid":"u1"}),
            json!({"type":"assistant","sessionId":"fork-thread","uuid":"u2","isCopy":true,"message":{"id":"msg_copy","usage":{"input_tokens":500,"output_tokens":100}}}),
            json!({"type":"assistant","sessionId":"fork-thread","uuid":"u3","message":{"id":"msg_legit","usage":{"input_tokens":200,"output_tokens":50}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source], &cancel);

    assert_eq!(report.total_imported, 1);
    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger
        .query(&crate::usage_history::UsageFilter::new())
        .unwrap();
    assert_eq!(summary.receipt_count, 1);
    assert_eq!(summary.input_tokens, 200);
}

#[test]
fn test_custom_account_roots_and_inaccessible_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let mut source_valid = temp_source(&tmp.path().join("valid"), "omp");
    source_valid.account = "user-profile-42".into();

    let file = source_valid.root.join("sessions/repo/session.jsonl");
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"sess-custom","cwd":"/repo"}),
            json!({"type":"message","id":"msg-c","message":{"role":"assistant","usage":{"input":10,"output":20}}}),
        ],
    );

    let source_inaccessible = Source {
        harness: "omp".into(),
        root: tmp.path().join("nonexistent_root_dir"),
        account: "ghost".into(),
        label: "ghost".into(),
    };

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source_valid, source_inaccessible], &cancel);

    assert_eq!(report.total_imported, 1);
    assert_eq!(report.sources.len(), 2);
    assert!(
        report.sources[0].is_partial(),
        "missing timestamps must disclose partial date/identity coverage"
    );
    // Inaccessible root marked as failed or 0 candidates without destroying data
    assert!(report.sources[1].is_failed() || report.sources[1].files_scanned == 0);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger
        .query(&crate::usage_history::UsageFilter::new().account("user-profile-42"))
        .unwrap();
    assert_eq!(summary.receipt_count, 1);
}

#[test]
fn test_partial_trailing_json_and_missing_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");

    let file = source.root.join("sessions/repo/partial.jsonl");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let content = format!(
        "{}\n{}\n{}\n{{\"type\":\"assistant\",\"mess",
        json!({"type":"session","id":"sess-part","cwd":"/repo"}),
        json!({"type":"message","id":"msg-no-usage","message":{"role":"assistant","content":"no tokens"}}),
        json!({"type":"message","id":"msg-with-usage","message":{"role":"assistant","usage":{"input":50,"output":10}}}),
    );
    fs::write(&file, content).unwrap();

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);

    assert_eq!(report.total_imported, 1);
    assert!(report.sources[0].is_partial());
    let repeat = refresh(&ledger_path, &[source], &cancel);
    assert_eq!(repeat.total_imported, 0);
    assert_eq!(
        repeat.sources[0].coverage, report.sources[0].coverage,
        "unchanged files retain their missing-field and incomplete-tail warnings"
    );
}

#[test]
fn test_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");

    let cancel = AtomicBool::new(true);
    let report = refresh(&ledger_path, &[source], &cancel);

    assert!(report.cancelled);
    assert_eq!(report.total_imported, 0);
}

#[test]
fn test_ambiguous_live_receipt_reconciliation() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let ledger = Ledger::open(&ledger_path).unwrap();

    // Insert an unlinked live receipt into the ledger
    let live_receipt = UsageReceipt {
        kiro_credits: None,
        other_tokens: 0,
        id: "live-receipt-uuid".into(),
        session_id: Some("ambiguous-session".into()),
        project: Some("/repo".into()),
        provider: "claude".into(),
        account_id: Some("default".into()),
        model: "claude-3-5-sonnet".into(),
        model_id: None,
        started_at: Some(1700000000000),
        completed_at: Some(1700000005000),
        duration_ms: 5000,
        input_tokens: 100,
        output_tokens: 50,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: None,
    };
    ledger.record(&live_receipt).unwrap();

    let source = temp_source(&tmp.path().join("claude"), "claude");
    let file = source.root.join("projects/repo/session.jsonl");
    // Historical record with native ID "msg_999" at overlapping time and identical tokens
    write_jsonl(
        &file,
        &[
            json!({"type":"user","sessionId":"ambiguous-session","cwd":"/repo","uuid":"u1"}),
            json!({"type":"assistant","sessionId":"ambiguous-session","uuid":"u2","timestamp":1700000001000u64,"message":{"id":"msg_999","model":"claude-3-5-sonnet","usage":{"input_tokens":100,"output_tokens":50}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source], &cancel);

    // Should expose ambiguous coverage and skip ambiguous import
    assert_eq!(report.total_imported, 0);
    assert_eq!(report.total_ambiguous, 1);
    assert!(report.sources[0].is_ambiguous());
}

#[test]
fn real_fork_headers_and_separate_accounts_do_not_change_billed_request_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("account-a"), "omp");
    let usage = json!({"type":"message","id":"native-entry","timestamp":1800000001000u64,"message":{"role":"assistant","model":"model","usage":{"input":100,"output":20}}});
    write_jsonl(
        &source.root.join("sessions/project/original.jsonl"),
        &[
            json!({"type":"session","id":"original","cwd":"/project"}),
            usage.clone(),
        ],
    );
    write_jsonl(
        &source.root.join("sessions/project/fork.jsonl"),
        &[
            json!({"type":"session","id":"new-child","parentSession":"original","cwd":"/project","timestamp":1800000005000u64}),
            usage.clone(),
        ],
    );
    let other = temp_source(&tmp.path().join("account-b"), "omp");
    write_jsonl(
        &other.root.join("sessions/project/other.jsonl"),
        &[
            json!({"type":"session","id":"original","cwd":"/project"}),
            usage,
        ],
    );
    let report = refresh(&path, &[source, other], &AtomicBool::new(false));
    assert_eq!(
        report.total_imported, 2,
        "one original/fork request and a genuinely separate account request"
    );
    assert_eq!(
        Ledger::open(&path)
            .unwrap()
            .query(&Default::default())
            .unwrap()
            .input_tokens,
        200
    );
}
#[test]
fn child_histories_count_for_usage_but_not_primary_chat_discovery() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("account"), "omp");
    write_jsonl(
        &source
            .root
            .join("sessions/project/parent/tasks/child.jsonl"),
        &[
            json!({"type":"session","id":"child","cwd":"/project"}),
            json!({"type":"message","id":"child-request","timestamp":1800000001000u64,"message":{"role":"assistant","usage":{"input":10,"output":5}}}),
        ],
    );
    assert!(readers::candidates(&source, &AtomicBool::new(false))
        .unwrap()
        .is_empty());
    let report = refresh(&path, &[source], &AtomicBool::new(false));
    assert_eq!(report.total_imported, 1);
}
#[test]
fn undated_records_never_become_todays_usage_on_import() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("account"), "omp");
    write_jsonl(
        &source.root.join("sessions/project/old.jsonl"),
        &[
            json!({"type":"session","id":"old","cwd":"/project"}),
            json!({"type":"message","id":"old-request","message":{"role":"assistant","usage":{"input":10,"output":5}}}),
        ],
    );
    let report = refresh(&path, &[source], &AtomicBool::new(false));
    assert!(report.sources[0].is_partial());
    let ledger = Ledger::open(&path).unwrap();
    assert_eq!(
        ledger
            .query(&crate::usage_history::UsageFilter::new())
            .unwrap()
            .total_tokens,
        15
    );
    assert_eq!(
        ledger
            .query(
                &crate::usage_history::UsageFilter::new()
                    .period(crate::usage_history::UsagePeriod::Today)
            )
            .unwrap()
            .total_tokens,
        0
    );
}

#[test]
fn copied_history_keeps_original_project_attribution() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("account"), "omp");
    let usage = json!({"type":"message","id":"entry","timestamp":1800000001000u64,"message":{"role":"assistant","usage":{"input":100,"output":20}}});
    write_jsonl(
        &source.root.join("sessions/a-new-project/child.jsonl"),
        &[
            json!({"type":"session","id":"child","parentSession":"parent","cwd":"/new-project","timestamp":1800000005000u64}),
            usage.clone(),
        ],
    );
    write_jsonl(
        &source.root.join("sessions/z-old-project/parent.jsonl"),
        &[
            json!({"type":"session","id":"parent","cwd":"/old-project","timestamp":1800000000000u64}),
            usage,
        ],
    );
    refresh(&path, &[source], &AtomicBool::new(false));
    let ledger = Ledger::open(&path).unwrap();
    assert_eq!(
        ledger
            .query(&crate::usage_history::UsageFilter::new().project("/old-project"))
            .unwrap()
            .total_tokens,
        120
    );
    assert_eq!(
        ledger
            .query(&crate::usage_history::UsageFilter::new().project("/new-project"))
            .unwrap()
            .total_tokens,
        0
    );
}

#[test]
fn test_omp_authoritative_total_tokens_and_cost_total() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let session_file = source.root.join("sessions/proj/authoritative.jsonl");

    // Input (100) + Output (50) + CacheRead (200) + CacheWrite (30) = 380
    // Authoritative totalTokens: 400 (20 otherwise unclassified tokens).
    // Cost total: usage.cost.total = 0.035
    let lines = [
        json!({"type":"session","id":"sess-auth","cwd":"/repo"}),
        json!({
            "type": "message",
            "id": "msg-auth-1",
            "timestamp": 1730000000000u64,
            "message": {
                "role": "assistant",
                "model": "gpt-4o",
                "timestamp": 1730000001000u64,
                "usage": {
                    "input": 100,
                    "output": 50,
                    "cacheRead": 200,
                    "cacheWrite": 30,
                    "totalTokens": 400,
                    "cost": {
                        "input": 0.01,
                        "output": 0.02,
                        "total": 0.035
                    }
                }
            }
        }),
    ];
    write_jsonl(&session_file, &lines);

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, &[source], &cancel);
    assert_eq!(report.total_imported, 1);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger.query(&Default::default()).unwrap();
    assert_eq!(summary.receipt_count, 1);
    assert_eq!(summary.input_tokens, 100);
    assert_eq!(summary.output_tokens, 50);
    assert_eq!(summary.other_tokens, 20);
    assert_eq!(summary.cache_read_tokens, 200);
    assert_eq!(summary.cache_write_tokens, 30);
    assert_eq!(summary.total_tokens, 400);
    assert_eq!(summary.total_cost_usd, Some(0.035));

    // Independently checked against TokenTracker parseOmpIncremental: raw
    // output stays 50 while the authoritative total remains 400.
}

#[test]
fn test_omp_timestamp_precedence_and_stable_native_id() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");

    let file = source.root.join("sessions/proj/identity.jsonl");
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"sess-ident","cwd":"/repo"}),
            json!({
                "type": "message",
                "id": "entry-top-level",
                "timestamp": 1730000005000u64,
                "message": {
                    "id": "inner-msg-id",
                    "role": "assistant",
                    "timestamp": 1730000001000u64,
                    "usage": {"input": 80, "output": 40}
                }
            }),
        ],
    );

    let cancel = AtomicBool::new(false);
    let report = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(report.total_imported, 1);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let filter = crate::usage_history::UsageFilter::new().session("sess-ident");
    let receipts = ledger.list_receipts(&filter, None).unwrap();
    assert_eq!(receipts.len(), 1);
    let r = &receipts[0];

    // Message execution timestamp >= 2020 preferred for query/timeline started_at / completed_at
    assert_eq!(r.started_at, Some(1730000001000));
    assert_eq!(r.completed_at, Some(1730000001000));

    // Stable native ID uses the wrapper entry timestamp and top-level entry ID
    let expected_suffix = "entry-top-level:1730000005000";
    assert!(
        r.id.ends_with(expected_suffix),
        "receipt id '{}' must end with stable suffix '{}'",
        r.id,
        expected_suffix
    );
}

#[test]
fn corrected_omp_entry_identity_replaces_its_exact_legacy_key_without_double_billing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.sqlite");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let file = source.root.join("sessions/repo/session.jsonl");
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"s","cwd":"/repo"}),
            json!({"type":"message","id":"entry-native","timestamp":1730000000000u64,
            "message":{"role":"assistant","id":"old-inner-id","model":"model","usage":{"input":10,"output":20,"totalTokens":35}}}),
        ],
    );
    let ledger = Ledger::open(&path).unwrap();
    let old = UsageReceipt {
        kiro_credits: None,
        id: format!(
            "native:{}:old-inner-id:1730000000000",
            source_namespace(&source)
        ),
        session_id: Some("s".into()),
        project: Some("/repo".into()),
        provider: "omp".into(),
        account_id: Some(source.account.clone()),
        model: "model".into(),
        model_id: None,
        started_at: Some(1730000000000),
        completed_at: Some(1730000000000),
        duration_ms: 0,
        input_tokens: 10,
        output_tokens: 20,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        other_tokens: 0,
        cost_usd: None,
    };
    ledger.record(&old).unwrap();
    refresh(
        &path,
        std::slice::from_ref(&source),
        &AtomicBool::new(false),
    );
    let receipts = ledger.list_receipts(&Default::default(), None).unwrap();
    assert_eq!(receipts.len(), 1);
    assert!(receipts[0].id.ends_with("entry-native:1730000000000"));
    assert_eq!(receipts[0].output_tokens, 20);
    assert_eq!(receipts[0].other_tokens, 5);
    assert_eq!(ledger.query(&Default::default()).unwrap().total_tokens, 35);
    refresh(&path, &[source], &AtomicBool::new(false));
    assert_eq!(ledger.query(&Default::default()).unwrap().receipt_count, 1);
}

#[test]
fn test_omp_incremental_cursor_appended_only_and_cold_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let file = source.root.join("sessions/proj/stream.jsonl");

    // 1. Initial write with 2 messages
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"stream-sess","cwd":"/repo"}),
            json!({"type":"message","id":"m1","timestamp":1730000001000u64,"message":{"role":"assistant","usage":{"input":10,"output":5}}}),
            json!({"type":"message","id":"m2","timestamp":1730000002000u64,"message":{"role":"assistant","usage":{"input":20,"output":10}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let r1 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r1.total_imported, 2);
    assert_eq!(r1.total_duplicate, 0);

    // 2. Cold restart simulation: checkpoint store loads from disk beside ledger
    let store_before = CheckpointStore::load(&ledger_path);
    assert_eq!(store_before.parser_version, 4);
    assert!(store_before
        .files
        .contains_key(&checkpoint::canonical_key(&file)));

    // Repeated scan on unchanged file: no rereads
    let r2 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r2.total_imported, 0);
    assert_eq!(r2.total_duplicate, 0);

    // 3. Append only: append message m3
    let m3_line = format!(
        "{}\n",
        json!({"type":"message","id":"m3","timestamp":1730000003000u64,"message":{"role":"assistant","usage":{"input":30,"output":15}}})
    );
    let mut open_file = fs::OpenOptions::new().append(true).open(&file).unwrap();
    std::io::Write::write_all(&mut open_file, m3_line.as_bytes()).unwrap();
    drop(open_file);

    // Refresh handles appended record ONLY; previously scanned records are not re-read
    let r3 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r3.total_imported, 1);
    assert_eq!(r3.total_duplicate, 0);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger.query(&Default::default()).unwrap();
    assert_eq!(summary.receipt_count, 3);
    assert_eq!(summary.input_tokens, 60);
    assert_eq!(summary.output_tokens, 30);
}

#[test]
fn test_omp_incremental_cursor_incomplete_tail_completed_once() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let file = source.root.join("sessions/proj/incomplete.jsonl");

    // Write session header and complete message m1, then partial incomplete m2
    let header = json!({"type":"session","id":"inc-sess","cwd":"/repo"}).to_string();
    let m1 = json!({"type":"message","id":"inc-1","timestamp":1730000001000u64,"message":{"role":"assistant","usage":{"input":100,"output":50}}}).to_string();
    let incomplete_m2_part =
        r#"{"type":"message","id":"inc-2","timestamp":1730000002000,"message":{"role":"assistant""#;

    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, format!("{header}\n{m1}\n{incomplete_m2_part}")).unwrap();

    let cancel = AtomicBool::new(false);
    let r1 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r1.total_imported, 1); // Only m1 imported; incomplete tail ignored/waiting

    // Now complete the incomplete tail
    let remainder = r#","usage":{"input":40,"output":20}}}"#;
    let mut open_file = fs::OpenOptions::new().append(true).open(&file).unwrap();
    std::io::Write::write_all(&mut open_file, format!("{remainder}\n").as_bytes()).unwrap();
    drop(open_file);

    // Second scan completes m2 exactly once
    let r2 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r2.total_imported, 1);
    assert_eq!(r2.total_duplicate, 0);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger.query(&Default::default()).unwrap();
    assert_eq!(summary.receipt_count, 2);
    assert_eq!(summary.input_tokens, 140);
    assert_eq!(summary.output_tokens, 70);
}

#[test]
fn test_omp_cursor_truncate_and_in_place_rewrite() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let file = source.root.join("sessions/proj/rewrite.jsonl");

    // Write 3 messages initially
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"trunc-sess","cwd":"/repo"}),
            json!({"type":"message","id":"t1","timestamp":1730000001000u64,"message":{"role":"assistant","usage":{"input":10,"output":5}}}),
            json!({"type":"message","id":"t2","timestamp":1730000002000u64,"message":{"role":"assistant","usage":{"input":20,"output":10}}}),
            json!({"type":"message","id":"t3","timestamp":1730000003000u64,"message":{"role":"assistant","usage":{"input":30,"output":15}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let r1 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r1.total_imported, 3);

    // File truncated/rewritten with smaller content (shrink)
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"trunc-sess","cwd":"/repo"}),
            json!({"type":"message","id":"t1-new","timestamp":1730000004000u64,"message":{"role":"assistant","usage":{"input":50,"output":25}}}),
        ],
    );

    // Shrink causes cursor reset to start offset 0; new record imported safely
    let r2 = refresh(&ledger_path, std::slice::from_ref(&source), &cancel);
    assert_eq!(r2.total_imported, 1);

    let ledger = Ledger::open(&ledger_path).unwrap();
    let summary = ledger.query(&Default::default()).unwrap();
    assert_eq!(summary.receipt_count, 4); // 3 original + 1 from rewrite

    // In-place rewrite with prefix mismatch
    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"other-sess","cwd":"/alt-repo"}),
            json!({"type":"message","id":"t1-alt","timestamp":1730000005000u64,"message":{"role":"assistant","usage":{"input":60,"output":30}}}),
        ],
    );
    let r3 = refresh(&ledger_path, &[source], &cancel);
    assert_eq!(r3.total_imported, 1);
}

#[test]
fn test_parser_version_4_invalidates_old_checkpoints() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let cp_path = CheckpointStore::path_for_ledger(&ledger_path);
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();

    // Old checkpoint with version 3
    let old_checkpoint = json!({
        "parser_version": 3,
        "files": {
            "/path/to/old.jsonl": {
                "file_size": 100,
                "fingerprint": "fp123",
                "receipt_count": 5,
                "scanned_at_ms": 1700000000000u64
            }
        },
        "last_scan_ms": 1700000000000u64,
        "source_coverage": {
            "omp:default": {
                "Full": null
            }
        },
        "last_report": {
            "sources": [],
            "total_scanned": 1,
            "total_imported": 5,
            "total_duplicate": 0,
            "total_ambiguous": 0,
            "total_errors": 0,
            "started_at_ms": 1700000000000u64,
            "completed_at_ms": 1700000001000u64,
            "cancelled": false
        }
    });
    fs::write(&cp_path, old_checkpoint.to_string()).unwrap();

    let loaded = CheckpointStore::load(&ledger_path);
    assert_eq!(loaded.parser_version, 4);
    assert!(loaded.files.is_empty(), "old files must be invalidated");
    assert!(
        loaded.source_coverage.is_empty(),
        "old coverage must be cleared"
    );
    assert!(loaded.last_report.is_none(), "old report must be cleared");
}

#[test]
fn test_native_scanner_refresh_native_batch_repairs_existing_row() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let ledger = Ledger::open(&ledger_path).unwrap();

    let receipt_id = "native:omp:default:sess:msg-1:1730000001000".to_string();
    let r1 = UsageReceipt {
        kiro_credits: None,
        other_tokens: 0,
        id: receipt_id.clone(),
        session_id: Some("sess".into()),
        project: Some("/repo".into()),
        provider: "omp".into(),
        account_id: Some("default".into()),
        model: "gpt-4o".into(),
        model_id: None,
        started_at: Some(1730000001000),
        completed_at: Some(1730000001000),
        duration_ms: 500,
        input_tokens: 100,
        output_tokens: 50,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: Some(0.01),
    };
    let prov1 = ReceiptProvenance {
        receipt_id: receipt_id.clone(),
        source_session_id: Some("sess".into()),
        source_turn_id: Some("msg-1:1730000001000".into()),
        provider_turn_id: Some("msg-1".into()),
        client_request_id: Some(receipt_id.clone()),
        is_copy: false,
        cost_kind: Some(CostKind::Recorded),
    };

    // First insertion: 1 inserted
    let inserted = ledger.refresh_native_batch(&[(&r1, Some(&prov1))]).unwrap();
    assert_eq!(inserted, 1);

    let q1 = ledger.query(&Default::default()).unwrap();
    assert_eq!(q1.receipt_count, 1);
    assert_eq!(q1.input_tokens, 100);
    assert_eq!(q1.output_tokens, 50);
    assert_eq!(q1.total_cost_usd, Some(0.01));

    // Scanner repair: updated tokens and cost for same native ID
    let mut r2 = r1.clone();
    r2.input_tokens = 300;
    r2.output_tokens = 150;
    r2.cost_usd = Some(0.04);
    let prov2 = prov1.clone();

    // refresh_native_batch repairs the existing same-ID row and returns 1
    let repaired = ledger.refresh_native_batch(&[(&r2, Some(&prov2))]).unwrap();
    assert_eq!(
        repaired, 1,
        "repaired row must count as refreshed rather than duplicate"
    );

    // Receipt count does NOT increment; row values are repaired
    let q2 = ledger.query(&Default::default()).unwrap();
    assert_eq!(
        q2.receipt_count, 1,
        "receipt count must remain 1 after repair"
    );
    assert_eq!(q2.input_tokens, 300);
    assert_eq!(q2.output_tokens, 150);
    assert_eq!(q2.total_cost_usd, Some(0.04));

    // Repeated scan with exact same values: 0 (unchanged duplicate)
    let dup = ledger.refresh_native_batch(&[(&r2, Some(&prov2))]).unwrap();
    assert_eq!(dup, 0, "unchanged row must be skipped as duplicate");
}

#[test]
fn test_unchanged_cached_report_survives_process_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger_path = tmp.path().join("usage.db");
    let source = temp_source(&tmp.path().join("omp"), "omp");
    let file = source.root.join("sessions/proj/cached.jsonl");

    write_jsonl(
        &file,
        &[
            json!({"type":"session","id":"cached-sess","cwd":"/repo"}),
            json!({"type":"message","id":"c1","timestamp":1730000001000u64,"message":{"role":"assistant","usage":{"input":10,"output":5}}}),
        ],
    );

    let cancel = AtomicBool::new(false);
    let fresh_report = refresh(&ledger_path, &[source], &cancel);
    assert_eq!(fresh_report.total_imported, 1);

    // Retrieve cached report immediately
    let cached = cached_report(&ledger_path).expect("cached_report must exist");
    assert_eq!(cached.total_scanned, fresh_report.total_scanned);
    assert_eq!(cached.total_imported, fresh_report.total_imported);
    assert_eq!(cached.sources.len(), fresh_report.sources.len());

    // Simulate restart: reload directly via CheckpointStore::load
    let reloaded_store = CheckpointStore::load(&ledger_path);
    let survived = reloaded_store
        .last_report
        .expect("last_report must survive reload");
    assert_eq!(survived.total_scanned, fresh_report.total_scanned);
    assert_eq!(survived.total_imported, fresh_report.total_imported);
    assert_eq!(survived.sources.len(), fresh_report.sources.len());
    assert_eq!(survived.completed_at_ms, fresh_report.completed_at_ms);
}

#[test]
fn split_reasons_removes_repeats_and_keeps_order() {
    let joined = "A; B; A; ; B; C";
    assert_eq!(
        crate::usage_import::split_reasons(joined),
        vec!["A".to_string(), "B".to_string(), "C".to_string()]
    );
}

#[test]
fn kiro_history_fills_live_credits_and_imports_earlier_turns_once() {
    use crate::usage_history::UsageFilter;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("usage.db");
    let ledger = Ledger::open(&path).unwrap();
    let source = temp_source(&tmp.path().join("kiro"), "kiro");
    let log = source.root.join("sessions/project/session/messages.jsonl");
    let event = |timestamp: u64, payload| json!({"timestamp":timestamp,"payload":payload});
    let lines = [
        event(1000, json!({"type":"user","content":"previous prompt!"})),
        event(1100, json!({"type":"turn_start","turnId":"historical"})),
        event(
            1200,
            json!({"type":"assistant","turnId":"historical","operationType":"Say","content":"done"}),
        ),
        event(
            1250,
            json!({"type":"usage_summary","turnId":"historical","elapsedTime":150,"promptTurnSummaries":[{"unit":"credit","usage":0.25}]}),
        ),
        event(1300, json!({"type":"user","content":"new"})),
        event(1400, json!({"type":"turn_start","turnId":"overlapping"})),
        event(
            1450,
            json!({"type":"usage_summary","turnId":"overlapping","elapsedTime":50,"promptTurnSummaries":[{"unit":"credit","usage":0.125}]}),
        ),
    ];
    write_jsonl(&log, &lines);
    fs::write(
        log.with_file_name("session.json"),
        br#"{"id":"session","workspacePaths":["/repo"],"modelId":"auto"}"#,
    )
    .unwrap();
    let live = UsageReceipt {
        id: "live:kiro:session:1".into(),
        session_id: Some("session".into()),
        project: Some("/repo".into()),
        provider: "kiro".into(),
        account_id: Some("default".into()),
        model: "auto".into(),
        model_id: None,
        started_at: Some(1300),
        completed_at: Some(1500),
        duration_ms: 200,
        input_tokens: 100,
        output_tokens: 33,
        cache_read_tokens: 11,
        cache_write_tokens: 0,
        other_tokens: 0,
        cost_usd: None,
        kiro_credits: None,
    };
    ledger.record(&live).unwrap();

    let scan = || {
        refresh(
            &path,
            std::slice::from_ref(&source),
            &AtomicBool::new(false),
        )
    };
    assert_eq!(scan().total_imported, 2);
    let filter = UsageFilter::new().provider("kiro");
    let report = ledger.query_report(&filter).unwrap();
    assert_eq!(report.summary.receipt_count, 2);
    assert_eq!(report.summary.kiro_credits, Some(0.375));
    assert_eq!(report.summary.total_tokens, live.total_tokens() + 5);
    assert!(report
        .projects
        .iter()
        .any(|project| project.project.as_deref() == Some("/repo")));
    assert_eq!(scan().total_imported, 0);
    let mut changed = lines.to_vec();
    changed.push(event(
        1550,
        json!({"type":"session_metadata","key":"contextUsage","value":1}),
    ));
    write_jsonl(&log, &changed);
    assert_eq!(scan().total_imported, 0);
    assert_eq!(ledger.query(&filter).unwrap().kiro_credits, Some(0.375));
}
