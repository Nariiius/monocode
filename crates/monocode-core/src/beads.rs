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
        created_at: now,
        updated_at: now,
    };
    let mut beads = list(root);
    beads.push(bead.clone());
    save(root, &beads)?;
    Ok(bead)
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

pub const HELP: &str = "Monocode beads board\nUsage: monocode-gpui beads [path] [--add \"title\"] [--priority 0-4] [--close <id>] [--status open|in_progress|blocked|done]\nLists .beads/issues.jsonl in priority order. --add creates a bead; --close/--status change one by id. Nothing runs without flags (list-only).\n";

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut add_title: Option<String> = None;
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
}
