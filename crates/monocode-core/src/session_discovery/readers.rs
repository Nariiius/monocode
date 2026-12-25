use super::*;
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    time::UNIX_EPOCH,
};

fn walk(
    root: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if depth == 0 || cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    let list = match fs::read_dir(root) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(err(e)),
    };
    for item in list {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let item = item.map_err(err)?;
        let ty = item.file_type().map_err(err)?;
        // Never follow directory symlinks out of a configured provider store.
        if ty.is_dir() {
            walk(&item.path(), depth - 1, out, cancel)?;
        } else if ty.is_file()
            && ((item
                .path()
                .extension()
                .is_some_and(|e| e == "jsonl" || e == "json")
                || item.file_name().to_string_lossy().ends_with(".jsonl.gz")
                || item.file_name().to_string_lossy().ends_with(".json.gz")
                || item.file_name().to_string_lossy().ends_with(".jsonl.zst")
                || item.file_name().to_string_lossy().ends_with(".json.zst"))
                || item.file_name() == "store.db"
                || item.file_name() == "opencode.db")
        {
            out.push(item.path());
        }
    }
    Ok(())
}
pub(crate) fn version(p: &Path) -> Result<String, String> {
    let m = fs::metadata(p).map_err(err)?;
    let mut v = format!(
        "{}:{}",
        m.len(),
        m.modified()
            .map_err(err)?
            .duration_since(UNIX_EPOCH)
            .map_err(err)?
            .as_nanos()
    );
    let wal = PathBuf::from(format!("{}-wal", p.display()));
    if let Ok(m) = fs::metadata(wal) {
        v.push_str(&format!(":{}:{:?}", m.len(), m.modified().ok()));
    }
    Ok(v)
}

fn primary_jsonl(source: &Source, path: &Path) -> bool {
    if source.harness == "kiro" {
        // Kiro CLI sessions: sessions/<hash>/<session>/messages.jsonl only;
        // sibling files (tasks, advisors, state) are not conversations.
        let Ok(relative) = path.strip_prefix(source.root.join("sessions")) else {
            return false;
        };
        return relative.components().count() == 3
            && path
                .file_name()
                .is_some_and(|name| name == "messages.jsonl");
    }
    if matches!(source.harness.as_str(), "omp" | "pi") {
        // OMP/Pi list sessions/<project>/<session>.jsonl. A session's sibling
        // directory contains tasks, advisors, side histories and nested agents,
        // not independent user conversations. Keep this check in the reader as
        // well as discovery so old cached hits cannot open a helper directly.
        let Ok(relative) = path.strip_prefix(source.root.join("sessions")) else {
            return false;
        };
        if relative.components().count() > 2 {
            return false;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name
            .strip_suffix(".gz")
            .or_else(|| name.strip_suffix(".zst"))
            .unwrap_or(&name);
        if name == "__advisor.jsonl" || name.starts_with("__advisor.") {
            return false;
        }
    }
    true
}

/// Usage includes billed child/advisor histories that primary chat discovery
/// intentionally hides. The history index keeps its stricter primary filter.
pub(crate) fn usage_candidates(
    source: &Source,
    cancel: &AtomicBool,
) -> Result<Vec<(PathBuf, String)>, String> {
    if source.harness == "kiro" {
        let mut files = Vec::new();
        let sessions = source.root.join("sessions");
        walk(&sessions, 3, &mut files, cancel)?;
        files.sort();
        return files
            .into_iter()
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "messages.jsonl")
                    && path
                        .strip_prefix(&sessions)
                        .is_ok_and(|path| path.components().count() == 3)
            })
            .map(|path| {
                let log_version = version(&path)?;
                let meta_version =
                    version(&path.with_file_name("session.json")).unwrap_or_default();
                Ok((path, format!("{log_version}:{meta_version}")))
            })
            .collect();
    }
    if !matches!(source.harness.as_str(), "omp" | "pi") {
        return candidates(source, cancel);
    }
    let mut files = Vec::new();
    walk(&source.root.join("sessions"), 8, &mut files, cancel)?;
    files
        .into_iter()
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.ends_with(".jsonl") || name.ends_with(".jsonl.gz") || name.ends_with(".jsonl.zst")
        })
        .map(|path| version(&path).map(|fingerprint| (path, fingerprint)))
        .collect()
}

