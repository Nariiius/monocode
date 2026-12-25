//! App-owned desktop automation. Grants and target references live in this
//! process; exported MCP clients cannot bypass the manager's stop switch.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

mod bridge;
#[cfg(target_os = "macos")]
mod mac;
mod recording;
pub use bridge::Server;
pub use bridge::{cli, help, mcp_stdio, request};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Permissions {
    pub accessibility: bool,
    pub screen_recording: bool,
    #[serde(default)]
    pub input_monitoring: bool,
    pub platform: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub role: String,
    pub label: String,
    pub value: Option<String>,
    pub secure: bool,
    pub enabled: bool,
    pub depth: usize,
    pub actions: Vec<String>,
    pub bounds: Option<[f64; 4]>,
}
#[derive(Clone, Debug)]
pub(super) struct Reference {
    pub pid: i32,
    pub path: Vec<usize>,
    pub role: String,
    pub label: String,
    pub secure: bool,
    pub bounds: Option<[f64; 4]>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Permissions,
    Windows,
    Inspect {
        pid: i32,
    },
    Screenshot {
        window: u32,
    },
    Press {
        node: String,
    },
    SetText {
        node: String,
        text: String,
        #[serde(default)]
        secret: bool,
    },
    Key {
        pid: i32,
        key: String,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    TypeText {
        pid: i32,
        text: String,
        #[serde(default)]
        secret: bool,
    },
    Pointer {
        pid: i32,
        x: f64,
        y: f64,
        kind: PointerKind,
        button: PointerButton,
    },
    Click {
        pid: i32,
        x: f64,
        y: f64,
    },
    Scroll {
        pid: i32,
        lines: i32,
    },
    MoveWindow {
        node: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    SimulatorList,
    Simulator {
        device: String,
        command: SimulatorCommand,
    },
    AndroidList,
    Android {
        serial: String,
        command: AndroidCommand,
    },
    Wait {
        milliseconds: u64,
    },
    Stop,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerKind {
    Down,
    Up,
    Drag,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SimulatorCommand {
    Boot,
    Shutdown,
    OpenUrl {
        url: String,
    },
    Install {
        path: PathBuf,
    },
    Launch {
        bundle: String,
    },
    Terminate {
        bundle: String,
    },
    Screenshot,
    Tap {
        x: u32,
        y: u32,
    },
    Swipe {
        x1: u32,
        y1: u32,
        x2: u32,
        y2: u32,
        milliseconds: u32,
    },
    Text {
        text: String,
        #[serde(default)]
        secret: bool,
    },
    Button {
        button: String,
    },
    Rotate {
        orientation: String,
    },
    Tree,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AndroidCommand {
    Tap {
        x: u32,
        y: u32,
    },
    Swipe {
        x1: u32,
        y1: u32,
        x2: u32,
        y2: u32,
        milliseconds: u32,
    },
    Text {
        text: String,
        #[serde(default)]
        secret: bool,
    },
    Key {
        code: u32,
    },
    OpenUrl {
        url: String,
    },
    Install {
        path: PathBuf,
    },
    Launch {
        component: String,
    },
    Screenshot,
    Tree,
    Permission {
        operation: AndroidPermission,
        package: String,
        permission: String,
    },
    Logcat {
        lines: u32,
        #[serde(default)]
        filters: Vec<String>,
    },
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AndroidPermission {
    Grant,
    Revoke,
}
impl Action {
    pub fn class(&self) -> &'static str {
        match self {
            Self::Permissions
            | Self::Windows
            | Self::Inspect { .. }
            | Self::SimulatorList
            | Self::AndroidList => "inspect",
            Self::Screenshot { .. }
            | Self::Simulator {
                command: SimulatorCommand::Screenshot | SimulatorCommand::Tree,
                ..
            }
            | Self::Android {
                command:
                    AndroidCommand::Screenshot | AndroidCommand::Tree | AndroidCommand::Logcat { .. },
                ..
            } => "capture",
            Self::Simulator {
                command: SimulatorCommand::Text { secret: true, .. },
                ..
            }
            | Self::SetText { secret: true, .. }
            | Self::TypeText { secret: true, .. }
            | Self::Android {
                command: AndroidCommand::Text { secret: true, .. },
                ..
            } => "credential",
            Self::Wait { .. } => "wait",
            Self::Stop => "stop",
            _ => "change",
        }
    }
    pub fn summary(&self) -> String {
        match self {
            Self::Simulator {
                device,
                command: SimulatorCommand::Text { secret, .. },
            } => format!(
                "{} simulator text on {device}",
                if *secret { "Enter secure" } else { "Type" }
            ),
            Self::SetText { node, secret, .. } => format!(
                "{} text in {node}",
                if *secret { "Enter secure" } else { "Set" }
            ),
            Self::Android {
                serial,
                command: AndroidCommand::Text { secret, .. },
            } => format!(
                "{} Android text on {serial}",
                if *secret { "Enter secure" } else { "Type" }
            ),
            _ => {
                let mut v = serde_json::to_value(self).unwrap_or_default();
                if let Some(o) = v.as_object_mut() {
                    o.remove("text");
                }
                v.to_string()
            }
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub at_ms: u64,
    pub class: String,
    pub summary: String,
    pub action: Option<Action>,
    pub manual: bool,
    #[serde(default)]
    pub target: Option<Target>,
    /// Original window bounds for translating demonstration pointer coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_bounds: Option<[f64; 4]>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    pub app: String,
    pub role: String,
    pub label: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Workflow {
    pub version: u32,
    pub name: String,
    pub steps: Vec<Step>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum GrantTarget {
    /// Explicit UI grant for desktop applications; emulator grants stay separate.
    Desktop,
    Application {
        pid: i32,
        app: String,
    },
    Simulator {
        udid: String,
    },
    Android {
        serial: String,
    },
}
#[derive(Default)]
struct State {
    owner: Option<String>,
    target: Option<GrantTarget>,
    refs: HashMap<String, Reference>,
    windows: Vec<WindowInfo>,
    workflow: Option<(Instant, Workflow)>,
    last_recording: Option<Workflow>,
    history: Vec<String>,
    audit: Vec<AuditEntry>,
}
/// One append-only audit record for computer-use grants and actions,
/// hash-chained to the previous entry (Ghostex audit pattern).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditEntry {
    pub seq: u64,
    pub at_ms: i64,
    pub actor: String,
    pub action: String,
    pub summary: String,
    pub outcome: String,
    pub prev_hash: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hash: String,
}
impl Default for AuditEntry {
    fn default() -> Self {
        Self {
            seq: 0,
            at_ms: 0,
            actor: String::new(),
            action: String::new(),
            summary: String::new(),
            outcome: String::new(),
            prev_hash: GENESIS_HASH.into(),
            hash: String::new(),
        }
    }
}
impl AuditEntry {
    fn computed_hash(&self) -> String {
        let mut body = self.clone();
        body.hash.clear();
        let text = serde_json::to_string(&body).unwrap_or_default();
        sha2_hex(&text)
    }
}

pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// On-disk audit rotation: past this many entries the file is rewritten
/// as a checkpoint entry plus the retained tail (re-chained), bounding
/// startup verification cost. In-memory retention stays at 1000.
const AUDIT_FILE_MAX_ENTRIES: usize = 10_000;
const AUDIT_RETAIN_ENTRIES: usize = 1_000;

fn sha2_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub struct Controller {
    root: PathBuf,
    enabled: AtomicBool,
    epoch: AtomicU64,
    operation: Mutex<()>,
    state: Mutex<State>,
    demonstration: Mutex<Option<recording::Capture>>,
    backend: Mutex<crate::cua_backend::CuBackend>,
    cua: Mutex<Option<crate::cua_backend::CuaClient>>,
}
fn audit_file(root: &Path) -> PathBuf {
    root.join("security").join("computer-use-audit.jsonl")
}

fn append_audit_line(path: &Path, entry: &AuditEntry) {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    if let Ok(line) = serde_json::to_string(entry) {
        let _ = writeln!(file, "{line}");
    }
}

fn verify_chain(entries: &[AuditEntry]) -> Result<(), String> {
    verify_chain_mode(entries, false)
}

/// Windowed verify for the in-memory tail: the first retained entry's
/// prev_hash anchors the window (older entries were rotated/trimmed).
fn verify_chain_window(entries: &[AuditEntry]) -> Result<(), String> {
    verify_chain_mode(entries, true)
}

fn verify_chain_mode(entries: &[AuditEntry], anchor_first: bool) -> Result<(), String> {
    let mut prev = GENESIS_HASH.to_string();
    for (index, entry) in entries.iter().enumerate() {
        if index == 0 && (anchor_first || entry.action == "checkpoint") {
            prev = entry.prev_hash.clone();
        }
        if entry.prev_hash != prev {
            return Err(format!(
                "audit chain broken at seq {}: prev_hash mismatch",
                entry.seq
            ));
        }
        if entry.computed_hash() != entry.hash {
            return Err(format!(
                "audit chain broken at seq {}: hash mismatch",
                entry.seq
            ));
        }
        prev = entry.hash.clone();
    }
    Ok(())
}

/// Rewrite an oversized audit file as [checkpoint] + re-chained retained
/// tail. The checkpoint records the dropped count and anchors prev_hash
/// to the dropped tail's last hash; retained entries keep their seq and
/// content with linkage recomputed from the checkpoint forward.
fn rotate_audit_if_needed(path: &Path, entries: Vec<AuditEntry>) -> Vec<AuditEntry> {
    if entries.len() <= AUDIT_FILE_MAX_ENTRIES {
        return entries;
    }
    let Some(tail) = entries.last() else {
        return entries;
    };
    let tail_hash = tail.hash.clone();
    let tail_seq = tail.seq;
    let retained_from = entries.len() - AUDIT_RETAIN_ENTRIES;
    let first_retained_seq = entries[retained_from].seq;
    let mut checkpoint = AuditEntry {
        seq: first_retained_seq.saturating_sub(1),
        at_ms: crate::time::now_ms() as i64,
        actor: "system".into(),
        action: "checkpoint".into(),
        summary: format!(
            "rotation checkpoint: dropped {} entries up to seq {tail_seq}; tail hash anchored",
            entries.len() - AUDIT_RETAIN_ENTRIES
        ),
        outcome: "rotated".into(),
        prev_hash: tail_hash,
        hash: String::new(),
    };
    checkpoint.hash = checkpoint.computed_hash();
    let mut rotated: Vec<AuditEntry> = Vec::with_capacity(AUDIT_RETAIN_ENTRIES + 1);
    let mut prev = checkpoint.hash.clone();
    for mut entry in entries.into_iter().skip(retained_from) {
        entry.prev_hash = prev;
        entry.hash = entry.computed_hash();
        prev = entry.hash.clone();
        rotated.push(entry);
    }
    let mut full: Vec<AuditEntry> = Vec::with_capacity(rotated.len() + 1);
    full.push(checkpoint);
    full.append(&mut rotated);
    if write_audit_file(path, &full).is_err() {
        return full;
    }
    full
}

fn write_audit_file(path: &Path, entries: &[AuditEntry]) -> Result<(), String> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut tmp = path.to_path_buf();
    tmp.set_extension("jsonl.tmp");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|e| e.to_string())?;
        for entry in entries {
            let line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
            writeln!(file, "{line}").map_err(|e| e.to_string())?;
        }
        file.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Load the valid prefix of the audit chain. A broken tail is quarantined
/// to `computer-use-audit.jsonl.broken-<ts>` and a fresh chain starts with
/// a `chain_reset` entry explaining what happened.
fn load_audit_chain(root: &Path) -> Vec<AuditEntry> {
    let path = audit_file(root);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut entries: Vec<AuditEntry> = Vec::new();
    let mut broken_at: Option<usize> = None;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<AuditEntry>(line) {
            Ok(entry) => entries.push(entry),
            Err(_) => {
                broken_at = Some(entries.len());
                break;
            }
        }
    }
    if broken_at.is_none() && verify_chain(&entries).is_err() {
        broken_at = Some(
            entries
                .iter()
                .position(|e| {
                    let idx = entries.iter().position(|x| x.seq == e.seq).unwrap_or(0);
                    verify_chain(&entries[..=idx]).is_err()
                })
                .unwrap_or(0),
        );
    }
    match broken_at {
        None => rotate_audit_if_needed(&path, entries),
        Some(valid) => {
            let stamp = crate::time::now_ms();
            let quarantined = path.with_extension(format!("jsonl.broken-{stamp}"));
            let _ = std::fs::rename(&path, &quarantined);
            let mut kept: Vec<AuditEntry> = entries.into_iter().take(valid).collect();
            let prev_hash = kept
                .last()
                .map(|e| e.hash.clone())
                .unwrap_or_else(|| GENESIS_HASH.to_string());
            let seq = kept.last().map(|e| e.seq + 1).unwrap_or(1);
            let mut reset = AuditEntry {
                seq,
                at_ms: stamp as i64,
                actor: "system".into(),
                action: "chain_reset".into(),
                summary: format!(
                    "audit chain broken at entry {}; previous log quarantined",
                    valid + 1
                ),
                outcome: "quarantined".into(),
                prev_hash,
                hash: String::new(),
            };
            reset.hash = reset.computed_hash();
            append_audit_line(&path, &reset);
            kept.push(reset);
            kept
        }
    }
}

impl Controller {
    fn run(
        &self,
        command: &mut std::process::Command,
        input: Option<&[u8]>,
        epoch: u64,
    ) -> Result<Vec<u8>, String> {
        use std::io::{Read, Write};
        use std::process::Stdio;
        if self.epoch.load(Ordering::SeqCst) != epoch || !self.enabled() {
            return Err("Stopped".into());
        }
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
        let read = |pipe: Box<dyn Read + Send>| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let result = pipe.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes);
                let _ = tx.send((result, bytes));
            });
            rx
        };
        let out = read(Box::new(child.stdout.take().ok_or("No output")?));
        let err = read(Box::new(child.stderr.take().ok_or("No error output")?));
        if let Some(input) = input {
            let bytes = input.to_vec();
            let mut stdin = child.stdin.take().ok_or("No stdin")?;
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            });
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if !self.enabled() || self.epoch.load(Ordering::SeqCst) != epoch {
                crate::process::terminate(&mut child);
                return Err("Stopped".into());
            }
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Err(e) => {
                    crate::process::terminate(&mut child);
                    return Err(e.to_string());
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                Ok(None) => {
                    crate::process::terminate(&mut child);
                    return Err("Computer-use command timed out".into());
                }
            }
        };
        // A helper can inherit these pipes and outlive the immediate child.
        // Keep Stop effective while waiting for it, and terminate its group
        // instead of leaving an orphaned automation command running.
        let mut receive =
            |receiver: std::sync::mpsc::Receiver<(std::io::Result<usize>, Vec<u8>)>| loop {
                if !self.enabled() || self.epoch.load(Ordering::SeqCst) != epoch {
                    crate::process::terminate(&mut child);
                    return Err("Stopped".to_owned());
                }
                if Instant::now() >= deadline {
                    crate::process::terminate(&mut child);
                    return Err("Computer-use output pipe timed out".to_owned());
                }
                match receiver.recv_timeout(Duration::from_millis(25)) {
                    Ok(result) => return Ok(result),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        crate::process::terminate(&mut child);
                        return Err("Computer-use output reader closed".to_owned());
                    }
                }
            };
        let (out_result, stdout) = receive(out)?;
        let (err_result, stderr) = receive(err)?;
        out_result.map_err(|e| e.to_string())?;
        err_result.map_err(|e| e.to_string())?;
        if stdout.len() > 16 * 1024 * 1024 || stderr.len() > 16 * 1024 * 1024 {
            return Err("Command output exceeds 16 MB".into());
        }
        if !status.success() {
            return Err(String::from_utf8_lossy(&stderr).trim().to_owned());
        }
        Ok(stdout)
    }
    pub fn new(root: PathBuf) -> Arc<Self> {
        // An empty/`.` root (e.g. an in-memory store's data dir) would
        // scatter audit/workflow files into the process cwd; use an
        // ephemeral temp root instead.
        let root = if root.as_os_str().is_empty() || root == Path::new(".") {
            std::env::temp_dir().join("monocode-computer-use-ephemeral")
        } else {
            root
        };
        let audit = load_audit_chain(&root);
        let backend = crate::cua_backend::load_backend(&root);
        Arc::new(Self {
            root,
            enabled: AtomicBool::new(false),
            epoch: AtomicU64::new(1),
            operation: Mutex::new(()),
            state: Mutex::new(State {
                audit,
                ..State::default()
            }),
            demonstration: Mutex::new(None),
            backend: Mutex::new(backend),
            cua: Mutex::new(None),
        })
    }

    fn audit_path(&self) -> PathBuf {
        self.root.join("security").join("computer-use-audit.jsonl")
    }

    /// Append one chained audit entry (memory + file). Best-effort file
    /// persistence: the in-memory chain stays authoritative for verify().
    fn record_audit(&self, actor: &str, action: &str, summary: &str, outcome: &str) {
        let entry = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let prev_hash = state
                .audit
                .last()
                .map(|e| e.hash.clone())
                .unwrap_or_else(|| GENESIS_HASH.to_string());
            let seq = state.audit.last().map(|e| e.seq + 1).unwrap_or(1);
            let mut entry = AuditEntry {
                seq,
                at_ms: crate::time::now_ms() as i64,
                actor: actor.to_string(),
                action: action.to_string(),
                summary: crate::delegation::redact_secrets(summary)
                    .chars()
                    .take(240)
                    .collect(),
                outcome: crate::delegation::redact_secrets(outcome)
                    .chars()
                    .take(240)
                    .collect(),
                prev_hash,
                hash: String::new(),
            };
            entry.hash = entry.computed_hash();
            state.audit.push(entry.clone());
            if state.audit.len() > 1000 {
                let drop = state.audit.len() - 1000;
                state.audit.drain(..drop);
            }
            entry
        };
        append_audit_line(&self.audit_path(), &entry);
    }

    pub fn audit_entries(&self) -> Vec<AuditEntry> {
        self.state
            .lock()
            .map(|s| s.audit.clone())
            .unwrap_or_default()
    }

    /// Walk the in-memory chain recomputing hashes; Ok(count) when intact.
    pub fn verify_audit(&self) -> Result<usize, String> {
        let entries = self.audit_entries();
        verify_chain_window(&entries).map(|()| entries.len())
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn grant(&self, owner: &str) -> Result<(), String> {
        if owner.is_empty() || owner.len() > 80 || owner.chars().any(char::is_control) {
            return Err("Invalid automation owner".into());
        }
        self.stop();
        self.state
            .lock()
            .map_err(|_| "Computer-use state unavailable")?
            .owner = Some(owner.into());
        self.enabled.store(true, Ordering::SeqCst);
        self.record_audit(owner, "grant", "automation grant issued", "ok");
        Ok(())
    }
    pub fn grant_target(&self, owner: &str, target: GrantTarget) -> Result<(), String> {
        match &target {
            GrantTarget::Application { pid, app } if *pid <= 0 || app.trim().is_empty() => {
                return Err("Select an application window first".into());
            }
            GrantTarget::Simulator { udid } if uuid::Uuid::parse_str(udid).is_err() => {
                return Err("Select a simulator UDID first".into());
            }
            GrantTarget::Android { serial }
                if serial.is_empty()
                    || serial.starts_with('-')
                    || serial.chars().any(char::is_control) =>
            {
                return Err("Select an Android device first".into());
            }
            _ => {}
        }
        self.grant(owner)?;
        self.state.lock().map_err(|_| "State unavailable")?.target = Some(target);
        Ok(())
    }
    pub fn target(&self) -> Option<GrantTarget> {
        self.state.lock().ok()?.target.clone()
    }
    fn authorize_target(&self, owner: &str, action: &Action) -> Result<(), String> {
        if owner != "agent"
            || matches!(
                action,
                Action::Permissions
                    | Action::Stop
                    | Action::Wait { .. }
                    | Action::Windows
                    | Action::SimulatorList
                    | Action::AndroidList
            )
        {
            return Ok(());
        }
        let target = self.target().ok_or(
            "Select a specific application or device in the manager before granting agent control",
        )?;
        let allowed = match (&target, action) {
            (
                GrantTarget::Desktop,
                Action::Inspect { .. }
                | Action::Key { .. }
                | Action::Click { .. }
                | Action::Pointer { .. }
                | Action::TypeText { .. }
                | Action::Scroll { .. }
                | Action::Press { .. }
                | Action::SetText { .. }
                | Action::MoveWindow { .. }
                | Action::Screenshot { .. },
            ) => true,
            (
                GrantTarget::Application { pid, .. },
                Action::Inspect { pid: id }
                | Action::Key { pid: id, .. }
                | Action::Click { pid: id, .. }
                | Action::Pointer { pid: id, .. }
                | Action::TypeText { pid: id, .. }
                | Action::Scroll { pid: id, .. },
            ) => pid == id,
            (
                GrantTarget::Application { pid, .. },
                Action::Press { node }
                | Action::SetText { node, .. }
                | Action::MoveWindow { node, .. },
            ) => self.reference(node)?.pid == *pid,
            (GrantTarget::Application { pid, app }, Action::Screenshot { window }) => windows()?
                .iter()
                .any(|w| w.pid == *pid && w.app == *app && w.id == *window),
            (GrantTarget::Simulator { udid }, Action::Simulator { device, .. }) => udid == device,
            (GrantTarget::Android { serial }, Action::Android { serial: id, .. }) => serial == id,
            _ => false,
        };
        if !allowed {
            return Err("This action is outside the application's or device's agent grant".into());
        }
        if let GrantTarget::Application { pid, app } = target {
            if !windows()?.iter().any(|w| w.pid == pid && w.app == app) {
                return Err(
                    "The granted application changed. Select its window and grant access again."
                        .into(),
                );
            }
        }
        Ok(())
    }
    pub fn stop(&self) {
        self.enabled.store(false, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut capture) = self.demonstration.lock() {
            capture.take();
        }
        if let Ok(mut s) = self.state.lock() {
            if let Some((_, workflow)) = s.workflow.take() {
                s.last_recording = Some(workflow);
            }
            let actor = s.owner.clone().unwrap_or_else(|| "system".into());
            s.owner = None;
            s.target = None;
            s.refs.clear();
            s.history.push("Stopped; automation grant revoked".into());
            drop(s);
            self.record_audit(&actor, "stop", "automation stopped; grant revoked", "ok");
        }
    }
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
    pub fn owner(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.owner.clone())
    }
    fn check(&self, owner: &str, epoch: u64) -> Result<(), String> {
        if !self.enabled() || self.epoch.load(Ordering::SeqCst) != epoch {
            return Err("Computer use is stopped. Enable a new grant in the manager.".into());
        }
        if self.owner().as_deref() != Some(owner) {
            return Err("Another owner holds computer use. Ask the user to transfer the grant in the manager.".into());
        }
        Ok(())
    }
    pub fn recording(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.workflow.is_some())
    }
    pub fn record(&self, name: &str) -> Result<(), String> {
        if self.recording() {
            return Err("Finish the current recording first".into());
        }
        let mut s = self
            .state
            .lock()
            .map_err(|_| "Computer-use state unavailable")?;
        s.workflow = Some((
            Instant::now(),
            Workflow {
                version: 1,
                name: name.chars().take(100).collect(),
                steps: vec![],
            },
        ));
        Ok(())
    }
    pub fn finish_recording(&self) -> Option<Workflow> {
        if let Ok(mut capture) = self.demonstration.lock() {
            capture.take();
        }
        let mut s = self.state.lock().ok()?;
        let (_, workflow) = s.workflow.take()?;
        s.last_recording = Some(workflow.clone());
        Some(workflow)
    }
    /// Only the native manager calls this after an explicit user action. It is
    /// deliberately absent from Action and the CLI/MCP wire protocol.
    pub fn record_demonstration(self: &Arc<Self>, window: WindowInfo) -> Result<(), String> {
        self.check("local", self.epoch.load(Ordering::SeqCst))?;
        if window.pid == std::process::id() as i32
            || !windows()?
                .iter()
                .any(|w| w.id == window.id && w.pid == window.pid && w.app == window.app)
        {
            return Err("Choose an available external application window".into());
        }
        self.record(&format!("{} demonstration", window.app))?;
        let epoch = self.epoch.load(Ordering::SeqCst);
        match recording::Capture::start(Arc::downgrade(self), epoch, window) {
            Ok(capture) => {
                let mut current = self
                    .demonstration
                    .lock()
                    .map_err(|_| "Recorder unavailable")?;
                self.check("local", epoch)?;
                *current = Some(capture);
                Ok(())
            }
            Err(error) => {
                self.finish_recording();
                Err(error)
            }
        }
    }
    pub fn demonstrating(&self) -> bool {
        self.demonstration
            .lock()
            .is_ok_and(|capture| capture.as_ref().is_some_and(recording::Capture::active))
    }
    pub fn last_recording(&self) -> Option<Workflow> {
        self.state.lock().ok()?.last_recording.clone()
    }
    pub fn save_workflow(&self, workflow: &Workflow) -> Result<PathBuf, String> {
        if workflow.steps.len() > 1000 {
            return Err("Workflow exceeds 1000 actions".into());
        }
        let dir = self.root.join("computer-use/workflows");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
        private_file(
            &path,
            &serde_json::to_vec_pretty(workflow).map_err(|e| e.to_string())?,
        )?;
        Ok(path)
    }
    pub fn workflows(&self) -> Vec<(PathBuf, Workflow)> {
        let dir = self.root.join("computer-use/workflows");
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .take(100)
            .filter_map(|e| {
                let bytes = crate::documents::read(&e.path()).ok()?;
                let w: Workflow = serde_json::from_slice(&bytes).ok()?;
                if w.version != 1 || w.steps.len() > 1000 {
                    return None;
                }
                Some((e.path(), w))
            })
            .collect()
    }
    pub fn replay(&self, owner: &str, workflow: &Workflow) -> Result<Value, String> {
        if workflow.version != 1 || workflow.steps.len() > 1000 {
            return Err("Unsupported workflow".into());
        }
        if workflow
            .steps
            .iter()
            .any(|s| s.manual || s.action.is_none())
        {
            return Err("This recording contains credential entry. Supply those steps manually; secrets are never stored for replay.".into());
        }
        if self.demonstrating() {
            return Err("Finish recording before replaying a workflow".into());
        }
        let epoch = self.epoch.load(Ordering::SeqCst);
        let mut previous_ms = 0;
        for step in &workflow.steps {
            self.check(owner, epoch)?;
            let delay = step.at_ms.saturating_sub(previous_ms).min(10_000);
            previous_ms = step.at_ms;
            let deadline = Instant::now() + Duration::from_millis(delay);
            while Instant::now() < deadline {
                self.check(owner, epoch)?;
                std::thread::sleep(Duration::from_millis(20));
            }

            let mut action = step.action.clone().ok_or("Missing action")?;
            if matches!(
                action,
                Action::Press { .. } | Action::SetText { .. } | Action::MoveWindow { .. }
            ) {
                let target=step.target.as_ref().ok_or("This older recording has no accessibility target. Record it again before replay.")?;
                let available = windows()?;
                let mut pids = available
                    .iter()
                    .filter(|w| w.app == target.app)
                    .map(|w| w.pid)
                    .collect::<Vec<_>>();
                pids.sort();
                pids.dedup();
                if pids.len() != 1 {
                    return Err(format!(
                        "Open exactly one {} application instance before replay",
                        target.app
                    ));
                }
                let (nodes, refs) = inspect(pids[0])?;
                let matched = nodes
                    .iter()
                    .filter(|n| !n.secure && n.role == target.role && n.label == target.label)
                    .collect::<Vec<_>>();
                if matched.len() != 1 {
                    return Err("Recorded accessibility target is missing or ambiguous. Inspect the app and record the workflow again.".into());
                }
                let node = matched[0].id.clone();
                self.state
                    .lock()
                    .map_err(|_| "State unavailable")?
                    .refs
                    .extend(refs);
                match &mut action {
                    Action::Press { node: id }
                    | Action::SetText { node: id, .. }
                    | Action::MoveWindow { node: id, .. } => *id = node,
                    _ => {}
                }
            }
            if matches!(
                action,
                Action::Key { .. }
                    | Action::Click { .. }
                    | Action::Pointer { .. }
                    | Action::TypeText { .. }
                    | Action::Scroll { .. }
                    | Action::Screenshot { .. }
            ) {
                let target = step.target.as_ref().ok_or("This older recording has no application window identity. Record it again before replay.")?;
                let available = windows()?;
                let target = replay_window(target, &available)?;
                match &mut action {
                    Action::Key { pid, .. }
                    | Action::Click { pid, .. }
                    | Action::Pointer { pid, .. }
                    | Action::TypeText { pid, .. }
                    | Action::Scroll { pid, .. } => *pid = target.pid,
                    Action::Screenshot { window } => *window = target.id,
                    _ => {}
                }
                if let Some(bounds) = step.window_bounds {
                    recording::translate_pointer(&mut action, bounds, target)?;
                }
            }
            self.execute(owner, action)?;
        }
        Ok(json!({"completed":workflow.steps.len()}))
    }
    pub fn history(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|s| s.history.clone())
            .unwrap_or_default()
    }
    pub fn execute(&self, owner: &str, action: Action) -> Result<Value, String> {
        if matches!(action, Action::Stop) {
            self.stop();
            return Ok(json!({"stopped":true}));
        }
        if matches!(action, Action::Permissions) {
            return serde_json::to_value(permissions()).map_err(|e| e.to_string());
        }
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Computer-use action already running; wait or press Stop")?;
        let epoch = self.epoch.load(Ordering::SeqCst);
        self.check(owner, epoch)?;
        validate(&action)?;
        self.authorize_target(owner, &action)?;
        let result = self.perform(&action, epoch).map_err(|error| if action.class()=="credential"{"Secure text entry failed. Inspect the control and try again; application output is withheld.".into()}else{error});
        self.record_audit(
            owner,
            action.class(),
            &action.summary(),
            match &result {
                Ok(_) => "ok",
                Err(error) => error.as_str(),
            },
        );
        self.check(owner, epoch)?;
        if let Ok(mut s) = self.state.lock() {
            let summary = format!(
                "{} · {}",
                action.summary(),
                if result.is_ok() { "done" } else { "failed" }
            );
            s.history.push(summary);
            if s.history.len() > 200 {
                s.history.remove(0);
            }
            if result.is_ok() {
                let target = match &action {
                    Action::Press { node }
                    | Action::SetText { node, .. }
                    | Action::MoveWindow { node, .. } => {
                        s.refs.get(node).filter(|r| !r.secure).and_then(|r| {
                            s.windows.iter().find(|w| w.pid == r.pid).map(|w| Target {
                                app: w.app.clone(),
                                role: r.role.clone(),
                                label: r.label.clone(),
                            })
                        })
                    }
                    Action::Key { pid, .. }
                    | Action::Click { pid, .. }
                    | Action::Pointer { pid, .. }
                    | Action::TypeText { pid, .. }
                    | Action::Scroll { pid, .. } => {
                        let available = s
                            .windows
                            .iter()
                            .filter(|w| w.pid == *pid)
                            .collect::<Vec<_>>();
                        if available.len() == 1 {
                            Some(window_target(available[0]))
                        } else {
                            None
                        }
                    }
                    Action::Screenshot { window } => s
                        .windows
                        .iter()
                        .find(|w| w.id == *window)
                        .map(window_target),
                    _ => None,
                };
                if let Some((start, w)) = &mut s.workflow {
                    if w.steps.len() < 1000 {
                        w.steps.push(recorded_step(
                            &action,
                            start.elapsed().as_millis() as u64,
                            target,
                        ));
                    }
                }
            }
        }
        result.map(|mut value| {
            if owner == "agent" {
                match (&action, self.target()) {
                    (Action::Windows, Some(GrantTarget::Desktop)) => {}
                    (Action::Windows, Some(GrantTarget::Application { pid, app })) => {
                        if let Some(rows) = value.as_array_mut() {
                            rows.retain(|w| w["pid"] == pid && w["app"] == app);
                        }
                    }
                    (Action::Windows, _) => value = json!([]),
                    (Action::SimulatorList, Some(GrantTarget::Simulator { udid })) => {
                        if let Some(runtimes) = value["devices"].as_object_mut() {
                            for devices in runtimes.values_mut() {
                                if let Some(rows) = devices.as_array_mut() {
                                    rows.retain(|d| d["udid"] == udid);
                                }
                            }
                        }
                    }
                    (Action::SimulatorList, _) => value = json!({"devices":{}}),
                    (Action::AndroidList, Some(GrantTarget::Android { serial })) => {
                        if let Some(rows) = value["devices"].as_array_mut() {
                            rows.retain(|d| d["serial"] == serial);
                        }
                    }
                    (Action::AndroidList, _) => value = json!({"devices":[]}),
                    _ => {}
                }
            }
            value
        })
    }
    fn reference(&self, id: &str) -> Result<Reference, String> {
        self.state
            .lock()
            .map_err(|_| "Computer-use state unavailable")?
            .refs
            .get(id)
            .cloned()
            .ok_or_else(|| "Stale element reference. Inspect the app again.".into())
    }
    pub fn backend(&self) -> crate::cua_backend::CuBackend {
        *self.backend.lock().expect("backend lock")
    }

    pub fn set_backend(&self, backend: crate::cua_backend::CuBackend) {
        *self.backend.lock().expect("backend lock") = backend;
        *self.cua.lock().expect("cua lock") = None;
        let _ = crate::cua_backend::save_backend(&self.root, backend);
    }

    pub fn cua_available(&self) -> bool {
        crate::desktop_tools::detect().cua_driver.is_some()
    }

    fn cua_client(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, Option<crate::cua_backend::CuaClient>>, String> {
        let mut guard = self.cua.lock().map_err(|_| "State unavailable")?;
        if guard.is_none() {
            let binary = crate::desktop_tools::detect()
                .cua_driver
                .ok_or("cua-driver is not installed (install it from the Computer Use panel)")?;
            *guard = Some(crate::cua_backend::CuaClient::spawn(&binary)?);
        }
        Ok(guard)
    }

    fn cua_perform(&self, action: &Action, epoch: u64) -> Result<Value, String> {
        use crate::cua_backend::CuaClient;
        let desktop = json!({"kind": "desktop", "display_id": "primary"});
        let mut guard = self.cua_client()?;
        let client: &mut CuaClient = guard.as_mut().expect("client just spawned");
        let center = |bounds: Option<[f64; 4]>| -> Result<(f64, f64), String> {
            let [x, y, w, h] =
                bounds.ok_or("This node has no bounds for the Cua backend; use Native AX")?;
            Ok((x + w / 2., y + h / 2.))
        };
        let _ = epoch;
        match action {
            Action::Screenshot { .. } => {
                if !permissions().screen_recording {
                    return Err("Enable Screen Recording for Monocode Preview in System Settings, then retry.".into());
                }
                let path = self.capture_path()?;
                client.call(
                    "get_desktop_state",
                    json!({"session": "monocode", "screenshot_out_file": path.to_string_lossy()}),
                )?;
                Ok(json!({"path": path, "mime": "image/png", "backend": "cua"}))
            }
            Action::Press { node } => {
                let r = self.reference(node)?;
                let (x, y) = center(r.bounds)?;
                client.call("click", json!({"target": desktop, "delivery_mode": "foreground", "x": x, "y": y, "button": "left"}))?;
                client.last_x = x;
                client.last_y = y;
                Ok(json!({"pressed": node, "backend": "cua"}))
            }
            Action::SetText { node, text, secret } => {
                let r = self.reference(node)?;
                if r.secure && !*secret {
                    return Err(
                        "Use secure text entry for this field. Its contents will not be recorded."
                            .into(),
                    );
                }
                let (x, y) = center(r.bounds)?;
                client.call("click", json!({"target": desktop, "delivery_mode": "foreground", "x": x, "y": y, "button": "left"}))?;
                client.call("type_text", json!({"text": text}))?;
                client.last_x = x;
                client.last_y = y;
                Ok(json!({"updated": node, "secret": secret, "backend": "cua"}))
            }
            Action::Key { key, modifiers, .. } => {
                let mapped = match key.as_str() {
                    "enter" => "return",
                    "esc" => "escape",
                    "delete" | "del" => "backspace",
                    other => other,
                };
                client.call("press_key", json!({"key": mapped, "modifiers": modifiers}))?;
                Ok(json!({"sent": true, "backend": "cua"}))
            }
            Action::TypeText { text, .. } => {
                if text.len() > 4096 {
                    return Err("Text exceeds 4096 bytes".into());
                }
                client.call("type_text", json!({"text": text}))?;
                Ok(json!({"sent": true, "backend": "cua"}))
            }
            Action::Click { x, y, .. } => {
                client.call("click", json!({"target": desktop, "delivery_mode": "background", "x": x, "y": y, "button": "left"}))?;
                client.last_x = *x;
                client.last_y = *y;
                Ok(json!({"clicked": true, "backend": "cua"}))
            }
            Action::Pointer {
                x, y, kind, button, ..
            } => {
                let button_name = match button {
                    PointerButton::Left => "left",
                    PointerButton::Right => "right",
                    PointerButton::Middle => "middle",
                };
                match kind {
                    PointerKind::Down => {
                        client.call("click", json!({"target": desktop, "delivery_mode": "background", "x": x, "y": y, "button": button_name}))?;
                    }
                    PointerKind::Up => {}
                    PointerKind::Drag => {
                        client.call("drag", json!({"from_x": client.last_x, "from_y": client.last_y, "to_x": x, "to_y": y, "button": button_name}))?;
                    }
                }
                client.last_x = *x;
                client.last_y = *y;
                Ok(json!({"sent": true, "backend": "cua"}))
            }
            Action::Scroll { lines, .. } => {
                let (x, y) = if client.last_x == 0. && client.last_y == 0. {
                    (960., 540.)
                } else {
                    (client.last_x, client.last_y)
                };
                client.call("scroll", json!({"target": desktop, "delivery_mode": "foreground", "x": x, "y": y, "direction": if *lines >= 0 { "down" } else { "up" }, "amount": (*lines).abs().clamp(1, 50), "by": "line"}))?;
                Ok(json!({"scrolled": true, "backend": "cua"}))
            }
            _ => Err("Action not supported by the Cua backend".into()),
        }
    }

    fn perform(&self, action: &Action, epoch: u64) -> Result<Value, String> {
        let use_cua = *self.backend.lock().expect("backend lock")
            == crate::cua_backend::CuBackend::Cua
            && matches!(
                action,
                Action::Screenshot { .. }
                    | Action::Press { .. }
                    | Action::SetText { .. }
                    | Action::Key { .. }
                    | Action::TypeText { .. }
                    | Action::Pointer { .. }
                    | Action::Click { .. }
                    | Action::Scroll { .. }
            );
        if use_cua {
            match self.cua_perform(action, epoch) {
                Ok(value) => return Ok(value),
                Err(_) => {} // fall through to the native driver
            }
        }
        self.perform_native(action, epoch)
    }

    fn perform_native(&self, action: &Action, epoch: u64) -> Result<Value, String> {
        match action {
            Action::Windows => {
                let windows = windows()?;
                if self.epoch.load(Ordering::SeqCst) != epoch {
                    return Err("Stopped".into());
                }
                self.state.lock().map_err(|_| "State unavailable")?.windows = windows.clone();
                serde_json::to_value(windows).map_err(|e| e.to_string())
            }
            Action::Inspect { pid } => {
                let (nodes, refs) = inspect(*pid)?;
                if self.epoch.load(Ordering::SeqCst) != epoch {
                    return Err("Stopped".into());
                }
                let mut s = self.state.lock().map_err(|_| "State unavailable")?;
                s.refs.retain(|_, r| r.pid != *pid);
                s.refs.extend(refs);
                Ok(json!({"pid":pid,"nodes":nodes,"truncated":nodes.len()>=600}))
            }
            Action::Screenshot { window } => {
                if !permissions().screen_recording {
                    return Err("Enable Screen Recording for Monocode Preview in System Settings, then retry.".into());
                }
                if !windows()?.iter().any(|w| w.id == *window) {
                    return Err("Window no longer exists; refresh the window list.".into());
                }
                let path = self.capture_path()?;
                #[cfg(target_os = "macos")]
                let captured = mac::screenshot(*window, &path).is_ok();
                #[cfg(not(target_os = "macos"))]
                let captured = false;
                if !captured {
                    self.run(
                        std::process::Command::new("/usr/sbin/screencapture")
                            .args(["-x", "-o", "-l", &window.to_string()])
                            .arg(&path),
                        None,
                        epoch,
                    )?;
                }
                Ok(json!({"path":path,"mime":"image/png"}))
            }
            Action::Press { node } => {
                let r = self.reference(node)?;
                press(&r)?;
                Ok(json!({"pressed":node}))
            }
            Action::SetText { node, text, secret } => {
                let r = self.reference(node)?;
                if r.secure && !*secret {
                    return Err(
                        "Use secure text entry for this field. Its contents will not be recorded."
                            .into(),
                    );
                }
                set_text(&r, text)?;
                Ok(json!({"updated":node,"secret":secret}))
            }
            Action::MoveWindow {
                node,
                x,
                y,
                width,
                height,
            } => {
                let r = self.reference(node)?;
                move_window(&r, *x, *y, *width, *height)?;
                Ok(json!({"moved":node}))
            }
            Action::Key {
                pid,
                key,
                modifiers,
            } => {
                check_pid(*pid)?;
                key_event(*pid, key, modifiers)?;
                Ok(json!({"sent":true}))
            }
            Action::TypeText { pid, text, .. } => {
                check_pid(*pid)?;
                if text.len() > 4096 {
                    return Err("Text exceeds 4096 bytes".into());
                }
                #[cfg(target_os = "macos")]
                mac::type_text(*pid, text)?;
                #[cfg(not(target_os = "macos"))]
                return Err("Keyboard automation requires macOS".into());
                Ok(json!({"sent":true}))
            }
            Action::Pointer {
                pid,
                x,
                y,
                kind,
                button,
            } => {
                check_point(*pid, *x, *y)?;
                #[cfg(target_os = "macos")]
                mac::pointer(*pid, *x, *y, *kind, *button)?;
                #[cfg(not(target_os = "macos"))]
                return Err("Pointer automation requires macOS".into());
                Ok(json!({"sent":true}))
            }
            Action::Click { pid, x, y } => {
                check_point(*pid, *x, *y)?;
                click(*pid, *x, *y)?;
                Ok(json!({"clicked":true}))
            }
            Action::Scroll { pid, lines } => {
                check_pid(*pid)?;
                scroll(*pid, *lines)?;
                Ok(json!({"scrolled":true}))
            }
            Action::SimulatorList => simulator_list(),
            Action::Simulator { device, command } => self.simulator(device, command, epoch),
            Action::AndroidList => android_list(),
            Action::Android { serial, command } => self.android(serial, command, epoch),
            Action::Wait { milliseconds } => {
                let deadline = Instant::now() + Duration::from_millis(*milliseconds);
                while Instant::now() < deadline {
                    if self.epoch.load(Ordering::SeqCst) != epoch {
                        return Err("Stopped".into());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(json!({"waited_ms":milliseconds}))
            }
            Action::Stop | Action::Permissions => unreachable!(),
        }
    }
    fn capture_path(&self) -> Result<PathBuf, String> {
        let directory = self.root.join("computer-use/captures");
        std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        let path = directory.join(format!("{}.png", uuid::Uuid::new_v4()));
        private_file(&path, &[])?;
        Ok(path)
    }
    fn simulator(
        &self,
        device: &str,
        command: &SimulatorCommand,
        epoch: u64,
    ) -> Result<Value, String> {
        if matches!(
            command,
            SimulatorCommand::Tap { .. }
                | SimulatorCommand::Swipe { .. }
                | SimulatorCommand::Text { .. }
                | SimulatorCommand::Button { .. }
                | SimulatorCommand::Rotate { .. }
                | SimulatorCommand::Tree
        ) {
            return self.simulator_ui(device, command, epoch);
        }
        let mut c = std::process::Command::new("/usr/bin/xcrun");
        c.arg("simctl");
        match command {
            SimulatorCommand::Boot => {
                c.args(["boot", device]);
            }
            SimulatorCommand::Shutdown => {
                c.args(["shutdown", device]);
            }
            SimulatorCommand::OpenUrl { url } => {
                c.args(["openurl", device, url]);
            }
            SimulatorCommand::Install { path } => {
                c.args(["install", device]).arg(path);
            }
            SimulatorCommand::Launch { bundle } => {
                c.args(["launch", device, bundle]);
            }
            SimulatorCommand::Terminate { bundle } => {
                c.args(["terminate", device, bundle]);
            }
            SimulatorCommand::Tap { .. }
            | SimulatorCommand::Swipe { .. }
            | SimulatorCommand::Text { .. }
            | SimulatorCommand::Button { .. }
            | SimulatorCommand::Rotate { .. }
            | SimulatorCommand::Tree => unreachable!(),
            SimulatorCommand::Screenshot => {
                let path = self.capture_path()?;
                c.args(["io", device, "screenshot"]).arg(&path);
                self.run(&mut c, None, epoch)?;
                return Ok(json!({"path":path,"mime":"image/png"}));
            }
        }
        let output = self.run(&mut c, None, epoch)?;
        Ok(json!({"output":String::from_utf8_lossy(&output)}))
    }
    fn simulator_ui(
        &self,
        device: &str,
        command: &SimulatorCommand,
        epoch: u64,
    ) -> Result<Value, String> {
        let tool=crate::scm::resolve_gui_binary("idb").ok_or("Simulator UI controls require Facebook idb + idb_companion. Setup: https://fbidb.io/idb/installation/")?;
        let mut args = vec!["ui".to_owned()];
        match command {
            SimulatorCommand::Tap { x, y } => {
                args.extend(["tap".into(), x.to_string(), y.to_string()])
            }
            SimulatorCommand::Swipe {
                x1,
                y1,
                x2,
                y2,
                milliseconds,
            } => args.extend([
                "swipe".into(),
                x1.to_string(),
                y1.to_string(),
                x2.to_string(),
                y2.to_string(),
                "--duration".into(),
                (*milliseconds as f64 / 1000.).to_string(),
            ]),
            SimulatorCommand::Text { text, .. } => args.extend(["text".into(), text.clone()]),
            SimulatorCommand::Button { button } => args.extend(["button".into(), button.clone()]),
            SimulatorCommand::Rotate { orientation } => {
                args.extend(["rotate".into(), orientation.clone()])
            }
            SimulatorCommand::Tree => args.push("describe-all".into()),
            _ => return Err("Unsupported simulator UI command".into()),
        }
        args.extend(["--udid".into(), device.into()]);
        let bytes = if matches!(command, SimulatorCommand::Text { .. }) {
            // A pip-generated idb entrypoint is executed inside its own Python
            // interpreter. Text enters over stdin, never through OS argv.
            use std::io::Read;
            let mut header = Vec::new();
            std::fs::File::open(&tool)
                .map_err(|e| e.to_string())?
                .take(512)
                .read_to_end(&mut header)
                .map_err(|e| e.to_string())?;
            let first = std::str::from_utf8(&header[..header.len().min(512)])
                .map_err(|_| "Secure Simulator text requires the Python idb entrypoint")?
                .lines()
                .next()
                .unwrap_or_default();
            let interpreter=first.strip_prefix("#!").filter(|s|s.contains("python")).ok_or("Secure Simulator text requires an idb Python entrypoint; reinstall fb-idb in a Python environment")?;
            let python = if interpreter.starts_with("/usr/bin/env ") {
                crate::scm::resolve_gui_binary(interpreter.trim_start_matches("/usr/bin/env "))
                    .ok_or("idb Python interpreter was not found")?
            } else {
                PathBuf::from(interpreter)
            };
            let input = serde_json::to_vec(&args).map_err(|e| e.to_string())?;
            self.run(std::process::Command::new(python).args(["-c","import json,runpy,sys; tool=sys.argv[1]; sys.argv=[tool,*json.load(sys.stdin)]; runpy.run_path(tool,run_name='__main__')"]).arg(&tool),Some(&input),epoch)?
        } else {
            self.run(std::process::Command::new(tool).args(&args), None, epoch)?
        };
        if matches!(command, SimulatorCommand::Tree) {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| "idb did not return a JSON accessibility tree")?;
            Ok(json!({"tree":redact_simulator_tree(value)}))
        } else {
            Ok(json!({"output":String::from_utf8_lossy(&bytes)}))
        }
    }
    fn android(&self, serial: &str, command: &AndroidCommand, epoch: u64) -> Result<Value, String> {
        let adb=adb().ok_or("Android adb is unavailable. Install Android platform-tools and connect an authorized device.")?;
        let mut c = std::process::Command::new(&adb);
        c.args(["-s", serial]);
        match command {
            AndroidCommand::Tap { x, y } => {
                c.args(["shell", "input", "tap", &x.to_string(), &y.to_string()]);
            }
            AndroidCommand::Swipe {
                x1,
                y1,
                x2,
                y2,
                milliseconds,
            } => {
                c.args([
                    "shell",
                    "input",
                    "swipe",
                    &x1.to_string(),
                    &y1.to_string(),
                    &x2.to_string(),
                    &y2.to_string(),
                    &milliseconds.to_string(),
                ]);
            }
            AndroidCommand::Text { text, .. } => {
                c.args(["shell", "sh"]);
                let script = format!("input text {}\n", android_quote(text));
                let output = self.run(&mut c, Some(script.as_bytes()), epoch)?;
                check_android_output(&output)?;
                return Ok(json!({"typed":true}));
            }
            AndroidCommand::Key { code } => {
                c.args(["shell", "input", "keyevent", &code.to_string()]);
            }
            AndroidCommand::OpenUrl { url } => {
                c.args([
                    "shell",
                    "am",
                    "start",
                    "-a",
                    "android.intent.action.VIEW",
                    "-d",
                    &android_shell_quote(url),
                ]);
            }
            AndroidCommand::Install { path } => {
                c.arg("install").arg(path);
            }
            AndroidCommand::Launch { component } => {
                c.args([
                    "shell",
                    "am",
                    "start",
                    "-n",
                    &android_shell_quote(component),
                ]);
            }
            AndroidCommand::Screenshot => {
                c.args(["exec-out", "screencap", "-p"]);
                let bytes = self.run(&mut c, None, epoch)?;
                if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    return Err("adb did not return a PNG screenshot".into());
                }
                let path = self.capture_path()?;
                std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                return Ok(json!({"path":path,"mime":"image/png"}));
            }
            AndroidCommand::Tree => {
                // A failed uiautomator dump can leave the previous file and
                // report success at the process level. Every read owns a new
                // file and checks the tool's completion message first.
                let path = format!("/sdcard/monocode-ui-{}.xml", uuid::Uuid::new_v4());
                c.args(["shell", "uiautomator", "dump", &path]);
                let completion = self.run(&mut c, None, epoch)?;
                check_android_output(&completion)?;
                check_android_dump_completion(&completion, &path)?;
                let bytes = self.run(
                    std::process::Command::new(&adb).args(["-s", serial, "exec-out", "cat", &path]),
                    None,
                    epoch,
                );
                let _ = self.run(
                    std::process::Command::new(&adb)
                        .args(["-s", serial, "shell", "rm", "--", &path]),
                    None,
                    epoch,
                );
                let bytes = bytes?;
                let text =
                    String::from_utf8(bytes).map_err(|_| "The Android UI dump is not UTF-8")?;
                if !text.trim_start().starts_with("<?xml")
                    && !text.trim_start().starts_with("<hierarchy")
                {
                    return Err("Android did not return an accessibility XML document".into());
                }
                return Ok(json!({"xml":redact_android_tree(&text)}));
            }
            AndroidCommand::Permission {
                operation,
                package,
                permission,
            } => {
                c.args([
                    "shell",
                    "pm",
                    match operation {
                        AndroidPermission::Grant => "grant",
                        AndroidPermission::Revoke => "revoke",
                    },
                    package,
                    permission,
                ]);
            }
            AndroidCommand::Logcat { lines, filters } => {
                c.args(["logcat", "-d", "-v", "threadtime", "-t", &lines.to_string()])
                    .args(filters);
                let bytes = self.run(&mut c, None, epoch)?;
                return Ok(
                    json!({"logs":String::from_utf8_lossy(&bytes),"lines":lines,"filters":filters}),
                );
            }
        }
        let output = self.run(&mut c, None, epoch)?;
        check_android_output(&output)?;
        Ok(json!({"output":String::from_utf8_lossy(&output)}))
    }
}
fn check_android_dump_completion(bytes: &[u8], path: &str) -> Result<(), String> {
    let completion = String::from_utf8_lossy(bytes);
    if completion.lines().any(|line| {
        line.trim()
            .strip_prefix("UI hierchary dumped to: ")
            .or_else(|| line.trim().strip_prefix("UI hierarchy dumped to: "))
            .is_some_and(|reported| reported.trim() == path)
    }) {
        Ok(())
    } else {
        Err("Android did not confirm a fresh accessibility dump".into())
    }
}
fn check_android_output(bytes: &[u8]) -> Result<(), String> {
    for line in String::from_utf8_lossy(bytes).lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("error:")
            || lower.starts_with("error ")
            || lower.starts_with("failure [")
            || lower.starts_with("security exception:")
            || lower.starts_with("java.lang.securityexception:")
        {
            return Err(format!(
                "Android rejected the action: {}",
                trimmed.chars().take(1000).collect::<String>()
            ));
        }
    }
    Ok(())
}
fn redact_simulator_tree(value: Value) -> Value {
    fn redact(mut value: Value, inherited: bool) -> Value {
        match &mut value {
            Value::Array(items) => {
                for item in items {
                    *item = redact(item.take(), inherited);
                }
            }
            Value::Object(object) => {
                let secure = inherited
                    || object.iter().any(|(key, v)| {
                        matches!(key.as_str(), "AXSecure" | "secure" | "password") && v == true
                    })
                    || object
                        .values()
                        .any(|v| v.as_str().is_some_and(|s| s.contains("SecureTextField")));
                if secure {
                    for key in [
                        "AXValue",
                        "value",
                        "AXLabel",
                        "label",
                        "text",
                        "title",
                        "AXTitle",
                        "AXDescription",
                        "description",
                        "AXHelp",
                        "help",
                        "placeholder",
                    ] {
                        if object.contains_key(key) {
                            object.insert(key.into(), json!("[redacted]"));
                        }
                    }
                }
                for child in object.values_mut() {
                    *child = redact(child.take(), secure);
                }
            }
            _ => {}
        }
        value
    }
    redact(value, false)
}

