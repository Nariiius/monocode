//! Last-known catalogs, loaded before the UI starts. No credentials or provider
//! requests are involved; disk writes run on a single coalescing worker.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc,
};

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u32,
    entries: Vec<Entry>,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    key: String,
    models: Vec<Model>,
    fetched_ms: u64,
}

pub(super) fn key(kind: Kind, account: &crate::accounts::Profile) -> String {
    // Root is only part of an opaque lookup key, never restored as a Profile.
    format!(
        "{}:{}",
        kind.id(),
        serde_json::to_string(&(&account.id, &account.root)).unwrap()
    )
}
fn now_ms() -> u64 {
    crate::time::now_ms()
}
fn load(path: &Path) -> Result<HashMap<String, (Vec<Model>, Instant)>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(CATALOG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > CATALOG_BYTES {
        return Err("Model cache exceeds size limit".into());
    }
    let snapshot: Snapshot = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if snapshot.version != 1 {
        return Err("Unsupported model cache version".into());
    }
    let now = Instant::now();
    Ok(snapshot
        .entries
        .into_iter()
        .filter(|entry| !entry.models.is_empty())
        .map(|entry| {
            let age = Duration::from_millis(
                now_ms()
                    .saturating_sub(entry.fetched_ms)
                    .min(7 * 86400 * 1000),
            );
            (
                entry.key,
                (entry.models, now.checked_sub(age).unwrap_or(now)),
            )
        })
        .collect())
}

/// Call before starting the UI, with a path within this installation's profile.
pub fn init_persistent_cache(path: &Path) {
    let persisted = load(path).unwrap_or_else(|e| {
        eprintln!("Model cache ignored: {e}");
        HashMap::new()
    });
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.path = Some(path.to_owned());
    cache.persisted = persisted;
}
fn snapshot() -> Option<(PathBuf, Snapshot)> {
    let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    let path = cache.path.clone()?;
    let mut entries = cache.persisted.clone();
    for (kind, account, models, at) in &cache.entries {
        entries.insert(key(*kind, account), (models.clone(), *at));
    }
    Some((
        path,
        Snapshot {
            version: 1,
            entries: entries
                .into_iter()
                .map(|(key, (models, at))| Entry {
                    key,
                    models,
                    fetched_ms: now_ms()
                        .saturating_sub(at.elapsed().as_millis().min(u64::MAX as u128) as u64),
                })
                .collect(),
        },
    ))
}
fn save(path: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let parent = path.parent().ok_or("Model cache has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer(file.as_file_mut(), snapshot).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
pub(super) fn schedule_save() {
    static WRITER: OnceLock<mpsc::Sender<()>> = OnceLock::new();
    let sender = WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                while rx.try_recv().is_ok() {}
                if let Some((path, data)) = snapshot() {
                    if let Err(error) = save(&path, &data) {
                        eprintln!("Model cache save failed: {error}");
                    }
                }
            }
        });
        tx
    });
    let _ = sender.send(());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restored_catalog_is_immediately_usable_and_signin_invalidation_removes_it() {
        let account = crate::accounts::Profile::new(
            "disk-cache-regression",
            Path::new("/fixture-model-cache"),
        );
        cache().lock().unwrap().persisted.insert(
            key(Kind::Hermes, &account),
            (
                vec![model("restored-model", "Restored model")],
                Instant::now(),
            ),
        );
        assert_eq!(
            cached_models_for(Kind::Hermes, &account).unwrap()[0].id,
            "restored-model"
        );
        // Fresh disk models return without resolving or starting a provider CLI.
        assert_eq!(
            models_for(Kind::Hermes, &account).unwrap()[0].id,
            "restored-model"
        );
        invalidate(Kind::Hermes, &account);
        assert!(cached_models_for(Kind::Hermes, &account).is_none());
    }

    #[test]
    fn restart_keeps_models_metadata_freshness_and_account_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        let a = crate::accounts::Profile::new("account-a", dir.path());
        let b = crate::accounts::Profile::new("account-b", dir.path());
        let mut m = model("haiku", "Haiku");
        m.metadata = Some(insights::ModelMetadata {
            credit_multiplier: Some(0.4),
            ..Default::default()
        });
        save(
            &path,
            &Snapshot {
                version: 1,
                entries: vec![Entry {
                    key: key(Kind::Kiro, &a),
                    models: vec![m],
                    fetched_ms: now_ms().saturating_sub(3600000),
                }],
            },
        )
        .unwrap();
        let loaded = load(&path).unwrap();
        let (models, at) = &loaded[&key(Kind::Kiro, &a)];
        assert_eq!(
            models[0].metadata.as_ref().unwrap().credit_multiplier,
            Some(0.4)
        );
        assert!(at.elapsed() >= fresh_for(Kind::Kiro));
        assert!(!loaded.contains_key(&key(Kind::Kiro, &b)));
        assert!(!loaded.contains_key(&key(Kind::Claude, &a)));
        assert_ne!(
            key(Kind::Kiro, &a),
            key(
                Kind::Kiro,
                &crate::accounts::Profile::new("account-a", Path::new("/another-profile"))
            )
        );
    }
    #[test]
    fn missing_and_broken_caches_do_not_require_provider_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        assert!(load(&path).unwrap().is_empty());
        std::fs::write(&path, b"{truncated").unwrap();
        assert!(load(&path).is_err());
    }
}
