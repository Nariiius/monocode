//! Profile-local context provenance and request diagnostics. Provider-owned
//! context is never presented as inspected when the harness has not reported it.
mod cache;
use crate::{
    agent::{Settings, TurnMetrics},
    mono::memory::redact as redact_known,
    provider::{Event, Request},
};
pub use cache::{cache_evidence, record_cache_frame, record_cache_mode, record_cache_model};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
fn redact(text: &str) -> String {
    static QUOTED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)("[^"\n]*(?:password|secret|token|api[_-]?key|authorization|cookie)[^"\n]*"\s*:\s*)"(?:\\.|[^"\\])*""#).unwrap()
    });
    QUOTED
        .replace_all(&redact_known(text), "${1}\"[redacted]\"")
        .into_owned()
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunContext {
    pub root: PathBuf,
    pub session: Option<i64>,
    pub lane: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub related_memory_limit: usize,
    pub instruction_files: BTreeMap<String, Vec<PathBuf>>,
    pub pinned_memories: Vec<PathBuf>,
    pub hidden_memories: Vec<PathBuf>,
    pub idle_compact_minutes: Option<u32>,
    pub compact_threshold_percent: u32,
    pub cache_retention_seconds: Option<u64>,
    pub pinned_balance: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artifact {
    pub kind: String,
    #[serde(serialize_with = "serialize_path")]
    pub path: PathBuf,
    pub scope: String,
    pub evidence: String,
    pub text: String,
    pub revision: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub artifacts: Vec<Artifact>,
    pub config: BTreeMap<String, Value>,
    pub config_sources: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub memory_health: Vec<String>,
    pub maintenance: MaintenanceReport,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MaintenanceReport {
    pub compactions: Vec<HistoryEvidence>,
    pub repeated_outputs: Vec<HistoryEvidence>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEvidence {
    pub row: usize,
    pub revision: String,
    pub label: String,
    pub excerpt: String,
    pub count: usize,
}
pub fn inspect_maintenance(rows: &[crate::transcript::Row]) -> MaintenanceReport {
    let mut out = MaintenanceReport::default();
    let mut groups: BTreeMap<String, HistoryEvidence> = BTreeMap::new();
    for (row, source) in rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.role == "tool")
    {
        let Ok(tool) = serde_json::from_str::<crate::tool::ToolCall>(&source.text) else {
            continue;
        };
        let evidence = HistoryEvidence {
            row,
            revision: digest(source.text.as_bytes()),
            label: format!("{} · {:?}", tool.name, tool.state),
            excerpt: redact(&tool.output).chars().take(1600).collect(),
            count: 1,
        };
        if tool.is_compaction() {
            out.compactions.push(evidence)
        } else if !tool.output.trim().is_empty() {
            let key = digest(format!("{}\n{}", tool.name, tool.output).as_bytes());
            groups
                .entry(key)
                .and_modify(|e| e.count += 1)
                .or_insert(evidence);
        }
    }
    out.repeated_outputs = groups.into_values().filter(|e| e.count > 1).collect();
    out
}
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn serialize_path<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.to_string_lossy())
}
fn read_text(path: &Path, limit: u64) -> Result<String, String> {
    use std::io::Read;
    if !std::fs::metadata(path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Not a regular document within the inspection size limit".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A file can be replaced after metadata. Nonblocking open also keeps
        // a newly substituted FIFO from parking the provider worker forever.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err("Not a regular document within the inspection size limit".into());
    }
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > limit {
        return Err("Document exceeded the inspection size limit while reading".into());
    }
    Ok(text)
}
fn database(root: &Path) -> Result<Connection, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let db = Connection::open(root.join("diagnostics.sqlite")).map_err(|e| e.to_string())?;
    db.busy_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS requests(id TEXT PRIMARY KEY, session INTEGER, lane TEXT NOT NULL, provider TEXT NOT NULL, model TEXT, effort TEXT, started INTEGER NOT NULL, finished INTEGER, state TEXT NOT NULL, data TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS requests_time ON requests(started DESC);
        CREATE INDEX IF NOT EXISTS requests_lane ON requests(session,lane,provider,started DESC);
        CREATE TABLE IF NOT EXISTS policies(scope TEXT PRIMARY KEY, data TEXT NOT NULL);").map_err(|e|e.to_string())?;
    Ok(db)
}
pub fn policy(root: &Path, cwd: &Path) -> Result<Policy, String> {
    use rusqlite::OptionalExtension;
    let text: Option<String> = database(root)?
        .query_row(
            "SELECT data FROM policies WHERE scope=?1",
            [cwd.to_string_lossy().as_ref()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    text.map(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        .unwrap_or_else(|| Ok(Policy::default()))
}
pub fn save_policy(root: &Path, cwd: &Path, policy: &Policy) -> Result<(), String> {
    if policy
        .idle_compact_minutes
        .is_some_and(|m| !(1..=1440).contains(&m))
    {
        return Err("Idle compaction must be between 1 minute and 24 hours".into());
    }
    database(root)?.execute("INSERT INTO policies VALUES(?1,?2) ON CONFLICT(scope) DO UPDATE SET data=excluded.data",params![cwd.to_string_lossy(),serde_json::to_string(policy).map_err(|e|e.to_string())?]).map_err(|e|e.to_string())?;
    Ok(())
}
/// Apply the user's changes against the latest project policy. Two open
/// inspectors may start with the same snapshot; unrelated edits and added
/// memory paths must survive either save order.
pub fn patch_policy(
    root: &Path,
    cwd: &Path,
    before: &Policy,
    after: &Policy,
) -> Result<Policy, String> {
    use rusqlite::OptionalExtension;
    fn merge(current: &mut Value, before: &Value, after: &Value) {
        if before == after {
            return;
        }
        if let (Some(old), Some(new)) = (before.as_object(), after.as_object()) {
            if !current.is_object() {
                *current = json!({});
            }
            let output = current.as_object_mut().unwrap();
            for key in old.keys().chain(new.keys()) {
                if old.get(key) == new.get(key) {
                    continue;
                }
                if let Some(value) = new.get(key) {
                    merge(
                        output.entry(key.clone()).or_insert(Value::Null),
                        old.get(key).unwrap_or(&Value::Null),
                        value,
                    );
                } else {
                    output.remove(key);
                }
            }
        } else if let (Some(old), Some(new)) = (before.as_array(), after.as_array()) {
            if !current.is_array() {
                *current = json!([]);
            }
            let output = current.as_array_mut().unwrap();
            output.retain(|value| !old.contains(value) || new.contains(value));
            for value in new {
                if !old.contains(value) && !output.contains(value) {
                    output.push(value.clone());
                }
            }
        } else {
            *current = after.clone();
        }
    }
    let mut db = database(root)?;
    let transaction = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let stored: Option<String> = transaction
        .query_row(
            "SELECT data FROM policies WHERE scope=?1",
            [cwd.to_string_lossy()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let mut current = stored
        .map(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()))
        .transpose()?
        .unwrap_or(serde_json::to_value(Policy::default()).map_err(|e| e.to_string())?);
    merge(
        &mut current,
        &serde_json::to_value(before).map_err(|e| e.to_string())?,
        &serde_json::to_value(after).map_err(|e| e.to_string())?,
    );
    let result: Policy = serde_json::from_value(current.clone()).map_err(|e| e.to_string())?;
    if result
        .idle_compact_minutes
        .is_some_and(|n| !(1..=1440).contains(&n))
    {
        return Err("Idle compaction interval must be between 1 and 1440 minutes".into());
    }
    transaction.execute("INSERT INTO policies VALUES(?1,?2) ON CONFLICT(scope) DO UPDATE SET data=excluded.data",params![cwd.to_string_lossy(),current.to_string()]).map_err(|e|e.to_string())?;
    transaction.commit().map_err(|e| e.to_string())?;
    Ok(result)
}
fn inspect_file(snapshot: &mut Snapshot, path: PathBuf, kind: &str, scope: &str) {
    let Ok(meta) = std::fs::metadata(&path) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    if meta.len() > 256 * 1024 {
        snapshot
            .warnings
            .push(format!("{} exceeds the inspection limit", path.display()));
        return;
    }
    match read_text(&path, 256 * 1024) {
        Ok(raw) => snapshot.artifacts.push(Artifact {
            kind: kind.into(),
            path,
            scope: scope.into(),
            evidence: match kind {
                "instructions" => {
                    "Instruction file. Providers that read it load it on every turn".into()
                }
                "memory" if scope == "pinned" => "Pinned. Included in your next prompts".into(),
                "memory" => "Memory file on disk. Included only when pinned or matched".into(),
                "skill" => "Skill on disk. Loaded only when the agent uses it".into(),
                _ => "Available on disk; provider loading is not reported".into(),
            },
            revision: digest(raw.as_bytes()),
            text: redact(&raw),
        }),
        Err(e) => snapshot.warnings.push(format!("{}: {e}", path.display())),
    }
}
fn flatten(value: &Value, prefix: &str, scope: &str, out: &mut Snapshot) {
    if let Some(map) = value.as_object() {
        for (k, v) in map {
            let key = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            flatten(v, &key, scope, out)
        }
    } else {
        out.config.insert(prefix.into(), redact_value(value));
        out.config_sources.insert(prefix.into(), scope.into());
    }
}
pub fn add_configuration(snapshot: &mut Snapshot, prefix: &str, source: &str, value: &Value) {
    flatten(&redact_value(value), prefix, source, snapshot);
}
pub fn inspect(cwd: &Path, home: Option<&Path>, settings: &Settings, root: &Path) -> Snapshot {
    let mut out = Snapshot::default();
    let mut layers = Vec::new();
    for path in &settings.attachments {
        let text = std::fs::metadata(path)
            .map(|m| format!("{} bytes", m.len()))
            .unwrap_or_else(|e| format!("Unavailable: {e}"));
        out.artifacts.push(Artifact {
            kind: "attachment".into(),
            path: path.clone(),
            scope: "current message".into(),
            evidence: "Attached to your next message. Sent when you press Send".into(),
            revision: String::new(),
            text,
        });
    }
    if let Some(home) = home {
        layers.push((home.to_path_buf(), "global"));
    }
    let mut ancestors: Vec<_> = cwd.ancestors().collect();
    ancestors.reverse();
    for ancestor in ancestors {
        if ancestor.parent().is_some() {
            layers.push((ancestor.to_path_buf(), "project"));
        }
    }
    for (base, scope) in &layers {
        for name in [
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/CLAUDE.md",
            ".omp/AGENTS.md",
        ] {
            inspect_file(&mut out, base.join(name), "instructions", scope);
        }
        for name in [
            ".codex/config.toml",
            ".claude/settings.json",
            ".claude/settings.local.json",
            ".omp/settings.json",
            ".pi/settings.json",
        ] {
            let path = base.join(name);
            if let Ok(text) = read_text(&path, 256 * 1024) {
                if text.len() > 256 * 1024 {
                    continue;
                }
                let value = if name.ends_with("toml") {
                    toml::from_str::<toml::Value>(&text)
                        .ok()
                        .and_then(|v| serde_json::to_value(v).ok())
                } else {
                    serde_json::from_str(&text).ok()
                };
                if let Some(value) = value {
                    let safe = redact_value(&value);
                    flatten(&safe, name, &path.to_string_lossy(), &mut out);
                    out.artifacts.push(Artifact {
                        kind: "configuration".into(),
                        path,
                        scope: (*scope).into(),
                        evidence:
                            "Parsed configuration on disk; session values are listed separately"
                                .into(),
                        text: serde_json::to_string_pretty(&safe).unwrap_or_default(),
                        revision: digest(text.as_bytes()),
                    });
                } else {
                    out.warnings.push(format!(
                        "{} could not be parsed; raw configuration is excluded",
                        path.display()
                    ));
                }
            }
        }
        for name in [
            "MEMORY.md",
            ".monocode/MEMORY.md",
            ".claude/memory/MEMORY.md",
            ".omp/memory.md",
            ".pi/memory.md",
        ] {
            inspect_file(&mut out, base.join(name), "memory", scope);
        }
    }
    inspect_file(
        &mut out,
        root.join("memory/MEMORY.md"),
        "memory",
        "global · Monocode profile",
    );
    {
        for skill in crate::skills::list_skills_from(cwd, home, None)
            .into_iter()
            .take(500)
        {
            inspect_file(&mut out, skill.path.into(), "skill", &skill.scope)
        }
    }
    if let Ok(policy) = policy(root, cwd) {
        let model = settings.model.as_deref().unwrap_or("*");
        for path in policy
            .instruction_files
            .get("*")
            .into_iter()
            .flatten()
            .chain(policy.instruction_files.get(model).into_iter().flatten())
        {
            inspect_file(
                &mut out,
                path.clone(),
                "routed instructions",
                "Monocode project policy",
            );
        }
        for path in &policy.pinned_memories {
            inspect_file(&mut out, path.clone(), "memory", "pinned");
        }
        out.artifacts
            .retain(|a| !policy.hidden_memories.contains(&a.path));
    }
    if let Ok(value) = serde_json::to_value(settings) {
        flatten(
            &redact_value(&value),
            "session",
            "effective session settings",
            &mut out,
        )
    }
    out.artifacts
        .sort_by(|a, b| (&a.kind, &a.path).cmp(&(&b.kind, &b.path)));
    out.artifacts
        .dedup_by(|a, b| a.path == b.path && a.kind == b.kind);
    let memory_count = out.artifacts.iter().filter(|a| a.kind == "memory").count();
    let mut facts = std::collections::HashSet::new();
    let mut repeated = 0;
    for artifact in out.artifacts.iter().filter(|a| a.kind == "memory") {
        for line in artifact
            .text
            .lines()
            .filter(|line| !line.trim_start().starts_with('#') && line.trim().len() > 12)
        {
            let fact = crate::mono::memory::fact(line).to_lowercase();
            if !fact.is_empty() && !facts.insert(fact) {
                repeated += 1;
            }
        }
    }
    out.memory_health.push(format!(
        "{memory_count} memory documents available · local keyword retrieval"
    ));
    if repeated > 0 {
        out.memory_health.push(format!("{repeated} repeated memory statements; review source documents before removing duplicates"));
    }
    out.warnings.push("Provider-side compaction, retrieval, tool schemas and hidden instructions require harness telemetry; disk presence does not establish active context.".into());
    out
}
pub fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let key = k.to_ascii_lowercase();
                    (
                        k.clone(),
                        if [
                            "password",
                            "secret",
                            "token",
                            "api_key",
                            "apikey",
                            "authorization",
                            "cookie",
                        ]
                        .iter()
                        .any(|secret| key == *secret || key.ends_with(&format!("_{secret}")))
                        {
                            Value::String("[redacted]".into())
                        } else {
                            redact_value(v)
                        },
                    )
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(redact_value).collect()),
        Value::String(s) => Value::String(redact(s)),
        _ => value.clone(),
    }
}
pub fn edit_memory(artifact: &Artifact, replacement: &str) -> Result<(), String> {
    if artifact.kind != "memory" {
        return Err("Only memory documents can be edited here".into());
    }
    if replacement.len() > 256 * 1024 {
        return Err("Memory exceeds 256 KiB".into());
    }
    let path = artifact.path.canonicalize().map_err(|e| e.to_string())?;
    let current = read_text(&path, 256 * 1024)?;
    if digest(current.as_bytes()) != artifact.revision {
        return Err("Memory changed on disk; refresh before saving".into());
    }
    if redact(&current) != current {
        return Err(
            "This memory contains redacted secrets; edit the original file in the editor".into(),
        );
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing parent")?)
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    tmp.write_all(replacement.as_bytes())
        .map_err(|e| e.to_string())?;
    tmp.as_file()
        .set_permissions(
            std::fs::metadata(&path)
                .map_err(|e| e.to_string())?
                .permissions(),
        )
        .map_err(|e| e.to_string())?;
    if digest(read_text(&path, 256 * 1024)?.as_bytes()) != artifact.revision {
        return Err("Memory changed while saving; refresh first".into());
    }
    tmp.persist(&path).map_err(|e| e.to_string())?;
    Ok(())
}
pub fn routed_context(root: &Path, cwd: &Path, model: Option<&str>) -> Result<String, String> {
    routed_context_for(root, cwd, model, "")
}
pub fn routed_context_for(
    root: &Path,
    cwd: &Path,
    model: Option<&str>,
    query: &str,
) -> Result<String, String> {
    routed_packet(root, cwd, model, query).map(|packet| packet.text)
}
#[derive(Clone, Debug, Serialize)]
pub struct ContextSource {
    #[serde(serialize_with = "serialize_path")]
    pub path: PathBuf,
    pub revision: String,
    pub excerpt: String,
    pub reason: String,
}
pub struct ContextPacket {
    pub text: String,
    pub sources: Vec<ContextSource>,
}
pub fn routed_packet(
    root: &Path,
    cwd: &Path,
    model: Option<&str>,
    query: &str,
) -> Result<ContextPacket, String> {
    let policy = policy(root, cwd)?;
    let pinned = policy.pinned_memories.clone();
    let mut paths = policy.pinned_memories;
    if policy.related_memory_limit > 0 && !query.trim().is_empty() {
        paths.extend(
            related_memories(root, cwd, query, policy.related_memory_limit)
                .into_iter()
                .map(|item| item.path),
        );
    }
    paths.retain(|path| !policy.hidden_memories.contains(path));
    paths.extend(
        policy
            .instruction_files
            .get("*")
            .into_iter()
            .flatten()
            .cloned(),
    );
    if let Some(model) = model {
        paths.extend(
            policy
                .instruction_files
                .get(model)
                .into_iter()
                .flatten()
                .cloned(),
        );
    }
    paths.sort();
    paths.dedup();
    let mut text = String::new();
    let mut sources = Vec::new();
    for path in paths {
        let raw = read_text(&path, 64 * 1024).map_err(|e| format!("{}: {e}", path.display()))?;
        let piece = format!("\n[Monocode context: {}]\n{}\n", path.display(), raw);
        if piece.len() + text.len() > 64 * 1024 {
            return Err(
                "Routed context exceeds 64 KiB; remove an instruction file or pinned memory".into(),
            );
        }
        let reason = if pinned.contains(&path) {
            "Pinned memory"
        } else if policy
            .instruction_files
            .values()
            .any(|paths| paths.contains(&path))
        {
            "Model instruction routing"
        } else {
            "Local keyword retrieval"
        };
        sources.push(ContextSource {
            path,
            revision: digest(raw.as_bytes()),
            excerpt: redact(&raw).chars().take(4000).collect(),
            reason: reason.into(),
        });
        text.push_str(&piece);
    }
    Ok(ContextPacket { text, sources })
}
#[derive(Clone, Debug, Serialize)]
pub struct MemoryMatch {
    #[serde(serialize_with = "serialize_path")]
    pub path: PathBuf,
    pub score: usize,
    pub reason: String,
}
pub fn related_memories(root: &Path, cwd: &Path, query: &str, limit: usize) -> Vec<MemoryMatch> {
    let words: std::collections::BTreeSet<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        return vec![];
    }
    let mut paths = vec![root.join("memory/MEMORY.md")];
    for base in cwd.ancestors() {
        if base.parent().is_some() {
            for relative in [
                "MEMORY.md",
                ".monocode/MEMORY.md",
                ".claude/memory/MEMORY.md",
                ".omp/memory.md",
                ".pi/memory.md",
            ] {
                paths.push(base.join(relative));
            }
        }
    }
    let hidden = policy(root, cwd)
        .map(|p| p.hidden_memories)
        .unwrap_or_default();
    paths.sort();
    paths.dedup();
    let mut matches = Vec::new();
    for path in paths {
        if hidden.contains(&path) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > 64 * 1024 {
            continue;
        }
        let Ok(raw) = read_text(&path, 64 * 1024) else {
            continue;
        };
        let raw = raw.to_lowercase();
        let matching: Vec<_> = words
            .iter()
            .filter(|word| raw.contains(word.as_str()))
            .cloned()
            .collect();
        if !matching.is_empty() {
            matches.push(MemoryMatch {
                path,
                score: matching.len(),
                reason: format!("Keyword matches: {}", matching.join(", ")),
            });
        }
    }
    matches.sort_by(|a, b| b.score.cmp(&a.score).then(a.path.cmp(&b.path)));
    matches.truncate(limit.min(10));
    matches
}
pub fn create_memory(root: &Path, cwd: &Path, global: bool) -> Result<Artifact, String> {
    let path = if global {
        root.join("memory/MEMORY.md")
    } else {
        cwd.join(".monocode/MEMORY.md")
    };
    std::fs::create_dir_all(path.parent().ok_or("Missing memory folder")?)
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            file.write_all(b"# Memory\n\n").map_err(|e| e.to_string())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut snapshot = Snapshot::default();
    inspect_file(
        &mut snapshot,
        path,
        "memory",
        if global {
            "global · Monocode profile"
        } else {
            "project"
        },
    );
    snapshot
        .artifacts
        .into_iter()
        .next()
        .ok_or("Memory could not be opened".into())
}
pub struct RequestTrace {
    root: PathBuf,
    id: String,
    started: Instant,
    data: Value,
    first: bool,
}
impl RequestTrace {
    pub fn start(request: &Request) -> Option<Self> {
        let context = request.settings.diagnostics.as_ref()?;
        let id = uuid::Uuid::new_v4().to_string();
        let attachments: Vec<_> = request
            .settings
            .attachments
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let mut data = json!({"cwd":request.cwd.to_string_lossy(),"provider":request.kind.id(),"requested_model":request.model,"prompt_sha256":digest(request.prompt.as_bytes()),"prompt_bytes":request.prompt.len(),"attachments":attachments,"supplied_context":request.settings.supplied_context,"model_settings":redact_value(&json!(request.settings.model_settings)),"status":"running"});
        let db = database(&context.root).ok()?;
        use rusqlite::OptionalExtension;
        let previous=db.query_row("SELECT data,model,effort FROM requests WHERE session IS ?1 AND lane=?2 AND provider=?3 ORDER BY started DESC LIMIT 1",params![context.session,context.lane,request.kind.id()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?))).optional().ok().flatten();
        if let Some((raw, model, effort)) = previous {
            let previous: Value = serde_json::from_str(&raw).unwrap_or_default();
            let mut changes = Vec::new();
            for field in [
                "prompt_sha256",
                "attachments",
                "model_settings",
                "supplied_context",
            ] {
                if previous[field] != data[field] {
                    changes.push(field);
                }
            }
            if model != request.model {
                changes.push("model");
            }
            if effort != request.settings.effort {
                changes.push("effort");
            }
            data["changed_inputs"] = json!(changes);
            data["cache_diagnostic"]=json!("Observed input differences; the provider has not reported whether these invalidated its cache");
        }
        db.execute(
            "INSERT INTO requests VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,'running',?8)",
            params![
                id,
                context.session,
                context.lane,
                request.kind.id(),
                request.model,
                request.settings.effort,
                crate::time::now_ms() as i64,
                data.to_string()
            ],
        )
        .ok()?;
        Some(Self {
            root: context.root.clone(),
            id,
            started: Instant::now(),
            data,
            first: false,
        })
    }
    pub fn observe(&mut self, events: &[Event]) {
        for event in events {
            match event {
                Event::Text(_) | Event::Reasoning(_) if !self.first => {
                    self.first = true;
                    self.data["first_token_ms"] = json!(self.started.elapsed().as_millis() as u64)
                }
                Event::Metrics(metrics) => self.data["metrics"] = json!(metrics),
                Event::Status(status) => self.data["status"] = json!(redact(status)),
                Event::SessionId(id) => self.data["provider_session"] = json!(id),
                Event::Model(model) => self.data["resolved_model"] = json!(model),
                Event::Tool(tool) if tool.is_compaction() => {
                    self.data["compaction"] = json!(format!("{:?}", tool.state))
                }
                Event::Interjection { severity, text, .. } => {
                    self.data["stop_detail"] = json!({"severity":severity,"text":redact(text)})
                }
                _ => {}
            }
        }
    }
    pub fn finish(mut self, result: &Result<(), String>) {
        self.data["latency_ms"] = json!(self.started.elapsed().as_millis() as u64);
        let state = match result {
            Ok(()) => "completed",
            Err(e) if e == "Stopped" => "cancelled",
            Err(_) => "failed",
        };
        if let Err(error) = result {
            self.data["error"] = json!(redact(error));
        }
        let rate = crate::catalog::cached_api_rates().into_iter().find(|rate| {
            self.data["provider"].as_str() == Some(rate.provider.as_str())
                && self.data["resolved_model"]
                    .as_str()
                    .or(self.data["requested_model"].as_str())
                    == Some(rate.model.as_str())
        });
        if let (Some(rate), Ok(metrics)) = (
            rate,
            serde_json::from_value::<TurnMetrics>(self.data["metrics"].clone()),
        ) {
            self.data["estimated_api_cost_usd"] = json!(api_cost(&metrics, &rate.pricing));
            self.data["cost_basis"] = json!(
                "API-equivalent estimate from the cached model catalog; not subscription billing"
            );
        }
        if let Ok(db) = database(&self.root) {
            let _ = db.execute(
                "UPDATE requests SET finished=?2,state=?3,data=?4 WHERE id=?1",
                params![
                    self.id,
                    crate::time::now_ms() as i64,
                    state,
                    self.data.to_string()
                ],
            );
        }
    }
}
pub fn api_cost(
    metrics: &TurnMetrics,
    pricing: &crate::catalog::insights::ModelPricing,
) -> Option<f64> {
    if metrics.other_tokens > 0 {
        return None;
    }
    crate::usage_history::estimate_cost_with_pricing(
        pricing,
        metrics.input_tokens,
        metrics.output_tokens,
        metrics.cache_read_tokens,
        metrics.cache_write_tokens,
    )
    .filter(|cost| cost.is_finite())
}
#[derive(Clone, Debug, Serialize)]
pub struct RequestRow {
    pub id: String,
    pub session: Option<i64>,
    pub lane: String,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub started: u64,
    pub finished: Option<u64>,
    pub state: String,
    pub data: Value,
}
fn request_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RequestRow> {
    Ok(RequestRow {
        id: r.get(0)?,
        session: r.get(1)?,
        lane: r.get(2)?,
        provider: r.get(3)?,
        model: r.get(4)?,
        effort: r.get(5)?,
        started: r.get::<_, i64>(6)?.max(0) as u64,
        finished: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u64),
        state: r.get(8)?,
        data: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or(Value::Null),
    })
}
pub fn latest_request(root: &Path, session: i64, lane: &str) -> Result<Option<RequestRow>, String> {
    use rusqlite::OptionalExtension;
    database(root)?.query_row("SELECT id,session,lane,provider,model,effort,started,finished,state,data FROM requests WHERE session=?1 AND lane=?2 ORDER BY started DESC LIMIT 1",params![session,lane],request_row).optional().map_err(|e|e.to_string())
}
pub fn requests(root: &Path, session: Option<i64>, query: &str) -> Result<Vec<RequestRow>, String> {
    let db = database(root)?;
    let mut sql="SELECT id,session,lane,provider,model,effort,started,finished,state,data FROM requests WHERE (?1 IS NULL OR session=?1)".to_owned();
    let mut parameters = vec![session
        .map(rusqlite::types::Value::Integer)
        .unwrap_or(rusqlite::types::Value::Null)];
    let words = shlex::split(query)
        .unwrap_or_else(|| query.split_whitespace().map(str::to_owned).collect());
    if words.len() > 32 {
        return Err("Use at most 32 search terms".into());
    }
    for word in words {
        let typed = word.split_once(':').and_then(|(key, value)| {
            let column = match key.to_lowercase().as_str() {
                "lane" => "lane",
                "state" => "state",
                "provider" => "provider",
                "model" => "model",
                "effort" => "effort",
                "session" | "tab" => "CAST(session AS TEXT)",
                _ => return None,
            };
            Some((column, value.to_lowercase()))
        });
        if let Some((column, value)) = typed {
            sql.push_str(&format!(" AND LOWER(COALESCE({column},''))=?"));
            parameters.push(value.into());
        } else {
            sql.push_str(" AND LOWER(COALESCE(lane,'')||' '||COALESCE(provider,'')||' '||COALESCE(model,'')||' '||COALESCE(effort,'')||' '||state||' '||COALESCE(CAST(session AS TEXT),'')||' '||data) LIKE ? ESCAPE '\\'");
            parameters.push(
                format!(
                    "%{}%",
                    word.to_lowercase()
                        .replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                )
                .into(),
            );
        }
    }
    sql.push_str(" ORDER BY started DESC LIMIT 2000");
    let mut statement = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(parameters.iter()), request_row)
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let row = row.map_err(|e| e.to_string())?;
        out.push(row)
    }
    Ok(out)
}
pub fn export(root: &Path, cwd: &Path, snapshot: &Snapshot) -> Result<PathBuf, String> {
    let path = root.join(format!(
        "monocode-diagnostics-{}.json",
        uuid::Uuid::new_v4()
    ));
    let data =
        redact_value(&json!({"project":cwd,"context":snapshot,"requests":requests(root,None,"")?}));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    file.write_all(
        serde_json::to_string_pretty(&data)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    Ok(path)
}
pub fn cache_summary(
    metrics: Option<TurnMetrics>,
    last_completed: Option<u64>,
    retention: Option<u64>,
    now: u64,
) -> Value {
    json!({"reported_tokens":metrics,"last_completed":last_completed,"estimated_seconds_remaining":retention.zip(last_completed).map(|(seconds,last)|seconds.saturating_sub(now.saturating_sub(last)/1000)),"retention_source":if retention.is_some(){"configured estimate; provider eviction may occur earlier"}else{"not reported"}})
}
pub fn idle_compaction_due(
    policy: &Policy,
    ratio: Option<f32>,
    last: Option<u64>,
    already: Option<u64>,
    now: u64,
) -> bool {
    let Some(minutes) = policy.idle_compact_minutes else {
        return false;
    };
    let Some(last) = last.filter(|last| Some(*last) != already) else {
        return false;
    };
    (1..=1440).contains(&minutes)
        && ratio.is_some_and(|r| {
            r.is_finite() && r >= policy.compact_threshold_percent.clamp(1, 100) as f32 / 100.
        })
        && now.saturating_sub(last) >= u64::from(minutes) * 60_000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_policy_snapshots_merge_unrelated_settings_and_path_additions() {
        let root = tempfile::tempdir().unwrap();
        let base = Policy::default();
        let mut a = base.clone();
        a.pinned_memories.push("a.md".into());
        patch_policy(root.path(), root.path(), &base, &a).unwrap();
        let mut b = base.clone();
        b.cache_retention_seconds = Some(300);
        b.pinned_memories.push("b.md".into());
        let saved = patch_policy(root.path(), root.path(), &base, &b).unwrap();
        assert_eq!(saved.cache_retention_seconds, Some(300));
        assert_eq!(
            saved.pinned_memories,
            vec![PathBuf::from("a.md"), PathBuf::from("b.md")]
        );
        let mut remove = a.clone();
        remove.pinned_memories.clear();
        let saved = patch_policy(root.path(), root.path(), &a, &remove).unwrap();
        assert_eq!(saved.pinned_memories, vec![PathBuf::from("b.md")]);
        assert_eq!(saved.cache_retention_seconds, Some(300));
    }
    #[cfg(unix)]
    #[test]
    fn routed_context_refuses_named_pipes_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("memory.pipe");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        save_policy(
            root.path(),
            root.path(),
            &Policy {
                pinned_memories: vec![fifo],
                ..Default::default()
            },
        )
        .unwrap();
        let start = Instant::now();
        assert!(routed_packet(root.path(), root.path(), None, "")
            .err()
            .unwrap()
            .contains("regular document"));
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn maintenance_groups_outputs_without_pruning_transcript_evidence() {
        let mut tool = crate::tool::ToolCall::new("one", "exec_command");
        tool.output = "same output".into();
        tool.state = crate::tool::ToolState::Completed;
        let row = crate::transcript::Row {
            role: "tool".into(),
            text: serde_json::to_string(&tool).unwrap(),
            first: true,
            sent_at: None,
        };
        let mut rows = vec![row.clone(), row];
        let original = rows.clone();
        let report = inspect_maintenance(&rows);
        assert_eq!(report.repeated_outputs.len(), 1);
        assert_eq!(report.repeated_outputs[0].count, 2);
        assert_eq!(rows, original);
        tool.name = "contextCompaction".into();
        rows.push(crate::transcript::Row {
            role: "tool".into(),
            text: serde_json::to_string(&tool).unwrap(),
            first: true,
            sent_at: None,
        });
        assert_eq!(inspect_maintenance(&rows).compactions.len(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn non_unicode_attachment_names_do_not_crash_request_logging() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        let request = Request {
            kind: crate::provider::Kind::Codex,
            binary: "unused".into(),
            cwd: dir.path().into(),
            prompt: "hello".into(),
            provider_id: None,
            model: None,
            settings: Settings {
                attachments: vec![std::ffi::OsString::from_vec(b"invalid-\xff.png".to_vec()).into()],
                diagnostics: Some(RunContext {
                    root: dir.path().into(),
                    session: Some(1),
                    lane: "conversation".into(),
                }),
                ..Default::default()
            },
        };
        RequestTrace::start(&request).unwrap().finish(&Ok(()));
        assert_eq!(requests(dir.path(), Some(1), "").unwrap().len(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn configuration_scans_do_not_read_special_files() {
        assert!(read_text(Path::new("/dev/zero"), 1024).is_err());
    }
    #[test]
    fn configuration_inspection_preserves_provenance_without_credential_values() {
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("home");
        let project = dir.path().join("project");
        for base in [&global, &project] {
            std::fs::create_dir_all(base.join(".claude")).unwrap();
        }
        std::fs::write(
            global.join(".claude/settings.json"),
            r#"{"model":"global","env":{"CUSTOM_API_KEY":"global-secret"}}"#,
        )
        .unwrap();
        std::fs::write(
            project.join(".claude/settings.json"),
            r#"{"model":"project","env":{"CUSTOM_API_KEY":"project-secret"}}"#,
        )
        .unwrap();
        let snapshot = inspect(
            &project,
            Some(&global),
            &Settings::default(),
            &dir.path().join("profile"),
        );
        let text = serde_json::to_string(&snapshot).unwrap();
        assert!(!text.contains("global-secret"));
        assert!(!text.contains("project-secret"));
        assert_eq!(snapshot.config[".claude/settings.json.model"], "project");
        assert_eq!(
            snapshot.config_sources[".claude/settings.json.model"],
            project.join(".claude/settings.json").display().to_string()
        );
    }
    #[test]
    fn request_rows_filter_lanes_preserve_timing_and_never_store_prompt_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = Request {
            kind: crate::provider::Kind::Codex,
            binary: "unused".into(),
            cwd: dir.path().into(),
            prompt: "private prompt never recorded".into(),
            provider_id: None,
            model: Some("test".into()),
            settings: Settings {
                diagnostics: Some(RunContext {
                    root: dir.path().into(),
                    session: Some(12),
                    lane: "conversation".into(),
                }),
                ..Default::default()
            },
        };
        let mut trace = RequestTrace::start(&request).unwrap();
        trace.observe(&[
            Event::Text("answer".into()),
            Event::Metrics(TurnMetrics {
                input_tokens: 23,
                ..Default::default()
            }),
        ]);
        trace.finish(&Ok(()));
        request.settings.diagnostics.as_mut().unwrap().lane = "naming".into();
        RequestTrace::start(&request)
            .unwrap()
            .finish(&Err("fixture failure".into()));
        let rows = requests(dir.path(), Some(12), "naming failed").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].data["error"], "fixture failure");
        let rows = requests(dir.path(), Some(12), "conversation").unwrap();
        assert!(rows[0].data["first_token_ms"].is_number());
        assert_eq!(rows[0].data["metrics"]["input_tokens"], 23);
        assert!(!serde_json::to_string(&rows)
            .unwrap()
            .contains("private prompt"));
        assert!(requests(dir.path(), Some(99), "").unwrap().is_empty());
    }
    #[test]
    fn idle_compaction_needs_a_completed_user_turn_threshold_and_elapsed_idle() {
        let policy = Policy {
            idle_compact_minutes: Some(5),
            compact_threshold_percent: 70,
            ..Default::default()
        };
        assert!(idle_compaction_due(
            &policy,
            Some(0.8),
            Some(1000),
            None,
            301_000
        ));
        for (ratio, last, already, now) in [
            (Some(0.5), Some(1000), None, 301_000),
            (None, Some(1000), None, 301_000),
            (Some(0.8), None, None, 301_000),
            (Some(0.8), Some(1000), Some(1000), 301_000),
            (Some(0.8), Some(1000), None, 300_999),
        ] {
            assert!(!idle_compaction_due(&policy, ratio, last, already, now));
        }
        assert!(!idle_compaction_due(
            &Policy::default(),
            Some(0.9),
            Some(0),
            None,
            u64::MAX
        ));
    }
    #[test]
    fn api_estimates_keep_unknown_rates_and_unclassified_tokens_unknown() {
        let metrics = TurnMetrics {
            input_tokens: 1_000_000,
            cache_read_tokens: 10,
            ..Default::default()
        };
        let mut pricing = crate::catalog::insights::ModelPricing {
            input: Some(2.),
            ..Default::default()
        };
        assert_eq!(api_cost(&metrics, &pricing), None);
        pricing.cache_read = Some(0.2);
        assert!((api_cost(&metrics, &pricing).unwrap() - 2.000002).abs() < 0.000001);
        assert_eq!(
            api_cost(
                &TurnMetrics {
                    other_tokens: 1,
                    ..metrics
                },
                &pricing
            ),
            None
        );
    }
    #[test]
    fn quoted_credentials_are_redacted_in_document_excerpts() {
        let text =
            r#"Example: {"accessToken":"a-private-value","API_KEY":"another-private-value"}"#;
        let safe = redact(text);
        assert!(!safe.contains("a-private-value"));
        assert!(!safe.contains("another-private-value"));
    }
    #[test]
    fn related_memory_is_explicit_local_ranked_hidden_and_recorded_in_supplied_context() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let project = create_memory(&root, &cwd, false).unwrap();
        let global = create_memory(&root, &cwd, true).unwrap();
        edit_memory(&project, "Violet widgets use a stable protocol").unwrap();
        edit_memory(&global, "A different unrelated note").unwrap();
        assert!(routed_packet(&root, &cwd, None, "violet")
            .unwrap()
            .sources
            .is_empty());
        let mut p = Policy {
            related_memory_limit: 3,
            ..Default::default()
        };
        save_policy(&root, &cwd, &p).unwrap();
        let packet = routed_packet(&root, &cwd, None, "violet protocol").unwrap();
        assert_eq!(packet.sources.len(), 1);
        assert_eq!(packet.sources[0].reason, "Local keyword retrieval");
        assert!(packet.text.contains("Violet"));
        p.hidden_memories.push(project.path);
        save_policy(&root, &cwd, &p).unwrap();
        assert!(routed_packet(&root, &cwd, None, "violet")
            .unwrap()
            .sources
            .is_empty());
    }
    #[test]
    fn request_filters_are_applied_before_result_limit_and_match_exact_states() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path()).unwrap();
        let tx = db.unchecked_transaction().unwrap();
        for i in 0..2100 {
            db.execute("INSERT INTO requests VALUES(?1,1,'conversation','codex','test','high',?2,?2,?3,'{}')",params![i.to_string(),i,if i==0{"failed"}else{"completed"}]).unwrap();
        }
        tx.commit().unwrap();
        let rows = requests(
            dir.path(),
            Some(1),
            "state:failed effort:high lane:conversation",
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "0");
        assert!(requests(dir.path(), None, "state:cancelled")
            .unwrap()
            .is_empty());
        assert!(requests(dir.path(), None, "%").unwrap().is_empty());
    }
    #[test]
    fn memory_edits_reject_stale_revisions_and_redacted_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("MEMORY.md");
        std::fs::write(&path, "old").unwrap();
        let mut snapshot = Snapshot::default();
        inspect_file(&mut snapshot, path.clone(), "memory", "project");
        let artifact = &snapshot.artifacts[0];
        edit_memory(artifact, "new").unwrap();
        assert!(edit_memory(artifact, "stale").is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new");
    }
    #[test]
    fn redaction_keeps_usage_but_removes_nested_credentials() {
        let v = redact_value(
            &json!({"api_key":"secret","nested":{"authorization":"Bearer secret"},"input_tokens":12}),
        );
        assert_eq!(v["api_key"], "[redacted]");
        assert_eq!(v["nested"]["authorization"], "[redacted]");
        assert_eq!(v["input_tokens"], 12);
    }
    #[test]
    fn context_routing_is_exact_per_model_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.md");
        let b = dir.path().join("b.md");
        std::fs::write(&a, "common").unwrap();
        std::fs::write(&b, "model-only").unwrap();
        let mut p = Policy::default();
        p.instruction_files.insert("*".into(), vec![a]);
        p.instruction_files.insert("one".into(), vec![b]);
        save_policy(dir.path(), dir.path(), &p).unwrap();
        assert!(routed_context(dir.path(), dir.path(), Some("one"))
            .unwrap()
            .contains("model-only"));
        assert!(!routed_context(dir.path(), dir.path(), Some("two"))
            .unwrap()
            .contains("model-only"));
    }
}
