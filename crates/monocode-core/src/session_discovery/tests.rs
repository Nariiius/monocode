use super::*;
use serde_json::json;
fn source(dir: &Path, harness: &str) -> Source {
    Source {
        harness: harness.into(),
        root: dir.into(),
        account: "default".into(),
        label: harness.into(),
    }
}
fn journal(s: &Source, records: Vec<serde_json::Value>) -> PathBuf {
    let base = s.root.join(if s.harness == "claude" {
        "projects/repo"
    } else {
        "sessions/repo"
    });
    std::fs::create_dir_all(&base).unwrap();
    let p = base.join("session.jsonl");
    std::fs::write(
        &p,
        records.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
    p
}
fn fixture(s: &Source, cwd: &Path) -> PathBuf {
    journal(
        s,
        vec![
            json!({"type":"session","id":"same-id","cwd":cwd,"timestamp":"2026-11-03T00:00:00Z"}),
            json!({"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"remember quartz leopard"}}),
            json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[{"type":"text","text":"quartz leopard saved"}]}}),
        ],
    )
}
#[test]
fn incremental_index_search_filters_and_rebuild_preserve_native_data() {
    let tmp = tempfile::tempdir().unwrap();
    let s = source(&tmp.path().join("omp"), "omp");
    let path = fixture(&s, tmp.path());
    let mut lib = Library::open(&tmp.path().join("index.sqlite")).unwrap();
    let flag = AtomicBool::new(false);
    assert_eq!(lib.refresh(std::slice::from_ref(&s), &flag).indexed, 1);
    assert_eq!(lib.refresh(std::slice::from_ref(&s), &flag).unchanged, 1);
    let chats = lib
        .search("leopard harness:omp account:default", 10, &flag)
        .unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].entries.len(), 2);
    assert!(lib
        .search("leopard harness:claude", 10, &flag)
        .unwrap()
        .is_empty());
    assert!(lib.search("\" OR *", 10, &flag).is_ok());
    let mut store = Store::open(&tmp.path().join("native.sqlite")).unwrap();
    let c = open_chat(&mut store, &chats[0]).unwrap();
    assert_eq!(c.provider_id.as_deref(), Some(path.to_str().unwrap()));
    assert!(c.has_messages);
    let settings = store.agent_settings(c.id).unwrap().unwrap();
    assert_eq!(
        settings.external_session.as_ref().unwrap().session_id,
        "same-id"
    );
    assert_eq!(open_chat(&mut store, &chats[0]).unwrap().id, c.id);
    store.set_pinned(&[c.id], true).unwrap();
    drop(lib);
    let mut rebuilt = Library::open(&tmp.path().join("rebuilt.sqlite")).unwrap();
    rebuilt.refresh(&[s], &flag);
    assert_eq!(store.sessions().unwrap().len(), 1);
    assert!(store.sessions().unwrap()[0].pinned);
    assert_eq!(rebuilt.search("leopard", 10, &flag).unwrap().len(), 1);
}
#[test]
fn accounts_do_not_collapse_and_branch_replay_excludes_abandoned_messages() {
    let t = tempfile::tempdir().unwrap();
    let a = source(&t.path().join("a"), "omp");
    let mut b = source(&t.path().join("b"), "omp");
    b.account = "other".into();
    fixture(&a, t.path());
    fixture(&b, t.path());
    let mut lib = Library::open(&t.path().join("index")).unwrap();
    let flag = AtomicBool::new(false);
    lib.refresh(&[a.clone(), b], &flag);
    assert_eq!(lib.search("leopard", 10, &flag).unwrap().len(), 2);
    journal(
        &a,
        vec![
            json!({"type":"session","id":"same-id","cwd":t.path()}),
            json!({"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"start"}}),
            json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":"abandoned"}}),
            json!({"type":"message","id":"c","parentId":"a","message":{"role":"assistant","content":"retained"}}),
        ],
    );
    lib.refresh(std::slice::from_ref(&a), &flag);
    assert_eq!(lib.search("retained", 10, &flag).unwrap().len(), 1);
    assert!(lib.search("abandoned", 10, &flag).unwrap().is_empty());
    std::fs::remove_file(a.root.join("sessions/repo/session.jsonl")).unwrap();
    lib.refresh(&[a], &flag);
    assert!(lib.search("retained", 10, &flag).unwrap().is_empty());
}
#[test]
fn claude_and_codex_replay_and_exact_bindings() {
    let t = tempfile::tempdir().unwrap();
    let flag = AtomicBool::new(false);
    for kind in ["claude", "codex", "pi"] {
        let s = source(&t.path().join(kind), kind);
        let records = match kind {
            "claude" => vec![
                json!({"type":"user","sessionId":"thread","cwd":t.path(),"uuid":"u","message":{"role":"user","content":"violet beacon"}}),
                json!({"type":"assistant","sessionId":"thread","parentUuid":"u","uuid":"v","message":{"role":"assistant","content":[{"type":"text","text":"ack"}]}}),
            ],
            "codex" => vec![
                json!({"type":"session_meta","payload":{"id":"thread","cwd":t.path(),"source":"cli"}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":"violet beacon"}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"violet beacon"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ack"}]}}),
            ],
            _ => vec![
                json!({"type":"session","id":"thread","cwd":t.path()}),
                json!({"type":"message","id":"u","message":{"role":"user","content":"violet beacon"}}),
                json!({"type":"message","id":"a","parentId":"u","message":{"role":"assistant","content":"ack"}}),
            ],
        };
        let p = journal(&s, records);
        let chats = readers::read(&s, &p, &flag).unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].entries.len(), 2);
        assert_eq!(chats[0].binding.session_id, "thread");
        assert!(chats[0].resumable);
        let mut store = Store::open_monocode(&t.path().join(format!("{kind}-native.db"))).unwrap();
        let chat = open_chat(&mut store, &chats[0]).unwrap();
        assert!(store
            .agent_settings(chat.id)
            .unwrap()
            .unwrap()
            .external_session
            .is_some());
        assert_eq!(
            store
                .load(chat.id)
                .unwrap()
                .rows
                .iter()
                .filter(|r| r.first)
                .count(),
            2
        );
    }
}
#[test]
fn sqlite_wal_opencode_and_cursor_preview() {
    let t = tempfile::tempdir().unwrap();
    let flag = AtomicBool::new(false);
    let s = source(t.path(), "opencode");
    let p = t.path().join("opencode.db");
    let c = Connection::open(&p).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL;CREATE TABLE session(id TEXT,title TEXT,directory TEXT,time_updated INTEGER,parent_id TEXT,time_archived INTEGER);CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);CREATE TABLE part(id TEXT,message_id TEXT,time_created INTEGER,data TEXT);").unwrap();
    c.execute(
        "INSERT INTO session VALUES('ses','Example',?1,100,NULL,NULL)",
        [t.path().to_str().unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO message VALUES('m','ses',1,?1)",
        [json!({"role":"user"}).to_string()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO part VALUES('p','m',1,?1)",
        [json!({"type":"text","text":"wal needle"}).to_string()],
    )
    .unwrap();
    let chats = readers::read(&s, &p, &flag).unwrap();
    assert_eq!(chats.len(), 1);
    assert!(chats[0].body().contains("wal needle"));
    let cursor = source(t.path(), "cursor");
    let p = t.path().join("store.db");
    let db = Connection::open(&p).unwrap();
    db.execute_batch(
        "CREATE TABLE meta(key TEXT,value TEXT);CREATE TABLE blobs(id TEXT,data BLOB);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO meta VALUES('0',?1)",
        [json!({"agentId":"cursor-id","name":"Cursor example","createdAt":100}).to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO blobs VALUES('a',?1)",
        [json!({"role":"user","content":"cursor needle"})
            .to_string()
            .into_bytes()],
    )
    .unwrap();
    let chats = readers::read(&cursor, &p, &flag).unwrap();
    assert_eq!(chats.len(), 1);
    assert!(!chats[0].resumable);
    assert!(!chats[0].binding.resumable);
}
#[test]
fn cancellation_and_partial_tail_preserve_readable_history() {
    let t = tempfile::tempdir().unwrap();
    let s = source(t.path(), "omp");
    let p = fixture(&s, t.path());
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&p)
        .unwrap()
        .write_all(b"{\"type\":")
        .unwrap();
    let flag = AtomicBool::new(false);
    assert_eq!(readers::read(&s, &p, &flag).unwrap()[0].entries.len(), 2);
    flag.store(true, Ordering::Release);
    assert!(readers::read(&s, &p, &flag).is_err());
}

#[test]
fn terminal_append_is_visible_without_overwriting_native_work() {
    let t = tempfile::tempdir().unwrap();
    let s = source(t.path(), "omp");
    let p = fixture(&s, t.path());
    let flag = AtomicBool::new(false);
    let first = readers::read(&s, &p, &flag).unwrap().remove(0);
    let mut store = Store::open_monocode(&t.path().join("native.db")).unwrap();
    let native = open_chat(&mut store, &first).unwrap();
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    writeln!(file,"{}",json!({"type":"message","id":"c","parentId":"b","message":{"role":"user","content":"terminal followup"}})).unwrap();
    let fresh = refresh_chat(&first).unwrap();
    assert_eq!(fresh.entries.len(), 3);
    assert_eq!(open_chat(&mut store, &fresh).unwrap().id, native.id);
    assert!(store
        .load(native.id)
        .unwrap()
        .rows
        .iter()
        .any(|r| r.text.contains("terminal followup")));
    let mut local = store.load(native.id).unwrap();
    local.begin("user");
    local.append("unsent or locally persisted work");
    store.write_rows(native.id, 0, &local.rows).unwrap();
    open_chat(&mut store, &fresh).unwrap();
    assert!(store
        .load(native.id)
        .unwrap()
        .rows
        .iter()
        .any(|r| r.text.contains("locally persisted")));
}

#[test]
fn compressed_codex_archives_are_searchable() {
    use std::io::Write;
    let t = tempfile::tempdir().unwrap();
    let s = source(t.path(), "codex");
    let dir = t.path().join("archived_sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let input = format!(
        "{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":"archived","cwd":t.path(),"source":"cli"}}),
        json!({"type":"response_item","payload":{"role":"user","content":"compressed archive needle"}})
    );
    let bytes = zstd::stream::encode_all(input.as_bytes(), 1).unwrap();
    std::fs::write(dir.join("archive.jsonl.zst"), bytes).unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(input.as_bytes()).unwrap();
    std::fs::write(dir.join("archive.jsonl.gz"), gz.finish().unwrap()).unwrap();
    let flag = AtomicBool::new(false);
    let mut library = Library::open(&t.path().join("index")).unwrap();
    let report = library.refresh(&[s], &flag);
    assert!(report.errors.is_empty());
    assert_eq!(library.search("compressed", 10, &flag).unwrap().len(), 1);
}

