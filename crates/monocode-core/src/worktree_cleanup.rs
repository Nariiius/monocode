//! Dry-run stale-worktree cleanup (FR-045): classify every registered
//! worktree (main / locked / detached / dirty / unmerged / safe), estimate
//! disk size and last activity, and only ever remove the provably safe set.
//! Removal keeps branches (via `worktree_management::remove`); nothing is
//! deleted by planning.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    MainCopy,
    Locked,
    Detached,
    Dirty,
    Unmerged,
    SafeToRemove,
}
impl Verdict {
    pub fn id(self) -> &'static str {
        match self {
            Self::MainCopy => "main_copy",
            Self::Locked => "locked",
            Self::Detached => "detached",
            Self::Dirty => "dirty",
            Self::Unmerged => "unmerged",
            Self::SafeToRemove => "safe_to_remove",
        }
    }
    pub fn removable(self) -> bool {
        matches!(self, Self::SafeToRemove)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeReport {
    pub path: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub main: bool,
    pub locked: bool,
    pub detached: bool,
    pub dirty: bool,
    /// Commits on this HEAD that are not reachable from the main worktree.
    pub unmerged_commits: usize,
    /// Best-effort disk usage (bounded walk; 0 when it could not be read).
    pub size_bytes: u64,
    /// Newest sampled file mtime, unix ms (0 when unknown).
    pub last_activity_ms: i64,
    pub verdict: Verdict,
}
impl Default for WorktreeReport {
    fn default() -> Self {
        Self {
            path: String::new(),
            branch: None,
            head: None,
            main: false,
            locked: false,
            detached: false,
            dirty: false,
            unmerged_commits: 0,
            size_bytes: 0,
            last_activity_ms: 0,
            verdict: Verdict::Unmerged,
        }
    }
}

const MAX_WALK_ENTRIES: usize = 20_000;

fn size_and_activity(root: &Path) -> (u64, i64) {
    let mut total: u64 = 0;
    let mut newest: i64 = 0;
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_WALK_ENTRIES {
                return (total, newest);
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else {
                total = total.saturating_add(meta.len());
                if let Ok(modified) = meta.modified() {
                    if let Ok(dur) = modified.duration_since(SystemTime::UNIX_EPOCH) {
                        newest = newest.max(dur.as_millis() as i64);
                    }
                }
            }
        }
    }
    (total, newest)
}

fn is_ancestor(cwd: &Path, ancestor: &str, descendant: &str) -> bool {
    crate::git::git(cwd, &["merge-base", "--is-ancestor", ancestor, descendant]).is_ok()
}

/// Build the dry-run plan for every worktree registered in `cwd`'s repo.
pub fn plan(cwd: &Path) -> Result<Vec<WorktreeReport>, String> {
    let snapshot = crate::git::snapshot(cwd)?;
    let main_head = snapshot
        .worktrees
        .iter()
        .find(|w| w.main)
        .map(|w| w.head.clone());
    let mut reports = Vec::new();
    for tree in &snapshot.worktrees {
        let (locked, dirty, _unpushed) = crate::worktree_management::status(cwd, tree);
        let dirty = dirty.unwrap_or(false);
        let detached = tree.branch.is_none();
        let head = Some(tree.head.clone());
        let merged = match (&head, &main_head) {
            (Some(h), Some(m)) => h == m || is_ancestor(cwd, h, m),
            _ => false,
        };
        let unmerged_commits = if merged {
            0
        } else {
            head.as_deref()
                .and_then(|h| {
                    // Commits reachable from this HEAD but not from main's.
                    let exclude = format!("^{}", main_head.as_deref().unwrap_or(""));
                    crate::git::git(cwd, &["rev-list", "--count", h, &exclude]).ok()
                })
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(1)
        };
        let (size_bytes, last_activity_ms) = if tree.main {
            (0, 0)
        } else {
            size_and_activity(Path::new(&tree.path))
        };
        let verdict = if tree.main {
            Verdict::MainCopy
        } else if locked {
            Verdict::Locked
        } else if detached {
            Verdict::Detached
        } else if dirty {
            Verdict::Dirty
        } else if !merged {
            Verdict::Unmerged
        } else {
            Verdict::SafeToRemove
        };
        reports.push(WorktreeReport {
            path: tree.path.clone(),
            branch: tree.branch.clone(),
            head,
            main: tree.main,
            locked,
            detached,
            dirty,
            unmerged_commits,
            size_bytes,
            last_activity_ms,
            verdict,
        });
    }
    Ok(reports)
}

