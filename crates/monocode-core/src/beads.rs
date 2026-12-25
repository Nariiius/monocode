//! Local beads board (Ghostex parity, subset): issues stored as JSONL in
//! `.beads/issues.jsonl` in the project root — one bead per line, durable
//! and diffable in git. Malformed lines are skipped, never fatal.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeadStatus {
    Open,
    InProgress,
    Blocked,
    Done,
}
impl BeadStatus {
    pub fn id(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Blocked => "blocked",
            Self::Done => "done",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "in_progress" | "in-progress" | "doing" => Some(Self::InProgress),
            "blocked" => Some(Self::Blocked),
            "done" | "closed" | "complete" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bead {
    pub id: String,
    pub title: String,
    #[serde(default = "default_status")]
    pub status: BeadStatus,
    /// 0 = highest … 4 = lowest (beads convention).
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}
fn default_status() -> BeadStatus {
    BeadStatus::Open
}
impl Default for Bead {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            status: BeadStatus::Open,
            priority: 2,
            labels: Vec::new(),
            body: String::new(),
            assignee: None,
            created_at: 0,
            updated_at: 0,
        }
    }
}

pub fn beads_path(root: &Path) -> PathBuf {
    root.join(".beads").join("issues.jsonl")
}

/// Load all beads (missing file = empty board; malformed lines skipped).
pub fn list(root: &Path) -> Vec<Bead> {
    let Ok(text) = std::fs::read_to_string(beads_path(root)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(bead) = serde_json::from_str::<Bead>(line) {
            if !bead.id.is_empty() && !bead.title.trim().is_empty() {
                out.push(bead);
            }
        }
    }
    out
}

fn save(root: &Path, beads: &[Bead]) -> Result<(), String> {
    let path = beads_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("beads directory missing")?)
        .map_err(|e| e.to_string())?;
    for bead in beads {
        let line = serde_json::to_string(bead).map_err(|e| e.to_string())?;
        writeln!(file, "{line}").map_err(|e| e.to_string())?;
    }
    file.persist(&path).map_err(|e| e.to_string())?;
    Ok(())
}

fn new_id(title: &str, now_ms: i64) -> String {
    let digest = Sha256::digest(format!("{title}:{now_ms}:{}", crate::mono::new_id()).as_bytes());
    format!("bead-{}", &format!("{digest:x}")[..6])
}

/// Editable bead fields for `update` (None = leave unchanged; assignee
/// is double-optional so it can also be cleared).
#[derive(Clone, Debug, Default)]
pub struct BeadEdit {
    pub title: Option<String>,
    pub body: Option<String>,
    pub status: Option<BeadStatus>,
    pub priority: Option<i32>,
    pub labels: Option<Vec<String>>,
    pub assignee: Option<Option<String>>,
}

/// Apply an edit to one bead and persist the board.
pub fn update(root: &Path, id: &str, edit: &BeadEdit) -> Result<Bead, String> {
    let mut beads = list(root);
    let now = crate::time::now_ms() as i64;
    let Some(bead) = beads.iter_mut().find(|b| b.id == id) else {
        return Err(format!("No bead with id '{id}'"));
    };
    if let Some(title) = &edit.title {
        if title.trim().is_empty() {
            return Err("Bead title is empty".into());
        }
        bead.title = title.trim().to_string();
    }
    if let Some(body) = &edit.body {
        bead.body = body.clone();
    }
    if let Some(status) = edit.status {
        bead.status = status;
    }
    if let Some(priority) = edit.priority {
        bead.priority = priority.clamp(0, 4);
    }
    if let Some(labels) = &edit.labels {
        bead.labels = labels.clone();
    }
    if let Some(assignee) = &edit.assignee {
        bead.assignee = assignee.clone();
    }
    bead.updated_at = now;
    let updated = bead.clone();
    save(root, &beads)?;
    Ok(updated)
}

/// Add a bead and persist the board.
pub fn add(root: &Path, title: &str, priority: i32, labels: &[String]) -> Result<Bead, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("Bead title is empty".into());
    }
    let now = crate::time::now_ms() as i64;
    let bead = Bead {
        id: new_id(title, now),
        title: title.to_string(),
        status: BeadStatus::Open,
        priority: priority.clamp(0, 4),
        labels: labels.to_vec(),
        body: String::new(),
        assignee: None,
        created_at: now,
        updated_at: now,
    };
    let mut beads = list(root);
    beads.push(bead.clone());
    save(root, &beads)?;
    Ok(bead)
}

