//! Local, read-only provider history discovery. The index is disposable; provider
//! transcripts and native conversation bindings remain authoritative.
pub(crate) mod readers;

use crate::{accounts, provider::Kind, store::Store, transcript::Transcript};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Source {
    pub harness: String,
    pub root: PathBuf,
    pub account: String,
    pub label: String,
}
impl Source {
    pub fn key(&self) -> String {
        serde_json::to_string(&(&self.harness, &self.root)).unwrap()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub id: Option<String>,
    pub role: String,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Binding {
    pub source: Source,
    pub session_id: String,
    pub resume_id: String,
    pub resumable: bool,
}
impl Binding {
    pub fn same_session(&self, other: &Self) -> bool {
        self.source.key() == other.source.key() && self.session_id == other.session_id
    }

    pub fn profile(&self) -> accounts::Profile {
        if self.source.account == accounts::DEFAULT {
            return accounts::Profile::default();
        }
        let path = &self.source.root;
        let root = path
            .parent()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n == self.source.harness.as_str())
            })
            .and_then(Path::parent)
            .filter(|p| p.file_name().is_some_and(|n| n == "provider-accounts"))
            .and_then(Path::parent);
        match (Kind::parse(&self.source.harness), root) {
            (Some(kind), Some(root))
                if accounts::supports_profiles(kind)
                    && path
                        .file_name()
                        .is_some_and(|n| n == self.source.account.as_str()) =>
            {
                accounts::Profile::new(&self.source.account, root)
            }
            _ => accounts::Profile::default(),
        }
    }
    pub fn matches_native(
        &self,
        session: &crate::store::Session,
        settings: &crate::agent::Settings,
    ) -> bool {
        if session.provider != self.source.harness
            || !session
                .provider_id
                .as_deref()
                .is_some_and(|id| id == self.session_id || id == self.resume_id)
        {
            return false;
        }
        if let Some(saved) = &settings.external_session {
            return self.same_session(saved);
        }
        let root = match self.source.harness.as_str() {
            "claude" | "codex" => {
                Kind::parse(&self.source.harness).and_then(|kind| settings.account.home(kind).ok())
            }
            "omp" | "pi" => settings
                .environment
                .get("PI_CODING_AGENT_DIR")
                .map(PathBuf::from)
                .or_else(|| {
                    if self.source.harness == "omp" {
                        std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from)
                    } else {
                        std::env::var_os("PI_AGENT_DIR").map(PathBuf::from)
                    }
                })
                .or_else(|| {
                    accounts::home().map(|h| {
                        h.join(if self.source.harness == "omp" {
                            ".omp/agent"
                        } else {
                            ".pi/agent"
                        })
                    })
                }),
            "opencode" => std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| accounts::home().map(|h| h.join(".local/share")))
                .map(|p| p.join("opencode")),
            _ => None,
        };
        root.is_some_and(|p| p.canonicalize().unwrap_or(p) == self.source.root)
    }
    pub fn environment(&self) -> Option<(&'static str, &Path)> {
        Some((
            match self.source.harness.as_str() {
                "omp" | "pi" => "PI_CODING_AGENT_DIR",
                "claude" => "CLAUDE_CONFIG_DIR",
                "codex" => "CODEX_HOME",
                "cursor" => "CURSOR_CONFIG_DIR",
                // OpenCode's root is its data directory, not its config directory.
                _ => return None,
            },
            &self.source.root,
        ))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Chat {
    pub key: String,
    pub binding: Binding,
    pub title: String,
    pub cwd: String,
    pub model: Option<String>,
    pub updated_at: u64,
    pub entries: Vec<Entry>,
    /// IDE-only histories may be searchable without an exact CLI resume route.
    pub resumable: bool,
}
impl Chat {
    pub fn body(&self) -> String {
        self.entries
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn transcript(&self) -> Transcript {
        let mut t = Transcript::default();
        for e in &self.entries {
            t.begin(&e.role);
            t.append(&e.text);
        }
        t
    }
    pub fn kind(&self) -> Result<Kind, String> {
        Kind::parse(&self.binding.source.harness)
            .ok_or_else(|| "Unsupported history provider".into())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FolderFilter {
    #[default]
    All,
    Exact(String),
    Prefix(String),
    Any(Vec<String>),
}
impl FolderFilter {
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }
    pub fn matches(&self, cwd: &str) -> bool {
        match self {
            Self::All => true,
            Self::Exact(path) => cwd == path,
            Self::Prefix(prefix) => Self::matches_prefix(prefix, cwd),
            Self::Any(prefixes) => prefixes.iter().any(|p| Self::matches_prefix(p, cwd)),
        }
    }
    fn matches_prefix(prefix: &str, cwd: &str) -> bool {
        let p = prefix.trim_end_matches(['/', '\\']);
        let c = cwd.trim_end_matches(['/', '\\']);
        if p.is_empty() {
            return true;
        }
        if c == p {
            return true;
        }
        if let Some(rest) = c.strip_prefix(p) {
            return rest.starts_with('/') || rest.starts_with('\\');
        }
        false
    }
}
#[derive(Default)]
pub struct Report {
    pub indexed: usize,
    pub unchanged: usize,
    pub errors: Vec<String>,
}
pub struct Library {
    conn: Connection,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
impl Library {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        #[cfg(unix)]
        if path != Path::new(":memory:") {
            use std::os::unix::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
            {
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(err(e)),
            }
        }
        let mut conn = Connection::open(path).map_err(err)?;
        conn.busy_timeout(std::time::Duration::from_secs(3))
            .map_err(err)?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(err)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if version < 2 {
            // Indexing, searching and folder listing start concurrently. Hold
            // one transaction and recheck after taking the lock so a second
            // opener cannot drop an index another worker has just populated.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(err)?;
            let version: i64 = tx
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .map_err(err)?;
            if version < 2 {
                tx.execute_batch(
                "DROP TABLE IF EXISTS chat_fts;
                 DROP TABLE IF EXISTS chats;
                 DROP TABLE IF EXISTS sources;
                 CREATE TABLE sources(key TEXT PRIMARY KEY, version TEXT NOT NULL);
                 CREATE TABLE chats(key TEXT PRIMARY KEY, source TEXT NOT NULL, cwd TEXT NOT NULL, payload TEXT NOT NULL, updated INTEGER NOT NULL);
                 CREATE INDEX idx_chats_cwd ON chats(cwd);
                 CREATE INDEX idx_chats_updated ON chats(updated);
                 CREATE VIRTUAL TABLE chat_fts USING fts5(key UNINDEXED,title,body);
                 PRAGMA user_version = 2;",
            )
            .map_err(err)?;
            }
            tx.commit().map_err(err)?;
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS sources(key TEXT PRIMARY KEY, version TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS chats(key TEXT PRIMARY KEY, source TEXT NOT NULL, cwd TEXT NOT NULL, payload TEXT NOT NULL, updated INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS idx_chats_cwd ON chats(cwd);
             CREATE INDEX IF NOT EXISTS idx_chats_updated ON chats(updated);
             CREATE VIRTUAL TABLE IF NOT EXISTS chat_fts USING fts5(key UNINDEXED,title,body);",
        )
        .map_err(err)?;
        Ok(Self { conn })
    }
    /// File fingerprints avoid re-reading unchanged transcripts. A failed or
    /// cancelled source scan never removes its previously indexed sessions.
    pub fn refresh(&mut self, sources: &[Source], cancel: &AtomicBool) -> Report {
        let mut report = Report::default();
        let configured = sources.iter().map(Source::key).collect::<HashSet<_>>();
        if !cancel.load(Ordering::Acquire) {
            for key in self.keys().unwrap_or_default() {
                if let Ok((source, _)) = serde_json::from_str::<(String, PathBuf)>(&key) {
                    if !configured.contains(&source) {
                        if let Err(e) = self.remove(&key) {
                            report.errors.push(e);
                        }
                    }
                }
            }
        }

        for source in sources {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let source_key = source.key();

            if source.harness == "antigravity" {
                match readers::acp_list(source, cancel) {
                    Ok(chats) => {
                        let mut seen = HashSet::new();
                        let mut complete = !cancel.load(Ordering::Acquire);
                        for chat in chats {
                            let key = serde_json::to_string(&(
                                &source_key,
                                &format!("acp:{}", chat.binding.session_id),
                            ))
                            .unwrap();
                            seen.insert(key.clone());
                            let version = format!("{}:{}", chat.updated_at, chat.title);
                            let old: Option<String> = self
                                .conn
                                .query_row(
                                    "SELECT version FROM sources WHERE key=?1",
                                    [&key],
                                    |r| r.get(0),
                                )
                                .ok();
                            if old.as_deref() == Some(&version) {
                                report.unchanged += 1;
                                continue;
                            }
                            match self.replace(&key, &version, std::slice::from_ref(&chat)) {
                                Ok(n) => report.indexed += n,
                                Err(e) => {
                                    complete = false;
                                    report.errors.push(format!("{}: {e}", source.label));
                                }
                            }
                        }
                        if complete {
                            let keys = self.keys().unwrap_or_default();
                            let prefix =
                                format!("[{},", serde_json::to_string(&source_key).unwrap());
                            for key in keys
                                .into_iter()
                                .filter(|k| k.starts_with(&prefix) && !seen.contains(k))
                            {
                                if let Err(e) = self.remove(&key) {
                                    report.errors.push(e);
                                }
                            }
                        }
                    }
                    Err(e) => report.errors.push(format!("{}: {e}", source.label)),
                }
                continue;
            }

            match readers::candidates(source, cancel) {
                Err(e) => report.errors.push(format!("{}: {e}", source.label)),
                Ok(candidates) => {
                    let mut seen = HashSet::new();
                    let mut complete = true;
                    for (path, version) in candidates {
                        if cancel.load(Ordering::Acquire) {
                            complete = false;
                            break;
                        }
                        let key = serde_json::to_string(&(&source_key, &path)).unwrap();
                        seen.insert(key.clone());
                        let old: Option<String> = self
                            .conn
                            .query_row("SELECT version FROM sources WHERE key=?1", [&key], |r| {
                                r.get(0)
                            })
                            .ok();
                        if old.as_deref() == Some(&version) {
                            report.unchanged += 1;
                            continue;
                        }
                        match readers::read(source, &path, cancel)
                            .and_then(|chats| self.replace(&key, &version, &chats))
                        {
                            Ok(n) => report.indexed += n,
                            Err(e) => {
                                complete = false;
                                report.errors.push(format!(
                                    "{}: {}: {e}",
                                    source.label,
                                    path.display()
                                ));
                            }
                        }
                    }
                    if complete && !cancel.load(Ordering::Acquire) {
                        let keys = self.keys().unwrap_or_default();
                        for key in keys.into_iter().filter(|k| {
                            k.starts_with(&format!(
                                "[{},",
                                serde_json::to_string(&source_key).unwrap()
                            )) && !seen.contains(k)
                        }) {
                            if let Err(e) = self.remove(&key) {
                                report.errors.push(e);
                            }
                        }
                    }
                }
            }
        }
        report
    }
    pub fn counts(&self) -> Result<Vec<(String, usize)>, String> {
        let mut query=self.conn.prepare("SELECT json_extract(payload,'$.binding.source.harness'),count(*) FROM chats GROUP BY 1").map_err(err)?;
        let values = query
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
            })
            .map_err(err)?;
        values.collect::<Result<Vec<_>, _>>().map_err(err)
    }
    fn keys(&self) -> Result<Vec<String>, String> {
        self.conn
            .prepare("SELECT key FROM sources")
            .map_err(err)?
            .query_map([], |r| r.get(0))
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)
    }
    fn remove(&mut self, source: &str) -> Result<(), String> {
        self.replace(source, "", &[])?;
        self.conn
            .execute("DELETE FROM sources WHERE key=?1", [source])
            .map_err(err)?;
        Ok(())
    }
    fn replace(&mut self, source: &str, version: &str, chats: &[Chat]) -> Result<usize, String> {
        let tx = self.conn.transaction().map_err(err)?;
        tx.execute(
            "DELETE FROM chat_fts WHERE key IN (SELECT key FROM chats WHERE source=?1)",
            [source],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM chats WHERE source=?1", [source])
            .map_err(err)?;
        for chat in chats {
            // A provider can expose the same session through a DB and a rollout.
            tx.execute("DELETE FROM chat_fts WHERE key=?1", [&chat.key])
                .map_err(err)?;
            tx.execute(
                "INSERT OR REPLACE INTO chats VALUES(?1,?2,?3,?4,?5)",
                params![
                    chat.key,
                    source,
                    chat.cwd,
                    serde_json::to_string(chat).map_err(err)?,
                    chat.updated_at.min(i64::MAX as u64) as i64
                ],
            )
            .map_err(err)?;
            tx.execute(
                "INSERT INTO chat_fts VALUES(?1,?2,?3)",
                params![chat.key, chat.title, chat.body()],
            )
            .map_err(err)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO sources VALUES(?1,?2)",
            params![source, version],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(chats.len())
    }
    /// Terms are quoted, so ordinary punctuation cannot become an FTS operator.
    /// Filters: harness:omp account:default project:api after:2026-01-01.
    pub fn folder_counts(&self, cancel: &AtomicBool) -> Result<Vec<(String, usize)>, String> {
        if cancel.load(Ordering::Acquire) {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT cwd, count(*) FROM chats WHERE cwd != '' GROUP BY cwd ORDER BY count(*) DESC, cwd ASC")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            out.push(row.map_err(err)?);
        }
        Ok(out)
    }
    pub fn folders(&self) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT cwd FROM chats WHERE cwd != '' ORDER BY cwd")
            .map_err(err)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(err)?);
        }
        Ok(out)
    }
    /// Terms are quoted, so ordinary punctuation cannot become an FTS operator.
    /// Filters: harness:omp account:default project:api after:2026-01-01.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<Chat>, String> {
        self.search_filtered(query, None, limit, cancel)
    }
    pub fn search_filtered(
        &self,
        query: &str,
        folder: Option<&FolderFilter>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<Chat>, String> {
        let mut terms = Vec::new();
        let mut filters = HashMap::new();
        for word in query.split_whitespace() {
            if let Some((k, v)) = word.split_once(':').filter(|(k, _)| {
                matches!(*k, "harness" | "account" | "project" | "after" | "before")
            }) {
                filters.insert(k, v.to_lowercase());
            } else {
                terms.push(format!("\"{}\"*", word.replace('"', "\"\"")));
            }
        }
        let fts = terms.join(" AND ");
        let mut where_clauses = Vec::new();
        let mut sql_params: Vec<rusqlite::types::Value> = Vec::new();

        if !fts.is_empty() {
            where_clauses.push("chat_fts MATCH ?".to_string());
            sql_params.push(rusqlite::types::Value::Text(fts.clone()));
        }

        if let Some(folder_filter) = folder {
            match folder_filter {
                FolderFilter::All => {}
                FolderFilter::Exact(path) => {
                    where_clauses.push("c.cwd = ?".to_string());
                    sql_params.push(rusqlite::types::Value::Text(path.clone()));
                }
                FolderFilter::Prefix(prefix) => {
                    let clean = prefix.trim_end_matches(['/', '\\']).to_string();
                    if !clean.is_empty() {
                        where_clauses.push(
                            "(c.cwd = ? OR c.cwd LIKE ? || '/%' OR c.cwd LIKE ? || '\\%')"
                                .to_string(),
                        );
                        sql_params.push(rusqlite::types::Value::Text(clean.clone()));
                        sql_params.push(rusqlite::types::Value::Text(clean.clone()));
                        sql_params.push(rusqlite::types::Value::Text(clean));
                    }
                }
                FolderFilter::Any(prefixes) => {
                    let mut sub_clauses = Vec::new();
                    for prefix in prefixes {
                        let clean = prefix.trim_end_matches(['/', '\\']).to_string();
                        if !clean.is_empty() {
                            sub_clauses.push(
                                "(c.cwd = ? OR c.cwd LIKE ? || '/%' OR c.cwd LIKE ? || '\\%')",
                            );
                            sql_params.push(rusqlite::types::Value::Text(clean.clone()));
                            sql_params.push(rusqlite::types::Value::Text(clean.clone()));
                            sql_params.push(rusqlite::types::Value::Text(clean));
                        }
                    }
                    if !sub_clauses.is_empty() {
                        where_clauses.push(format!("({})", sub_clauses.join(" OR ")));
                    }
                }
            }
        }

        let where_part = if where_clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", where_clauses.join(" AND "))
        };

        let sql = if fts.is_empty() {
            format!("SELECT c.payload FROM chats c {where_part} ORDER BY c.updated DESC, c.key")
        } else {
            format!(
                "SELECT c.payload FROM chats c JOIN chat_fts f ON c.key=f.key {where_part} ORDER BY bm25(chat_fts), c.updated DESC, c.key"
            )
        };

        let mut stmt = self.conn.prepare(&sql).map_err(err)?;
        let mut rows = stmt
            .query(rusqlite::params_from_iter(sql_params.iter()))
            .map_err(err)?;
        let mut out = Vec::new();
        while !cancel.load(Ordering::Acquire) {
            let Some(row) = rows.next().map_err(err)? else {
                break;
            };
            let chat: Chat =
                serde_json::from_str(&row.get::<_, String>(0).map_err(err)?).map_err(err)?;
            if let Some(f) = folder {
                if !f.matches(&chat.cwd) {
                    continue;
                }
            }
            if filters.iter().all(|(k, v)| match *k {
                "harness" => chat.binding.source.harness == *v,
                "account" => {
                    chat.binding.source.account.to_lowercase().contains(v)
                        || chat.binding.source.label.to_lowercase().contains(v)
                }
                "project" => chat.cwd.to_lowercase().contains(v),
                "after" | "before" => chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .is_some_and(|d| {
                        if *k == "after" {
                            chat.updated_at >= d.and_utc().timestamp_millis() as u64
                        } else {
                            chat.updated_at < d.and_utc().timestamp_millis() as u64
                        }
                    }),
                _ => true,
            }) {
                out.push(chat);
                if out.len() >= limit.clamp(1, 200) {
                    break;
                }
            }
        }
        Ok(out)
    }
}