#[test]
fn existing_native_omp_session_is_reused_and_gains_a_strict_binding() {
    let t = tempfile::tempdir().unwrap();
    let s = source(t.path(), "omp");
    let p = fixture(&s, t.path());
    let mut chat = readers::read(&s, &p, &AtomicBool::new(false))
        .unwrap()
        .remove(0);
    chat.binding.source.root = std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| accounts::home().unwrap().join(".omp/agent"));
    chat.binding.source.root = chat
        .binding
        .source
        .root
        .canonicalize()
        .unwrap_or(chat.binding.source.root);
    let mut store = Store::open(Path::new(":memory:")).unwrap();
    let original = store.create("omp", t.path().to_str().unwrap()).unwrap();
    store.provider_id(original.id, "same-id").unwrap();
    let opened = open_chat(&mut store, &chat).unwrap();
    assert_eq!(opened.id, original.id);
    assert_eq!(store.sessions().unwrap().len(), 1);
    assert!(store
        .agent_settings(opened.id)
        .unwrap()
        .unwrap()
        .external_session
        .is_some());
}

#[test]
fn named_omp_profiles_keep_their_home_without_becoming_unsupported_native_accounts() {
    let t = tempfile::tempdir().unwrap();
    let mut s = source(t.path(), "omp");
    s.account = "work".into();
    let p = fixture(&s, t.path());
    let chat = readers::read(&s, &p, &AtomicBool::new(false))
        .unwrap()
        .remove(0);
    let mut store = Store::open(Path::new(":memory:")).unwrap();
    let native = open_chat(&mut store, &chat).unwrap();
    let settings = store.agent_settings(native.id).unwrap().unwrap();
    assert!(settings.account.directory(Kind::Omp).unwrap().is_none());
    assert_eq!(settings.external_session.unwrap().source.root, t.path());
    let binding = Binding {
        source: Source {
            harness: "codex".into(),
            root: t.path().join("provider-accounts/codex/account-work"),
            account: "account-work".into(),
            label: "Work".into(),
        },
        session_id: "thread".into(),
        resume_id: "thread".into(),
        resumable: true,
    };
    assert_eq!(
        binding.profile().home(Kind::Codex).unwrap(),
        binding.source.root
    );
}

