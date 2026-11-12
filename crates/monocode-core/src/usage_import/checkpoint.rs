use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// Fingerprint and metadata for an incrementally scanned history file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCheckpoint {
    pub file_size: u64,
    pub fingerprint: String,
    pub receipt_count: usize,
    pub scanned_at_ms: u64,
    #[serde(default)]
    pub parser_state: Option<serde_json::Value>,
}

/// Persistent checkpoint store beside the usage ledger.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointStore {
    #[serde(default)]
    pub parser_version: u32,
    #[serde(default)]
    pub files: HashMap<String, FileCheckpoint>,
    #[serde(default)]
    pub last_scan_ms: u64,
    #[serde(default)]
    pub source_coverage: HashMap<String, super::SourceCoverage>,
    #[serde(default)]
    pub last_report: Option<super::ImportReport>,
}

impl CheckpointStore {
    /// Constructs the checkpoint file path beside the ledger path.
    pub fn path_for_ledger(ledger_path: &Path) -> PathBuf {
        let file_name = ledger_path
            .file_name()
            .map(|f| format!("{}-checkpoints.json", f.to_string_lossy()))
            .unwrap_or_else(|| "usage-checkpoints.json".into());
        ledger_path.with_file_name(file_name)
    }

    /// Loads checkpoints from disk, or returns default if absent or unreadable.
    pub fn load(ledger_path: &Path) -> Self {
        let cp_path = Self::path_for_ledger(ledger_path);
        let content = match fs::read_to_string(&cp_path) {
            Ok(c) => c,
            Err(_) => {
                return Self {
                    parser_version: 4,
                    ..Self::default()
                }
            }
        };
        let mut store: Self = serde_json::from_str(&content).unwrap_or_default();
        if store.source_coverage.is_empty() || store.parser_version != 4 {
            // Older checkpoints lack fidelity metadata; reparse once rather
            // than declaring cached partial histories complete.
            store.files.clear();
            store.source_coverage.clear();
            store.last_report = None;
        }
        store.parser_version = 4;
        store
    }

    /// Persists checkpoints beside the ledger atomically.
    pub fn save(&self, ledger_path: &Path) -> Result<(), String> {
        let cp_path = Self::path_for_ledger(ledger_path);
        if let Some(parent) = cp_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let serialized = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp_path = cp_path.with_extension(format!("{}.tmp", crate::mono::new_id()));
        fs::write(&tmp_path, serialized.as_bytes()).map_err(|e| e.to_string())?;
        fs::rename(&tmp_path, &cp_path).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Checks if a file has the exact same fingerprint as a previously successful scan.
    pub fn is_unchanged(&self, path: &Path, current_fingerprint: &str) -> bool {
        let key = canonical_key(path);
        self.files
            .get(&key)
            .is_some_and(|cp| cp.fingerprint == current_fingerprint)
    }

    /// Updates the checkpoint for a single file after successful import.
    pub fn update(
        &mut self,
        path: &Path,
        fingerprint: String,
        file_size: u64,
        receipt_count: usize,
        now_ms: u64,
    ) {
        self.parser_version = 4;
        let key = canonical_key(path);
        self.files.insert(
            key,
            FileCheckpoint {
                file_size,
                fingerprint,
                receipt_count,
                scanned_at_ms: now_ms,
                parser_state: None,
            },
        );
        self.last_scan_ms = now_ms;
    }

    pub fn parser_state(&self, path: &Path) -> Option<&serde_json::Value> {
        self.files.get(&canonical_key(path))?.parser_state.as_ref()
    }
    pub fn set_parser_state(&mut self, path: &Path, state: Option<serde_json::Value>) {
        if let Some(file) = self.files.get_mut(&canonical_key(path)) {
            file.parser_state = state;
        }
    }
}

pub(crate) fn canonical_key(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}