pub fn source_db(path: &Path) -> Result<Connection, String> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
    c.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(err)?;
    c.execute_batch("BEGIN;").map_err(err)?;
    Ok(c)
}
pub fn default_sources(store: &Store) -> Result<Vec<Source>, String> {
    if !store.has_persistent_store() {
        return Ok(Vec::new());
    }
    let home = accounts::home().ok_or("Home directory unavailable")?;
    let root = store.discovery_data_dir();
    let book = store.provider_accounts()?;
    let mut sources = Vec::new();
    for kind in [Kind::Claude, Kind::Codex] {
        for account in book.list(kind) {
            let profile = accounts::Profile::new(&account.id, &root);
            sources.push(Source {
                harness: kind.id().into(),
                root: profile.home(kind)?,
                account: account.id,
                label: format!("{} / {}", kind.label(), account.label),
            });
        }
    }
    for (kind, var, path) in [
        ("omp", "PI_CODING_AGENT_DIR", home.join(".omp/agent")),
        ("pi", "PI_AGENT_DIR", home.join(".pi/agent")),
        (
            "opencode",
            "OPENCODE_DATA_DIR",
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/share"))
                .join("opencode"),
        ),
        ("cursor", "CURSOR_CONFIG_DIR", home.join(".cursor")),
        ("kiro", "KIRO_HOME", home.join(".kiro")),
        (
            "antigravity",
            "AGY_BINARY",
            crate::provider::resolve(crate::provider::Kind::Antigravity)
                .unwrap_or_else(|| home.join(".local/bin/agy")),
        ),
    ] {
        sources.push(Source {
            harness: kind.into(),
            root: std::env::var_os(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or(path),
            account: accounts::DEFAULT.into(),
            label: kind.into(),
        });
    }
    // Development builds must also find histories belonging to installed
    // MonoCode accounts. Read directory identities, never credential files.
    if let Some(installed) = crate::store::monocode_database().parent() {
        for kind in [Kind::Claude, Kind::Codex] {
            if let Ok(dirs) = std::fs::read_dir(installed.join("provider-accounts").join(kind.id()))
            {
                for dir in dirs.flatten() {
                    let id = dir.file_name().to_string_lossy().into_owned();
                    if accounts::validate_id(&id).is_ok()
                        && dir.file_type().is_ok_and(|t| t.is_dir())
                    {
                        sources.push(Source {
                            harness: kind.id().into(),
                            root: dir.path(),
                            account: id.clone(),
                            label: format!("{} / {id}", kind.label()),
                        });
                    }
                }
            }
        }
    }
    for base in [
        home.join(".omp/profiles"),
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("omp/profiles"),
    ] {
        if let Ok(dirs) = std::fs::read_dir(base) {
            for dir in dirs.flatten() {
                if dir.file_type().is_ok_and(|t| t.is_dir()) {
                    let name = dir.file_name().to_string_lossy().into_owned();
                    sources.push(Source {
                        harness: "omp".into(),
                        root: dir.path().join("agent"),
                        account: name.clone(),
                        label: format!("OMP / {name}"),
                    });
                }
            }
        }
    }
    let cursor_ide = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Cursor")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"))
            .join("Cursor")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("Cursor")
    };
    sources.push(Source {
        harness: "cursor".into(),
        root: cursor_ide,
        account: "ide".into(),
        label: "Cursor IDE (preview)".into(),
    });
    if let Some(raw) = store.setting("session-discovery:sources")? {
        sources.extend(serde_json::from_str::<Vec<Source>>(&raw).map_err(err)?);
    }
    sources.retain(|s| s.root.is_absolute());
    for s in &mut sources {
        if let Ok(p) = s.root.canonicalize() {
            s.root = p;
        }
    }
    let mut seen = HashSet::new();
    sources.retain(|s| seen.insert(s.key()));
    Ok(sources)
}