pub(crate) fn candidates(
    source: &Source,
    cancel: &AtomicBool,
) -> Result<Vec<(PathBuf, String)>, String> {
    let mut files = Vec::new();
    match source.harness.as_str() {
        "omp" | "pi" => walk(&source.root.join("sessions"), 2, &mut files, cancel)?,
        "claude" => walk(&source.root.join("projects"), 5, &mut files, cancel)?,
        "codex" => {
            walk(&source.root.join("sessions"), 6, &mut files, cancel)?;
            walk(
                &source.root.join("archived_sessions"),
                6,
                &mut files,
                cancel,
            )?;
        }
        "opencode" => {
            let p = source.root.join("opencode.db");
            if p.is_file() {
                files.push(p);
            }
            let _ = walk(&source.root.join("storage"), 4, &mut files, cancel);
            let _ = walk(&source.root.join("sessions"), 4, &mut files, cancel);
        }
        "cursor" => {
            walk(&source.root.join("chats"), 4, &mut files, cancel)?;
            let p = source.root.join("User/globalStorage/state.vscdb");
            if p.is_file() {
                files.push(p);
            }
        }
        "kiro" => {
            walk(&source.root.join("sessions"), 4, &mut files, cancel)?;
        }
        _ => return Err("Unsupported history harness".into()),
    }
    files.sort();
    files
        .into_iter()
        .filter(|path| primary_jsonl(source, path))
        .map(|p| version(&p).map(|v| (p, v)))
        .collect()
}
pub(crate) fn at(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| {
            v.as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .and_then(|d| u64::try_from(d.timestamp_millis()).ok())
        })
        .unwrap_or(0)
}
fn text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.into();
    }
    v.as_array()
        .map(|a| {
            a.iter()
                .filter(|p| {
                    matches!(
                        p["type"].as_str(),
                        Some("text" | "input_text" | "output_text")
                    )
                })
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}
fn add(entries: &mut Vec<Entry>, v: &Value, id: Option<String>) {
    let role = v["role"].as_str().unwrap_or("");
    if !matches!(role, "user" | "assistant") {
        return;
    }
    let body = text(&v["content"]);
    if !body.trim().is_empty() {
        entries.push(Entry {
            id,
            role: role.into(),
            text: body,
        });
    }
    if let Some(parts) = v["content"].as_array().filter(|_| role == "assistant") {
        for p in parts {
            if let Some(s) = p["thinking"].as_str().filter(|_| p["type"] == "thinking") {
                entries.push(Entry {
                    id: None,
                    role: "reasoning".into(),
                    text: s.into(),
                });
            }
        }
    }
}
pub(crate) fn clean_fallback_prompt(raw: &str) -> String {
    let mut text = raw.trim();
    let mut changed = true;
    while changed {
        changed = false;
        let trimmed = text.trim_start();
        if trimmed.starts_with("<environment_context>") {
            if let Some(end) = trimmed.find("</environment_context>") {
                text = trimmed[end + "</environment_context>".len()..].trim();
                changed = true;
                continue;
            }
        }
        if trimmed.starts_with("Optional native visuals are available; API reference:") {
            if let Some(end) = trimmed.find("visual docs.") {
                text = trimmed[end + "visual docs.".len()..].trim();
                changed = true;
                continue;
            }
        }
    }
    text.to_string()
}

fn fallback_title(entries: &[Entry]) -> String {
    entries
        .iter()
        .filter(|e| e.role == "user")
        .find_map(|e| {
            let cleaned = clean_fallback_prompt(&e.text);
            if cleaned.is_empty() {
                None
            } else {
                Some(
                    cleaned
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(100)
                        .collect::<String>(),
                )
            }
        })
        .unwrap_or_default()
}
struct Metadata {
    title: String,
    cwd: String,
    model: Option<String>,
    updated_at: u64,
}
fn make(
    source: &Source,
    id: String,
    resume: String,
    metadata: Metadata,
    entries: Vec<Entry>,
    resumable: bool,
) -> Option<Chat> {
    let Metadata {
        title,
        cwd,
        model,
        updated_at,
    } = metadata;
    if id.is_empty() || !entries.iter().any(|e| e.role == "user") {
        return None;
    }
    let title = if title.trim().is_empty() {
        fallback_title(&entries)
    } else {
        let cleaned = clean_fallback_prompt(&title);
        if cleaned.is_empty() {
            fallback_title(&entries)
        } else if cleaned != title
            && (title.starts_with("<environment_context>")
                || title.starts_with("Optional native visuals are available;"))
        {
            cleaned
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(100)
                .collect::<String>()
        } else if title.starts_with("<environment_context>")
            || title.starts_with("Optional native visuals are available;")
        {
            // Auto-generated names can truncate the preamble before its end
            // marker. Prefer the actual prompt from the complete transcript.
            fallback_title(&entries)
        } else {
            title
        }
    };
    Some(Chat {
        key: serde_json::to_string(&(source.key(), &id)).unwrap(),
        binding: Binding {
            source: source.clone(),
            session_id: id,
            resume_id: resume,
            resumable,
        },
        title,
        cwd,
        model,
        updated_at,
        entries,
        resumable,
    })
}
// A graph journal is replayed along its active leaf, rather than flattening
// abandoned sibling branches into a conversation the provider never saw.
fn active_records(records: Vec<Value>, kind: &str) -> Vec<Value> {
    if !matches!(kind, "omp" | "pi" | "claude") {
        return records;
    }
    let identity = |v: &Value| {
        v[if kind == "claude" { "uuid" } else { "id" }]
            .as_str()
            .map(str::to_owned)
    };
    let parent = |v: &Value| {
        v[if kind == "claude" {
            "parentUuid"
        } else {
            "parentId"
        }]
        .as_str()
        .map(str::to_owned)
    };
    let nodes: HashMap<String, usize> = records
        .iter()
        .enumerate()
        .filter(|(_, v)| v["type"] != "session")
        .filter_map(|(i, v)| identity(v).map(|id| (id, i)))
        .collect();
    let leaf = records
        .iter()
        .rev()
        .find(|v| v["type"] != "session" && identity(v).is_some());
    let Some(mut current) = leaf.and_then(identity) else {
        return records;
    };
    let mut selected = HashSet::new();
    while let Some(&i) = nodes.get(&current) {
        if !selected.insert(i) {
            break;
        }
        let Some(p) = parent(&records[i]) else { break };
        current = p;
    }
    // Legacy linear files don't carry parent edges; retain their full history.
    if !records.iter().any(|v| parent(v).is_some()) {
        return records;
    }
    records
        .into_iter()
        .enumerate()
        .filter(|(i, v)| {
            selected.contains(i)
                || !matches!(v["type"].as_str(), Some("message" | "user" | "assistant"))
        })
        .map(|(_, v)| v)
        .collect()
}
pub(super) fn read(source: &Source, path: &Path, cancel: &AtomicBool) -> Result<Vec<Chat>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("History scan cancelled".into());
    }
    match source.harness.as_str() {
        "opencode" => opencode(source, path, cancel),
        "cursor" => cursor(source, path, cancel),
        "kiro" => kiro(source, path, cancel),
        _ => jsonl(source, path, cancel, false).map(|s| s.into_iter().collect()),
    }
}
pub(super) fn auxiliary(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<Option<Chat>, String> {
    jsonl(source, path, cancel, true)
}
pub(crate) fn open_reader(path: &Path) -> Result<Box<dyn BufRead>, String> {
    let file = fs::File::open(path).map_err(err)?;
    let input: Box<dyn Read> = match path.extension().and_then(|s| s.to_str()) {
        Some("gz") => Box::new(flate2::read::GzDecoder::new(file)),
        Some("zst") => Box::new(zstd::stream::read::Decoder::new(file).map_err(err)?),
        _ => Box::new(file),
    };
    Ok(Box::new(BufReader::new(input)))
}

fn jsonl(
    source: &Source,
    path: &Path,
    cancel: &AtomicBool,
    auxiliary: bool,
) -> Result<Option<Chat>, String> {
    if !auxiliary
        && (!primary_jsonl(source, path) || path.components().any(|c| c.as_os_str() == "subagents"))
    {
        return Ok(None);
    }
    let file = fs::File::open(path).map_err(err)?;
    let input: Box<dyn Read> = match path.extension().and_then(|s| s.to_str()) {
        Some("gz") => Box::new(flate2::read::GzDecoder::new(file)),
        Some("zst") => Box::new(zstd::stream::read::Decoder::new(file).map_err(err)?),
        _ => Box::new(file),
    };
    let reader = BufReader::new(input);
    let mut records = Vec::new();
    for line in reader.split(b'\n') {
        if cancel.load(Ordering::Acquire) {
            return Err("History scan cancelled".into());
        }
        let line = line.map_err(err)?;
        if line.len() > 16 * 1024 * 1024 {
            return Err("History contains a record over 16 MiB".into());
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            records.push(v);
        }
    }
    let kind = source.harness.as_str();
    if !auxiliary && records.iter().any(|v| v["isSidechain"] == true) && kind == "claude" {
        return Ok(None);
    }
    let updated = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut id = String::new();
    let mut cwd = String::new();
    let mut title = String::new();
    let mut model = None;
    let mut entries = Vec::new();
    let mut events = Vec::new();
    for v in active_records(records, kind) {
        let ty = v["type"].as_str().unwrap_or("");
        if ty == "session" || ty == "session_meta" {
            let p = if ty == "session_meta" {
                &v["payload"]
            } else {
                &v
            };
            if !auxiliary && (p["source"].is_object() || p["source"] == "exec") {
                return Ok(None);
            }
            id = p["id"].as_str().unwrap_or("").into();
            cwd = p["cwd"].as_str().unwrap_or("").into();
        }
        if let Some(s) = v["sessionId"].as_str() {
            id = s.into();
        }
        if let Some(s) = v["cwd"].as_str() {
            cwd = s.into();
        }
        if let Some(s) = v["customTitle"]
            .as_str()
            .or(v["aiTitle"].as_str())
            .or(v["title"].as_str())
            .or(v["name"].as_str())
            .or(v["sessionName"].as_str())
            .filter(|s| !s.is_empty())
        {
            title = s.into();
        }
        if ty == "model_change" {
            let m = v["modelId"].as_str().or(v["model"].as_str());
            model = m.map(|m| {
                v["provider"]
                    .as_str()
                    .map(|p| format!("{p}/{m}"))
                    .unwrap_or_else(|| m.into())
            });
        }
        if ty == "turn_context" {
            model = v["payload"]["model"].as_str().map(str::to_owned).or(model);
        }
        let msg = if ty == "response_item" {
            &v["payload"]
        } else if v["message"].is_object() {
            &v["message"]
        } else {
            &v
        };
        if let Some(s) = msg["model"].as_str() {
            model = Some(s.into());
        }
        let entry_id = v["uuid"]
            .as_str()
            .or(v["id"].as_str())
            .or(msg["id"].as_str())
            .map(str::to_owned);
        if kind != "codex" || ty == "response_item" {
            add(&mut entries, msg, entry_id);
        }
        if kind == "codex" && ty == "event_msg" {
            let p = &v["payload"];
            let role = match p["type"].as_str() {
                Some("user_message") => "user",
                Some("agent_message") => "assistant",
                _ => continue,
            };
            let value = json!({"role":role,"content":p["message"]});
            add(&mut events, &value, None);
        }
    }
    if entries.is_empty() {
        entries = events;
    }
    if id.is_empty() {
        id = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into();
    }
    let resume = if matches!(kind, "omp" | "pi") {
        path.to_string_lossy().into_owned()
    } else {
        id.clone()
    };
    Ok(make(
        source,
        id,
        resume,
        Metadata {
            title,
            cwd,
            model,
            updated_at: updated,
        },
        entries,
        !auxiliary && (kind == "codex" || path.extension().is_some_and(|e| e == "jsonl")),
    ))
}
fn kiro_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| {
                part["text"]
                    .as_str()
                    .or_else(|| part["content"].as_str())
                    .unwrap_or_default()
            })
            .collect(),
        _ => String::new(),
    }
}

