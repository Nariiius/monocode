//! Explicit, frozen preference copies for a separate installation. Never scan
//! the installed webview on behalf of an isolated store.
use super::DesktopPreferences;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Write, path::Path};

const FILE: &str = "desktop-preferences.snapshot.json";

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u32,
    values: BTreeMap<String, String>,
}

impl DesktopPreferences {
    /// Export only Monocode localStorage keys, preserving their exact strings.
    /// Refuse replacement so a second migration cannot discard native edits.
    pub fn export_snapshot(&self, directory: &Path) -> Result<usize, String> {
        if !self.available {
            return Err("No desktop preferences are available to export".into());
        }
        let snapshot = Snapshot {
            version: 1,
            values: self
                .values
                .iter()
                .filter(|(key, _)| key.starts_with("monocode"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(directory.join(FILE))
            .map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        Ok(snapshot.values.len())
    }

    pub(super) fn load_snapshot(directory: &Path) -> Result<Self, String> {
        let path = directory.join(FILE);
        let raw = match std::fs::read(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        let snapshot = parse_snapshot(&raw)?;
        Ok(Self {
            available: !snapshot.values.is_empty(),
            values: snapshot.values,
        })
    }
}

fn parse_snapshot(raw: &[u8]) -> Result<Snapshot, String> {
    // Avoid including JSON input (potentially sensitive) in diagnostics.
    let snapshot: Snapshot = serde_json::from_slice(raw)
        .map_err(|_| "Invalid desktop preference snapshot".to_owned())?;
    if snapshot.version != 1 || snapshot.values.keys().any(|k| !k.starts_with("monocode")) {
        return Err("Unsupported desktop preference snapshot".into());
    }
    Ok(snapshot)
}

impl DesktopPreferences {
    /// Export the `monocode*` values to an arbitrary file (settings sync).
    /// Refuses to overwrite unless `force`.
    pub fn export_snapshot_file(&self, path: &Path, force: bool) -> Result<usize, String> {
        if !self.available {
            return Err("No desktop preferences are available to export".into());
        }
        let snapshot = Snapshot {
            version: 1,
            values: self
                .values
                .iter()
                .filter(|(key, _)| key.starts_with("monocode"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        if force {
            options.create(true).truncate(true);
        } else {
            options.create_new(true);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        Ok(snapshot.values.len())
    }

    /// Load and validate a settings-sync snapshot from an arbitrary file.
    pub fn load_snapshot_from(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| e.to_string())?;
        let snapshot = parse_snapshot(&raw)?;
        Ok(Self {
            available: !snapshot.values.is_empty(),
            values: snapshot.values,
        })
    }

    /// Sorted snapshot keys, for `settings-sync verify` reporting.
    pub fn snapshot_keys(&self) -> Vec<&str> {
        self.values.keys().map(String::as_str).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{provider::Kind, store::Store};
    use serde_json::json;

    #[test]
    fn explicit_snapshot_restores_accounts_and_settings_without_live_webview_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("monocode.db");
        assert!(!DesktopPreferences::load(dir.path()).is_available());
        let source = DesktopPreferences::from_values(&[
            (
                "monocode.providerAccounts.v1",
                json!({"codex":[{"id":"work","label":"Work"}]}),
            ),
            (
                "monocode.providerAccountSelections.v1",
                json!({"/project":{"codex":"work"}}),
            ),
            ("monocode.defaultModels", json!({"codex":"codex:gpt-5"})),
        ]);
        source.export_snapshot(dir.path()).unwrap();
        assert!(source.export_snapshot(dir.path()).is_err());
        let store = Store::open_monocode(&path).unwrap();
        let mut book = store.provider_accounts().unwrap();
        assert_eq!(book.list(Kind::Codex)[1].label, "Work");
        assert_eq!(book.selected(Kind::Codex, "/project"), "work");
        assert_eq!(
            store
                .desktop_preferences()
                .unwrap()
                .json("monocode.defaultModels"),
            Some(json!({"codex":"codex:gpt-5"}))
        );
        book.rename(Kind::Codex, "work", "Native edit").unwrap();
        store.save_provider_accounts(&book).unwrap();
        drop(store);
        let reopened = Store::open_monocode(&path).unwrap();
        assert_eq!(
            reopened.provider_accounts().unwrap().list(Kind::Codex)[1].label,
            "Native edit"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dir.path().join(FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn migrated_workspace_settings_apply_once_and_preserve_subsequent_native_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut preferences = DesktopPreferences::from_values(&[(
            "monocode.recentProjects",
            json!([{"path":"/project"}]),
        )]);
        // localStorage stores scalar strings without JSON quotation marks.
        preferences
            .values
            .insert("monocode.workspaceTheme".into(), "tidepool".into());
        preferences.export_snapshot(dir.path()).unwrap();
        let store = Store::open_monocode(&dir.path().join("monocode.db")).unwrap();
        let mut state: serde_json::Value =
            serde_json::from_str(&store.ui_state().unwrap().unwrap()).unwrap();
        assert_eq!(state["projects"], json!(["/project"]));
        assert_eq!(state["preferences"]["workspace_theme"], "tidepool");
        state["preferences"]["workspace_theme"] = json!("ember");
        store.save_ui_state(&state.to_string()).unwrap();
        drop(store);
        let store = Store::open_monocode(&dir.path().join("monocode.db")).unwrap();
        let state: serde_json::Value =
            serde_json::from_str(&store.ui_state().unwrap().unwrap()).unwrap();
        assert_eq!(state["preferences"]["workspace_theme"], "ember");
    }

    #[test]
    fn invalid_snapshot_does_not_inherit_installed_settings() {
        let dir = tempfile::tempdir().unwrap();
        for raw in [
            r#"{"version":2,"values":{}}"#,
            r#"{"version":1,"values":{"other":"secret"}}"#,
            "broken",
        ] {
            std::fs::write(dir.path().join(FILE), raw).unwrap();
            assert!(!DesktopPreferences::load(dir.path()).is_available());
        }
    }
}
