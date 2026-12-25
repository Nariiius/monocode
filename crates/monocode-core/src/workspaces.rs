//! Workspaces: named snapshots of a project's open sessions (provider,
//! title, cwd, provider binding) that can be saved and reloaded as a
//! set — "my morning setup for this repo", restored in one click.
//! Persisted as `workspaces.json` in the app data root (cap 20).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSession {
    pub provider: String,
    pub title: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    pub project: String,
    pub sessions: Vec<WorkspaceSession>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Workspaces {
    #[serde(default)]
    pub workspaces: Vec<Workspace>,
}

pub const MAX_WORKSPACES: usize = 20;
pub const MAX_WORKSPACE_SESSIONS: usize = 12;

pub fn state_path(root: &Path) -> PathBuf {
    root.join("workspaces.json")
}

pub fn load(root: &Path) -> Workspaces {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(root: &Path, state: &Workspaces) -> Result<(), String> {
    if let Some(parent) = state_path(root).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let path = state_path(root);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Insert or replace by name (names are case-insensitive identifiers).
pub fn save_workspace(root: &Path, mut workspace: Workspace) -> Result<(), String> {
    workspace.name = workspace.name.trim().to_string();
    if workspace.name.is_empty() {
        return Err("workspace name is empty".into());
    }
    workspace.sessions.truncate(MAX_WORKSPACE_SESSIONS);
    let mut state = load(root);
    state
        .workspaces
        .retain(|existing| !existing.name.eq_ignore_ascii_case(&workspace.name));
    state.workspaces.push(workspace);
    if state.workspaces.len() > MAX_WORKSPACES {
        let excess = state.workspaces.len() - MAX_WORKSPACES;
        state.workspaces.drain(..excess);
    }
    save(root, &state)
}

pub fn delete_workspace(root: &Path, name: &str) -> Result<bool, String> {
    let mut state = load(root);
    let before = state.workspaces.len();
    state
        .workspaces
        .retain(|workspace| !workspace.name.eq_ignore_ascii_case(name));
    let removed = state.workspaces.len() != before;
    if removed {
        save(root, &state)?;
    }
    Ok(removed)
}

pub fn find<'a>(state: &'a Workspaces, name: &str) -> Option<&'a Workspace> {
    state
        .workspaces
        .iter()
        .find(|workspace| workspace.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_replace_delete_round_trip() {
        let dir = std::env::temp_dir().join(format!("monocode-workspaces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = Workspace {
            name: "Morning".into(),
            project: "/work/proj".into(),
            sessions: vec![WorkspaceSession {
                provider: "codex".into(),
                title: "Fix auth".into(),
                cwd: "/work/proj".into(),
                provider_id: Some("sess-1".into()),
            }],
            created_at: 100,
        };
        save_workspace(&dir, ws.clone()).unwrap();
        let loaded = load(&dir);
        assert_eq!(find(&loaded, "morning"), Some(&ws));
        // Replace by name (case-insensitive).
        let mut ws2 = ws.clone();
        ws2.sessions.clear();
        save_workspace(&dir, ws2).unwrap();
        let loaded = load(&dir);
        assert_eq!(loaded.workspaces.len(), 1);
        assert!(loaded.workspaces[0].sessions.is_empty());
        assert!(delete_workspace(&dir, "MORNING").unwrap());
        assert!(load(&dir).workspaces.is_empty());
        assert!(!delete_workspace(&dir, "morning").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_name_rejected() {
        let dir =
            std::env::temp_dir().join(format!("monocode-workspaces-empty-{}", std::process::id()));
        let ws = Workspace {
            name: "  ".into(),
            project: "/p".into(),
            sessions: vec![],
            created_at: 0,
        };
        assert!(save_workspace(&dir, ws).is_err());
    }
}