/// Kiro CLI histories: `sessions/<hash>/<sess_id>/messages.jsonl` records
/// shaped `{id, timestamp, payload:{type, content|args|toolName}}`, with
/// cwd/title in the sibling `cli/<uuid>.json` metadata file.
fn kiro(source: &Source, path: &Path, cancel: &AtomicBool) -> Result<Vec<Chat>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("History scan cancelled".into());
    }
    let Some(session_dir) = path.parent() else {
        return Ok(Vec::new());
    };
    let session_id = session_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if session_id.is_empty() {
        return Ok(Vec::new());
    }
    let uuid = session_id.strip_prefix("sess_").unwrap_or(&session_id);
    let mut cwd = String::new();
    let mut title = String::new();
    if let Ok(text) = fs::read_to_string(source.root.join("cli").join(format!("{uuid}.json"))) {
        if let Ok(meta) = serde_json::from_str::<Value>(&text) {
            cwd = meta["cwd"].as_str().unwrap_or_default().to_string();
            title = meta["title"].as_str().unwrap_or_default().to_string();
        }
    }
    let file = fs::File::open(path).map_err(err)?;
    let reader = BufReader::new(file);
    let mut entries: Vec<Entry> = Vec::new();
    let mut model: Option<String> = None;
    for line in reader.split(b'\n') {
        if cancel.load(Ordering::Acquire) {
            return Err("History scan cancelled".into());
        }
        let line = line.map_err(err)?;
        if line.len() > 16 * 1024 * 1024 {
            return Err("History contains a record over 16 MiB".into());
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let payload = &v["payload"];
        let entry_id = v["id"].as_str().map(str::to_owned);
        match payload["type"].as_str().unwrap_or("") {
            "user" => entries.push(Entry {
                id: entry_id,
                role: "user".into(),
                text: kiro_text(&payload["content"]),
            }),
            "assistant" => entries.push(Entry {
                id: entry_id,
                role: "assistant".into(),
                text: kiro_text(&payload["content"]),
            }),
            "tool_call" => {
                let args = serde_json::to_string(&payload["args"]).unwrap_or_default();
                entries.push(Entry {
                    id: entry_id,
                    role: "tool".into(),
                    text: format!(
                        "{} {}",
                        payload["toolName"].as_str().unwrap_or("tool"),
                        crate::response::limit(&args, 300)
                    ),
                });
            }
            "tool_result" => entries.push(Entry {
                id: entry_id,
                role: "tool".into(),
                text: kiro_text(&payload["content"]),
            }),
            "agent_note" => {
                if model.is_none() {
                    if let Some(found) = kiro_text(&payload["content"])
                        .lines()
                        .find_map(|line| line.trim().strip_prefix("The current model is "))
                    {
                        model = Some(found.trim().trim_end_matches('.').to_string());
                    }
                }
            }
            _ => {}
        }
    }
    entries.retain(|entry| !entry.text.trim().is_empty());
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    if title.is_empty() {
        if let Some(first_user) = entries.iter().find(|entry| entry.role == "user") {
            title = first_user
                .text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(80)
                .collect();
        }
    }
    let updated = fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    Ok(make(
        source,
        session_id.clone(),
        session_id,
        Metadata {
            title,
            cwd,
            model,
            updated_at: updated,
        },
        entries,
        true,
    )
    .into_iter()
    .collect())
}

