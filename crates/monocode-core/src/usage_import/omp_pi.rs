use super::{ImportItem, ParseOutcome};
use crate::{
    session_discovery::{readers, Source},
    usage_history::{CostKind, ReceiptProvenance, UsageReceipt},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

fn prefix(path: &Path, length: u64) -> Result<String, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(length)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
fn inode(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).map(|m| m.ino()).unwrap_or(0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0
    }
}

/// OMP/Pi logs are append-only. Retain a complete-line cursor and native
/// header/model state; verify file identity before reading only the new tail.
pub(crate) fn parse_omp_pi_incremental(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
    previous: Option<&Value>,
) -> Result<(ParseOutcome, Option<Value>), String> {
    let plain = path.extension().is_some_and(|ext| ext == "jsonl");
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let previous = previous.filter(|state| {
        plain
            && state["version"] == 1
            && state["inode"].as_u64() == Some(inode(path))
            && state["offset"]
                .as_u64()
                .is_some_and(|offset| offset <= size)
            && state["prefix_len"]
                .as_u64()
                .zip(state["prefix_hash"].as_str())
                .is_some_and(|(length, hash)| prefix(path, length).ok().as_deref() == Some(hash))
    });
    let start = previous
        .and_then(|state| state["offset"].as_u64())
        .unwrap_or(0);
    let mut reader: Box<dyn BufRead> = if plain {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        Box::new(BufReader::new(file))
    } else {
        readers::open_reader(path)?
    };
    let mut items = Vec::new();
    let mut seen_entry_ids = HashSet::new();
    let mut partial_reasons = Vec::new();
    let mut session_id = previous
        .and_then(|state| state["session_id"].as_str())
        .unwrap_or("")
        .to_owned();
    let mut project = previous
        .and_then(|state| state["project"].as_str())
        .map(str::to_owned);
    let mut current_model = previous
        .and_then(|state| state["model"].as_str())
        .map(str::to_owned);
    let mut origin = previous
        .map(|state| state["origin"].clone())
        .unwrap_or(Value::Null);
    let mut committed = start;
    let mut line_idx = previous
        .and_then(|state| state["line"].as_u64())
        .unwrap_or(0);
    let mut committed_line = line_idx;

    let file_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_stem = file_stem
        .strip_suffix(".jsonl")
        .unwrap_or(&file_stem)
        .to_string();

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Scan cancelled".into());
        }
        let mut raw = Vec::new();
        let read = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        line_idx += 1;
        let terminated = raw.last() == Some(&b'\n');
        let line = match std::str::from_utf8(&raw) {
            Ok(line) => line,
            Err(_) => {
                if !terminated {
                    partial_reasons
                        .push("Incomplete trailing UTF-8 record; waiting for append".into());
                    break;
                }
                committed += read as u64;
                committed_line = line_idx;
                partial_reasons.push(format!("Invalid UTF-8 at line {line_idx}"));
                continue;
            }
        };
        let trimmed = line.trim();
        let v: Value = if trimmed.is_empty() {
            Value::Null
        } else {
            match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(_) => {
                    if !terminated {
                        partial_reasons
                            .push("Incomplete trailing JSON record; waiting for append".into());
                        break;
                    }
                    committed += read as u64;
                    committed_line = line_idx;
                    partial_reasons.push(format!("Malformed JSON at line {line_idx}"));
                    continue;
                }
            }
        };
        committed += read as u64;
        committed_line = line_idx;
        if v.is_null() {
            continue;
        }
        let ty = v["type"].as_str().unwrap_or("");
        if ty == "session" || ty == "session_meta" {
            let p = if ty == "session_meta" {
                &v["payload"]
            } else {
                &v
            };
            origin = json!({"id":p["id"],"parent":p["parentSession"],"created":readers::at(&p["timestamp"]),"project":p["cwd"]});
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

        if source.harness == "omp" && ty != "message" {
            continue;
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

        let reasoning = usage["reasoningTokens"].as_u64().unwrap_or(0);
        let classified = input_tokens
            .saturating_add(output_tokens)
            .saturating_add(cache_read)
            .saturating_add(cache_write);
        let other_tokens = if let Some(total) =
            usage["totalTokens"].as_u64().filter(|total| *total > 0)
        {
            if total < classified {
                partial_reasons.push("Reported token total is smaller than its categories".into());
            }
            total.saturating_sub(classified)
        } else {
            reasoning
        };
        if input_tokens == 0
            && output_tokens == 0
            && cache_read == 0
            && cache_write == 0
            && other_tokens == 0
        {
            continue;
        }
        let raw_cost = usage["cost"]
            .as_f64()
            .or_else(|| usage["cost"]["total"].as_f64())
            .or_else(|| usage["costUsd"].as_f64())
            .or_else(|| v["costUsd"].as_f64())
            .or_else(|| v["cost"].as_f64());
        let cost_usd = raw_cost.filter(|c| c.is_finite() && *c >= 0.0);

        let entry_id = v["id"]
            .as_str()
            .or_else(|| msg["id"].as_str())
            .or_else(|| v["uuid"].as_str())
            .or_else(|| v["assistantMessageID"].as_str());

        let entry_id = match entry_id {
            Some(id) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                partial_reasons.push(format!(
                    "Missing native assistant entry ID at line {}",
                    line_idx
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
        let entry_time = readers::at(&v["timestamp"]);
        let message_time = readers::at(&msg["timestamp"]);
        let ts = if message_time >= 1_577_836_800_000 {
            message_time
        } else if entry_time >= 1_577_836_800_000 {
            entry_time
        } else {
            0
        };
        let identity_timestamp = (entry_time > 0)
            .then_some(entry_time)
            .or_else(|| (message_time > 0).then_some(message_time));
        let timestamp_opt = if ts > 0 { Some(ts) } else { None };

        let receipt_id = format!("{}:{}:{}", source.harness, effective_session, entry_id);

        let receipt = UsageReceipt {
            kiro_credits: None,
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
            other_tokens,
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
            identity_timestamp,
            identity_alias: msg["id"]
                .as_str()
                .filter(|old| !old.trim().is_empty() && *old != v["id"].as_str().unwrap_or(old))
                .map(|old| old.trim().to_owned()),
        });
    }

    let cursor = if plain {
        let length = committed.min(4096);
        Some(
            json!({"version":1,"offset":committed,"line":committed_line,"inode":inode(path),
            "prefix_len":length,"prefix_hash":prefix(path,length)?,"session_id":session_id,
            "project":project,"model":current_model,"origin":origin,"bytes_read":committed-start}),
        )
    } else {
        None
    };
    Ok((
        ParseOutcome {
            items,
            partial_reasons,
        },
        cursor,
    ))
}
