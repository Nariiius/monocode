use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Serialize, Deserialize)]
pub(crate) struct AgentEdge {
    parent: String,
    child: String,
    status: String,
}
pub(crate) fn validate_thread_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid Codex thread id".into());
    }
    Ok(())
}

pub(crate) fn rollout_dest(home: &Path, path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .ok_or("Missing Codex rollout filename")?
        .to_string_lossy();
    if !path.is_file()
        || !name.starts_with("rollout-")
        || !(name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
    {
        return Err("Not a saved Codex rollout file".into());
    }
    let date = name
        .get(8..18)
        .filter(|date| {
            date.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
        })
        .ok_or("Missing Codex rollout date")?;
    let dir = home
        .join("sessions")
        .join(&date[..4])
        .join(&date[5..7])
        .join(&date[8..10]);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(path.file_name().unwrap()))
}

pub(crate) fn copy_durable(path: &Path, dest: &Path) -> std::io::Result<()> {
    let mut temp = dest.as_os_str().to_os_string();
    temp.push(format!(".{}.tmp", rand::random::<u128>()));
    let temp = PathBuf::from(temp);
    let result = std::fs::copy(path, &temp)
        .and_then(|_| {
            // Windows requires write access when flushing a file to disk.
            std::fs::File::options()
                .write(true)
                .open(&temp)
                .and_then(|f| f.sync_all())
        })
        .and_then(|()| std::fs::rename(&temp, dest));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub(crate) fn state_db(home: &Path) -> Result<Option<PathBuf>, String> {
    let entries = match std::fs::read_dir(home) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut databases = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(version) = name
            .strip_prefix("state_")
            .and_then(|n| n.strip_suffix(".sqlite"))
            .and_then(|n| n.parse::<u32>().ok())
        {
            if entry.file_type().map_err(|e| e.to_string())?.is_file() {
                databases.push((version, entry.path()));
            }
        }
    }
    Ok(databases
        .into_iter()
        .max_by_key(|(version, _)| *version)
        .map(|(_, path)| path))
}