/// Antigravity sessions live in protobuf blobs (no parseable files), but
/// `agy acp` answers `session/list`. Chats carry no entries here —
/// opening one resumes via ACP session/load and the replay renders as
/// history (see Settings::replay_history). `source.root` is the agy
/// binary path (or a directory containing it, resolved via PATH).
pub(super) fn acp_list(source: &Source, cancel: &AtomicBool) -> Result<Vec<Chat>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("History scan cancelled".into());
    }
    let binary = if source.root.is_file() {
        source.root.clone()
    } else {
        crate::provider::resolve(crate::provider::Kind::Antigravity)
            .ok_or("agy binary not found")?
    };
    acp_list_with_binary(source, &binary, cancel)
}

fn acp_list_with_binary(
    source: &Source,
    binary: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<Chat>, String> {
    use std::io::{BufRead, Write};
    let mut child = std::process::Command::new(binary)
        .arg("acp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("agy acp: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("agy stdin unavailable")?;
    let stdout = child.stdout.take().ok_or("agy stdout unavailable")?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(64);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let send = |stdin: &mut std::process::ChildStdin, value: serde_json::Value| {
        let _ = writeln!(stdin, "{value}");
        let _ = stdin.flush();
    };
    send(
        &mut stdin,
        serde_json::json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}),
    );
    send(
        &mut stdin,
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
    );
    send(
        &mut stdin,
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"session/list","params":{}}),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut sessions: Option<Vec<Value>> = None;
    let mut retried = false;
    while std::time::Instant::now() < deadline {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            return Err("History scan cancelled".into());
        }
        let line = match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(line) => line,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value["id"] != 1 {
            continue;
        }
        if let Some(list) = value["result"]["sessions"].as_array() {
            sessions = Some(list.clone());
            break;
        }
        if !retried {
            // Some builds require an explicit cwd; retry with home.
            retried = true;
            let home = std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).display().to_string())
                .unwrap_or_else(|| "/".to_string());
            send(
                &mut stdin,
                serde_json::json!({"jsonrpc":"2.0","id":1,"method":"session/list","params":{"cwd":home}}),
            );
        }
    }
    let _ = child.kill();
    let Some(sessions) = sessions else {
        return Err("agy session/list timed out".into());
    };
    Ok(sessions
        .iter()
        .filter_map(|item| {
            let session_id = item["sessionId"].as_str()?.to_string();
            if session_id.is_empty() {
                return None;
            }
            let title = item["title"]
                .as_str()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "Antigravity session {}",
                        &session_id[..session_id.len().min(8)]
                    )
                });
            Some(Chat {
                key: format!("acp:{session_id}"),
                binding: Binding {
                    source: source.clone(),
                    session_id: session_id.clone(),
                    resume_id: session_id.clone(),
                    resumable: true,
                },
                title,
                cwd: item["cwd"].as_str().unwrap_or_default().to_string(),
                model: None,
                updated_at: at(&item["updatedAt"]),
                entries: Vec::new(),
                resumable: true,
            })
        })
        .collect())
}

