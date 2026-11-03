use super::*;
use serde_json::json;
use std::fs;

fn make_source(dir: &Path) -> Source {
    Source {
        harness: "codex".into(),
        root: dir.into(),
        account: "test-account".into(),
        label: "codex".into(),
    }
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
fn test_realistic_rollout_repeated_cumulative_not_billed_twice() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("rollout.jsonl");

    let update_1 = json!({
        "type": "event_msg",
        "timestamp": 1700000001,
        "payload": {
            "type": "token_count",
            "info": {
                "total_token_usage": {
                    "input_tokens": 1200,
                    "cached_input_tokens": 800,
                    "output_tokens": 300,
                    "reasoning_output_tokens": 100,
                    "total_tokens": 1500
                },
                "last_token_usage": {
                    "input_tokens": 1200,
                    "cached_input_tokens": 800,
                    "output_tokens": 300,
                    "reasoning_output_tokens": 100,
                    "total_tokens": 1500
                },
                "model_context_window": 128000
            },
            "rate_limits": { "quota": 100 }
        }
    });

    // Second update: thread total has not moved (repeated cumulative total)
    let update_2 = json!({
        "type": "event_msg",
        "timestamp": 1700000005,
        "payload": {
            "type": "token_count",
            "info": {
                "total_token_usage": {
                    "input_tokens": 1200,
                    "cached_input_tokens": 800,
                    "output_tokens": 300,
                    "reasoning_output_tokens": 100,
                    "total_tokens": 1500
                },
                "last_token_usage": {
                    "input_tokens": 1200,
                    "cached_input_tokens": 800,
                    "output_tokens": 300,
                    "reasoning_output_tokens": 100,
                    "total_tokens": 1500
                },
                "model_context_window": 128000
            },
            "rate_limits": { "quota": 100 }
        }
    });

    write_jsonl(&file, &[update_1, update_2]);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 1);
    let receipt = &outcome.items[0].receipt;
    assert_eq!(receipt.input_tokens, 400);
    assert_eq!(receipt.cache_read_tokens, 800);
    assert_eq!(receipt.output_tokens, 300);
}

#[test]
fn test_cache_normalization() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("cache_norm.jsonl");

    let event = json!({
        "type": "event_msg",
        "timestamp": 1700000000,
        "payload": {
            "type": "token_count",
            "info": {
                "last_token_usage": {
                    "input_tokens": 500,
                    "cached_input_tokens": 350,
                    "output_tokens": 80,
                    "reasoning_output_tokens": 30,
                    "total_tokens": 580
                }
            }
        }
    });

    write_jsonl(&file, &[event]);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 1);
    let r = &outcome.items[0].receipt;
    assert_eq!(r.input_tokens, 150);
    assert_eq!(r.cache_read_tokens, 350);
    assert_eq!(r.output_tokens, 80);
}

#[test]
fn test_both_last_and_total() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("both.jsonl");

    let turn_1 = json!({
        "type": "event_msg",
        "timestamp": 1700000010,
        "payload": {
            "turn_id": "turn-1",
            "info": {
                "total_token_usage": {
                    "input_tokens": 1000,
                    "cached_input_tokens": 600,
                    "output_tokens": 100,
                    "total_tokens": 1100
                },
                "last_token_usage": {
                    "input_tokens": 9999,
                    "output_tokens": 9999
                }
            }
        }
    });

    let turn_2 = json!({
        "type": "event_msg",
        "timestamp": 1700000020,
        "payload": {
            "turn_id": "turn-2",
            "info": {
                "total_token_usage": {
                    "input_tokens": 1600,
                    "cached_input_tokens": 900,
                    "output_tokens": 250,
                    "total_tokens": 1850
                },
                "last_token_usage": {
                    "input_tokens": 9999,
                    "output_tokens": 9999
                }
            }
        }
    });

    write_jsonl(&file, &[turn_1, turn_2]);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 2);
    assert_eq!(outcome.items[0].receipt.input_tokens, 400);
    assert_eq!(outcome.items[0].receipt.cache_read_tokens, 600);
    assert_eq!(outcome.items[0].receipt.output_tokens, 100);

    assert_eq!(outcome.items[1].receipt.input_tokens, 300);
    assert_eq!(outcome.items[1].receipt.cache_read_tokens, 300);
    assert_eq!(outcome.items[1].receipt.output_tokens, 150);
}