fn window_target(window: &WindowInfo) -> Target {
    Target {
        app: window.app.clone(),
        role: "window".into(),
        label: window.title.clone(),
    }
}
fn replay_window<'a>(target: &Target, windows: &'a [WindowInfo]) -> Result<&'a WindowInfo, String> {
    if target.role != "window" || target.app.is_empty() {
        return Err(
            "Recorded application window identity is unavailable. Record the workflow again."
                .into(),
        );
    }
    let mut matched = windows
        .iter()
        .filter(|window| window.app == target.app && window.title == target.label);
    let window = matched
        .next()
        .ok_or("The recorded application window is not open. Open it before replay.")?;
    if matched.next().is_some() {
        return Err("The recorded application window is ambiguous. Keep one matching window open before replay.".into());
    }
    Ok(window)
}
fn recorded_step(action: &Action, at_ms: u64, target: Option<Target>) -> Step {
    let secret = action.class() == "credential";
    Step {
        at_ms,
        class: action.class().into(),
        summary: action.summary(),
        action: if secret { None } else { Some(action.clone()) },
        manual: secret,
        target: if secret { None } else { target },
        window_bounds: None,
    }
}

pub fn permissions() -> Permissions {
    #[cfg(target_os = "macos")]
    {
        mac::permissions()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Permissions {
            platform: std::env::consts::OS.into(),
            ..Default::default()
        }
    }
}
pub fn windows() -> Result<Vec<WindowInfo>, String> {
    #[cfg(target_os = "macos")]
    {
        mac::windows()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("OS computer use currently requires macOS".into())
    }
}
/// Compact picker entries without changing the raw windows used for targeting.
/// Keep distinct document windows, suppress untitled backing surfaces when a
/// titled window exists, and choose one representative for an untitled app.
pub fn picker_windows(windows: Vec<WindowInfo>) -> Vec<WindowInfo> {
    let mut windows: Vec<_> = windows
        .into_iter()
        .filter(|w| w.width >= 80. && w.height >= 60.)
        .collect();
    let titled: std::collections::HashSet<_> = windows
        .iter()
        .filter(|w| !w.title.trim().is_empty())
        .map(|w| w.pid)
        .collect();
    windows.retain(|w| !w.title.trim().is_empty() || !titled.contains(&w.pid));
    // Prefer the largest untitled surface, not a floating helper panel.
    windows.sort_by(|a, b| (b.width * b.height).total_cmp(&(a.width * a.height)));
    let mut unnamed = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    windows.retain(|w| {
        ids.insert(w.id)
            && if w.title.trim().is_empty() {
                unnamed.insert(w.pid)
            } else {
                true
            }
    });
    windows.sort_by(|a, b| {
        a.app
            .to_lowercase()
            .cmp(&b.app.to_lowercase())
            .then(a.title.cmp(&b.title))
            .then(a.id.cmp(&b.id))
    });
    windows
}
fn check_pid(pid: i32) -> Result<(), String> {
    if pid <= 0 || pid == std::process::id() as i32 {
        return Err("Select an external application window".into());
    }
    if !windows()?.iter().any(|w| w.pid == pid) {
        return Err("The selected app has no available window. Refresh the window list.".into());
    }
    Ok(())
}
fn check_point(pid: i32, x: f64, y: f64) -> Result<(), String> {
    if !windows()?
        .iter()
        .any(|w| w.pid == pid && x >= w.x && x <= w.x + w.width && y >= w.y && y <= w.y + w.height)
    {
        return Err("Click lies outside the selected application's windows".into());
    }
    Ok(())
}
fn inspect(pid: i32) -> Result<(Vec<Node>, HashMap<String, Reference>), String> {
    check_pid(pid)?;
    #[cfg(target_os = "macos")]
    {
        mac::inspect(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("Accessibility automation requires macOS".into())
    }
}
fn press(reference: &Reference) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        mac::press(reference)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = reference;
        Err("Accessibility automation requires macOS".into())
    }
}
fn set_text(reference: &Reference, text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        mac::set_text(reference, text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (reference, text);
        Err("Accessibility automation requires macOS".into())
    }
}
fn move_window(reference: &Reference, x: f64, y: f64, w: f64, h: f64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        mac::move_window(reference, x, y, w, h)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (reference, x, y, w, h);
        Err("Window automation requires macOS".into())
    }
}
fn key_event(pid: i32, key: &str, modifiers: &[String]) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        mac::key(pid, key, modifiers)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (pid, key, modifiers);
        Err("Keyboard automation requires macOS".into())
    }
}
fn click(pid: i32, x: f64, y: f64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        mac::click(pid, x, y)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (pid, x, y);
        Err("Pointer automation requires macOS".into())
    }
}
fn scroll(pid: i32, lines: i32) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        mac::scroll(pid, lines)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (pid, lines);
        Err("Pointer automation requires macOS".into())
    }
}
pub fn simulator_list() -> Result<Value, String> {
    let bytes = run(
        std::process::Command::new("/usr/bin/xcrun").args([
            "simctl",
            "list",
            "devices",
            "available",
            "--json",
        ]),
        None,
    )?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
fn adb() -> Option<PathBuf> {
    crate::scm::resolve_gui_binary("adb").or_else(|| {
        let home = std::env::var_os("HOME")?;
        let path = PathBuf::from(home).join("Library/Android/sdk/platform-tools/adb");
        path.is_file().then_some(path)
    })
}
pub fn android_list() -> Result<Value, String> {
    let path = adb().ok_or("Android adb is unavailable. Install Android platform-tools.")?;
    let bytes = run(
        std::process::Command::new(path).args(["devices", "-l"]),
        None,
    )?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(
        json!({"devices":text.lines().skip(1).filter(|line|!line.trim().is_empty()).map(|line|{let mut p=line.split_whitespace();json!({"serial":p.next(),"state":p.next(),"description":p.collect::<Vec<_>>().join(" ")})}).collect::<Vec<_>>() }),
    )
}
fn run(command: &mut std::process::Command, input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    crate::documents::run(command, input, 30)
}
fn android_shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
fn android_quote(value: &str) -> String {
    format!("'{}'", value.replace(' ', "%s").replace('\'', "'\\''"))
}
fn redact_android_tree(source: &str) -> String {
    let node = regex::Regex::new(r#"<node\b[^>]*>"#).expect("constant regex");
    let attributes = regex::Regex::new(r#"\b(text|content-desc)="[^"]*""#).expect("constant regex");
    node.replace_all(source, |caps: &regex::Captures<'_>| {
        let value = &caps[0];
        if value.contains("password=\"true\"") {
            attributes
                .replace_all(value, "$1=\"[redacted]\"")
                .into_owned()
        } else {
            value.to_owned()
        }
    })
    .into_owned()
}
fn private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())
}
fn validate(action: &Action) -> Result<(), String> {
    let id = |s: &str| {
        !s.is_empty() && s.len() < 256 && !s.starts_with('-') && !s.chars().any(char::is_control)
    };
    let url = |s: &str| {
        url::Url::parse(s).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https") && !u.host_str().unwrap_or_default().is_empty()
        })
    };
    match action {
        Action::Inspect { pid }
        | Action::Key { pid, .. }
        | Action::Click { pid, .. }
        | Action::Scroll { pid, .. }
            if *pid <= 0 =>
        {
            Err("Invalid target process".into())
        }
        Action::SetText { text, .. } if text.len() > 16 * 1024 => Err("Text exceeds 16 KB".into()),
        Action::Wait { milliseconds } if *milliseconds > 30_000 => {
            Err("Wait exceeds 30 seconds".into())
        }
        Action::Click { x, y, .. } if !x.is_finite() || !y.is_finite() => {
            Err("Invalid pointer coordinates".into())
        }
        Action::MoveWindow {
            x,
            y,
            width,
            height,
            ..
        } if ![x, y, width, height].iter().all(|v| v.is_finite())
            || *width < 80.
            || *height < 40.
            || *width > 16384.
            || *height > 16384. =>
        {
            Err("Invalid window geometry".into())
        }
        Action::Scroll { lines, .. } if lines.unsigned_abs() > 100 => {
            Err("Scroll exceeds 100 lines".into())
        }
        Action::Simulator { device, command } => {
            if uuid::Uuid::parse_str(device).is_err() {
                return Err("Select a specific simulator UDID".into());
            }
            match command {
                SimulatorCommand::Text { text, .. } if text.len() > 16 * 1024 => {
                    Err("Simulator text exceeds 16 KB".into())
                }
                SimulatorCommand::Swipe { milliseconds, .. } if *milliseconds > 10_000 => {
                    Err("Simulator gesture exceeds 10 seconds".into())
                }
                SimulatorCommand::Button { button }
                    if ![
                        "APPLE_PAY",
                        "HOME",
                        "LOCK",
                        "SIDE_BUTTON",
                        "SIRI",
                        "PLAY_PAUSE",
                        "VOLUME_UP",
                        "VOLUME_DOWN",
                        "EJECT",
                    ]
                    .contains(&button.as_str()) =>
                {
                    Err("Unknown simulator button".into())
                }
                SimulatorCommand::Rotate { orientation }
                    if ![
                        "PORTRAIT",
                        "PORTRAIT_UPSIDE_DOWN",
                        "LANDSCAPE_LEFT",
                        "LANDSCAPE_RIGHT",
                    ]
                    .contains(&orientation.as_str()) =>
                {
                    Err("Unknown simulator orientation".into())
                }
                SimulatorCommand::OpenUrl { url: s } if !url(s) => {
                    Err("Use an HTTP or HTTPS URL".into())
                }
                SimulatorCommand::Launch { bundle } | SimulatorCommand::Terminate { bundle }
                    if !id(bundle) =>
                {
                    Err("Invalid bundle identifier".into())
                }
                SimulatorCommand::Install { path } if !path.is_absolute() || !path.is_dir() => {
                    Err("Select an existing .app bundle using an absolute path".into())
                }
                _ => Ok(()),
            }
        }
        Action::Android { serial, command } => {
            if !id(serial) {
                return Err("Select a valid Android device serial".into());
            }
            match command {
                AndroidCommand::Permission {
                    package,
                    permission,
                    ..
                } if !android_identifier(package) || !android_identifier(permission) => {
                    Err("Enter a dotted Android package and runtime permission name".into())
                }
                AndroidCommand::Logcat { lines, filters }
                    if *lines == 0
                        || *lines > 2000
                        || filters.len() > 16
                        || filters.iter().any(|filter| !android_log_filter(filter)) =>
                {
                    Err(
                        "Read 1–2000 log lines with up to 16 tag:priority filters (V/D/I/W/E/F/S)"
                            .into(),
                    )
                }
                AndroidCommand::OpenUrl { url: s } if !url(s) => {
                    Err("Use an HTTP or HTTPS URL".into())
                }
                AndroidCommand::Text { text, .. }
                    if text.len() > 4096 || text.contains(['\0', '\r', '\n']) =>
                {
                    Err("Android input text supports one line up to 4096 bytes".into())
                }
                AndroidCommand::Install { path } if !path.is_absolute() || !path.is_file() => {
                    Err("Select an existing APK using an absolute path".into())
                }
                AndroidCommand::Launch { component } if !id(component) => {
                    Err("Invalid Android component".into())
                }
                AndroidCommand::Key { code } if *code > 300 => {
                    Err("Invalid Android key code".into())
                }
                AndroidCommand::Swipe { milliseconds, .. } if *milliseconds > 10_000 => {
                    Err("Swipe exceeds 10 seconds".into())
                }
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}
fn android_identifier(value: &str) -> bool {
    value.len() <= 255
        && value.contains('.')
        && value.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}
fn android_log_filter(value: &str) -> bool {
    let Some((tag, priority)) = value.rsplit_once(':') else {
        return false;
    };
    !tag.is_empty()
        && tag.len() <= 128
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.*-".contains(&b))
        && !tag.starts_with('-')
        && matches!(priority, "V" | "D" | "I" | "W" | "E" | "F" | "S")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_exit_zero_failures_and_bounded_diagnostics_are_checked() {
        for output in [
            "Performing Streamed Install\nFailure [INSTALL_FAILED_VERSION_DOWNGRADE]\n",
            "Starting: Intent { ... }\nError type 3\nError: Activity class does not exist.\n",
            "ERROR: could not get idle state.\n",
            "java.lang.SecurityException: Permission is not changeable\n",
        ] {
            assert!(check_android_output(output.as_bytes()).is_err());
        }
        assert!(check_android_output(b"Performing Streamed Install\nSuccess\n").is_ok());
        let path = "/sdcard/monocode-ui-fixture.xml";
        assert!(check_android_dump_completion(
            format!("UI hierchary dumped to: {path}\n").as_bytes(),
            path
        )
        .is_ok());
        assert!(check_android_dump_completion(
            format!("UI hierarchy dumped to: {path}\n").as_bytes(),
            path
        )
        .is_ok());
        assert!(check_android_dump_completion(
            b"UI hierchary dumped to: /sdcard/previous.xml\n",
            path
        )
        .is_err());
        assert!(check_android_dump_completion(b"", path).is_err());
        let action = |command| Action::Android {
            serial: "emulator-5554".into(),
            command,
        };
        assert!(validate(&action(AndroidCommand::Logcat {
            lines: 200,
            filters: vec!["MyApp:D".into(), "*:S".into()]
        }))
        .is_ok());
        assert!(validate(&action(AndroidCommand::Logcat {
            lines: 2001,
            filters: vec![]
        }))
        .is_err());
        assert!(validate(&action(AndroidCommand::Logcat {
            lines: 200,
            filters: vec!["--clear".into()]
        }))
        .is_err());
        assert!(validate(&action(AndroidCommand::Permission {
            operation: AndroidPermission::Grant,
            package: "com.example.app".into(),
            permission: "android.permission.CAMERA".into()
        }))
        .is_ok());
        assert!(validate(&action(AndroidCommand::Permission {
            operation: AndroidPermission::Grant,
            package: "com.example; bad".into(),
            permission: "android.permission.CAMERA".into()
        }))
        .is_err());
        assert_eq!(
            android_shell_quote("https://example.test/a b?q='x'"),
            "'https://example.test/a b?q='\\''x'\\'''"
        );
    }
    #[test]
    fn replay_resolves_app_window_identity_instead_of_reusing_a_recorded_pid() {
        let original = WindowInfo {
            id: 1,
            pid: 100,
            app: "Editor".into(),
            title: "Document".into(),
            x: 0.,
            y: 0.,
            width: 800.,
            height: 600.,
        };
        let target = window_target(&original);
        let unrelated = WindowInfo {
            id: 2,
            app: "Mail".into(),
            title: "Inbox".into(),
            ..original.clone()
        };
        let restarted = WindowInfo {
            id: 3,
            pid: 200,
            ..original
        };
        let windows = vec![unrelated.clone(), restarted.clone()];
        assert_eq!(replay_window(&target, &windows).unwrap().pid, 200);
        assert!(replay_window(&target, &[unrelated]).is_err());
        assert!(replay_window(&target, &[restarted.clone(), restarted]).is_err());
    }
    #[test]
    fn audit_rotation_bounds_file_and_preserves_chain() {
        let dir = tempfile::tempdir().unwrap();
        let path = audit_file(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut prev = GENESIS_HASH.to_string();
        let mut text = String::new();
        for seq in 1..=(AUDIT_FILE_MAX_ENTRIES as u64 + 5) {
            let mut entry = AuditEntry {
                seq,
                at_ms: seq as i64,
                actor: "tester".into(),
                action: "act".into(),
                summary: format!("s{seq}"),
                outcome: "ok".into(),
                prev_hash: prev.clone(),
                hash: String::new(),
            };
            entry.hash = entry.computed_hash();
            prev = entry.hash.clone();
            text.push_str(&serde_json::to_string(&entry).unwrap());
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
        let controller = Controller::new(dir.path().to_path_buf());
        let entries = controller.audit_entries();
        assert_eq!(entries.len(), AUDIT_RETAIN_ENTRIES + 1);
        assert_eq!(entries[0].action, "checkpoint");
        assert!(
            controller.verify_audit().is_ok(),
            "{:?}",
            controller.verify_audit()
        );
        let file_text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(file_text.lines().count(), AUDIT_RETAIN_ENTRIES + 1);
        let before = entries.last().unwrap().seq;
        controller.stop();
        let after = controller.audit_entries();
        assert_eq!(after.last().unwrap().seq, before + 1);
        assert!(controller.verify_audit().is_ok());
    }

    #[test]
    fn verify_audit_survives_in_memory_trim() {
        let dir = tempfile::tempdir().unwrap();
        let controller = Controller::new(dir.path().to_path_buf());
        for _ in 0..1005 {
            controller.record_audit("tester", "act", "s", "ok");
        }
        assert_eq!(controller.audit_entries().len(), 1000);
        assert_eq!(controller.verify_audit().unwrap(), 1000);
    }

    #[test]
    fn empty_root_uses_ephemeral_temp_dir() {
        let controller = Controller::new(PathBuf::from("."));
        assert_ne!(controller.root(), Path::new("."));
        assert!(controller.root().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn audit_chain_records_grants_actions_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let controller = Controller::new(dir.path().to_path_buf());
        controller.grant("agent").unwrap();
        // A performed action against no windows fails cleanly — and is audited.
        let denied = controller.execute(
            "agent",
            Action::Click {
                pid: 999_999,
                x: 1.0,
                y: 1.0,
            },
        );
        assert!(denied.is_err());
        controller.stop();
        let entries = controller.audit_entries();
        assert!(entries.len() >= 3, "{entries:?}");
        assert!(entries.iter().any(|e| e.action == "grant"), "{entries:?}");
        assert!(entries.iter().any(|e| e.action == "stop"));
        assert_eq!(controller.verify_audit().unwrap(), entries.len());
        // Persisted file has one JSON line per entry.
        let path = dir.path().join("security").join("computer-use-audit.jsonl");
        let lines = std::fs::read_to_string(&path).unwrap();
        assert_eq!(lines.lines().count(), entries.len());
        // Reload: chain survives restart.
        let reloaded = Controller::new(dir.path().to_path_buf());
        assert_eq!(reloaded.audit_entries().len(), entries.len());
        assert!(reloaded.verify_audit().is_ok());
    }

    #[test]
    fn audit_tampering_is_detected_and_quarantined_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let controller = Controller::new(dir.path().to_path_buf());
        controller.grant("agent").unwrap();
        controller.stop();
        let path = dir.path().join("security").join("computer-use-audit.jsonl");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"seq\":999,\"tampered\":true}\n");
        std::fs::write(&path, &text).unwrap();
        let reloaded = Controller::new(dir.path().to_path_buf());
        let entries = reloaded.audit_entries();
        assert!(
            entries.iter().any(|e| e.action == "chain_reset"),
            "{entries:?}"
        );
        assert!(reloaded.verify_audit().is_ok());
        let quarantined: Vec<_> = std::fs::read_dir(dir.path().join("security"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("broken"))
            .collect();
        assert_eq!(quarantined.len(), 1, "{quarantined:?}");
    }

    #[test]
    fn full_desktop_grant_is_explicit_and_stop_revokes_it() {
        let root = tempfile::tempdir().unwrap();
        let c = Controller::new(root.path().into());
        let inspect = Action::Inspect { pid: 123 };
        c.grant("agent").unwrap();
        assert!(c.authorize_target("agent", &inspect).is_err());
        c.grant_target("agent", GrantTarget::Desktop).unwrap();
        let epoch = c.epoch.load(Ordering::SeqCst);
        assert!(c.authorize_target("agent", &inspect).is_ok());
        assert!(c
            .authorize_target("agent", &Action::Inspect { pid: 456 })
            .is_ok());
        assert!(c
            .authorize_target(
                "agent",
                &Action::Android {
                    serial: "device".into(),
                    command: AndroidCommand::Screenshot
                }
            )
            .is_err());
        c.stop();
        assert!(c.target().is_none());
        assert!(c.check("agent", epoch).is_err());
        c.grant_target(
            "agent",
            GrantTarget::Application {
                pid: 123,
                app: "App".into(),
            },
        )
        .unwrap();
        assert!(c
            .authorize_target("agent", &Action::Inspect { pid: 456 })
            .is_err());
    }
    #[test]
    fn window_picker_removes_backing_surfaces_but_keeps_distinct_documents() {
        let window = |id, pid, title: &str, x, width, height| WindowInfo {
            id,
            pid,
            app: format!("App {pid}"),
            title: title.into(),
            x,
            y: 0.,
            width,
            height,
        };
        let rows = picker_windows(vec![
            window(1, 10, "Document", 0., 800., 600.),
            window(1, 10, "Document", 0., 800., 600.),
            window(3, 10, "Document", 0., 800., 600.),
            window(4, 10, "", 0., 800., 600.),
            window(5, 20, "", 0., 400., 300.),
            window(6, 20, "", 0., 900., 700.),
            window(7, 30, "", 0., 1905., 41.),
        ]);
        assert_eq!(rows.iter().map(|w| w.id).collect::<Vec<_>>(), [1, 3, 6]);
    }
    #[test]
    fn selected_device_grants_refuse_other_targets_and_simulator_secrets_are_redacted() {
        let root = tempfile::tempdir().unwrap();
        let c = Controller::new(root.path().into());
        let udid = "00000000-0000-0000-0000-000000000001";
        c.grant_target("agent", GrantTarget::Simulator { udid: udid.into() })
            .unwrap();
        assert!(c
            .authorize_target(
                "agent",
                &Action::Simulator {
                    device: udid.into(),
                    command: SimulatorCommand::Tree
                }
            )
            .is_ok());
        assert!(c
            .authorize_target(
                "agent",
                &Action::Simulator {
                    device: "00000000-0000-0000-0000-000000000002".into(),
                    command: SimulatorCommand::Boot
                }
            )
            .is_err());
        assert!(c
            .authorize_target(
                "agent",
                &Action::Android {
                    serial: "another".into(),
                    command: AndroidCommand::Screenshot
                }
            )
            .is_err());
        c.grant_target(
            "agent",
            GrantTarget::Application {
                pid: 111,
                app: "Fixture".into(),
            },
        )
        .unwrap();
        assert!(c
            .authorize_target(
                "agent",
                &Action::Key {
                    pid: 222,
                    key: "return".into(),
                    modifiers: vec![]
                }
            )
            .is_err());
        let safe = redact_simulator_tree(
            json!({"type":"SecureTextField","AXValue":"secret","children":[{"AXLabel":"hidden child secret"}]}),
        );
        assert!(!safe.to_string().contains("secret"));
    }
    #[test]
    fn replay_honors_recorded_timing_and_stop_cancels_a_recorded_pause() {
        let root = tempfile::tempdir().unwrap();
        let c = Controller::new(root.path().into());
        c.grant("local").unwrap();
        let workflow = Workflow {
            version: 1,
            name: "Timing".into(),
            steps: vec![recorded_step(&Action::Wait { milliseconds: 0 }, 80, None)],
        };
        let start = Instant::now();
        c.replay("local", &workflow).unwrap();
        assert!(start.elapsed() >= Duration::from_millis(80));
        let worker = c.clone();
        let workflow = Workflow {
            steps: vec![recorded_step(
                &Action::Wait { milliseconds: 0 },
                30_000,
                None,
            )],
            ..workflow
        };
        let task = std::thread::spawn(move || worker.replay("local", &workflow));
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        c.stop();
        assert!(task.join().unwrap().is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn grant_is_required_and_transfer_invalidates_old_owner_and_references() {
        let d = tempfile::tempdir().unwrap();
        let c = Controller::new(d.path().into());
        assert!(!c.enabled());
        assert!(c
            .execute("local", Action::Wait { milliseconds: 0 })
            .is_err());
        c.grant("local").unwrap();
        c.execute("local", Action::Wait { milliseconds: 0 })
            .unwrap();
        let old = c.epoch.load(Ordering::SeqCst);
        c.state.lock().unwrap().refs.insert(
            "old".into(),
            Reference {
                pid: 1,
                path: vec![],
                role: "AXButton".into(),
                label: "OK".into(),
                secure: false,
                bounds: None,
            },
        );
        c.grant("agent").unwrap();
        assert!(c.check("local", old).is_err());
        assert!(c.reference("old").is_err());
        assert!(c
            .execute("local", Action::Wait { milliseconds: 0 })
            .is_err());
        c.execute("agent", Action::Wait { milliseconds: 0 })
            .unwrap();
        c.execute("local", Action::Stop).unwrap();
        assert!(!c.enabled());
    }
    #[test]
    fn stop_cancels_wait_without_waiting_for_operation_lock() {
        let d = tempfile::tempdir().unwrap();
        let c = Controller::new(d.path().into());
        c.grant("agent").unwrap();
        let worker = c.clone();
        let t = std::thread::spawn(move || {
            worker.execute(
                "agent",
                Action::Wait {
                    milliseconds: 30_000,
                },
            )
        });
        std::thread::sleep(Duration::from_millis(60));
        let start = Instant::now();
        c.stop();
        assert!(t.join().unwrap().is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn secure_values_never_appear_in_recording_or_summary() {
        for action in [
            Action::SetText {
                node: "target".into(),
                text: "secret-marker-1122".into(),
                secret: true,
            },
            Action::Simulator {
                device: "00000000-0000-0000-0000-000000000001".into(),
                command: SimulatorCommand::Text {
                    text: "secret-marker-1122".into(),
                    secret: true,
                },
            },
            Action::Android {
                serial: "device".into(),
                command: AndroidCommand::Text {
                    text: "secret-marker-1122".into(),
                    secret: true,
                },
            },
        ] {
            let s = recorded_step(&action, 0, None);
            let encoded = serde_json::to_string(&s).unwrap();
            assert!(!encoded.contains("secret-marker"));
            assert!(s.manual);
            assert!(s.action.is_none());
            assert!(!action.summary().contains("secret-marker"));
        }
        let d = tempfile::tempdir().unwrap();
        let c = Controller::new(d.path().into());
        let workflow = Workflow {
            version: 1,
            name: "secure".into(),
            steps: vec![recorded_step(
                &Action::SetText {
                    node: "n".into(),
                    text: "s".into(),
                    secret: true,
                },
                0,
                None,
            )],
        };
        assert!(c
            .replay("agent", &workflow)
            .unwrap_err()
            .contains("credential"));
    }
    #[test]
    fn validates_geometry_android_quote_and_unknown_fields() {
        assert!(validate(&Action::Scroll {
            pid: 1,
            lines: i32::MIN
        })
        .is_err());
        assert!(validate(&Action::Click {
            pid: 1,
            x: f64::NAN,
            y: 0.
        })
        .is_err());
        assert!(validate(&Action::Simulator {
            device: "--help".into(),
            command: SimulatorCommand::Boot
        })
        .is_err());
        assert!(validate(&Action::Android {
            serial: "device".into(),
            command: AndroidCommand::Text {
                text: "line\nbreak".into(),
                secret: true
            }
        })
        .is_err());
        assert_eq!(android_quote("hello ' ; $(x)"), "'hello%s'\\''%s;%s$(x)'");
        assert!(serde_json::from_value::<Action>(
            json!({"action":"wait","milliseconds":0,"shell":"rm"})
        )
        .is_err());
    }
    #[test]
    fn android_secure_tree_attributes_are_redacted() {
        let xml = r#"<hierarchy><node password="false" text="visible"/><node password="true" text="secret-1122" content-desc="another-secret"/></hierarchy>"#;
        let safe = redact_android_tree(xml);
        assert!(safe.contains("visible"));
        assert!(!safe.contains("secret-1122"));
        assert!(!safe.contains("another-secret"));
        assert!(safe.contains("[redacted]"));
    }
    #[cfg(unix)]
    #[test]
    fn emergency_stop_terminates_active_subprocess_group() {
        let d = tempfile::tempdir().unwrap();
        let c = Controller::new(d.path().into());
        c.grant("local").unwrap();
        let worker = c.clone();
        let ready = d.path().join("ready");
        let source = ready.clone();
        let t = std::thread::spawn(move || {
            worker.run(
                std::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg("printf ready > \"$1\"; sleep 30")
                    .arg("fixture")
                    .arg(source),
                None,
                worker.epoch.load(Ordering::SeqCst),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists());
        let now = Instant::now();
        c.stop();
        assert!(t.join().unwrap().is_err());
        assert!(now.elapsed() < Duration::from_secs(1));
    }
    #[cfg(unix)]
    #[test]
    fn emergency_stop_remains_effective_after_parent_exits_with_inherited_pipes() {
        let d = tempfile::tempdir().unwrap();
        let controller = Controller::new(d.path().into());
        controller.grant("local").unwrap();
        let worker = controller.clone();
        let ready = d.path().join("ready");
        let path = ready.clone();
        let task = std::thread::spawn(move || {
            worker.run(
                std::process::Command::new("/bin/sh")
                    .args(["-c", "sleep 30 & printf ready > \"$1\"; exit 0", "fixture"])
                    .arg(path),
                None,
                worker.epoch.load(Ordering::SeqCst),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists());
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        controller.stop();
        assert!(task.join().unwrap().unwrap_err().contains("Stopped"));
        assert!(started.elapsed() < Duration::from_millis(750));
    }
    #[cfg(unix)]
    #[test]
    fn exported_mcp_endpoint_requires_token_and_live_agent_grant() {
        use std::{
            io::{BufRead, Write},
            os::unix::net::UnixStream,
        };
        let d = tempfile::tempdir().unwrap();
        let c = Controller::new(d.path().into());
        let (server, config) = c.export_mcp(Path::new("/app/Monocode Preview")).unwrap();
        assert_eq!(
            config["mcpServers"]["monocode-computer"]["args"][0],
            "computer-use-mcp"
        );
        let token = std::fs::read_to_string(&server.token_file).unwrap();
        let call = |token: &str, action: Value| {
            let mut s = UnixStream::connect(&server.endpoint).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            writeln!(s, "{}", json!({"token":token,"action":action})).unwrap();
            let mut result = String::new();
            std::io::BufReader::new(s).read_line(&mut result).unwrap();
            serde_json::from_str::<Value>(&result).unwrap()
        };
        assert!(call("wrong", json!({"action":"wait","milliseconds":0}))["error"].is_string());
        assert!(call(&token, json!({"action":"wait","milliseconds":0}))["error"].is_string());
        c.grant("agent").unwrap();
        assert_eq!(
            call(&token, json!({"action":"wait","milliseconds":0}))["ok"]["waited_ms"],
            0
        );
        assert_eq!(
            call(&token, json!({"action":"stop"}))["ok"]["stopped"],
            true
        );
        assert!(call(&token, json!({"action":"wait","milliseconds":0}))["error"].is_string());
        let endpoint = server.endpoint.clone();
        drop(server);
        assert!(!endpoint.exists());
    }
}