impl WorktreeReport {
    pub fn render(&self) -> String {
        let branch = self.branch.as_deref().unwrap_or("(detached)");
        let size_mb = self.size_bytes as f64 / (1024.0 * 1024.0);
        format!(
            "{path} [{branch}] {verdict} — {size_mb:.1} MB, {dirty}dirty, {unmerged} unmerged commit(s)",
            path = self.path,
            branch = branch,
            verdict = self.verdict.id(),
            size_mb = size_mb,
            dirty = if self.dirty { "" } else { "not " },
            unmerged = self.unmerged_commits,
        )
    }
}

/// Remove only entries the plan marks `SafeToRemove` (and that the caller
/// listed). Returns (removed paths, skipped "path: reason" lines). Branches
/// are kept, matching `worktree_management::remove`.
pub fn remove_safe(cwd: &Path, paths: &[PathBuf]) -> Result<(Vec<String>, Vec<String>), String> {
    let reports = plan(cwd)?;
    let by_path: std::collections::HashMap<String, &WorktreeReport> =
        reports.iter().map(|r| (r.path.clone(), r)).collect();
    let wanted: HashSet<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut removed = Vec::new();
    let mut skipped = Vec::new();
    for report in &reports {
        if !wanted.contains(&report.path) {
            continue;
        }
        if !report.verdict.removable() {
            skipped.push(format!(
                "{}: not safe to remove ({})",
                report.path,
                report.verdict.id()
            ));
            continue;
        }
        match crate::worktree_management::remove(cwd, Path::new(&report.path)) {
            Ok(()) => removed.push(report.path.clone()),
            Err(e) => skipped.push(format!("{}: {e}", report.path)),
        }
    }
    for path in &wanted {
        if !by_path.contains_key(path) {
            skipped.push(format!("{path}: not a registered worktree"));
        }
    }
    Ok((removed, skipped))
}

pub const HELP: &str = "Monocode worktree cleanup (dry-run by default)\nUsage: monocode-gpui worktree-cleanup [repo-path] [--json] [--remove-safe <path>...]\nLists every registered worktree with its verdict (safe_to_remove only when clean and fully merged into the main worktree). --remove-safe deletes only paths the current plan marks safe_to_remove; branches are kept.\n";

