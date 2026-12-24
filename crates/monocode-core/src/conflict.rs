//! External-session conflict detection (FR-055): warn when a bound CLI
//! transcript changed on disk outside MonoCode (e.g. the same session is
//! open in another terminal), so histories do not silently diverge.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fingerprint {
    pub mtime_ms: i64,
    pub len: u64,
    /// sha256 of head (first 64KiB) + tail (last 64KiB) + len.
    pub digest: String,
}
impl Default for Fingerprint {
    fn default() -> Self {
        Self {
            mtime_ms: 0,
            len: 0,
            digest: String::new(),
        }
    }
}

const HEAD_TAIL: usize = 64 * 1024;
const MAX_LOCATE_FILES: usize = 4_000;
const MAX_LOCATE_DEPTH: usize = 5;

/// Fingerprint a transcript file by size, mtime, and a head+tail digest.
/// `None` when the file cannot be read.
pub fn fingerprint_path(path: &Path) -> Option<Fingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let len = meta.len();
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(len.to_le_bytes());
    let mut buf = vec![0u8; HEAD_TAIL];
    let head_len = file.read(&mut buf).unwrap_or(0);
    hasher.update(&buf[..head_len]);
    if len > HEAD_TAIL as u64 {
        if file.seek(SeekFrom::End(-(HEAD_TAIL as i64))).is_ok() {
            let tail_len = file.read(&mut buf).unwrap_or(0);
            hasher.update(&buf[..tail_len]);
        }
    }
    Some(Fingerprint {
        mtime_ms,
        len,
        digest: format!("{:x}", hasher.finalize()),
    })
}

/// Locate a binding's transcript file under its source root by session-id
/// filename (Claude/Codex/Pi/OMP layouts). Bounded; `None` when not found
/// uniquely (e.g. OpenCode's sqlite store has no per-session file).
pub fn locate_transcript(binding: &crate::session_discovery::Binding) -> Option<PathBuf> {
    let root = &binding.source.root;
    if !root.is_dir() {
        return None;
    }
    let ids = [&binding.session_id, &binding.resume_id]
        .into_iter()
        .filter(|id| !id.trim().is_empty())
        .collect::<Vec<_>>();
    let mut hits: Vec<PathBuf> = Vec::new();
    let mut seen = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_LOCATE_FILES {
                return None;
            }
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_LOCATE_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if ids.iter().any(|id| name.contains(id.as_str())) {
                hits.push(path);
                if hits.len() > 1 {
                    return None;
                }
            }
        }
    }
    hits.into_iter().next()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Conflict {
    Clear,
    ModifiedExternally {
        expected_mtime_ms: i64,
        actual_mtime_ms: i64,
        expected_len: u64,
        actual_len: u64,
    },
    Missing,
}

/// Compare a fresh fingerprint with the baseline captured earlier.
pub fn check(baseline: &Fingerprint, actual: Option<&Fingerprint>) -> Conflict {
    let Some(actual) = actual else {
        return Conflict::Missing;
    };
    if baseline.digest == actual.digest && baseline.len == actual.len {
        Conflict::Clear
    } else {
        Conflict::ModifiedExternally {
            expected_mtime_ms: baseline.mtime_ms,
            actual_mtime_ms: actual.mtime_ms,
            expected_len: baseline.len,
            actual_len: actual.len,
        }
    }
}

/// Heuristic used when no baseline was captured: the transcript file was
/// modified well after this session's last known activity (2s skew), which
/// is how an append from another terminal shows up.
pub fn externally_modified(
    before_activity: bool,
    fingerprint: &Fingerprint,
    last_activity_ms: i64,
) -> bool {
    before_activity && fingerprint.mtime_ms > last_activity_ms.saturating_add(2_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn fingerprint_changes_when_file_is_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-2026-abc-session-1.jsonl");
        fs::write(&path, "line one\nline two\n").unwrap();
        let before = fingerprint_path(&path).unwrap();
        assert_eq!(check(&before, Some(&before)), Conflict::Clear);
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&path, "line one\nline two\nline three\n").unwrap();
        let after = fingerprint_path(&path).unwrap();
        assert_ne!(before.digest, after.digest);
        assert!(after.len > before.len);
        assert!(matches!(
            check(&before, Some(&after)),
            Conflict::ModifiedExternally { .. }
        ));
        assert_eq!(check(&before, None), Conflict::Missing);
        assert!(fingerprint_path(&dir.path().join("nope")).is_none());
    }

    #[test]
    fn locate_finds_unique_session_file_and_rejects_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("projects/demo");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("demo-session-42.jsonl"), "{}\n").unwrap();
        fs::write(nested.join("other.jsonl"), "{}\n").unwrap();
        let binding = crate::session_discovery::Binding {
            source: crate::session_discovery::Source {
                harness: "claude".into(),
                root: dir.path().to_path_buf(),
                account: "default".into(),
                label: "test".into(),
            },
            session_id: "session-42".into(),
            resume_id: "session-42".into(),
            resumable: true,
        };
        let found = locate_transcript(&binding).unwrap();
        assert!(found.ends_with("demo-session-42.jsonl"));
        // A second match makes the location ambiguous → None, never a guess.
        fs::write(nested.join("copy-session-42.jsonl"), "{}\n").unwrap();
        assert!(locate_transcript(&binding).is_none());
    }

    #[test]
    fn externally_modified_uses_activity_skew() {
        let fp = Fingerprint {
            mtime_ms: 1_700_000_100_000,
            len: 10,
            digest: "x".into(),
        };
        assert!(externally_modified(true, &fp, 1_700_000_000_000));
        assert!(!externally_modified(true, &fp, 1_700_000_099_000));
        assert!(!externally_modified(false, &fp, 0));
    }
}
