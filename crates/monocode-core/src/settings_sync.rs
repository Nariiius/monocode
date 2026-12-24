//! Settings sync between installations (Ghostex `settings_sync` gap):
//! export the `monocode*` desktop preference values to a portable file
//! and import them into another data directory as its explicit snapshot
//! (`desktop-preferences.snapshot.json`), which isolated stores load on
//! open. Refuses to overwrite either side unless `--force`.

use crate::desktop_preferences::DesktopPreferences;
use std::path::Path;

/// Snapshot filename an isolated data directory loads on open.
pub const SNAPSHOT_FILE: &str = "desktop-preferences.snapshot.json";

/// CLI: `settings-sync export <data-dir> <out.json> [--force]`,
/// `settings-sync import <data-dir> <in.json> [--force]`,
/// `settings-sync verify <in.json>`.
pub fn cli(args: &[String]) -> Result<(), String> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err("usage: settings-sync export|import|verify ...".into());
    };
    let rest = &args[1..];
    let force = rest.iter().any(|arg| arg == "--force");
    let positional: Vec<&String> = rest
        .iter()
        .filter(|arg| arg.as_str() != "--force")
        .collect();
    match action {
        "export" => {
            let [data_dir, out] = positional.as_slice() else {
                return Err("usage: settings-sync export <data-dir> <out.json> [--force]".into());
            };
            let prefs = DesktopPreferences::load(Path::new(data_dir));
            let count = prefs.export_snapshot_file(Path::new(out), force)?;
            println!("exported {count} preference values to {out}");
            Ok(())
        }
        "import" => {
            let [data_dir, input] = positional.as_slice() else {
                return Err("usage: settings-sync import <data-dir> <in.json> [--force]".into());
            };
            let prefs = DesktopPreferences::load_snapshot_from(Path::new(input))?;
            let dest = Path::new(data_dir).join(SNAPSHOT_FILE);
            let count = prefs.export_snapshot_file(&dest, force)?;
            println!("imported {count} preference values into {}", dest.display());
            Ok(())
        }
        "verify" => {
            let [input] = positional.as_slice() else {
                return Err("usage: settings-sync verify <in.json>".into());
            };
            let prefs = DesktopPreferences::load_snapshot_from(Path::new(input))?;
            let keys = prefs.snapshot_keys();
            println!("{} preference values", keys.len());
            for key in keys {
                println!("{key}");
            }
            Ok(())
        }
        other => Err(format!("unknown settings-sync action: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source_prefs() -> DesktopPreferences {
        DesktopPreferences::from_values(&[
            ("monocode.providerAccounts.v1", json!({"accounts": []})),
            ("monocode.theme", json!("dark")),
            ("other.app", json!(1)),
        ])
    }

    #[test]
    fn export_import_round_trip_restores_values() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        let count = source_prefs().export_snapshot_file(&file, false).unwrap();
        // Only monocode* keys travel.
        assert_eq!(count, 2);
        let loaded = DesktopPreferences::load_snapshot_from(&file).unwrap();
        assert_eq!(loaded.get("monocode.theme"), Some("\"dark\""));
        assert_eq!(loaded.get("other.app"), None);
        // Import into a fresh data dir; a later load picks the snapshot up.
        let target = tempfile::tempdir().unwrap();
        cli(&[
            "import".into(),
            target.path().to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let restored = DesktopPreferences::load(target.path());
        assert!(restored.is_available());
        assert_eq!(restored.get("monocode.theme"), Some("\"dark\""));
    }

    #[test]
    fn overwrite_requires_force_on_both_sides() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        source_prefs().export_snapshot_file(&file, false).unwrap();
        assert!(source_prefs().export_snapshot_file(&file, false).is_err());
        source_prefs().export_snapshot_file(&file, true).unwrap();
        // Import twice: second without --force must refuse.
        let target = tempfile::tempdir().unwrap();
        let args = |force: bool| {
            let mut args = vec![
                "import".to_string(),
                target.path().to_string_lossy().into_owned(),
                file.to_string_lossy().into_owned(),
            ];
            if force {
                args.push("--force".into());
            }
            args
        };
        cli(&args(false)).unwrap();
        assert!(cli(&args(false)).is_err());
        cli(&args(true)).unwrap();
    }

    #[test]
    fn verify_rejects_foreign_keys_and_bad_version() {
        let dir = tempfile::tempdir().unwrap();
        let bad_key = dir.path().join("bad.json");
        std::fs::write(&bad_key, r#"{"version":1,"values":{"other.app":"1"}}"#).unwrap();
        assert!(DesktopPreferences::load_snapshot_from(&bad_key).is_err());
        let bad_version = dir.path().join("v2.json");
        std::fs::write(
            &bad_version,
            r#"{"version":2,"values":{"monocode.theme":"\"dark\""}}"#,
        )
        .unwrap();
        assert!(DesktopPreferences::load_snapshot_from(&bad_version).is_err());
        let good = dir.path().join("good.json");
        source_prefs().export_snapshot_file(&good, false).unwrap();
        cli(&["verify".into(), good.to_string_lossy().into_owned()]).unwrap();
    }
}
