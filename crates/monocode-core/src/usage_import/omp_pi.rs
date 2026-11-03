use super::{ImportItem, ParseOutcome};
use crate::{
    session_discovery::{readers, Source},
    usage_history::{CostKind, ReceiptProvenance, UsageReceipt},
};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::BufRead,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) fn parse_omp_pi_file(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    let reader = readers::open_reader(path)?;
    let mut items = Vec::new();
    let mut seen_entry_ids = HashSet::new();
    let mut partial_reasons = Vec::new();

    let mut session_id = String::new();
    let mut project = None;
    let mut current_model = None;

    let file_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_stem = file_stem
        .strip_suffix(".jsonl")
        .unwrap_or(&file_stem)
        .to_string();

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
        let v: Value = match serde_json::from_str(trimmed) {
            Ok(val) => val,
            Err(_) => {
                partial_reasons.push(format!("Partial/malformed JSON at line {}", line_idx + 1));
                continue;
            }
        };

        let ty = v["type"].as_str().unwrap_or("");
        if ty == "session" || ty == "session_meta" {
            let p = if ty == "session_meta" {
                &v["payload"]
            } else {
                &v
            };
            if let Some(s) = p["id"].as_str().filter(|s| !s.is_empty()) {
                session_id = s.to_string();
            }
            if let Some(c) = p["cwd"].as_str().filter(|c| !c.is_empty()) {
                project = Some(c.to_string());
            }
        }
        if let Some(s) = v["sessionId"].as_str().filter(|s| !s.is_empty()) {
            session_id = s.to_string();
        }
        if let Some(c) = v["cwd"].as_str().filter(|c| !c.is_empty()) {
            project = Some(c.to_string());
        }

        if ty == "model_change" {
            let m = v["modelId"].as_str().or_else(|| v["model"].as_str());
            if let Some(model_name) = m {
                let m_str = if let Some(p) = v["provider"].as_str() {
                    format!("{p}/{model_name}")
                } else {
                    model_name.to_string()
                };
                current_model = Some(m_str);
            }
        } else if ty == "turn_context" {
            if let Some(m) = v["payload"]["model"].as_str() {
                current_model = Some(m.to_string());
            }
        }

        let msg = if v["message"].is_object() {
            &v["message"]
        } else if ty == "response_item" && v["payload"].is_object() {
            &v["payload"]
        } else {
            &v
        };

        let role = msg["role"].as_str().unwrap_or("");
        let is_assistant = role == "assistant"
            || ty == "turn_end"
            || ty == "message_end"
            || v["assistantMessageID"].is_string();

        if !is_assistant {
            continue;
        }

        let usage = if msg["usage"].is_object() {
            &msg["usage"]
        } else if v["usage"].is_object() {
            &v["usage"]
        } else {
            // Recorded usage only, never estimate from text.
            partial_reasons.push(format!(
                "Assistant message without recorded usage metrics at line {}",
                line_idx + 1
            ));
            continue;
        };

        let input_tokens = usage["input"]
            .as_u64()
            .or_else(|| usage["inputTokens"].as_u64())
            .or_else(|| usage["input_tokens"].as_u64())
            .unwrap_or(0);
        let output_tokens = usage["output"]
            .as_u64()
            .or_else(|| usage["outputTokens"].as_u64())
            .or_else(|| usage["output_tokens"].as_u64())
            .unwrap_or(0);
        let cache_read = usage["cacheRead"]
            .as_u64()
            .or_else(|| usage["cachedInputTokens"].as_u64())
            .or_else(|| usage["cache_read_input_tokens"].as_u64())
            .unwrap_or(0);
        let cache_write = usage["cacheWrite"]
            .as_u64()
            .or_else(|| usage["cacheWriteInputTokens"].as_u64())
            .or_else(|| usage["cache_creation_input_tokens"].as_u64())
            .unwrap_or(0);

        let raw_cost = usage["cost"]
            .as_f64()
            .or_else(|| usage["costUsd"].as_f64())
            .or_else(|| v["costUsd"].as_f64())
            .or_else(|| v["cost"].as_f64());
        let cost_usd = raw_cost.filter(|c| c.is_finite() && *c >= 0.0);

        let entry_id = msg["id"]
            .as_str()
            .or_else(|| v["id"].as_str())
            .or_else(|| v["uuid"].as_str())
            .or_else(|| v["assistantMessageID"].as_str());

        let entry_id = match entry_id {
            Some(id) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                partial_reasons.push(format!(
                    "Missing native assistant entry ID at line {}",
                    line_idx + 1
                ));
                continue;
            }
        };

        if !seen_entry_ids.insert(entry_id.clone()) {
            // Duplicate entry ID inside the same file (e.g. repeated turn record)
            continue;
        }

        let is_copy = v["isCopy"] == true
            || v["is_copy"] == true
            || msg["isCopy"] == true
            || msg["is_copy"] == true;

        let is_aggregate = v["isAggregate"] == true || msg["isAggregate"] == true;
        if is_aggregate {
            // Do not count parent aggregate if child requests are parsed
            continue;
        }

        let effective_session = if !session_id.is_empty() {
            session_id.clone()
        } else {
            file_stem.clone()
        };

        let mut model = msg["model"]
            .as_str()
            .or_else(|| v["model"].as_str())
            .map(|s| s.to_string())
            .or_else(|| current_model.clone())
            .unwrap_or_else(|| "Unknown".into());

        if let Some(provider) = msg["provider"].as_str().or_else(|| v["provider"].as_str()) {
            if !model.starts_with(&format!("{provider}/")) {
                model = format!("{provider}/{model}");
            }
        } else if let Some(current) = &current_model {
            if current.split_once('/').is_some_and(|(_, id)| id == model) {
                model = current.clone();
            }
        }
        let ts = readers::at(&v["timestamp"]);
        let ts = if ts > 0 {
            ts
        } else {
            let msg_ts = readers::at(&msg["timestamp"]);
            if msg_ts > 0 {
                msg_ts
            } else {
                readers::at(&v["time"])
            }
        };
        let timestamp_opt = if ts > 0 { Some(ts) } else { None };

        let receipt_id = format!("{}:{}:{}", source.harness, effective_session, entry_id);

        let receipt = UsageReceipt {
            id: receipt_id.clone(),
            session_id: Some(effective_session.clone()),
            project: project.clone(),
            provider: source.harness.clone(),
            account_id: if source.account.is_empty() {
                Some("Unknown".into())
            } else {
                Some(source.account.clone())
            },
            model,
            model_id: None,
            started_at: timestamp_opt,
            completed_at: timestamp_opt,
            duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
            input_tokens,
            output_tokens,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cost_usd,
        };

        let provenance = ReceiptProvenance {
            receipt_id,
            source_session_id: Some(effective_session),
            source_turn_id: Some(entry_id.clone()),
            provider_turn_id: Some(entry_id),
            client_request_id: None,
            is_copy,
            cost_kind: cost_usd.map(|_| CostKind::Recorded),
        };

        items.push(ImportItem {
            receipt,
            provenance,
        });
    }

    Ok(ParseOutcome {
        items,
        partial_reasons,
    })
}