#[test]
fn omp_and_pi_discover_main_chats_and_branches_without_nested_helpers() {
    let tmp = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    for kind in ["omp", "pi"] {
        let s = source(&tmp.path().join(kind), kind);
        let main = fixture(&s, tmp.path());
        let records = [
            json!({"type":"session","id":"branched","cwd":tmp.path(),"parentSession":main}),
            json!({"type":"message","id":"u","message":{"role":"user","content":"btw side project primary conversation"}}),
        ];
        let body = records
            .iter()
            .map(|record| record.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let branch = s.root.join("sessions/btw-side-project/branch.jsonl");
        std::fs::create_dir_all(branch.parent().unwrap()).unwrap();
        std::fs::write(&branch, &body).unwrap();
        let helpers = [
            "sessions/repo/session/TaskAgent.jsonl",
            "sessions/repo/session/TaskAgent/NestedAgent.jsonl",
            "sessions/repo/session/__advisor.jsonl",
            "sessions/repo/session/btw-history/side.jsonl",
            "sessions/repo/__advisor.review.jsonl",
            "sessions/repo/__advisor.jsonl.gz",
        ];
        for relative in helpers {
            let helper = s.root.join(relative);
            std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
            // No decoding should occur, even for an unreadable helper archive.
            std::fs::write(&helper, &body).unwrap();
            assert!(readers::read(&s, &helper, &cancel).unwrap().is_empty());
        }
        let candidates = readers::candidates(&s, &cancel).unwrap();
        assert_eq!(candidates.len(), 2);
        let mut library = Library::open(&tmp.path().join(format!("{kind}.sqlite"))).unwrap();
        let report = library.refresh(&[s], &cancel);
        assert!(report.errors.is_empty());
        assert_eq!(report.indexed, 2);
        let chats = library.search("btw side", 10, &cancel).unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].binding.session_id, "branched");
        assert_eq!(chats[0].binding.resume_id, branch.to_string_lossy());
        assert!(chats[0].resumable);
    }
}

