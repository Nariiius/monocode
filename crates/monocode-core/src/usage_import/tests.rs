use super::*;
use crate::session_discovery::Source;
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
    assert_eq!(r3.total_duplicate, 1);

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
            json!({"type":"session","id":"new-child","parentSession":"original","cwd":"/project"}),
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
