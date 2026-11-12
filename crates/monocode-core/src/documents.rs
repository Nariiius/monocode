//! Document services used by the native editor. No execution or publication is
//! performed while opening a document.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
};

pub const MAX_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    if !std::fs::metadata(path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Not a regular file".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let f = options.open(path).map_err(|e| e.to_string())?;
    if !f.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Not a regular file".into());
    }
    let mut bytes = Vec::new();
    f.take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err("Document exceeds the 32 MB preview limit".into());
    }
    Ok(bytes)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Conflict {
    pub start: usize,
    pub end: usize,
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
    pub ours_label: String,
    pub theirs_label: String,
}
/// Recognize Git's ordinary, diff3 and zdiff3 markers, including configurable
/// marker widths. Byte ranges include the complete marker lines.
pub fn conflicts(text: &str) -> Result<Vec<Conflict>, String> {
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .scan(0, |at, line| {
            let n = *at;
            *at += line.len();
            Some((n, line))
        })
        .collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let (start, opening) = lines[at];
        let width = opening.bytes().take_while(|b| *b == b'<').count();
        if width < 7 || !opening[width..].starts_with([' ', '\r', '\n']) {
            at += 1;
            continue;
        }
        let marker = |line: &str, ch: char| {
            line.starts_with(&ch.to_string().repeat(width))
                && line[width..].starts_with([' ', '\r', '\n'])
        };
        let ours_start = start + opening.len();
        let mut base_at = None;
        let mut separator = None;
        let mut closing = None;
        for (n, (_, line)) in lines.iter().enumerate().skip(at + 1) {
            if marker(line, '<') {
                return Err("Nested or malformed conflict markers".into());
            }
            if marker(line, '|') && separator.is_none() {
                base_at = Some(n);
            }
            if marker(line, '=') && separator.is_none() {
                separator = Some(n);
            }
            if marker(line, '>') {
                closing = Some(n);
                break;
            }
        }
        let (sep, end) = separator
            .zip(closing)
            .ok_or("Incomplete merge conflict; use Source to inspect the markers")?;
        if sep >= end {
            return Err("Malformed merge conflict".into());
        }
        out.push(Conflict {
            start,
            end: lines[end].0 + lines[end].1.len(),
            ours: text[ours_start..lines[base_at.unwrap_or(sep)].0].into(),
            base: base_at.map(|n| text[lines[n].0 + lines[n].1.len()..lines[sep].0].into()),
            theirs: text[lines[sep].0 + lines[sep].1.len()..lines[end].0].into(),
            ours_label: opening[width..].trim().into(),
            theirs_label: lines[end].1[width..].trim().into(),
        });
        at = end + 1;
    }
    Ok(out)
}

/// Exact-match source anchors prevent review comments from silently drifting.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Annotation {
    pub from: usize,
    pub to: usize,
    pub quote: String,
    pub comment: String,
}
pub fn anchor_valid(source: &str, anchor: &Annotation) -> bool {
    source
        .get(anchor.from..anchor.to)
        .is_some_and(|s| s == anchor.quote)
}

pub fn notebook(source: &str) -> Result<Value, String> {
    let doc: Value = serde_json::from_str(source).map_err(|e| e.to_string())?;
    if doc["nbformat"].as_u64() != Some(4) || !doc["cells"].is_array() {
        return Err("Only nbformat 4 notebooks can be edited".into());
    }
    Ok(doc)
}