/// Parse a pasted/typed task list into titles: one task per line, with
/// common list markers (`-`, `*`, `•`, `1.`, `- [ ]`) stripped. Caps at
/// 200 lines / 300 chars per title so a paste can't flood the board.
pub fn parse_task_lines(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut title = line.trim();
        for marker in ["- [ ] ", "- [x] ", "- [X] ", "* ", "- ", "• "] {
            if let Some(rest) = title.strip_prefix(marker) {
                title = rest.trim();
                break;
            }
        }
        let digits = title.chars().take_while(|ch| ch.is_ascii_digit()).count();
        if digits > 0 && digits < title.len() {
            let rest = &title[digits..];
            if let Some(numbered) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
                title = numbered.trim();
            }
        }
        if !title.is_empty() {
            out.push(crate::response::limit(title, 300).to_string());
            if out.len() >= 200 {
                break;
            }
        }
    }
    out
}

/// Add many beads at default priority (atomic batch intake).
pub fn add_many(root: &Path, titles: &[String]) -> Result<Vec<Bead>, String> {
    let mut out = Vec::with_capacity(titles.len());
    for title in titles {
        out.push(add(root, title, 2, &[])?);
    }
    Ok(out)
}

/// Change a bead's status and persist.
pub fn set_status(root: &Path, id: &str, status: BeadStatus) -> Result<Bead, String> {
    let mut beads = list(root);
    let now = crate::time::now_ms() as i64;
    let Some(bead) = beads.iter_mut().find(|b| b.id == id) else {
        return Err(format!("No bead with id '{id}'"));
    };
    bead.status = status;
    bead.updated_at = now;
    let updated = bead.clone();
    save(root, &beads)?;
    Ok(updated)
}

/// Open beads in board order: priority, then oldest first.
pub fn open_beads(root: &Path) -> Vec<Bead> {
    let mut open: Vec<Bead> = list(root)
        .into_iter()
        .filter(|b| b.status != BeadStatus::Done)
        .collect();
    open.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.cmp(&b.id))
    });
    open
}

