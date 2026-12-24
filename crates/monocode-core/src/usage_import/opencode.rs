use super::{ImportItem, ParseOutcome};
use crate::{
    session_discovery::{readers, Source},
    usage_history::{CostKind, ReceiptProvenance, UsageReceipt},
};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::BufRead,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) fn parse_opencode_source(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    if path.file_name().is_some_and(|n| n == "opencode.db") {
        parse_opencode_sqlite(source, path, cancel)
    } else {
        parse_opencode_json(source, path, cancel)
    }
}

/// Read-only SQLite parser for OpenCode messages.
fn parse_opencode_sqlite(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    // Open exclusively with READ_ONLY flags
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("Failed to open OpenCode SQLite database: {e}"))?;
    conn.busy_timeout(std::time::Duration::from_secs(3))
        .map_err(|e| e.to_string())?;

    let mut stmt = conn
        .prepare(
            "SELECT m.id, m.session_id, m.time_created, m.data, s.directory
             FROM message m
             LEFT JOIN session s ON m.session_id = s.id
             ORDER BY m.time_created, m.id",
        )
        .map_err(|e| format!("OpenCode SQLite query preparation failed: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|e| format!("OpenCode SQLite query failed: {e}"))?;

    let mut items = Vec::new();
    let mut seen_message_ids = HashSet::new();
    let mut partial_reasons = Vec::new();

    for row_res in rows {
        if cancel.load(Ordering::Acquire) {
            return Err("Scan cancelled".into());
        }
        let (mid, session_id, time_created, data_str, directory) = match row_res {
            Ok(r) => r,
            Err(e) => {
                partial_reasons.push(format!("Row read error in OpenCode database: {e}"));
                continue;
            }
        };

        let m_data: Value = match serde_json::from_str(&data_str) {
            Ok(v) => v,
            Err(_) => {
                partial_reasons.push(format!("Corrupt JSON data in message {mid}"));
                continue;
            }
        };

        let role = m_data["role"].as_str().unwrap_or("");
        if role != "assistant" {
            continue;
        }

        let tokens = if m_data["tokens"].is_object() {
            &m_data["tokens"]
        } else if m_data["usage"].is_object() {
            &m_data["usage"]
        } else {
            partial_reasons.push(format!("Assistant message {mid} without recorded tokens"));
            continue;
        };

        let input_tokens = tokens["input"]
            .as_u64()
            .or_else(|| tokens["inputTokens"].as_u64())
            .unwrap_or(0);
        let output_tokens = tokens["output"]
            .as_u64()
            .or_else(|| tokens["outputTokens"].as_u64())
            .unwrap_or(0)
            .saturating_add(tokens["reasoning"].as_u64().unwrap_or(0));
        let cache_read = tokens["cache"]["read"]
            .as_u64()
            .or_else(|| tokens["cacheRead"].as_u64())
            .unwrap_or(0);
        let cache_write = tokens["cache"]["write"]
            .as_u64()
            .or_else(|| tokens["cacheWrite"].as_u64())
            .unwrap_or(0);

        let raw_cost = tokens["cost"]
            .as_f64()
            .or_else(|| m_data["cost"].as_f64())
            .or_else(|| tokens["costUsd"].as_f64());
        let cost_usd = raw_cost.filter(|c| c.is_finite() && *c >= 0.0);

        if !seen_message_ids.insert(mid.clone()) {
            continue;
        }

        let is_copy = m_data["isCopy"] == true || m_data["is_copy"] == true;
        let effective_session = session_id.unwrap_or_else(|| "opencode-session".into());

        let model = m_data["modelID"]
            .as_str()
            .or_else(|| m_data["model"].as_str())
            .unwrap_or("Unknown")
            .to_string();

        let provider = m_data["providerID"]
            .as_str()
            .unwrap_or("opencode")
            .to_string();

        let ts = time_created.filter(|&t| t > 0).map(|t| t as u64);
        let receipt_id = format!("opencode:{effective_session}:{mid}");

        let receipt = UsageReceipt {
            kiro_credits: None,
            other_tokens: 0,
            id: receipt_id.clone(),
            session_id: Some(effective_session.clone()),
            project: directory.clone(),
            provider,
            account_id: if source.account.is_empty() {
                Some("Unknown".into())
            } else {
                Some(source.account.clone())
            },
            model,
            model_id: None,
            started_at: ts,
            completed_at: ts,
            duration_ms: m_data["duration_ms"].as_u64().unwrap_or(0),
            input_tokens,
            output_tokens,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cost_usd,
        };

        let provenance = ReceiptProvenance {
            receipt_id,
            source_session_id: Some(effective_session),
            source_turn_id: Some(mid.clone()),
            provider_turn_id: Some(mid),
            client_request_id: None,
            is_copy,
            cost_kind: cost_usd.map(|_| CostKind::Recorded),
        };

        items.push(ImportItem {
            receipt,
            provenance,
            identity_timestamp: None,
            identity_alias: None,
        });
    }

    Ok(ParseOutcome {
        items,
        partial_reasons,
    })
}

/// Fallback parser for OpenCode legacy JSON / JSONL files.
fn parse_opencode_json(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    let reader = readers::open_reader(path)?;
    let mut items = Vec::new();
    let mut seen_message_ids = HashSet::new();
    let mut partial_reasons = Vec::new();

    let file_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    for (line_idx, line_res) in reader.lines().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Scan cancelled".into());
        }
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                partial_reasons.push(format!("I/O read error at line {}: {}", line_idx + 1, e));
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let val: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => {
                partial_reasons.push(format!("Malformed JSON at line {}", line_idx + 1));
                continue;
            }
        };

        // Support array of messages, a message object, or session envelope
        let messages: Vec<&Value> = if let Some(arr) = val["messages"].as_array() {
            arr.iter().collect()
        } else if let Some(arr) = val.as_array() {
            arr.iter().collect()
        } else {
            vec![&val]
        };

        let session_id = val["id"]
            .as_str()
            .or_else(|| val["sessionId"].as_str())
            .unwrap_or(&file_stem)
            .to_string();

        let project = val["directory"]
            .as_str()
            .or_else(|| val["cwd"].as_str())
            .map(String::from);

        for m_val in messages {
            let role = m_val["role"].as_str().unwrap_or("");
            if role != "assistant" {
                continue;
            }

            let mid = m_val["id"].as_str().or_else(|| m_val["messageId"].as_str());
            let mid = match mid {
                Some(id) if !id.trim().is_empty() => id.trim().to_string(),
                _ => continue,
            };

            let tokens = if m_val["tokens"].is_object() {
                &m_val["tokens"]
            } else if m_val["usage"].is_object() {
                &m_val["usage"]
            } else {
                partial_reasons.push(format!("Legacy message {mid} without recorded tokens"));
                continue;
            };

            let input_tokens = tokens["input"]
                .as_u64()
                .or_else(|| tokens["inputTokens"].as_u64())
                .unwrap_or(0);
            let output_tokens = tokens["output"]
                .as_u64()
                .or_else(|| tokens["outputTokens"].as_u64())
                .unwrap_or(0)
                .saturating_add(tokens["reasoning"].as_u64().unwrap_or(0));
            let cache_read = tokens["cache"]["read"]
                .as_u64()
                .or_else(|| tokens["cacheRead"].as_u64())
                .unwrap_or(0);
            let cache_write = tokens["cache"]["write"]
                .as_u64()
                .or_else(|| tokens["cacheWrite"].as_u64())
                .unwrap_or(0);

            let raw_cost = tokens["cost"]
                .as_f64()
                .or_else(|| m_val["cost"].as_f64())
                .or_else(|| tokens["costUsd"].as_f64());
            let cost_usd = raw_cost.filter(|c| c.is_finite() && *c >= 0.0);

            if !seen_message_ids.insert(mid.clone()) {
                continue;
            }

            let is_copy = m_val["isCopy"] == true || m_val["is_copy"] == true;

            let model = m_val["modelID"]
                .as_str()
                .or_else(|| m_val["model"].as_str())
                .unwrap_or("Unknown")
                .to_string();

            let provider = m_val["providerID"]
                .as_str()
                .unwrap_or("opencode")
                .to_string();

            let ts = readers::at(&m_val["timeCreated"])
                .max(readers::at(&m_val["time"]))
                .max(readers::at(&m_val["timestamp"]));
            let ts_opt = if ts > 0 { Some(ts) } else { None };

            let receipt_id = format!("opencode:{session_id}:{mid}");

            let receipt = UsageReceipt {
                kiro_credits: None,
                other_tokens: 0,
                id: receipt_id.clone(),
                session_id: Some(session_id.clone()),
                project: project.clone(),
                provider,
                account_id: if source.account.is_empty() {
                    Some("Unknown".into())
                } else {
                    Some(source.account.clone())
                },
                model,
                model_id: None,
                started_at: ts_opt,
                completed_at: ts_opt,
                duration_ms: m_val["duration_ms"].as_u64().unwrap_or(0),
                input_tokens,
                output_tokens,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                cost_usd,
            };

            let provenance = ReceiptProvenance {
                receipt_id,
                source_session_id: Some(session_id.clone()),
                source_turn_id: Some(mid.clone()),
                provider_turn_id: Some(mid),
                client_request_id: None,
                is_copy,
                cost_kind: cost_usd.map(|_| CostKind::Recorded),
            };

            items.push(ImportItem {
                receipt,
                provenance,
                identity_timestamp: None,
                identity_alias: None,
            });
        }
    }

    Ok(ParseOutcome {
        items,
        partial_reasons,
    })
}