fn state_db(root: &Path) -> Result<rusqlite::Connection, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let db = rusqlite::Connection::open(root.join("document-state.sqlite"))
        .map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS documents(path TEXT PRIMARY KEY, state TEXT NOT NULL)",
    )
    .map_err(|e| e.to_string())?;
    Ok(db)
}
pub fn state(root: &Path, path: &Path) -> Result<Value, String> {
    use rusqlite::OptionalExtension;
    let s: Option<String> = state_db(root)?
        .query_row(
            "SELECT state FROM documents WHERE path=?1",
            [path.to_string_lossy()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    s.map_or(Ok(json!({})), |s| {
        serde_json::from_str(&s).map_err(|e| e.to_string())
    })
}
pub fn save_state(root: &Path, path: &Path, state: &Value) -> Result<(), String> {
    let s = serde_json::to_string(state).map_err(|e| e.to_string())?;
    if s.len() > 128 * 1024 {
        return Err("Document preferences exceed the size limit".into());
    }
    state_db(root)?.execute("INSERT INTO documents(path,state) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET state=excluded.state", rusqlite::params![path.to_string_lossy(),s]).map_err(|e|e.to_string())?;
    Ok(())
}

/// Jupyter is launched only after an explicit trusted Run action. The JSON
/// worker never uses a shell. Interrupt/restart can be sent while execute runs.
pub struct Kernel {
    stdin: Arc<Mutex<ChildStdin>>,
    commands: async_channel::Sender<Value>,
    child: Option<Child>,
    pub output: async_channel::Receiver<Value>,
}
impl Kernel {
    pub fn start(cwd: &Path, python: &Path, kernel: &str) -> Result<Self, String> {
        let mut command = Command::new(python);
        command
            .args(["-u", "-c", include_str!("documents/kernel.py"), kernel])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::process::isolate(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start Python: {e}"))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("No kernel input")?));
        let stdout = child.stdout.take().ok_or("No kernel output")?;
        let (tx, output) = async_channel::bounded(256);
        let errors = tx.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut reader = std::io::BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader
                    .by_ref()
                    .take(8 * 1024 * 1024 + 1)
                    .read_line(&mut line)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if line.len() > 8 * 1024 * 1024 {
                            let _ = tx.send_blocking(
                                json!({"type":"error","error":"Kernel response exceeded 8 MB"}),
                            );
                            break;
                        }
                        if let Ok(v) = serde_json::from_str(&line) {
                            if tx.send_blocking(v).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = tx.try_send(json!({"type":"closed"}));
        });
        let (commands, inbox) = async_channel::bounded::<Value>(256);
        let input = stdin.clone();
        std::thread::spawn(move || {
            while let Ok(value) = inbox.recv_blocking() {
                if let Err(e) = Self::send_to(&input, &value) {
                    let _ = errors.try_send(json!({"type":"error","error":e}));
                    break;
                }
            }
        });
        Ok(Self {
            stdin,
            commands,
            child: Some(child),
            output,
        })
    }
    pub fn send(&self, value: &Value) -> Result<(), String> {
        if value.to_string().len() > 2 * 1024 * 1024 {
            return Err("Cell exceeds 2 MB".into());
        }
        self.commands
            .try_send(value.clone())
            .map_err(|_| "Kernel command queue is full or closed".into())
    }
    pub fn send_to(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> Result<(), String> {
        let mut input = stdin.lock().map_err(|_| "Kernel input unavailable")?;
        let s = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        if s.len() > 2 * 1024 * 1024 {
            return Err("Cell exceeds 2 MB".into());
        }
        input
            .write_all(&s)
            .and_then(|_| input.write_all(b"\n"))
            .and_then(|_| input.flush())
            .map_err(|e| e.to_string())
    }
}
impl Drop for Kernel {
    fn drop(&mut self) {
        self.commands.close();
        let input = self.stdin.clone();
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = std::thread::spawn(move || {
                    Self::send_to(&input, &json!({"command":"shutdown"}))
                });
                for _ in 0..25 {
                    if child.try_wait().ok().flatten().is_some() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                crate::process::terminate(&mut child);
            });
        }
    }
}

pub fn python() -> Option<PathBuf> {
    crate::scm::resolve_gui_binary("python3")
}

pub fn run(command: &mut Command, input: Option<&[u8]>, seconds: u64) -> Result<Vec<u8>, String> {
    use std::time::{Duration, Instant};
    crate::process::isolate(command);
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().ok_or("No command output")?;
    let stderr = child.stderr.take().ok_or("No command error output")?;
    let capture = |mut pipe: Box<dyn Read + Send>| {
        let mut bytes = Vec::new();
        let result = pipe
            .by_ref()
            .take(MAX_DOCUMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes);
        (result, bytes)
    };
    let (sender, receiver) = std::sync::mpsc::sync_channel(2);
    let errors = sender.clone();
    std::thread::spawn(move || {
        let _ = sender.send((false, capture(Box::new(stdout))));
    });
    std::thread::spawn(move || {
        let _ = errors.send((true, capture(Box::new(stderr))));
    });
    if let Some(bytes) = input {
        let bytes = bytes.to_vec();
        let mut stdin = child.stdin.take().ok_or("No command input")?;
        std::thread::spawn(move || stdin.write_all(&bytes));
    }
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if start.elapsed() < Duration::from_secs(seconds) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Ok(None) => {
                crate::process::terminate(&mut child);
                break Err("Command timed out".to_string());
            }
            Err(e) => {
                crate::process::terminate(&mut child);
                break Err(e.to_string());
            }
        }
    };
    let status = status?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    for _ in 0..2 {
        let remaining = Duration::from_secs(seconds).saturating_sub(start.elapsed());
        let (is_error, (read, bytes)) = match receiver.recv_timeout(remaining) {
            Ok(result) => result,
            Err(_) => {
                crate::process::terminate(&mut child);
                return Err("Command output timed out".into());
            }
        };
        read.map_err(|e| e.to_string())?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            crate::process::terminate(&mut child);
            return Err("Command output exceeds 32 MB".into());
        }
        if is_error {
            stderr = bytes;
        } else {
            stdout = bytes;
        }
    }
    if !status.success() {
        return Err(String::from_utf8_lossy(&stderr).trim().to_string());
    }
    Ok(stdout)
}
fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    run(Command::new("git").args(args).current_dir(cwd), None, 30)
}
pub fn resolve_ref(cwd: &Path, name: &str) -> Result<String, String> {
    if name.is_empty()
        || name.starts_with('-')
        || name.len() > 1024
        || name.contains(['\0', '\n', '\r'])
    {
        return Err("Invalid Git reference".into());
    }
    let spec = format!("{name}^{{commit}}");
    let result = git(cwd, &["rev-parse", "--verify", "--end-of-options", &spec])?;
    let s = String::from_utf8(result).map_err(|e| e.to_string())?;
    let s = s.trim();
    if !matches!(s.len(), 40 | 64) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid resolved commit".into());
    }
    Ok(s.into())
}
pub fn compare(cwd: &Path, path: &Path, from: &str, to: &str) -> Result<Value, String> {
    let root = String::from_utf8(git(cwd, &["rev-parse", "--show-toplevel"])?)
        .map_err(|e| e.to_string())?;
    let relative = path
        .strip_prefix(root.trim())
        .map_err(|_| "File is outside the repository")?
        .to_str()
        .ok_or("Invalid file name")?;
    let a = resolve_ref(cwd, from)?;
    let b = resolve_ref(cwd, to)?;
    let old = git(cwd, &["show", &format!("{a}:{relative}")])?;
    let new = git(cwd, &["show", &format!("{b}:{relative}")])?;
    use base64::Engine;
    if let Some(mime) = image_mime(path) {
        return Ok(
            json!({"type":"image-comparison","before":format!("data:{mime};base64,{}",base64::engine::general_purpose::STANDARD.encode(old)),"after":format!("data:{mime};base64,{}",base64::engine::general_purpose::STANDARD.encode(new))}),
        );
    }
    if old.len() + new.len() > 4 * 1024 * 1024 {
        return Err("Comparison exceeds 4 MB".into());
    }
    let old = String::from_utf8(old).map_err(|_| "The old revision is binary")?;
    let new = String::from_utf8(new).map_err(|_| "The new revision is binary")?;
    let diff = similar::TextDiff::from_lines(&old, &new);
    let lines:Vec<_>=diff.iter_all_changes().map(|c|json!({"tag":match c.tag(){similar::ChangeTag::Equal=>"equal",similar::ChangeTag::Delete=>"delete",similar::ChangeTag::Insert=>"insert"},"text":c.value()})).collect();
    let ignoring_whitespace = whitespace_diff(&old, &new);
    Ok(
        json!({"type":"comparison","from":a,"to":b,"lines":lines,"linesIgnoringWhitespace":ignoring_whitespace}),
    )
}
fn whitespace_diff(old: &str, new: &str) -> Vec<Value> {
    let old_lines: Vec<_> = old.split_inclusive('\n').collect();
    let new_lines: Vec<_> = new.split_inclusive('\n').collect();
    let normalized = |lines: &[&str]| {
        lines
            .iter()
            .map(|line| {
                line.chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
    };
    let a = normalized(&old_lines);
    let b = normalized(&new_lines);
    let mut lines = Vec::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        let (tag, old, new) = op.as_tag_tuple();
        match tag {
            similar::DiffTag::Equal => {
                for (i, j) in old.zip(new) {
                    lines.push(json!({"tag":"equal","text":old_lines[i],"newText":new_lines[j]}));
                }
            }
            similar::DiffTag::Delete => {
                for i in old {
                    lines.push(json!({"tag":"delete","text":old_lines[i]}));
                }
            }
            similar::DiffTag::Insert => {
                for j in new {
                    lines.push(json!({"tag":"insert","text":new_lines[j]}));
                }
            }
            similar::DiffTag::Replace => {
                for i in old {
                    lines.push(json!({"tag":"delete","text":old_lines[i]}));
                }
                for j in new {
                    lines.push(json!({"tag":"insert","text":new_lines[j]}));
                }
            }
        }
    }
    lines
}
pub fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}
pub fn scoped_asset(path: &Path, root: &Path) -> Result<String, String> {
    use base64::Engine;
    let root = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    let path = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !path.starts_with(&root) {
        return Err("Asset is outside the granted folder".into());
    }
    let bytes = read(&path)?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("Asset exceeds 4 MB".into());
    }
    let mime = image_mime(&path)
        .or_else(|| match path.extension()?.to_str()? {
            "css" => Some("text/css"),
            "js" => Some("application/javascript"),
            "woff" => Some("font/woff"),
            "woff2" => Some("font/woff2"),
            _ => None,
        })
        .ok_or("Unsupported asset type")?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}