pub const HELP: &str = "Monocode beads board\nUsage: monocode-gpui beads [path] [--add \"title\"] [--add-many] [--priority 0-4] [--close <id>] [--status open|in_progress|blocked|done]\nLists .beads/issues.jsonl in priority order. --add creates a bead; --add-many reads task lines from stdin (one per line) and creates them all; --close/--status change one by id. Nothing runs without flags (list-only).\n";

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut add_title: Option<String> = None;
    let mut add_many_flag = false;
    let mut priority: i32 = 2;
    let mut close_id: Option<String> = None;
    let mut status: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "help" | "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--add" => {
                i += 1;
                add_title = Some(args.get(i).ok_or("--add needs a title")?.clone());
            }
            "--add-many" => {
                add_many_flag = true;
            }
            "--priority" => {
                i += 1;
                priority = args
                    .get(i)
                    .ok_or("--priority needs a number")?
                    .parse()
                    .map_err(|_| "--priority needs a number 0-4")?;
            }
            "--close" => {
                i += 1;
                close_id = Some(args.get(i).ok_or("--close needs an id")?.clone());
            }
            "--status" => {
                i += 1;
                status = Some(args.get(i).ok_or("--status needs a value")?.clone());
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown option '{other}'; run beads help"))
            }
            other => root = PathBuf::from(other),
        }
        i += 1;
    }
    if add_many_flag {
        use std::io::Read;
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
        let titles = parse_task_lines(&input);
        let beads = add_many(&root, &titles)?;
        for bead in &beads {
            println!("added {}: {}", bead.id, bead.title);
        }
        println!("added {} tasks", beads.len());
        return Ok(());
    }
    if let Some(title) = add_title {
        let bead = add(&root, &title, priority, &[])?;
        println!("added {}: {}", bead.id, bead.title);
        return Ok(());
    }
    if let Some(id) = close_id {
        let bead = set_status(&root, &id, BeadStatus::Done)?;
        println!("closed {}: {}", bead.id, bead.title);
        return Ok(());
    }
    if let Some(text) = status {
        let id = args
            .iter()
            .position(|a| a == "--status")
            .and_then(|pos| args.get(pos + 2))
            .ok_or("--status needs <status> <id>")?
            .clone();
        let parsed = BeadStatus::parse(&text)
            .ok_or_else(|| format!("Unknown status '{text}' (open|in_progress|blocked|done)"))?;
        let bead = set_status(&root, &id, parsed)?;
        println!("{} -> {}", bead.id, bead.status.id());
        return Ok(());
    }
    let beads = open_beads(&root);
    if beads.is_empty() {
        println!("No open beads in {}", beads_path(&root).display());
        return Ok(());
    }
    for bead in beads {
        println!(
            "[p{}] {} {} — {}",
            bead.priority,
            bead.status.id(),
            bead.id,
            bead.title
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn update_edits_fields_and_old_lines_still_load() {
        let dir = tempfile::tempdir().unwrap();
        // Legacy line without body/assignee fields.
        std::fs::create_dir_all(dir.path().join(".beads")).unwrap();
        std::fs::write(
            beads_path(dir.path()),
            "{\"id\":\"bead-old\",\"title\":\"Legacy\",\"status\":\"open\",\"priority\":1,\"labels\":[\"x\"],\"created_at\":10,\"updated_at\":10}\n",
        )
        .unwrap();
        let loaded = list(dir.path());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].body, "");
        assert_eq!(loaded[0].assignee, None);
        let updated = update(
            dir.path(),
            "bead-old",
            &BeadEdit {
                body: Some("details here".into()),
                assignee: Some(Some("sai".into())),
                priority: Some(0),
                status: Some(BeadStatus::InProgress),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.body, "details here");
        assert_eq!(updated.assignee.as_deref(), Some("sai"));
        assert_eq!(updated.priority, 0);
        assert_eq!(updated.status, BeadStatus::InProgress);
        assert!(updated.updated_at >= updated.created_at);
        let reloaded = list(dir.path());
        assert_eq!(reloaded[0].body, "details here");
        // Clearing assignee via double-None inner.
        let cleared = update(
            dir.path(),
            "bead-old",
            &BeadEdit {
                assignee: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(cleared.assignee, None);
        assert!(update(dir.path(), "nope", &BeadEdit::default()).is_err());
    }

    #[test]
    fn add_list_close_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(list(root).is_empty());
        let a = add(root, "Fix login redirect", 1, &["auth".into()]).unwrap();
        let b = add(root, "Write docs", 3, &[]).unwrap();
        assert!(a.id.starts_with("bead-"));
        let open = open_beads(root);
        assert_eq!(open.len(), 2);
        assert_eq!(open[0].id, a.id, "higher priority first");
        let closed = set_status(root, &a.id, BeadStatus::Done).unwrap();
        assert_eq!(closed.status, BeadStatus::Done);
        let open = open_beads(root);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, b.id);
        assert!(set_status(root, "nope", BeadStatus::Done).is_err());
        assert!(add(root, "  ", 2, &[]).is_err());
    }

    #[test]
    fn malformed_lines_are_skipped_and_priority_clamps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".beads")).unwrap();
        fs::write(
            beads_path(root),
            "not json\n{\"id\":\"x1\",\"title\":\"Kept\"}\n\n{\"bad\":1}\n",
        )
        .unwrap();
        let beads = list(root);
        assert_eq!(beads.len(), 1);
        assert_eq!(beads[0].id, "x1");
        assert_eq!(beads[0].status, BeadStatus::Open);
        let clamped = add(root, "Urgent", 99, &[]).unwrap();
        assert_eq!(clamped.priority, 4);
    }
    #[test]
    fn parse_task_lines_strips_markers_and_add_many_creates() {
        let parsed = parse_task_lines(
            "- first task\n* second task\n3. third task\n- [ ] fourth\n\n  plain fifth topic  \n2) sixth task",
        );
        assert_eq!(
            parsed,
            vec![
                "first task",
                "second task",
                "third task",
                "fourth",
                "plain fifth topic",
                "sixth task"
            ]
        );
        let dir = std::env::temp_dir().join(format!("monocode-beads-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let created = add_many(&dir, &parsed).unwrap();
        assert_eq!(created.len(), 6);
        assert_eq!(list(&dir).len(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

}