#[test]
fn test_null_info_quotas_only() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("quotas.jsonl");

    let quota_event_1 = json!({
        "type": "event_msg",
        "timestamp": 1700000000,
        "payload": {
            "type": "token_count",
            "info": null,
            "rate_limits": {
                "requests_limit": 1000,
                "tokens_limit": 50000
            }
        }
    });
    let quota_event_2 = json!({
        "type": "token_count",
        "info": null
    });

    write_jsonl(&file, &[quota_event_1, quota_event_2]);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 0);
}

#[test]
fn test_legacy_app_server_form() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("legacy.jsonl");

    let lines = vec![
        json!({"type": "session_meta", "payload": {"id": "sess-legacy", "cwd": "/workspace"}}),
        json!({
            "type": "event_msg",
            "payload": {
                "turn_id": "turn-1",
                "tokenUsage": {
                    "last": {
                        "inputTokens": 1000,
                        "outputTokens": 150,
                        "cachedInputTokens": 800,
                        "cacheWriteInputTokens": 50
                    }
                }
            }
        }),
        json!({
            "type": "event_msg",
            "payload": {
                "turn_id": "turn-2",
                "tokenUsage": {
                    "total": {
                        "inputTokens": 1600,
                        "outputTokens": 250,
                        "cachedInputTokens": 1200,
                        "cacheWriteInputTokens": 50,
                        "totalTokens": 1850
                    }
                }
            }
        }),
    ];

    write_jsonl(&file, &lines);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 2);
    assert_eq!(outcome.items[0].receipt.input_tokens, 200);
    assert_eq!(outcome.items[0].receipt.output_tokens, 150);
    assert_eq!(outcome.items[0].receipt.cache_read_tokens, 800);
    assert_eq!(outcome.items[0].receipt.cache_write_tokens, 50);

    assert_eq!(outcome.items[1].receipt.input_tokens, 200);
    assert_eq!(outcome.items[1].receipt.output_tokens, 100);
    assert_eq!(outcome.items[1].receipt.cache_read_tokens, 400);
    assert_eq!(outcome.items[1].receipt.cache_write_tokens, 0);
}

#[test]
fn test_reset_epoch() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("reset.jsonl");

    let lines = vec![
        json!({
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": 1000,
                        "cached_input_tokens": 200,
                        "output_tokens": 300,
                        "total_tokens": 1300
                    }
                }
            }
        }),
        json!({
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": 400,
                        "cached_input_tokens": 100,
                        "output_tokens": 100,
                        "total_tokens": 500
                    }
                }
            }
        }),
    ];

    write_jsonl(&file, &lines);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 2);
    assert_eq!(outcome.items[0].receipt.input_tokens, 800);
    assert_eq!(outcome.items[0].receipt.output_tokens, 300);
    assert_eq!(outcome.items[0].receipt.cache_read_tokens, 200);

    assert_eq!(outcome.items[1].receipt.input_tokens, 300);
    assert_eq!(outcome.items[1].receipt.output_tokens, 100);
    assert_eq!(outcome.items[1].receipt.cache_read_tokens, 100);

    assert!(outcome
        .partial_reasons
        .iter()
        .any(|r| r.contains("Native cumulative counters reset; counted the new counter epoch")));
}

#[test]
fn test_zero_usage_no_bogus_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("zero.jsonl");

    let event = json!({
        "type": "event_msg",
        "payload": {
            "type": "token_count",
            "info": {
                "total_token_usage": {
                    "input_tokens": 0,
                    "cached_input_tokens": 0,
                    "output_tokens": 0,
                    "total_tokens": 0
                }
            }
        }
    });

    write_jsonl(&file, &[event]);
    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert_eq!(outcome.items.len(), 0);
}

#[test]
fn test_malformed_input_disclosure_and_idempotence() {
    let tmp = tempfile::tempdir().unwrap();
    let source = make_source(tmp.path());
    let file = tmp.path().join("idempotent.jsonl");

    let event = json!({
        "type": "event_msg",
        "payload": {
            "turn_id": "turn-idem",
            "info": {
                "last_token_usage": {
                    "input_tokens": 100,
                    "output_tokens": 50
                }
            }
        }
    });

    let body = format!("{}\nnot valid json\n{}\n", event, event);
    fs::write(&file, body).unwrap();

    let cancel = AtomicBool::new(false);
    let outcome = parse_codex_file(&source, &file, &cancel).unwrap();

    assert!(outcome
        .partial_reasons
        .iter()
        .any(|r| r.contains("Partial/malformed JSON at line 2")));
    assert_eq!(outcome.items.len(), 1);
    assert_eq!(outcome.items[0].receipt.input_tokens, 100);
}