pub fn workspace_html(source: &str, path: &Path, root: &Path) -> String {
    let pattern =
        regex::Regex::new(r#"(?i)(src|href)\s*=\s*["']([^"']+)["']"#).expect("constant regex");
    let parent = path.parent().unwrap_or(root);
    let html = pattern.replace_all(source, |caps: &regex::Captures<'_>| {
        let name = &caps[1];
        let link = &caps[2];
        if link.starts_with("data:") || link.starts_with('#') {
            return caps[0].to_owned();
        }
        let asset = if link.contains("://") || link.starts_with("//") {
            None
        } else {
            scoped_asset(&parent.join(link), root).ok()
        };
        format!(
            "{name}=\"{}\"",
            asset.unwrap_or_else(|| "about:blank".into())
        )
    });
    format!("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline' data:; img-src data: blob:; font-src data:; media-src data:; connect-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'\">{html}")
}
pub fn publish(name: &str, text: &str) -> Result<String, String> {
    let gh = crate::scm::resolve_gui_binary("gh")
        .ok_or("Install and authenticate the GitHub CLI before publishing")?;
    let output = run(
        Command::new(gh).args(["gist", "create", "--public", "--filename", name, "-"]),
        Some(text.as_bytes()),
        60,
    )?;
    let url = String::from_utf8(output).map_err(|e| e.to_string())?;
    let url = url.trim();
    gist_id(url)?;
    Ok(url.into())
}
fn gist_id(url: &str) -> Result<String, String> {
    let url = url::Url::parse(url).map_err(|e| e.to_string())?;
    if url.scheme() != "https" || url.host_str() != Some("gist.github.com") {
        return Err("Not a GitHub Gist URL".into());
    }
    let id = url
        .path_segments()
        .and_then(|mut s| s.rfind(|s| !s.is_empty()))
        .ok_or("Missing Gist id")?;
    if id.len() < 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid Gist id".into());
    }
    Ok(id.into())
}
pub fn revoke(url: &str) -> Result<(), String> {
    let id = gist_id(url)?;
    let gh = crate::scm::resolve_gui_binary("gh").ok_or("GitHub CLI is unavailable")?;
    run(
        Command::new(gh).args(["api", "--method", "DELETE", &format!("gists/{id}")]),
        None,
        60,
    )?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct PushLease {
    pub local: String,
    pub branch: String,
    pub expected: String,
    pub remote: String,
    pub reference: String,
    pub replaced: u64,
}
pub fn push_lease(cwd: &Path) -> Result<PushLease, String> {
    let branch = String::from_utf8(git(cwd, &["symbolic-ref", "--quiet", "HEAD"])?)
        .map_err(|e| e.to_string())?;
    let info = String::from_utf8(git(
        cwd,
        &[
            "for-each-ref",
            "--format=%(upstream:remotename)%00%(upstream:remoteref)",
            branch.trim(),
        ],
    )?)
    .map_err(|e| e.to_string())?;
    let (remote, reference) = info
        .trim()
        .split_once('\0')
        .ok_or("Set an upstream branch before pushing with a lease")?;
    if remote.is_empty() || remote.starts_with('-') || !reference.starts_with("refs/heads/") {
        return Err("Set an upstream remote branch before pushing with a lease".into());
    }
    let live = String::from_utf8(git(
        cwd,
        &["ls-remote", "--exit-code", "--", remote, reference],
    )?)
    .map_err(|e| e.to_string())?;
    let expected = live
        .split_whitespace()
        .next()
        .ok_or("Remote branch no longer exists")?
        .to_owned();
    let local = resolve_ref(cwd, "HEAD")?;
    if git(cwd, &["cat-file", "-e", &format!("{expected}^{{commit}}")]).is_err() {
        git(cwd, &["fetch", "--no-tags", "--", remote, reference])?;
    }
    let count = String::from_utf8(git(
        cwd,
        &["rev-list", "--count", &format!("{local}..{expected}")],
    )?)
    .map_err(|e| e.to_string())?;
    Ok(PushLease {
        local,
        branch: branch.trim().into(),
        expected,
        remote: remote.into(),
        reference: reference.into(),
        replaced: count
            .trim()
            .parse()
            .map_err(|_| "Invalid remote commit count")?,
    })
}
pub fn push_with_lease(cwd: &Path, plan: &PushLease) -> Result<(), String> {
    if resolve_ref(cwd, "HEAD")? != plan.local {
        return Err(
            "HEAD changed after the confirmation was prepared. Review a new push plan.".into(),
        );
    }
    if String::from_utf8(git(cwd, &["symbolic-ref", "--quiet", "HEAD"])?)
        .map_err(|e| e.to_string())?
        .trim()
        != plan.branch
    {
        return Err("The current branch changed. Review a new push plan.".into());
    }
    let lease = format!("--force-with-lease={}:{}", plan.reference, plan.expected);
    let refspec = format!("{}:{}", plan.local, plan.reference);
    run(
        Command::new("git")
            .current_dir(cwd)
            .args(["push", &lease, "--", &plan.remote, &refspec]),
        None,
        60,
    )?;
    Ok(())
}

pub fn markdown_assets(source: &str, path: &Path, root: &Path) -> Value {
    let pattern =
        regex::Regex::new(r#"!\[[^\]]*\]\(<?([^\s)>]+)>?(?:\s+[^)]*)?\)"#).expect("constant regex");
    let mut assets = serde_json::Map::new();
    let mut size = 0;
    for c in pattern.captures_iter(source).take(100) {
        let link = &c[1];
        if link.contains("://") || link.starts_with("data:") {
            continue;
        }
        if let Ok(data) = scoped_asset(&path.parent().unwrap_or(root).join(link), root) {
            size += data.len();
            if size > 8 * 1024 * 1024 {
                break;
            }
            assets.insert(link.into(), data.into());
        }
    }
    assets.into()
}
pub fn crop_image(
    path: &Path,
    expected: &[u8],
    rectangle: [u32; 4],
    directory: &Path,
) -> Result<PathBuf, String> {
    use std::io::Cursor;
    let bytes = read(path)?;
    if bytes != expected {
        return Err("The image changed while the crop was open. Reopen the crop tool.".into());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| e.to_string())?;
    let [x, y, w, h] = rectangle;
    if w == 0
        || h == 0
        || x.checked_add(w).is_none_or(|end| end > image.width())
        || y.checked_add(h).is_none_or(|end| end > image.height())
    {
        return Err("Crop lies outside the image".into());
    }
    let mut output = Cursor::new(Vec::new());
    image
        .crop_imm(x, y, w, h)
        .write_to(&mut output, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    if output.get_ref().len() > 20 * 1024 * 1024 {
        return Err("Cropped image exceeds 20 MB".into());
    }
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let target = directory.join(format!("cropped-{}.png", uuid::Uuid::new_v4()));
    let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    temporary
        .write_all(output.get_ref())
        .map_err(|e| e.to_string())?;
    temporary
        .persist_noclobber(&target)
        .map_err(|e| e.to_string())?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(unix)]
    fn document_read_rejects_fifos_without_waiting_for_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipe");
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(read(&path).unwrap_err().contains("regular file"));
    }
    #[test]
    fn whitespace_comparison_keeps_original_values_and_real_changes() {
        let lines = whitespace_diff("  call(a, b)\nold\n", "call(a,b)  \nnew\n");
        assert_eq!(lines[0]["tag"], "equal");
        assert_eq!(lines[0]["text"], "  call(a, b)\n");
        assert_eq!(lines[0]["newText"], "call(a,b)  \n");
        assert!(lines
            .iter()
            .any(|line| line["tag"] == "delete" && line["text"] == "old\n"));
        assert!(lines
            .iter()
            .any(|line| line["tag"] == "insert" && line["text"] == "new\n"));
    }
    #[test]
    fn crop_keeps_original_and_rejects_stale_or_invalid_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.png");
        image::RgbaImage::from_pixel(8, 6, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        let bytes = read(&path).unwrap();
        let cropped = crop_image(&path, &bytes, [2, 1, 4, 3], dir.path()).unwrap();
        assert_eq!(read(&path).unwrap(), bytes);
        assert_eq!(image::image_dimensions(cropped).unwrap(), (4, 3));
        assert!(crop_image(&path, &bytes, [u32::MAX, 0, 2, 1], dir.path()).is_err());
        std::fs::write(&path, b"changed").unwrap();
        assert!(crop_image(&path, &bytes, [0, 0, 1, 1], dir.path())
            .unwrap_err()
            .contains("changed"));
    }
    #[test]
    fn local_html_and_markdown_assets_respect_canonical_folder_grants() {
        let root = tempfile::tempdir().unwrap();
        let inside = root.path().join("granted");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join("style.css"), b"body{color:red}").unwrap();
        std::fs::write(root.path().join("private.css"), b"secret").unwrap();
        let source = r#"<link href="style.css"><script src="https://example.com/app.js"></script><link href="../private.css">"#;
        let html = workspace_html(source, &inside.join("index.html"), &inside);
        assert!(html.contains("data:text/css;base64,"));
        assert!(!html.contains("https://example.com"));
        assert!(!html.contains("secret"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path().join("private.css"), inside.join("escape.css"))
                .unwrap();
            assert!(scoped_asset(&inside.join("escape.css"), &inside).is_err());
        }
    }
    #[test]
    fn push_lease_rejects_remote_and_local_changes_after_review() {
        let root = tempfile::tempdir().unwrap();
        let remote = root.path().join("remote.git");
        let local = root.path().join("local");
        let peer = root.path().join("peer");
        git(root.path(), &["init", "--bare", remote.to_str().unwrap()]).unwrap();
        git(
            root.path(),
            &["init", "-b", "main", local.to_str().unwrap()],
        )
        .unwrap();
        let configure = |cwd: &Path| {
            git(cwd, &["config", "user.name", "Fixture"]).unwrap();
            git(cwd, &["config", "user.email", "fixture@example.invalid"]).unwrap();
        };
        configure(&local);
        let commit = |cwd: &Path, text: &str| {
            std::fs::write(cwd.join("a.txt"), text).unwrap();
            git(cwd, &["add", "a.txt"]).unwrap();
            git(cwd, &["commit", "-m", text]).unwrap();
        };
        commit(&local, "base");
        git(
            &local,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        )
        .unwrap();
        git(&local, &["push", "-u", "origin", "main"]).unwrap();
        git(
            root.path(),
            &[
                "clone",
                "-b",
                "main",
                remote.to_str().unwrap(),
                peer.to_str().unwrap(),
            ],
        )
        .unwrap();
        configure(&peer);
        commit(&local, "local");
        let plan = push_lease(&local).unwrap();
        assert_eq!(plan.replaced, 0);
        commit(&peer, "peer");
        git(&peer, &["push"]).unwrap();
        assert!(push_with_lease(&local, &plan).is_err());
        let plan = push_lease(&local).unwrap();
        assert_eq!(plan.replaced, 1);
        commit(&local, "new-local");
        assert!(push_with_lease(&local, &plan)
            .unwrap_err()
            .contains("HEAD changed"));
        let plan = push_lease(&local).unwrap();
        push_with_lease(&local, &plan).unwrap();
    }
    #[test]
    fn diff3_ranges_preserve_surrounding_bytes_and_crlf() {
        let s="before\r\n<<<<<<< HEAD\r\nleft\r\n||||||| base\r\nold\r\n=======\r\nright\r\n>>>>>>> branch\r\nafter";
        let c = conflicts(s).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].base.as_deref(), Some("old\r\n"));
        let mut result = s.to_owned();
        result.replace_range(c[0].start..c[0].end, &c[0].theirs);
        assert_eq!(result, "before\r\nright\r\nafter");
        assert!(conflicts("<<<<<<< h\nx\n").is_err());
    }
    #[test]
    fn notebook_roundtrip_keeps_unknown_metadata_and_outputs() {
        let s = r#"{"nbformat":4,"nbformat_minor":5,"vendor":7,"cells":[{"cell_type":"code","id":"a","source":["hi"],"metadata":{"x":1},"outputs":[{"data":{"custom/type":"x"}}]}]}"#;
        let mut d = notebook(s).unwrap();
        d["cells"][0]["source"] = json!(["bye"]);
        assert_eq!(d["vendor"], 7);
        assert_eq!(d["cells"][0]["metadata"]["x"], 1);
        assert_eq!(d["cells"][0]["outputs"][0]["data"]["custom/type"], "x");
    }
    #[test]
    fn anchors_reject_stale_and_invalid_unicode_boundaries() {
        let a = Annotation {
            from: 0,
            to: 2,
            quote: "é".into(),
            comment: "check".into(),
        };
        assert!(anchor_valid("éx", &a));
        assert!(!anchor_valid("xx", &a));
        assert!(!anchor_valid("éx", &Annotation { to: 1, ..a }));
    }
}
