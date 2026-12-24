//! Persistent project memory sync (FR-067): one source file
//! (`.monocode/memory.md`) rendered into each provider's native memory
//! file (AGENTS.md, CLAUDE.md, Kiro steering) inside marker comments.
//! User content outside the markers is never touched; a target that
//! exists without markers is a conflict, never an overwrite.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const SOURCE_REL: &str = ".monocode/memory.md";
pub const TARGETS: [(&str, &str); 3] = [
    (
        "AGENTS.md",
        "Codex · Pi · OMP · Cursor · OpenCode (AGENTS.md)",
    ),
    ("CLAUDE.md", "Claude Code (CLAUDE.md)"),
    (".kiro/steering/monocode-memory.md", "Kiro steering"),
];

const BEGIN_PREFIX: &str = "<!-- monocode-memory:sha256:";
const END_MARKER: &str = "<!-- /monocode-memory -->";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetAction {
    Create,
    Update,
    SkipInSync,
    ConflictNoMarker,
}
impl TargetAction {
    pub fn id(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::SkipInSync => "in_sync",
            Self::ConflictNoMarker => "conflict_no_marker",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetPlan {
    pub path: String,
    pub label: String,
    pub action: TargetAction,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncPlan {
    pub source_path: String,
    pub source_present: bool,
    pub source_hash: String,
    pub targets: Vec<TargetPlan>,
}

fn hash_text(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn render_block(source: &str, hash: &str) -> String {
    format!(
        "{BEGIN_PREFIX}{hash} -->\n{}\n{END_MARKER}\n",
        source.trim()
    )
}

/// Extract (hash, inner source) from an existing marker block, if any.
fn existing_block(text: &str) -> Option<(String, &str)> {
    let start = text.find(BEGIN_PREFIX)?;
    let hash_start = start + BEGIN_PREFIX.len();
    let hash_end = text[hash_start..].find(" -->")? + hash_start;
    let hash = text[hash_start..hash_end].to_string();
    let inner_start = text[hash_end..].find('\n')? + hash_end + 1;
    let end = text[inner_start..].find(END_MARKER)? + inner_start;
    Some((hash, text[inner_start..end].trim()))
}

/// Compute the sync plan for `root` without writing anything.
pub fn plan(root: &Path) -> SyncPlan {
    let source_path = root.join(SOURCE_REL);
    let source = std::fs::read_to_string(&source_path).unwrap_or_default();
    let source_present = !source.trim().is_empty();
    let source_hash = hash_text(&source);
    let mut targets = Vec::new();
    for (rel, label) in TARGETS {
        let path = root.join(rel);
        let action = match std::fs::read_to_string(&path) {
            Err(_) => TargetAction::Create,
            Ok(text) => match existing_block(&text) {
                Some((hash, _)) if hash == source_hash => TargetAction::SkipInSync,
                Some(_) => TargetAction::Update,
                None => {
                    if text.trim().is_empty() {
                        TargetAction::Create
                    } else {
                        TargetAction::ConflictNoMarker
                    }
                }
            },
        };
        targets.push(TargetPlan {
            path: rel.to_string(),
            label: label.to_string(),
            action,
        });
    }
    SyncPlan {
        source_path: SOURCE_REL.to_string(),
        source_present,
        source_hash,
        targets,
    }
}

/// Apply the plan: create/update marker blocks only. Returns the list of
/// written relative paths; conflicts are skipped (reported by `plan`).
pub fn apply(root: &Path) -> Result<Vec<String>, String> {
    let source_path = root.join(SOURCE_REL);
    let source = std::fs::read_to_string(&source_path)
        .map_err(|e| format!("Cannot read memory source {}: {e}", source_path.display()))?;
    if source.trim().is_empty() {
        return Err(format!(
            "Memory source {} is empty; write your project memory there first",
            source_path.display()
        ));
    }
    let hash = hash_text(&source);
    let block = render_block(&source, &hash);
    let plan = plan(root);
    let mut written = Vec::new();
    for target in &plan.targets {
        let path = root.join(&target.path);
        match target.action {
            TargetAction::SkipInSync | TargetAction::ConflictNoMarker => continue,
            TargetAction::Create => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&path, &block).map_err(|e| e.to_string())?;
                written.push(target.path.clone());
            }
            TargetAction::Update => {
                let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let Some((_, inner)) = existing_block(&text) else {
                    continue;
                };
                let start = text.find(BEGIN_PREFIX).unwrap();
                let inner_start = text.find(inner).unwrap_or(start);
                let end = text.find(END_MARKER).unwrap() + END_MARKER.len();
                let mut next = String::new();
                next.push_str(&text[..start]);
                next.push_str(&block);
                next.push_str(&text[end..].trim_start_matches('\n'));
                let _ = inner_start;
                std::fs::write(&path, next).map_err(|e| e.to_string())?;
                written.push(target.path.clone());
            }
        }
    }
    Ok(written)
}

pub const HELP: &str = "Monocode project memory sync\nUsage: monocode-gpui memory-sync [path] [--apply]\nShows/writes the synced marker block from .monocode/memory.md into AGENTS.md, CLAUDE.md and .kiro/steering/monocode-memory.md. Existing files without markers are conflicts and are never overwritten. Default is plan-only (no writes).\n";

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut apply_flag = false;
    for arg in args {
        match arg.as_str() {
            "help" | "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--apply" => apply_flag = true,
            other if other.starts_with("--") => {
                return Err(format!("Unknown option '{other}'; run memory-sync help"))
            }
            other => root = PathBuf::from(other),
        }
    }
    if apply_flag {
        let written = apply(&root)?;
        if written.is_empty() {
            println!("Nothing to write (already in sync, or conflicts need manual resolution).");
        } else {
            for path in &written {
                println!("updated {path}");
            }
        }
        return Ok(());
    }
    let plan = plan(&root);
    if !plan.source_present {
        println!(
            "No memory source yet: write {} first, then re-run with --apply.",
            plan.source_path
        );
        return Ok(());
    }
    println!("Memory sync plan (source {}):", plan.source_path);
    for target in &plan.targets {
        println!(
            "- {} [{}] {}",
            target.path,
            target.action.id(),
            target.label
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".monocode")).unwrap();
        fs::write(
            dir.path().join(SOURCE_REL),
            "# Project memory\n\nAlways run tests before committing.\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn apply_creates_targets_and_is_idempotent() {
        let dir = project();
        let root = dir.path();
        let written = apply(root).unwrap();
        assert_eq!(written.len(), 3);
        for (rel, _) in TARGETS {
            let text = fs::read_to_string(root.join(rel)).unwrap();
            assert!(
                text.contains("Always run tests before committing."),
                "{rel}: {text}"
            );
            assert!(text.contains(BEGIN_PREFIX), "{rel}");
        }
        assert!(apply(root).unwrap().is_empty(), "second apply is a no-op");
        let plan = plan(root);
        assert!(plan
            .targets
            .iter()
            .all(|t| t.action == TargetAction::SkipInSync));
    }

    #[test]
    fn update_replaces_only_the_marker_block() {
        let dir = project();
        let root = dir.path();
        apply(root).unwrap();
        fs::write(
            root.join(SOURCE_REL),
            "# Project memory\n\nAlways run tests before committing.\nPrefer small commits.\n",
        )
        .unwrap();
        // User content outside the markers must survive the update.
        let agents = root.join("AGENTS.md");
        let with_header = format!(
            "# My own header\n\n{}",
            fs::read_to_string(&agents).unwrap()
        );
        fs::write(&agents, &with_header).unwrap();
        let written = apply(root).unwrap();
        assert!(written.contains(&"AGENTS.md".to_string()));
        let text = fs::read_to_string(&agents).unwrap();
        assert!(text.starts_with("# My own header"));
        assert!(text.contains("Prefer small commits."));
    }

    #[test]
    fn unmarked_existing_file_is_a_conflict_never_overwritten() {
        let dir = project();
        let root = dir.path();
        fs::write(root.join("CLAUDE.md"), "# hand-written, do not touch\n").unwrap();
        let plan = plan(root);
        let claude = plan.targets.iter().find(|t| t.path == "CLAUDE.md").unwrap();
        assert_eq!(claude.action, TargetAction::ConflictNoMarker);
        let written = apply(root).unwrap();
        assert!(!written.contains(&"CLAUDE.md".to_string()));
        assert_eq!(
            fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
            "# hand-written, do not touch\n"
        );
    }

    #[test]
    fn missing_source_errors_on_apply_but_plans_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path());
        assert!(!plan.source_present);
        assert!(plan
            .targets
            .iter()
            .all(|t| t.action == TargetAction::Create));
        assert!(apply(dir.path()).is_err());
    }
}