pub(crate) fn closed_agent_edges(home: &Path, thread_id: &str) -> Result<Vec<AgentEdge>, String> {
    validate_thread_id(thread_id)?;
    let Some(path) = state_db(home)? else {
        return Ok(Vec::new());
    };
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    let exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='thread_spawn_edges')", [], |row| row.get(0)).map_err(|e| e.to_string())?;
    if !exists {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare("WITH RECURSIVE subtree(child) AS (SELECT child_thread_id FROM thread_spawn_edges WHERE parent_thread_id = ?1 UNION SELECT edge.child_thread_id FROM thread_spawn_edges edge JOIN subtree ON edge.parent_thread_id = subtree.child) SELECT parent_thread_id, child_thread_id, status FROM thread_spawn_edges WHERE child_thread_id IN subtree AND status <> 'open'").map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([thread_id], |row| {
            Ok(AgentEdge {
                parent: row.get(0)?,
                child: row.get(1)?,
                status: row.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

pub(crate) fn apply_agent_edges(path: &Path, edges: Vec<AgentEdge>) -> Result<(), String> {
    let mut db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    let tx = db.transaction().map_err(|e| e.to_string())?;
    for edge in edges {
        validate_thread_id(&edge.parent)?;
        validate_thread_id(&edge.child)?;
        tx.execute("INSERT INTO thread_spawn_edges(parent_thread_id, child_thread_id, status) VALUES (?1, ?2, ?3) ON CONFLICT(child_thread_id) DO UPDATE SET status=excluded.status WHERE parent_thread_id=excluded.parent_thread_id", rusqlite::params![edge.parent, edge.child, edge.status]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

pub(crate) fn invalidate_projection(home: &Path, id: &str) -> Result<(), String> {
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(home).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(version) = name
            .strip_prefix("thread_history_")
            .and_then(|n| n.strip_suffix(".sqlite"))
            .and_then(|n| n.parse::<u32>().ok())
        {
            candidates.push((version, entry.path()));
        }
    }
    let Some((_, path)) = candidates.into_iter().max_by_key(|(version, _)| *version) else {
        return Ok(());
    };
    let mut db = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    let tx = db.transaction().map_err(|e| e.to_string())?;
    for table in [
        "thread_turns",
        "thread_items",
        "thread_realtime_items",
        "thread_history_projection_state",
    ] {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if exists {
            tx.execute(&format!("DELETE FROM {table} WHERE thread_id=?1"), [id])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

pub(crate) fn rollout_matches(path: &Path, id: &str) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        let stem = name
            .strip_suffix(".jsonl.zst")
            .or_else(|| name.strip_suffix(".jsonl"));
        stem.and_then(|stem| stem.rsplit_once(&format!("-{id}")))
            .is_some_and(|(_, suffix)| {
                suffix.is_empty()
                    || suffix
                        .strip_prefix('_')
                        .is_some_and(|revision| validate_thread_id(revision).is_ok())
            })
    })
}

pub(crate) fn collect_rollouts(
    dir: &Path,
    id: &str,
    files: &mut Vec<PathBuf>,
) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            collect_rollouts(&entry.path(), id, files)?;
        } else if kind.is_file()
            && rollout_matches(&entry.path(), id)
            && !files.contains(&entry.path())
        {
            files.push(entry.path());
        }
    }
    Ok(())
}

pub(crate) fn indexed_rollout(home: &Path, id: &str) -> Result<Option<PathBuf>, String> {
    use rusqlite::OptionalExtension;
    let Some(path) = state_db(home)? else {
        return Ok(None);
    };
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='threads')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        return Ok(None);
    }
    db.query_row("SELECT rollout_path FROM threads WHERE id=?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .map(|path| path.map(PathBuf::from))
    .map_err(|e| e.to_string())
}

/// A copied file is insufficient when the destination already has a thread
/// index. Rebind that index to the current head, preserving unrelated threads.
pub(crate) fn transfer_index(from: &Path, to: &Path, id: &str, head: &Path) -> Result<(), String> {
    let (Some(source), Some(dest)) = (state_db(from)?, state_db(to)?) else {
        return Ok(());
    };
    let source =
        rusqlite::Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    let mut dest = rusqlite::Connection::open(dest).map_err(|e| e.to_string())?;
    for db in [&source, &dest] {
        db.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
    }
    let columns = |db: &rusqlite::Connection| -> Result<Vec<String>, String> {
        let mut statement = db
            .prepare("PRAGMA table_info(threads)")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |r| r.get(1))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    };
    let target_columns = columns(&dest)?;
    let names: Vec<_> = columns(&source)?
        .into_iter()
        .filter(|n| target_columns.contains(n))
        .collect();
    if !names.iter().any(|n| n == "rollout_path") {
        return Ok(());
    }
    let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let selection = names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(",");
    use rusqlite::OptionalExtension;
    let values = source
        .query_row(
            &format!("SELECT {selection} FROM threads WHERE id=?1"),
            [id],
            |r| {
                (0..names.len())
                    .map(|i| r.get::<_, rusqlite::types::Value>(i))
                    .collect::<Result<Vec<_>, _>>()
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(mut values) = values else {
        return Ok(());
    };
    for (name, value) in names.iter().zip(&mut values) {
        if name == "rollout_path" {
            *value = head.to_string_lossy().into_owned().into();
        }
        // Project/section identities belong to the source account's index.
        if matches!(name.as_str(), "project_id" | "thread_section_id") {
            *value = rusqlite::types::Value::Null;
        }
    }
    let update = names
        .iter()
        .filter(|n| n.as_str() != "id")
        .map(|n| format!("{}=excluded.{}", quote(n), quote(n)))
        .collect::<Vec<_>>()
        .join(",");
    let placeholders = vec!["?"; names.len()].join(",");
    let tx = dest.transaction().map_err(|e| e.to_string())?;
    tx.execute(&format!("INSERT INTO threads ({selection}) VALUES ({placeholders}) ON CONFLICT(id) DO UPDATE SET {update}"), rusqlite::params_from_iter(values)).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

pub(crate) fn find_thread(dir: &Path, id: &str) -> Result<Option<PathBuf>, String> {
    let mut files = Vec::new();
    collect_rollouts(dir, id, &mut files)?;
    // For an unindexed legacy home, ISO-dated names still let us prefer the
    // newest revision rather than whichever file read_dir happens to return.
    Ok(files
        .into_iter()
        .max_by(|a, b| a.file_name().cmp(&b.file_name())))
}

pub(crate) fn history_base(path: &Path) -> Result<Option<String>, String> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let reader: Box<dyn std::io::Read> = if path.extension().is_some_and(|ext| ext == "zst") {
        Box::new(zstd::stream::read::Decoder::new(file).map_err(|e| e.to_string())?)
    } else {
        Box::new(file)
    };
    let mut reader = std::io::BufReader::new(reader);
    let mut first = String::new();
    reader.read_line(&mut first).map_err(|e| e.to_string())?;
    if first.trim().is_empty() {
        return Ok(None);
    }
    let meta: serde_json::Value =
        serde_json::from_str(&first).map_err(|_| "Could not read native Codex context metadata")?;
    Ok(meta
        .pointer("/payload/history_base/thread_id")
        .and_then(|v| v.as_str())
        .map(str::to_owned))
}
