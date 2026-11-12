//! Exact native transcript copy, including Codex fork/subagent dependencies.
use super::Profile;
use crate::provider::Kind;
use std::path::{Path, PathBuf};
mod codex;
use codex::*;
pub(super) fn transfer(from: &Profile, to: &Profile, kind: Kind, id: &str) -> Result<(), String> {
    validate_thread_id(id)?;
    let from = from.home(kind)?;
    let to = to.home(kind)?;
    if same_path(&from, &to) {
        return Ok(());
    }
    match kind {
        Kind::Claude => transfer_claude(&from, &to, id),
        Kind::Codex => transfer_codex(&from, &to, id),
        _ => Err("Provider accounts are not supported for this provider".into()),
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Claude keeps `projects/<cwd>/<id>.jsonl`, with subagent transcripts and
/// large tool results in `projects/<cwd>/<id>/` and edit checkpoints in
/// `file-history/<id>/`. The transcript is copied last: it is what `--resume`
/// looks for, so a partial copy is never mistaken for a complete one.
fn transfer_claude(from: &Path, to: &Path, id: &str) -> Result<(), String> {
    let name = format!("{id}.jsonl");
    let project = std::fs::read_dir(from.join("projects"))
        .ok()
        .and_then(|projects| {
            projects
                .flatten()
                .map(|entry| entry.path())
                .find(|dir| dir.join(&name).is_file())
        })
        .ok_or("Could not find the Claude conversation to carry over")?;
    let dest_project = to.join("projects").join(
        project
            .file_name()
            .ok_or("Invalid Claude project directory")?,
    );
    std::fs::create_dir_all(&dest_project).map_err(|e| e.to_string())?;
    copy_tree(&project.join(id), &dest_project.join(id))?;
    copy_tree(
        &from.join("file-history").join(id),
        &to.join("file-history").join(id),
    )?;
    copy_durable(&project.join(&name), &dest_project.join(&name))
        .map_err(|e| format!("Could not carry the Claude conversation over: {e}"))
}

fn copy_tree(source: &Path, dest: &Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(source) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let target = dest.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            copy_durable(&entry.path(), &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Codex resolves a thread id to its rollout file. Spawned agents and forked
/// history live in their own rollouts, so those are carried along, and the
/// root is copied last for the same reason as Claude's transcript.
fn transfer_codex(from: &Path, to: &Path, id: &str) -> Result<(), String> {
    let sqlite_home = std::env::var_os("CODEX_SQLITE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| from.to_path_buf());
    let roots = [from.join("sessions"), from.join("archived_sessions")]
        .into_iter()
        .filter(|root| root.is_dir())
        .collect::<Vec<_>>();
    let find = |thread: &str| -> Result<Option<PathBuf>, String> {
        if let Some(path) = indexed_rollout(&sqlite_home, thread)? {
            let actual = path
                .canonicalize()
                .map_err(|e| format!("Could not read the current Codex history: {e}"))?;
            if !rollout_matches(&path, thread)
                || !roots.iter().any(|root| {
                    root.canonicalize()
                        .is_ok_and(|root| actual.starts_with(root))
                })
            {
                return Err(
                    "Current Codex history is outside the source account's session storage".into(),
                );
            }
            return Ok(Some(path));
        }
        for root in &roots {
            if let Some(path) = find_thread(root, thread)? {
                return Ok(Some(path));
            }
        }
        Ok(None)
    };
    let root = find(id)?.ok_or("Could not find the Codex conversation to carry over")?;
    let mut heads = vec![(id.to_owned(), root.clone())];
    let mut files = vec![root];
    for root in &roots {
        collect_rollouts(root, id, &mut files)?;
    }
    let mut index = 0;
    let mut pending: Vec<String> = descendant_threads(&sqlite_home, id)?;
    loop {
        while index < files.len() {
            // Compressed rollouts can retain a plain JSONL append tail.
            let path = files[index].clone();
            let sibling = if path.extension().is_some_and(|ext| ext == "zst") {
                path.with_extension("")
            } else {
                let mut compressed = path.as_os_str().to_os_string();
                compressed.push(".zst");
                PathBuf::from(compressed)
            };
            if sibling.is_file() && !files.contains(&sibling) {
                files.push(sibling);
            }
            if let Some(base) = history_base(&path)? {
                validate_thread_id(&base)?;
                pending.push(base);
            }
            index += 1;
        }
        let Some(thread) = pending.pop() else { break };
        if files.iter().any(|path| rollout_matches(path, &thread)) {
            continue;
        }
        // A spawned agent that never wrote a rollout has nothing to resume.
        if let Some(path) = find(&thread)? {
            heads.push((thread.clone(), path.clone()));
            files.push(path);
            for root in &roots {
                collect_rollouts(root, &thread, &mut files)?;
            }
        }
    }

    for path in files.iter().rev() {
        let dest = rollout_dest(to, path)?;
        copy_durable(path, &dest)
            .map_err(|e| format!("Could not carry the Codex conversation over: {e}"))?;
    }
    for (thread, head) in heads {
        transfer_index(&sqlite_home, to, &thread, &rollout_dest(to, &head)?)?;
        invalidate_projection(to, &thread)?;
    }
    // Closed agents are recorded only in SQLite. Without them, resuming would
    // treat finished subagents as still open.
    let edges = closed_agent_edges(&sqlite_home, id)?;
    if !edges.is_empty() {
        if let Some(db) = state_db(to)? {
            apply_agent_edges(&db, edges)?;
        }
    }
    Ok(())
}

fn descendant_threads(sqlite_home: &Path, id: &str) -> Result<Vec<String>, String> {
    let Some(path) = state_db(sqlite_home)? else {
        return Ok(Vec::new());
    };
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='thread_spawn_edges')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        return Ok(Vec::new());
    }
    let mut statement = db
        .prepare("WITH RECURSIVE subtree(child) AS (SELECT child_thread_id FROM thread_spawn_edges WHERE parent_thread_id = ?1 UNION SELECT edge.child_thread_id FROM thread_spawn_edges edge JOIN subtree ON edge.parent_thread_id = subtree.child) SELECT child FROM subtree")
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([id], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut threads = Vec::new();
    for row in rows {
        let thread = row.map_err(|e| e.to_string())?;
        if validate_thread_id(&thread).is_ok() {
            threads.push(thread);
        }
    }
    Ok(threads)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "monocode-session-transfer-{}",
                rand::random::<u128>()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn from(&self) -> PathBuf {
            self.0.join("from")
        }
        fn to(&self) -> PathBuf {
            self.0.join("to")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn carries_a_claude_transcript_with_its_subagents_and_checkpoints() {
        let fixture = Fixture::new();
        let project = fixture.from().join("projects").join("-Users-me-app");
        std::fs::create_dir_all(project.join("abc").join("subagents")).unwrap();
        std::fs::write(project.join("abc.jsonl"), "{\"turn\":2}\n").unwrap();
        std::fs::write(
            project.join("abc").join("subagents").join("agent-1.jsonl"),
            "x",
        )
        .unwrap();
        std::fs::create_dir_all(fixture.from().join("file-history").join("abc")).unwrap();
        std::fs::write(
            fixture.from().join("file-history").join("abc").join("v1"),
            "y",
        )
        .unwrap();
        std::fs::write(project.join("other.jsonl"), "unrelated").unwrap();
        // An older copy from an earlier switch is replaced by the newer one.
        let dest = fixture.to().join("projects").join("-Users-me-app");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("abc.jsonl"), "{\"turn\":1}\n").unwrap();

        transfer_claude(&fixture.from(), &fixture.to(), "abc").unwrap();

        assert_eq!(
            std::fs::read_to_string(dest.join("abc.jsonl")).unwrap(),
            "{\"turn\":2}\n"
        );
        assert!(dest
            .join("abc")
            .join("subagents")
            .join("agent-1.jsonl")
            .is_file());
        assert!(fixture
            .to()
            .join("file-history")
            .join("abc")
            .join("v1")
            .is_file());
        assert!(!dest.join("other.jsonl").exists());
    }

    #[test]
    fn reports_a_missing_claude_transcript() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.from().join("projects")).unwrap();
        assert!(transfer_claude(&fixture.from(), &fixture.to(), "missing").is_err());
    }

    #[test]
    fn codex_account_round_trip_preserves_the_current_edited_rollout_and_unrelated_threads() {
        use std::io::Write;
        let fixture = Fixture::new();
        let setup = |home: &Path, suffix: &str, marker: &str| {
            let day = home.join("sessions/2026/11/06");
            std::fs::create_dir_all(&day).unwrap();
            let base = day.join("rollout-2026-11-06T10-00-00-root-1.jsonl");
            std::fs::write(
                &base,
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"root-1\"}}\n",
            )
            .unwrap();
            let head = day.join(format!("rollout-2026-11-06T11-00-00-root-1_{suffix}.jsonl"));
            std::fs::write(&head, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"root-1\",\"history_base\":{{\"thread_id\":\"root-1\"}}}}}}\n{marker}\n")).unwrap();
            let db = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
            db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY,rollout_path TEXT NOT NULL,history_mode TEXT NOT NULL); INSERT INTO threads VALUES('unrelated','unchanged','paginated');").unwrap();
            db.execute(
                "INSERT INTO threads VALUES('root-1',?1,'paginated')",
                [head.to_string_lossy().as_ref()],
            )
            .unwrap();
            let cache = rusqlite::Connection::open(home.join("thread_history_1.sqlite")).unwrap();
            cache.execute_batch("CREATE TABLE thread_history_projection_state(thread_id TEXT PRIMARY KEY,next_rollout_ordinal INTEGER); INSERT INTO thread_history_projection_state VALUES('root-1',999),('unrelated',42);").unwrap();
            head
        };
        let current_a = setup(&fixture.from(), "edit-a", "latest source context");
        setup(&fixture.to(), "older-edit", "stale context");
        transfer_codex(&fixture.from(), &fixture.to(), "root-1").unwrap();
        let current_b = indexed_rollout(&fixture.to(), "root-1").unwrap().unwrap();
        assert_eq!(current_b.file_name(), current_a.file_name());
        assert!(std::fs::read_to_string(&current_b)
            .unwrap()
            .contains("latest source context"));
        assert!(current_b
            .parent()
            .unwrap()
            .join("rollout-2026-11-06T10-00-00-root-1.jsonl")
            .is_file());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&current_b)
            .unwrap()
            .write_all(b"new account progress\n")
            .unwrap();
        transfer_codex(&fixture.to(), &fixture.from(), "root-1").unwrap();
        let returned = indexed_rollout(&fixture.from(), "root-1").unwrap().unwrap();
        assert!(std::fs::read_to_string(returned)
            .unwrap()
            .contains("new account progress"));
        let db = rusqlite::Connection::open(fixture.to().join("state_5.sqlite")).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT rollout_path FROM threads WHERE id='unrelated'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "unchanged"
        );
        let cache =
            rusqlite::Connection::open(fixture.to().join("thread_history_1.sqlite")).unwrap();
        assert_eq!(
            cache
                .query_row(
                    "SELECT count(*) FROM thread_history_projection_state WHERE thread_id='root-1'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(cache.query_row("SELECT next_rollout_ordinal FROM thread_history_projection_state WHERE thread_id='unrelated'", [], |r| r.get::<_, i64>(0)).unwrap(), 42);

        // Repeat the real failure trigger on B: editing rotates the head again,
        // while A still indexes the previous revision. Every subsequent switch
        // must replace that pointer and preserve progress from both accounts.
        let edited_b = current_b
            .parent()
            .unwrap()
            .join("rollout-2026-11-06T12-00-00-root-1_edit-b.jsonl");
        std::fs::write(&edited_b, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"root-1\",\"history_base\":{\"thread_id\":\"root-1\"}}}\nB edited checkpoint\n").unwrap();
        db.execute(
            "UPDATE threads SET rollout_path=?1 WHERE id='root-1'",
            [edited_b.to_string_lossy().as_ref()],
        )
        .unwrap();
        for round in 0..5 {
            transfer_codex(&fixture.to(), &fixture.from(), "root-1").unwrap();
            let a = indexed_rollout(&fixture.from(), "root-1").unwrap().unwrap();
            assert_eq!(a.file_name(), edited_b.file_name());
            assert!(std::fs::read_to_string(&a)
                .unwrap()
                .contains("B edited checkpoint"));
            std::fs::OpenOptions::new()
                .append(true)
                .open(&a)
                .unwrap()
                .write_all(format!("A progress {round}\n").as_bytes())
                .unwrap();
            transfer_codex(&fixture.from(), &fixture.to(), "root-1").unwrap();
            let b = indexed_rollout(&fixture.to(), "root-1").unwrap().unwrap();
            let history = std::fs::read_to_string(&b).unwrap();
            for retained in 0..=round {
                assert!(history.contains(&format!("A progress {retained}")));
            }
            assert!(history.contains("B edited checkpoint"));
        }
    }

    #[test]
    fn carries_a_codex_rollout_and_its_inherited_history() {
        let fixture = Fixture::new();
        let write = |dir: &str, id: &str, base: Option<&str>| {
            let dir = fixture.from().join(dir).join("2026").join("10").join("08");
            std::fs::create_dir_all(&dir).unwrap();
            let meta = serde_json::json!({"type":"session_meta","payload":{"id":id,"history_base":base.map(|id| serde_json::json!({"thread_id":id}))}});
            std::fs::write(
                dir.join(format!("rollout-2026-10-08T10-00-00-{id}.jsonl")),
                format!("{meta}\n"),
            )
            .unwrap();
        };
        write("sessions", "root-1", Some("base-1"));
        write("archived_sessions", "base-1", None);
        write("sessions", "unrelated-1", None);

        transfer_codex(&fixture.from(), &fixture.to(), "root-1").unwrap();

        let day = fixture
            .to()
            .join("sessions")
            .join("2026")
            .join("10")
            .join("08");
        assert!(day
            .join("rollout-2026-10-08T10-00-00-root-1.jsonl")
            .is_file());
        assert!(day
            .join("rollout-2026-10-08T10-00-00-base-1.jsonl")
            .is_file());
        assert!(!day
            .join("rollout-2026-10-08T10-00-00-unrelated-1.jsonl")
            .exists());
    }
}
