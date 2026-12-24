use super::{ImportItem, ParseOutcome};
use crate::{
    session_discovery::{Source, readers},
    usage_history::{ReceiptProvenance, UsageReceipt},
};
use serde_json::Value;
use std::{
    fs,
    io::BufRead,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

fn tokens(value: &Value) -> u64 {
    if value.is_null() {
        return 0;
    }
    let count = match value.as_str() {
        Some(text) => text.chars().count(),
        None => value.to_string().chars().count(),
    };
    (count as u64).div_ceil(4)
}

#[derive(Default)]
struct Turn {
    id: String,
    started_at: Option<u64>,
    input: u64,
    output: u64,
    reasoning: u64,
    cache: u64,
}

pub(super) fn parse(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ParseOutcome, String> {
    let meta = path.with_file_name("session.json");
    let metadata: Value = fs::symlink_metadata(&meta)
        .ok()
        .filter(|m| m.is_file() && m.len() <= 1024 * 1024)
        .and_then(|_| fs::read(&meta).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let session = metadata["id"]
        .as_str()
        .or_else(|| path.parent()?.file_name()?.to_str())
        .filter(|id| !id.is_empty())
        .ok_or("Kiro session has no identifier")?;
    let project = metadata["workspacePaths"]
        .get(0)
        .or_else(|| metadata["rootPaths"].get(0))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let model = metadata["modelId"].as_str().unwrap_or("Unknown");
    let mut items = Vec::new();
    let mut malformed = false;
    let mut turn = Turn::default();
    let mut prior = 0;
    let mut pending_input = 0;
    for line in readers::open_reader(path)?.lines() {
        if cancel.load(Ordering::Acquire) {
            return Err("Scan cancelled".into());
        }
        let line = line.map_err(|error| error.to_string())?;
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            malformed |= !line.trim().is_empty();
            continue;
        };
        let payload = &event["payload"];
        let event_turn = payload["turnId"].as_str().unwrap_or_default();
        let timestamp = readers::at(&event["timestamp"]);
        match payload["type"].as_str() {
            Some("user") => pending_input += tokens(&payload["content"]),
            Some("turn_start") if !event_turn.is_empty() => {
                turn = Turn {
                    id: event_turn.into(),
                    started_at: (timestamp != 0).then_some(timestamp),
                    input: std::mem::take(&mut pending_input),
                    cache: prior,
                    ..Default::default()
                };
            }
            Some("steering_inclusion") if !turn.id.is_empty() => {
                turn.input += std::mem::take(&mut pending_input);
            }
            Some("assistant") if !turn.id.is_empty() && event_turn == turn.id => {
                if payload["operationType"] == "Reasoning" {
                    turn.reasoning += tokens(&payload["content"]);
                } else {
                    turn.output += tokens(&payload["content"]);
                }
            }
            Some("tool_call") if !turn.id.is_empty() && event_turn == turn.id => {
                turn.output += tokens(&payload["toolName"]) + tokens(&payload["args"]);
            }
            Some("tool_result") if !turn.id.is_empty() && event_turn == turn.id => {
                turn.input += tokens(&payload["content"])
            }
            Some("usage_summary") if !event_turn.is_empty() && event_turn == turn.id => {
                let credits = crate::usage::kiro_credit_total(&payload["promptTurnSummaries"]);
                let duration = payload["elapsedTime"].as_u64().unwrap_or(0);
                let turn = std::mem::take(&mut turn);
                prior += turn.input + turn.output;
                if credits.is_none() && turn.output == 0 && turn.reasoning == 0 {
                    continue;
                }
                let id = format!("kiro:{}", turn.id);
                let receipt = UsageReceipt {
                    id: id.clone(),
                    session_id: Some(session.into()),
                    project: project.clone(),
                    provider: "kiro".into(),
                    account_id: Some(source.account.clone()),
                    model: model.into(),
                    model_id: metadata["modelId"].as_str().map(str::to_owned),
                    started_at: turn.started_at,
                    completed_at: (timestamp != 0).then_some(timestamp),
                    duration_ms: duration,
                    input_tokens: turn.input,
                    output_tokens: turn.output,
                    cache_read_tokens: turn.cache,
                    cache_write_tokens: 0,
                    other_tokens: turn.reasoning,
                    cost_usd: None,
                    kiro_credits: credits,
                };
                let provenance = ReceiptProvenance {
                    receipt_id: id,
                    source_turn_id: Some(turn.id.clone()),
                    provider_turn_id: Some(turn.id),
                    ..Default::default()
                };
                items.push(ImportItem {
                    receipt,
                    provenance,
                    identity_timestamp: None,
                    identity_alias: None,
                });
            }
            _ => {}
        }
    }
    Ok(ParseOutcome {
        items,
        partial_reasons: if malformed {
            vec!["Some saved Kiro events could not be read".into()]
        } else {
            Vec::new()
        },
    })
}