fn opencode(source: &Source, path: &Path, cancel: &AtomicBool) -> Result<Vec<Chat>, String> {
    let conn = source_db(path)?;
    let mut q=conn.prepare("SELECT id,title,directory,time_updated FROM session WHERE parent_id IS NULL AND time_archived IS NULL").map_err(err)?;
    let sessions = q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?.max(0) as u64,
            ))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut out = Vec::new();
    for (id, title, cwd, updated) in sessions {
        if cancel.load(Ordering::Acquire) {
            return Err("History scan cancelled".into());
        }
        let mut q=conn.prepare("SELECT m.id,m.data,p.data FROM message m JOIN part p ON m.id=p.message_id WHERE m.session_id=?1 ORDER BY m.time_created,m.id,p.time_created,p.id").map_err(err)?;
        let rows = q
            .query_map([&id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err)?;
        let mut entries: Vec<Entry> = Vec::new();
        let mut model = None;
        for row in rows {
            let (mid, m, p) = row.map_err(err)?;
            let m: Value = serde_json::from_str(&m).map_err(err)?;
            let p: Value = serde_json::from_str(&p).map_err(err)?;
            if let Some(s) = m["modelID"].as_str() {
                model = Some(s.into());
            }
            if p["type"] != "text" || p["synthetic"] == true {
                continue;
            }
            let role = m["role"].as_str().unwrap_or("");
            let body = p["text"].as_str().unwrap_or("");
            if !matches!(role, "user" | "assistant") || body.is_empty() {
                continue;
            }
            if let Some(last) = entries.last_mut().filter(|e| e.id.as_deref() == Some(&mid)) {
                last.text.push('\n');
                last.text.push_str(body);
            } else {
                entries.push(Entry {
                    id: Some(mid),
                    role: role.into(),
                    text: body.into(),
                });
            }
        }
        if let Some(c) = make(
            source,
            id.clone(),
            id,
            Metadata {
                title,
                cwd,
                model,
                updated_at: updated,
            },
            entries,
            true,
        ) {
            out.push(c);
        }
    }
    Ok(out)
}
fn cursor(source: &Source, path: &Path, cancel: &AtomicBool) -> Result<Vec<Chat>, String> {
    let conn = source_db(path)?;
    if path.file_name().is_some_and(|n| n == "store.db") {
        // CLI blobs can include abandoned branches and encrypted graph nodes.
        // Index readable messages but never claim an unverified transcript is
        // an exact CLI continuation. IDE and CLI IDs are separate namespaces.
        let raw: String = conn
            .query_row("SELECT value FROM meta WHERE key='0'", [], |r| r.get(0))
            .map_err(err)?;
        let decoded = if raw.starts_with('{') {
            raw.into_bytes()
        } else {
            (0..raw.len())
                .step_by(2)
                .map(|i| {
                    raw.get(i..i + 2)
                        .and_then(|s| u8::from_str_radix(s, 16).ok())
                        .ok_or("Invalid Cursor metadata")
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let meta: Value = serde_json::from_slice(&decoded).map_err(err)?;
        let mut entries = Vec::new();
        let mut q = conn
            .prepare("SELECT id,data FROM blobs ORDER BY rowid")
            .map_err(err)?;
        for row in q
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(err)?
        {
            if cancel.load(Ordering::Acquire) {
                return Err("History scan cancelled".into());
            }
            let (id, b) = row.map_err(err)?;
            if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                add(&mut entries, &v, Some(id));
            }
        }
        let id = meta["agentId"].as_str().unwrap_or("").to_owned();
        return Ok(make(
            source,
            format!("cli:{id}"),
            id,
            Metadata {
                title: meta["name"].as_str().unwrap_or("").into(),
                cwd: String::new(),
                model: None,
                updated_at: at(&meta["createdAt"]),
            },
            entries,
            false,
        )
        .into_iter()
        .collect());
    }
    let mut q = conn
        .prepare("SELECT key,value FROM cursorDiskKV WHERE key LIKE 'composerData:%'")
        .map_err(err)?;
    let mut out = Vec::new();
    for row in q
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(err)?
    {
        if cancel.load(Ordering::Acquire) {
            return Err("History scan cancelled".into());
        }
        let (key, raw) = row.map_err(err)?;
        let v: Value = serde_json::from_str(&raw).map_err(err)?;
        if v["isArchived"] == true {
            continue;
        }
        let mut entries = Vec::new();
        if let Some(items) = v["conversation"].as_array() {
            for item in items {
                let role = if item["type"] == 1 {
                    "user"
                } else {
                    "assistant"
                };
                add(
                    &mut entries,
                    &json!({"role":role,"content":item["text"]}),
                    item["bubbleId"].as_str().map(str::to_owned),
                );
            }
        }
        let id = key.trim_start_matches("composerData:").to_owned();
        if let Some(c) = make(
            source,
            format!("ide:{id}"),
            id,
            Metadata {
                title: v["name"].as_str().unwrap_or("").into(),
                cwd: v["workspaceProjectDir"].as_str().unwrap_or("").into(),
                model: None,
                updated_at: at(&v["lastUpdatedAt"]),
            },
            entries,
            false,
        ) {
            out.push(c);
        }
    }
    Ok(out)
}
