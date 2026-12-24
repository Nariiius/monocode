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

const INPUT_KEYS: &[&str] = &["input_tokens", "inputTokens", "input"];
const OUTPUT_KEYS: &[&str] = &["output_tokens", "outputTokens", "output"];
const CACHE_READ_KEYS: &[&str] = &[
    "cached_input_tokens",
    "cachedInputTokens",
    "cache_read_input_tokens",
    "cacheRead",
];
const CACHE_WRITE_KEYS: &[&str] = &[
    "cache_creation_input_tokens",
    "cacheWriteInputTokens",
    "cache_write_input_tokens",
    "cacheWrite",
];

fn get_token_field(v: &Value, keys: &[&str]) -> u64 {
    for k in keys {
        if let Some(n) = v[*k].as_u64() {
            return n;
        }
    }
    0
}

pub(crate) fn parse_codex_file(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    let reader = readers::open_reader(path)?;
    let mut items = Vec::new();
    let mut seen_turn_ids = HashSet::new();
    let mut partial_reasons = Vec::new();

    let mut session_id = String::new();
    let mut project = None;
    let mut current_model = None;

    // Running cumulative baselines for computing nonnegative deltas
    let mut prev_cum_input = 0u64;
    let mut prev_cum_output = 0u64;
    let mut prev_cum_cache_read = 0u64;
    let mut prev_cum_cache_write = 0u64;
    let mut prev_cum_total = 0u64;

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
        let payload = if v["payload"].is_object() {
            &v["payload"]
        } else if v["params"].is_object() {
            &v["params"]
        } else {
            &v
        };

        if ty == "session_meta" {
            if let Some(s) = payload["id"].as_str().filter(|s| !s.is_empty()) {
                session_id = s.to_string();
            }
            if let Some(c) = payload["cwd"].as_str().filter(|c| !c.is_empty()) {
                project = Some(c.to_string());
            }
        }
        if let Some(s) = v["sessionId"].as_str().filter(|s| !s.is_empty()) {
            session_id = s.to_string();
        }
        if let Some(c) = v["cwd"].as_str().filter(|c| !c.is_empty()) {
            project = Some(c.to_string());
        }

        if ty == "turn_context" {
            if let Some(m) = payload["model"].as_str() {
                current_model = Some(m.to_string());
            }
        }

        // Ignore token_count with null info (limits-only)
        let is_token_count = ty == "token_count" || payload["type"] == "token_count";
        if is_token_count && !payload["info"].is_object() && !v["info"].is_object() {
            continue;
        }

        // Look for recorded token usage:
        // 1) rollout info: payload.info / v.info { total_token_usage, last_token_usage }
        // 2) thread/tokenUsage/updated structure: tokenUsage { last, total }
        // 3) response_item with payload.usage or payload.tokenUsage / token_usage
        let usage_obj = if payload["info"].is_object() {
            &payload["info"]
        } else if v["info"].is_object() {
            &v["info"]
        } else if payload["tokenUsage"].is_object() {
            &payload["tokenUsage"]
        } else if v["tokenUsage"].is_object() {
            &v["tokenUsage"]
        } else if payload["token_usage"].is_object() {
            &payload["token_usage"]
        } else if v["token_usage"].is_object() {
            &v["token_usage"]
        } else if payload["usage"].is_object() {
            &payload["usage"]
        } else if v["usage"].is_object() {
            &v["usage"]
        } else {
            continue;
        };
        let usage_obj = if usage_obj["info"].is_object() {
            &usage_obj["info"]
        } else {
            usage_obj
        };

        let total_obj = if usage_obj["total_token_usage"].is_object() {
            Some(&usage_obj["total_token_usage"])
        } else if usage_obj["total"].is_object() {
            Some(&usage_obj["total"])
        } else {
            None
        };

        let last_obj = if usage_obj["last_token_usage"].is_object() {
            Some(&usage_obj["last_token_usage"])
        } else if usage_obj["last"].is_object() {
            Some(&usage_obj["last"])
        } else {
            None
        };

        use sha2::{Digest, Sha256};
        let event_id = format!(
            "event:{:x}",
            Sha256::digest(serde_json::to_vec(&v).unwrap_or_default())
        );
        if seen_turn_ids.contains(&event_id) {
            continue;
        }
        let mut turn_input = 0u64;
        let mut turn_output = 0u64;
        let mut turn_cache_read = 0u64;
        let mut turn_cache_write = 0u64;
        let mut got_usage = false;

        if let Some(tot) = total_obj {
            // Cumulative totals: prefer cumulative deltas if both last and total exist
            let cum_in = get_token_field(tot, INPUT_KEYS);
            let cum_out = get_token_field(tot, OUTPUT_KEYS);
            let cum_read = get_token_field(tot, CACHE_READ_KEYS);
            let cum_write = get_token_field(tot, CACHE_WRITE_KEYS);
            let cum_tot = tot["total_tokens"]
                .as_u64()
                .or_else(|| tot["totalTokens"].as_u64())
                .unwrap_or_else(|| cum_in.saturating_add(cum_out));

            if cum_tot < prev_cum_total {
                prev_cum_input = 0;
                prev_cum_output = 0;
                prev_cum_cache_read = 0;
                prev_cum_cache_write = 0;
                prev_cum_total = 0;
                partial_reasons
                    .push("Native cumulative counters reset; counted the new counter epoch".into());
            }
            let delta_in = cum_in.saturating_sub(prev_cum_input);
            let delta_out = cum_out.saturating_sub(prev_cum_output);
            let delta_read = cum_read.saturating_sub(prev_cum_cache_read);
            let delta_write = cum_write.saturating_sub(prev_cum_cache_write);
            let delta_tot = cum_tot.saturating_sub(prev_cum_total);

            prev_cum_input = cum_in;
            prev_cum_output = cum_out;
            prev_cum_cache_read = cum_read;
            prev_cum_cache_write = cum_write;
            prev_cum_total = cum_tot;

            let uncached_in = delta_in.saturating_sub(delta_read);
            if delta_tot > 0
                || uncached_in > 0
                || delta_out > 0
                || delta_read > 0
                || delta_write > 0
            {
                turn_input = uncached_in;
                turn_output = delta_out;
                turn_cache_read = delta_read;
                turn_cache_write = delta_write;
                if turn_input > 0 || turn_output > 0 || turn_cache_read > 0 || turn_cache_write > 0
                {
                    got_usage = true;
                }
            }
        } else if let Some(last) = last_obj {
            // Turn-specific metrics
            let raw_in = get_token_field(last, INPUT_KEYS);
            let raw_out = get_token_field(last, OUTPUT_KEYS);
            let read = get_token_field(last, CACHE_READ_KEYS);
            let write = get_token_field(last, CACHE_WRITE_KEYS);

            // Normalize Codex inclusive input by subtracting cache reads
            let uncached_in = raw_in.saturating_sub(read);
            if uncached_in > 0 || raw_out > 0 || read > 0 || write > 0 {
                turn_input = uncached_in;
                turn_output = raw_out;
                turn_cache_read = read;
                turn_cache_write = write;
                got_usage = true;

                prev_cum_input = prev_cum_input.saturating_add(raw_in);
                prev_cum_output = prev_cum_output.saturating_add(raw_out);
                prev_cum_cache_read = prev_cum_cache_read.saturating_add(read);
                prev_cum_cache_write = prev_cum_cache_write.saturating_add(write);
                prev_cum_total = prev_cum_input.saturating_add(prev_cum_output);
            }
        } else {
            // Direct flat usage object
            let raw_in = get_token_field(usage_obj, INPUT_KEYS);
            let raw_out = get_token_field(usage_obj, OUTPUT_KEYS);
            let read = get_token_field(usage_obj, CACHE_READ_KEYS);
            let write = get_token_field(usage_obj, CACHE_WRITE_KEYS);

            let uncached_in = raw_in.saturating_sub(read);
            if uncached_in > 0 || raw_out > 0 || read > 0 || write > 0 {
                turn_input = uncached_in;
                turn_output = raw_out;
                turn_cache_read = read;
                turn_cache_write = write;
                got_usage = true;

                prev_cum_input = prev_cum_input.saturating_add(raw_in);
                prev_cum_output = prev_cum_output.saturating_add(raw_out);
                prev_cum_cache_read = prev_cum_cache_read.saturating_add(read);
                prev_cum_cache_write = prev_cum_cache_write.saturating_add(write);
                prev_cum_total = prev_cum_input.saturating_add(prev_cum_output);
            }
        }
        if !got_usage {
            continue;
        }

        // Native turn ID (never conflate request IDs or event IDs with turn IDs)
        let native_turn_id = payload["turn_id"]
            .as_str()
            .or_else(|| payload["turnId"].as_str())
            .or_else(|| v["turn_id"].as_str())
            .or_else(|| payload["itemId"].as_str());

        // A token counter can emit multiple deltas within a single turn.
        // Preserve each immutable source event, not a fabricated native turn ID.
        let turn_id = event_id;
        if !seen_turn_ids.insert(turn_id.clone()) {
            continue;
        }
        if native_turn_id.is_none()
            && !partial_reasons.iter().any(|r| {
                r == "Legacy Codex records use immutable event fingerprints, not native request IDs"
            })
        {
            partial_reasons.push(
                "Legacy Codex records use immutable event fingerprints, not native request IDs"
                    .into(),
            );
        }

        let is_copy = v["isCopy"] == true
            || v["is_copy"] == true
            || payload["isCopy"] == true
            || payload["is_copy"] == true;

        let effective_session = if !session_id.is_empty() {
            session_id.clone()
        } else {
            file_stem.clone()
        };

        let model = payload["model"]
            .as_str()
            .or_else(|| v["model"].as_str())
            .map(String::from)
            .or_else(|| current_model.clone())
            .unwrap_or_else(|| "Unknown".into());

        let raw_cost = usage_obj["cost"]
            .as_f64()
            .or_else(|| usage_obj["costUsd"].as_f64())
            .or_else(|| payload["costUsd"].as_f64());
        let cost_usd = raw_cost.filter(|c| c.is_finite() && *c >= 0.0);

        let ts = readers::at(&v["timestamp"]);
        let ts = if ts > 0 {
            ts
        } else {
            let p_ts = readers::at(&payload["timestamp"]);
            if p_ts > 0 {
                p_ts
            } else {
                readers::at(&v["time"])
            }
        };
        let timestamp_opt = if ts > 0 { Some(ts) } else { None };

        let receipt_id = format!("codex:{effective_session}:{turn_id}");

        let receipt = UsageReceipt {
            kiro_credits: None,
            other_tokens: 0,
            id: receipt_id.clone(),
            session_id: Some(effective_session.clone()),
            project: project.clone(),
            provider: "codex".into(),
            account_id: if source.account.is_empty() {
                Some("Unknown".into())
            } else {
                Some(source.account.clone())
            },
            model,
            model_id: None,
            started_at: timestamp_opt,
            completed_at: timestamp_opt,
            duration_ms: v["duration_ms"]
                .as_u64()
                .or_else(|| payload["duration_ms"].as_u64())
                .unwrap_or(0),
            input_tokens: turn_input,
            output_tokens: turn_output,
            cache_read_tokens: turn_cache_read,
            cache_write_tokens: turn_cache_write,
            cost_usd,
        };

        let provenance = ReceiptProvenance {
            receipt_id,
            source_session_id: Some(effective_session),
            source_turn_id: Some(turn_id.clone()),
            provider_turn_id: native_turn_id.map(str::to_owned),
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

#[cfg(test)]
#[path = "codex_tests.rs"]
mod tests;