#[test]
fn refreshing_an_old_index_removes_helper_hits_and_fts_without_touching_files() {
    let tmp = tempfile::tempdir().unwrap();
    let s = source(tmp.path(), "omp");
    let main = fixture(&s, tmp.path());
    let cancel = AtomicBool::new(false);
    let mut helper = readers::read(&s, &main, &cancel).unwrap().remove(0);
    let path = s.root.join("sessions/repo/session/SideAgent.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = std::fs::read(&main).unwrap();
    std::fs::write(&path, &body).unwrap();
    helper.binding.session_id = "helper".into();
    helper.binding.resume_id = path.to_string_lossy().into_owned();
    helper.key = serde_json::to_string(&(s.key(), "helper")).unwrap();
    helper.title = "stale auxiliary transcript".into();
    let key = serde_json::to_string(&(s.key(), &path)).unwrap();
    let mut library = Library::open(&tmp.path().join("index.sqlite")).unwrap();
    library
        .replace(&key, "legacy-reader", &[helper.clone()])
        .unwrap();
    assert_eq!(
        library
            .search("stale auxiliary", 10, &cancel)
            .unwrap()
            .len(),
        1
    );
    // Cancellation must not remove previous results as a side effect.
    library.refresh(std::slice::from_ref(&s), &AtomicBool::new(true));
    assert_eq!(
        library
            .search("stale auxiliary", 10, &cancel)
            .unwrap()
            .len(),
        1
    );
    let report = library.refresh(std::slice::from_ref(&s), &cancel);
    assert!(report.errors.is_empty());
    assert!(library
        .search("stale auxiliary", 10, &cancel)
        .unwrap()
        .is_empty());
    assert_eq!(library.search("leopard", 10, &cancel).unwrap().len(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), body);
    assert_eq!(
        library
            .conn
            .query_row(
                "SELECT count(*) FROM chat_fts WHERE key=?1",
                [&helper.key],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert!(refresh_chat(&helper).is_err());
    assert_eq!(library.refresh(&[s], &cancel).unchanged, 1);
}
