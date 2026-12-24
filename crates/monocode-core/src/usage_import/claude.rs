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

pub(crate) fn parse_claude_file(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    let reader = readers::open_reader(path)?;
    let mut items = Vec::new();
    let mut seen_identities = HashSet::new();
    let mut partial_reasons = Vec::new();

    let mut session_id = String::new();
    let mut project = None;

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

        if let Some(s) = v["sessionId"].as_str().filter(|s| !s.is_empty()) {
            session_id = s.to_string();
        }
        if let Some(c) = v["cwd"].as_str().filter(|c| !c.is_empty()) {
            project = Some(c.to_string());
        }

        let ty = v["type"].as_str().unwrap_or("");
        let msg = if v["message"].is_object() {
            &v["message"]
        } else {
            &v
        };

        let role = msg["role"].as_str().unwrap_or("");
        let is_assistant = ty == "assistant" || role == "assistant";

        if !is_assistant {
            continue;
        }

        let usage = if msg["usage"].is_object() {
            &msg["usage"]
        } else if v["usage"].is_object() {
            &v["usage"]
        } else {
            partial_reasons.push(format!(
                "Claude assistant message without recorded usage at line {}",
                line_idx + 1
            ));
            continue;
        };

        let input_tokens = usage["input_tokens"]
            .as_u64()
            .or_else(|| usage["input"].as_u64())
            .unwrap_or(0);
        let output_tokens = usage["output_tokens"]
            .as_u64()
            .or_else(|| usage["output"].as_u64())
            .unwrap_or(0);
        let cache_read = usage["cache_read_input_tokens"]
            .as_u64()
            .or_else(|| usage["cacheRead"].as_u64())
            .unwrap_or(0);
        let cache_write = usage["cache_creation_input_tokens"]
            .as_u64()
            .or_else(|| usage["cacheWrite"].as_u64())
            .unwrap_or(0);

        let raw_cost = v["costUSD"]
            .as_f64()
            .or_else(|| usage["costUSD"].as_f64())
            .or_else(|| v["cost"].as_f64())
            .or_else(|| usage["cost"].as_f64());
        let cost_usd = raw_cost.filter(|c| c.is_finite() && *c >= 0.0);

        // Native assistant message ID or native request ID
        let msg_id = msg["id"]
            .as_str()
            .or_else(|| v["messageId"].as_str())
            .filter(|s| !s.trim().is_empty());
        let uuid = v["uuid"].as_str().filter(|s| !s.trim().is_empty());
        let request_id = v["requestId"]
            .as_str()
            .or_else(|| msg["requestId"].as_str())
            .filter(|s| !s.trim().is_empty());

        let primary_id = msg_id.or(uuid).or(request_id);
        let primary_id = match primary_id {
            Some(id) => id.trim().to_string(),
            None => {
                partial_reasons.push(format!(
                    "Missing native assistant message/request ID at line {}",
                    line_idx + 1
                ));
                continue;
            }
        };

        if !seen_identities.insert(primary_id.clone()) {
            continue;
        }

        let is_copy = v["isCopy"] == true
            || v["is_copy"] == true
            || msg["isCopy"] == true
            || msg["is_copy"] == true;

        let is_aggregate = v["isAggregate"] == true || msg["isAggregate"] == true;
        if is_aggregate {
            continue;
        }

        let effective_session = if !session_id.is_empty() {
            session_id.clone()
        } else {
            file_stem.clone()
        };

        let model = msg["model"]
            .as_str()
            .or_else(|| v["model"].as_str())
            .unwrap_or("Unknown")
            .to_string();

        let ts = readers::at(&v["timestamp"]);
        let ts = if ts > 0 {
            ts
        } else {
            let msg_ts = readers::at(&msg["timestamp"]);
            if msg_ts > 0 {
                msg_ts
            } else {
                readers::at(&v["created_at"])
            }
        };
        let timestamp_opt = if ts > 0 { Some(ts) } else { None };

        let receipt_id = format!("claude:{effective_session}:{primary_id}");

        let receipt = UsageReceipt {
            kiro_credits: None,
            other_tokens: 0,
            id: receipt_id.clone(),
            session_id: Some(effective_session.clone()),
            project: project.clone(),
            provider: "claude".into(),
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
            source_turn_id: Some(primary_id.clone()),
            provider_turn_id: msg_id.map(String::from),
            client_request_id: request_id.map(String::from),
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
