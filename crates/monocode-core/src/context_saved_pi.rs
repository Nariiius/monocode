//! Recover the last reported Pi/OMP context without starting a provider process.
use crate::{agent::Settings, provider::Kind};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

pub(super) fn restore(kind: Kind, provider_id: &str, settings: &Settings) -> Option<super::Usage> {
    if !kind.is_pi() {
        return None;
    }
    let binding = settings.external_session.as_ref();
    let id = binding.map_or(provider_id, |b| b.session_id.as_str());
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    // A named account must never fall back to the global provider directory.
    let scoped_root = if let Some(binding) = binding {
        Some(binding.source.root.clone())
    } else if settings.account.id != crate::accounts::DEFAULT {
        Some(settings.account.directory(kind).ok()??)
    } else {
        None
    };
    let root = scoped_root
        .or_else(|| {
            settings
                .environment
                .get("PI_CODING_AGENT_DIR")
                .map(PathBuf::from)
        })
        .or_else(|| std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from))
        .or_else(|| {
            crate::accounts::home().map(|h| {
                h.join(if kind == Kind::Omp {
                    ".omp/agent"
                } else {
                    ".pi/agent"
                })
            })
        })?;
    let sessions = root.join("sessions");
    let mut budget = 20_000;
    for project in std::fs::read_dir(&sessions).ok()?.take(2048).flatten() {
        if !project.file_type().ok()?.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(project.path()).ok()?.flatten() {
            if budget == 0 {
                return None;
            }
            budget -= 1;
            let name = file.file_name();
            if !name.to_string_lossy().ends_with(&format!("_{id}.jsonl"))
                || !file.file_type().ok()?.is_file()
            {
                continue;
            }
            let rows = parse(&file.path(), id)?;
            let window = rows["contextWindow"]
                .as_u64()
                .filter(|v| *v > 0)
                .or_else(|| {
                    let provider = rows["provider"].as_str()?;
                    let model = rows["model"].as_str()?;
                    let key = format!("{provider}/{model}");
                    crate::catalog::cached_models_for(kind, &settings.account)?
                        .into_iter()
                        .find(|m| {
                            m.id == key || m.id == model || m.alias_target.as_deref() == Some(model)
                        })?
                        .metadata?
                        .limits?
                        .context
                });
            return Some(super::Usage {
                estimated: false,
                used: rows["tokens"].as_u64()?,
                window,
            });
        }
    }
    None
}

fn parse(path: &Path, expected: &str) -> Option<Value> {
    let bytes = crate::documents::read(path).ok()?;
    let mut records: HashMap<String, Value> = HashMap::new();
    let mut leaf = None;
    let mut matched = false;
    for raw in bytes.split(|b| *b == b'\n') {
        let Ok(value) = serde_json::from_slice::<Value>(raw) else {
            continue;
        };
        if value["type"] == "session" {
            matched = value["id"] == expected;
            continue;
        }
        if let Some(id) = value["id"].as_str().map(str::to_owned) {
            leaf = Some(id.clone());
            records.insert(id, value);
        }
    }
    if !matched {
        return None;
    }
    let mut seen = HashSet::new();
    while let Some(id) = leaf {
        if !seen.insert(id.clone()) {
            return None;
        }
        let row = records.get(&id)?;
        // The last reported prompt before a compaction no longer describes the
        // retained context. Wait for a post-compaction provider report instead.
        if row["type"] == "compaction" {
            return None;
        }
        let m = &row["message"];
        if row["type"] == "message"
            && m["role"] == "assistant"
            && !matches!(m["stopReason"].as_str(), Some("error" | "aborted"))
        {
            let usage = &m["usage"];
            let input = m["contextSnapshot"]["promptTokens"].as_u64().or_else(|| {
                Some(
                    usage["input"]
                        .as_u64()?
                        .saturating_add(usage["cacheRead"].as_u64().unwrap_or(0))
                        .saturating_add(usage["cacheWrite"].as_u64().unwrap_or(0)),
                )
            });
            if let Some(input) = input {
                let tokens = input
                    .saturating_sub(
                        m["contextSnapshot"]["historyRewriteTokensRemoved"]
                            .as_u64()
                            .unwrap_or(0),
                    )
                    .saturating_add(usage["output"].as_u64().unwrap_or(0));
                return Some(
                    serde_json::json!({"tokens":tokens,"provider":m["provider"],"model":m["model"],"contextWindow":m["contextSnapshot"]["contextWindow"]}),
                );
            }
        }
        leaf = row["parentId"].as_str().map(str::to_owned);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn restores_only_the_active_branch_and_discards_pre_compaction_usage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let records = [
            json!({"type":"session","id":"saved"}),
            json!({"type":"message","id":"a","parentId":null,"message":{"role":"assistant","usage":{"input":100,"cacheRead":50,"output":5},"model":"model","provider":"p"}}),
            json!({"type":"message","id":"abandoned","parentId":"a","message":{"role":"assistant","usage":{"input":900,"output":10}}}),
            json!({"type":"message","id":"new-leaf","parentId":"a","message":{"role":"user"}}),
        ];
        let text = records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, &text).unwrap();
        assert_eq!(parse(&path, "saved").unwrap()["tokens"], 155);
        assert!(parse(&path, "different").is_none());
        std::fs::write(
            &path,
            format!(
                "{text}\n{}",
                json!({"type":"compaction","id":"compact","parentId":"new-leaf"})
            ),
        )
        .unwrap();
        assert!(parse(&path, "saved").is_none());
    }
}
