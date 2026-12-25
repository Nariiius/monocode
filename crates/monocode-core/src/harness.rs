//! Harness engineering: per-harness toggles for MCP servers and skills.
//!
//! One registry (`harness.json` in the data root) records, per provider
//! kind, which MCP servers and which skills are on. Defaults are ON, so
//! an untouched registry changes nothing. Application points:
//! - **Codex**: disabled servers launch with
//!   `-c mcp_servers.<id>.enabled=false` (no config file mutation).
//! - **Claude**: disabled ids are written to `disabledMcpServers` in
//!   `~/.claude/settings.json` (merged, other keys preserved).
//! - **ACP harnesses** (Antigravity, Kiro, OpenCode, Cursor, …):
//!   connector MCP servers are added to `session/new` mcpServers and
//!   disabled ones filtered out (see `provider::acp`).
//! - **Skills**: the GPUI run loop filters the session skill catalog by
//!   the registry for the session's provider before prompt preparation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessState {
    /// harness kind id → server id → enabled
    #[serde(default)]
    pub mcp: BTreeMap<String, BTreeMap<String, bool>>,
    /// harness kind id → skill name → enabled
    #[serde(default)]
    pub skills: BTreeMap<String, BTreeMap<String, bool>>,
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join("harness.json")
}

pub fn load(root: &Path) -> HarnessState {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(root: &Path, state: &HarnessState) -> Result<(), String> {
    if let Some(parent) = state_path(root).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let path = state_path(root);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

impl HarnessState {
    pub fn mcp_enabled(&self, kind_id: &str, server: &str) -> bool {
        self.mcp
            .get(kind_id)
            .and_then(|servers| servers.get(server))
            .copied()
            .unwrap_or(true)
    }

    pub fn skill_enabled(&self, kind_id: &str, skill: &str) -> bool {
        self.skills
            .get(kind_id)
            .and_then(|skills| skills.get(skill))
            .copied()
            .unwrap_or(true)
    }

    pub fn set_mcp(&mut self, kind_id: &str, server: &str, enabled: bool) {
        self.mcp
            .entry(kind_id.to_string())
            .or_default()
            .insert(server.to_string(), enabled);
    }

    pub fn set_skill(&mut self, kind_id: &str, skill: &str, enabled: bool) {
        self.skills
            .entry(kind_id.to_string())
            .or_default()
            .insert(skill.to_string(), enabled);
    }

    /// Disabled MCP server ids for a harness (launch-time filtering).
    pub fn disabled_mcp_for(&self, kind_id: &str) -> Vec<String> {
        self.mcp
            .get(kind_id)
            .map(|servers| {
                servers
                    .iter()
                    .filter(|(_, enabled)| !**enabled)
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Skill names switched off for a harness.
    pub fn disabled_skills_for(&self, kind_id: &str) -> std::collections::HashSet<String> {
        self.skills
            .get(kind_id)
            .map(|skills| {
                skills
                    .iter()
                    .filter(|(_, enabled)| !**enabled)
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// MCP server ids declared in `~/.codex/config.toml` (`[mcp_servers.<id>]`).
pub fn codex_mcp_ids(home: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(home.join(".codex").join("config.toml")) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("[mcp_servers.") {
            if let Some(id) = rest.strip_suffix(']') {
                if !id.is_empty() && !id.contains('.') {
                    ids.push(id.to_string());
                }
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// MCP server ids in Claude's `~/.claude.json` (`mcpServers` keys).
pub fn claude_mcp_ids(home: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(home.join(".claude.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = value["mcpServers"]
        .as_object()
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default();
    ids.sort();
    ids
}

/// Write `disabledMcpServers` into `~/.claude/settings.json`, preserving
/// every other key. Empty list removes the key.
pub fn set_claude_disabled(home: &Path, disabled: &[String]) -> Result<(), String> {
    let dir = home.join(".claude");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("settings.json");
    let mut root: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !root.is_object() {
        root = serde_json::json!({});
    }
    if disabled.is_empty() {
        if let Some(object) = root.as_object_mut() {
            object.remove("disabledMcpServers");
        }
    } else {
        root["disabledMcpServers"] = serde_json::json!(disabled);
    }
    let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    std::fs::write(&path, format!("{text}\n")).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enabled_and_round_trip() {
        let dir = std::env::temp_dir().join(format!("monocode-harness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut state = load(&dir);
        assert!(state.mcp_enabled("codex", "linear"));
        assert!(state.skill_enabled("kiro", "anything"));
        state.set_mcp("codex", "linear", false);
        state.set_skill("kiro", "deploy", false);
        save(&dir, &state).unwrap();
        let loaded = load(&dir);
        assert_eq!(loaded, state);
        assert_eq!(loaded.disabled_mcp_for("codex"), vec!["linear".to_string()]);
        assert!(loaded.disabled_skills_for("kiro").contains("deploy"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_ids_parse_from_toml() {
        let dir =
            std::env::temp_dir().join(format!("monocode-harness-codex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".codex")).unwrap();
        std::fs::write(
            dir.join(".codex/config.toml"),
            r#"model = "gpt"
[mcp_servers.linear]
url = "x"
[mcp_servers.sentry]
command = "y"
[mcp_servers.linear.env]
A = "1"
"#,
        )
        .unwrap();
        assert_eq!(
            codex_mcp_ids(&dir),
            vec!["linear".to_string(), "sentry".to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_disabled_merges_preserving_keys() {
        let dir =
            std::env::temp_dir().join(format!("monocode-harness-claude-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(
            dir.join(".claude/settings.json"),
            "{\"theme\":\"dark\",\"model\":\"x\"}",
        )
        .unwrap();
        set_claude_disabled(&dir, &["linear".to_string()]).unwrap();
        let value: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["disabledMcpServers"], serde_json::json!(["linear"]));
        set_claude_disabled(&dir, &[]).unwrap();
        let value: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert!(value.get("disabledMcpServers").is_none());
        assert_eq!(value["theme"], "dark");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