fn human_bytes(n: u64) -> String {
    format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
}

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut json = false;
    let mut remove: Vec<PathBuf> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "help" | "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--json" => json = true,
            "--remove-safe" => {
                i += 1;
                let value = args.get(i).ok_or("--remove-safe needs at least one path")?;
                remove.push(PathBuf::from(value));
            }
            other if other.starts_with("--") => {
                return Err(format!(
                    "Unknown option '{other}'; run worktree-cleanup help"
                ))
            }
            other => root = PathBuf::from(other),
        }
        i += 1;
    }
    if !remove.is_empty() {
        let (removed, skipped) = remove_safe(&root, &remove)?;
        if json {
            println!(
                "{}",
                serde_json::json!({"removed": removed, "skipped": skipped})
            );
        } else {
            for path in &removed {
                println!("removed {path}");
            }
            for line in &skipped {
                println!("skipped {line}");
            }
            if removed.is_empty() && skipped.is_empty() {
                println!("nothing removed");
            }
        }
        return Ok(());
    }
    let reports = plan(&root)?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&reports).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let safe_bytes: u64 = reports
        .iter()
        .filter(|r| r.verdict.removable())
        .map(|r| r.size_bytes)
        .sum();
    println!(
        "Worktree cleanup plan for {} (dry-run, nothing removed)",
        root.display()
    );
    for report in &reports {
        println!("- {}", report.render());
    }
    println!(
        "Safe to remove: {} worktree(s), {} reclaimable. Re-run with --remove-safe <path> to remove exactly those.",
        reports.iter().filter(|r| r.verdict.removable()).count(),
        human_bytes(safe_bytes)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| crate::git::git(dir.path(), args).unwrap();
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        git(&["config", "user.name", "Fixture"]);
        std::fs::write(dir.path().join("file.txt"), "before\n").unwrap();
        git(&["add", "file.txt"]);
        git(&["commit", "-m", "Initial"]);
        dir
    }

    fn worktree(dir: &Path, branch: &str) -> crate::git::Worktree {
        crate::git::create_named_worktree(dir, branch).unwrap()
    }

    #[test]
    fn plan_classifies_main_merged_dirty_and_unmerged() {
        let dir = repo();
        let root = dir.path();
        let git = |args: &[&str]| crate::git::git(root, args).unwrap();

        // Clean branch at main's HEAD → merged → safe.
        let _merged_clean = worktree(root, "merged-clean");
        // Dirty worktree → dirty verdict.
        let dirty = worktree(root, "dirty-one");
        std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "x").unwrap();
        // Branch with its own commit → unmerged.
        let ahead = worktree(root, "ahead-one");
        std::fs::write(Path::new(&ahead.path).join("file.txt"), "ahead\n").unwrap();
        git(&["-C", &ahead.path, "add", "file.txt"]);
        git(&["-C", &ahead.path, "commit", "-m", "ahead commit"]);

        let reports = plan(root).unwrap();
        let by_branch = |name: &str| {
            reports
                .iter()
                .find(|r| r.branch.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("{name} in {reports:?}"))
        };
        assert_eq!(by_branch("merged-clean").verdict, Verdict::SafeToRemove);
        assert_eq!(by_branch("dirty-one").verdict, Verdict::Dirty);
        let ahead_report = by_branch("ahead-one");
        assert_eq!(ahead_report.verdict, Verdict::Unmerged);
        assert!(ahead_report.unmerged_commits >= 1);
        assert!(reports
            .iter()
            .any(|r| r.main && r.verdict == Verdict::MainCopy));
        assert!(by_branch("merged-clean").size_bytes > 0);
    }

    #[test]
    fn remove_safe_only_removes_safe_listed_worktrees_and_keeps_branches() {
        let dir = repo();
        let root = dir.path();
        let merged = worktree(root, "merged-clean");
        let dirty = worktree(root, "dirty-one");
        std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "x").unwrap();

        let (removed, skipped) = remove_safe(
            root,
            &[
                PathBuf::from(&merged.path),
                PathBuf::from(&dirty.path),
                PathBuf::from("/nope"),
            ],
        )
        .unwrap();
        assert_eq!(removed, vec![merged.path.clone()]);
        assert!(!Path::new(&merged.path).exists());
        assert!(Path::new(&dirty.path).exists());
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert!(skipped.iter().any(|s| s.contains("dirty")));
        // Branch retained for later inspection/merge.
        assert!(
            crate::git::git(root, &["show-ref", "--verify", "refs/heads/merged-clean"]).is_ok()
        );
    }

    #[test]
    fn plan_reports_locked_worktrees() {
        let dir = repo();
        let root = dir.path();
        let tree = worktree(root, "lock-me");
        crate::git::git(root, &["worktree", "lock", "--", &tree.path]).unwrap();
        let reports = plan(root).unwrap();
        let report = reports
            .iter()
            .find(|r| r.branch.as_deref() == Some("lock-me"))
            .unwrap();
        assert_eq!(report.verdict, Verdict::Locked);
        assert!(!report.verdict.removable());
    }
}