/// Import only on explicit open. Never overwrite an existing native transcript:
/// it may contain active/unsaved work. Reopening reuses its exact binding.
pub fn open_chat(store: &mut Store, chat: &Chat) -> Result<crate::store::Session, String> {
    if chat.resumable && !Path::new(&chat.cwd).is_dir() {
        return Err(format!("Project folder is unavailable: {}", chat.cwd));
    }
    let kind = chat.kind()?;
    for s in store.sessions()? {
        if s.provider != kind.id()
            || !s
                .provider_id
                .as_deref()
                .is_some_and(|id| id == chat.binding.session_id || id == chat.binding.resume_id)
        {
            continue;
        }
        let mut settings = store.agent_settings(s.id)?.unwrap_or_default();
        if chat.binding.matches_native(&s, &settings) {
            if settings.external_session.is_none() {
                settings.external_session = Some(chat.binding.clone());
                store.save_agent_settings(s.id, &settings)?;
                store.save_setting(&format!("external-origin:{}", s.id), &chat.key)?;
            }
            if let Some(raw) = store.setting(&format!("external-entries:{}", s.id))? {
                let old: Vec<Entry> = serde_json::from_str(&raw).map_err(err)?;
                let mut prior = chat.clone();
                prior.entries = old.clone();
                let before = prior.transcript();
                let current = store.load(s.id)?;
                let unchanged = current
                    .rows
                    .iter()
                    .map(|r| (&r.role, &r.text, r.first))
                    .eq(before.rows.iter().map(|r| (&r.role, &r.text, r.first)));
                if unchanged && chat.entries.starts_with(&old) && chat.entries.len() > old.len() {
                    let rows = chat.transcript().rows;
                    store.write_rows(s.id, before.rows.len(), &rows[before.rows.len()..])?;
                    store.save_setting(
                        &format!("external-entries:{}", s.id),
                        &serde_json::to_string(&chat.entries).map_err(err)?,
                    )?;
                }
            }
            return Ok(s);
        }
    }
    let cwd = if chat.cwd.is_empty() {
        chat.binding.source.root.to_string_lossy().into_owned()
    } else {
        chat.cwd.clone()
    };
    let s = store.create(kind.id(), &cwd)?;
    let mut settings = crate::agent::Settings {
        model: chat.model.clone(),
        external_session: Some(chat.binding.clone()),
        ..Default::default()
    };
    settings.account = chat.binding.profile();
    let result = (|| {
        store.write_rows(s.id, 0, &chat.transcript().rows)?;
        store.provider_id(s.id, &chat.binding.resume_id)?;
        store.title(s.id, &chat.title)?;
        store.save_agent_settings(s.id, &settings)?;
        store.save_setting(&format!("external-origin:{}", s.id), &chat.key)?;
        store.save_setting(
            &format!("external-entries:{}", s.id),
            &serde_json::to_string(&chat.entries).map_err(err)?,
        )?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = store.delete(s.id);
        return Err(e);
    }
    store
        .sessions()?
        .into_iter()
        .find(|c| c.id == s.id)
        .ok_or("Imported session unavailable".into())
}

pub fn refresh_chat(chat: &Chat) -> Result<Chat, String> {
    let flag = AtomicBool::new(false);
    let source = &chat.binding.source;
    let candidates = readers::candidates(source, &flag)?;
    let path_hint = if matches!(source.harness.as_str(), "omp" | "pi")
        && Path::new(&chat.binding.resume_id).is_absolute()
    {
        Some(PathBuf::from(&chat.binding.resume_id))
    } else {
        None
    };
    for (path, _) in candidates {
        if path_hint.as_ref().is_some_and(|hint| *hint != path) {
            continue;
        }
        for fresh in readers::read(source, &path, &flag)? {
            if fresh.key == chat.key {
                return Ok(fresh);
            }
        }
    }
    Err("The original provider history no longer exists; no new chat was created".into())
}

/// Inspect a saved child transcript without indexing it as an ordinary chat.
pub fn preview_auxiliary(source: &Source, path: &Path) -> Result<Chat, String> {
    if !matches!(source.harness.as_str(), "omp" | "pi" | "claude" | "codex") {
        return Err("This provider does not expose readable saved child transcripts".into());
    }
    let root = source.root.canonicalize().map_err(err)?;
    let path = path.canonicalize().map_err(err)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !path.starts_with(&root)
        || !(name.ends_with(".jsonl")
            || name.ends_with(".jsonl.gz")
            || name.ends_with(".jsonl.zst"))
    {
        return Err("The child transcript must be a JSONL file inside its provider home".into());
    }
    readers::auxiliary(source, &path, &AtomicBool::new(false))?
        .ok_or("No readable child messages were saved".into())
}

#[cfg(test)]
mod tests;
