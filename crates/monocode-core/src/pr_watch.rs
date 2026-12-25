//! PR watching: poll GitHub pull requests for the repos MonoCode has
//! open (via the `gh` CLI), and turn state transitions — reviews
//! requested/changes/approved, checks fail/pass, merged/closed — into
//! alerts for Needs You, the Project panel, and chat notifications.
//! State persists in `pr-watch.json` under the app data root so alerts
//! fire once per transition, across restarts.
//!
//! The merged-PR "Clean up / Keep" offer lives here too: cleanup is a
//! safe local branch delete (`git branch -d` refuses unmerged branches)
//! after the user explicitly chooses it; Keep just dismisses.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSnapshot {
    pub number: u64,
    pub title: String,
    /// OPEN | MERGED | CLOSED
    pub state: String,
    pub review_decision: Option<String>,
    /// Some(true) all checks passed, Some(false) any failed, None no checks.
    pub checks_pass: Option<bool>,
    pub branch: String,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    ChangesRequested,
    Approved,
    ChecksFailed,
    ChecksPassed,
    Merged,
    Closed,
}

impl AlertKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::ChangesRequested => "changes_requested",
            Self::Approved => "approved",
            Self::ChecksFailed => "checks_failed",
            Self::ChecksPassed => "checks_passed",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ChangesRequested => "changes requested",
            Self::Approved => "approved",
            Self::ChecksFailed => "checks failed",
            Self::ChecksPassed => "checks passed",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrAlert {
    pub id: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub kind: AlertKind,
    pub branch: String,
    pub url: String,
    pub at_ms: i64,
    #[serde(default)]
    pub dismissed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PrSeen {
    pub state: String,
    pub review_decision: Option<String>,
    pub checks_pass: Option<bool>,
    pub title: String,
    pub branch: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WatchState {
    /// key: `owner/repo#number`
    #[serde(default)]
    pub prs: BTreeMap<String, PrSeen>,
    /// Newest last (capped on save).
    #[serde(default)]
    pub alerts: Vec<PrAlert>,
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join("pr-watch.json")
}

pub fn load_state(root: &Path) -> WatchState {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_state(root: &Path, state: &WatchState) -> Result<(), String> {
    if let Some(parent) = state_path(root).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut trimmed = state.clone();
    if trimmed.alerts.len() > 100 {
        let excess = trimmed.alerts.len() - 100;
        trimmed.alerts.drain(..excess);
    }
    let text = serde_json::to_string_pretty(&trimmed).map_err(|e| e.to_string())?;
    let path = state_path(root);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

fn key(repo: &str, number: u64) -> String {
    format!("{repo}#{number}")
}

/// Parse `gh pr list --json ...` output.
pub fn parse_pr_list(text: &str) -> Vec<PrSnapshot> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let number = item["number"].as_u64()?;
            let checks_pass = item["statusCheckRollup"]
                .as_array()
                .map(|checks| {
                    !checks.is_empty()
                        && checks.iter().all(|check| {
                            matches!(
                                check["conclusion"].as_str(),
                                Some("SUCCESS") | Some("SKIPPED") | Some("NEUTRAL")
                            )
                        })
                })
                .filter(|_| {
                    item["statusCheckRollup"]
                        .as_array()
                        .is_some_and(|checks| !checks.is_empty())
                });
            Some(PrSnapshot {
                number,
                title: item["title"].as_str().unwrap_or_default().to_string(),
                state: item["state"].as_str().unwrap_or("OPEN").to_string(),
                review_decision: item["reviewDecision"].as_str().map(str::to_string),
                checks_pass,
                branch: item["headRefName"].as_str().unwrap_or_default().to_string(),
                url: item["url"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect()
}

/// Poll one repo through `gh`. None when gh is unavailable or the repo
/// isn't reachable (offline, no auth) — watching degrades silently.
pub fn poll_repo(repo_dir: &Path, slug: &str) -> Option<Vec<PrSnapshot>> {
    let output = Command::new("gh")
        .args([
            "pr",
            "list",
            "--repo",
            slug,
            "--state",
            "all",
            "--limit",
            "30",
            "--json",
            "number,title,state,reviewDecision,statusCheckRollup,headRefName,url",
        ])
        .current_dir(repo_dir)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(parse_pr_list(&String::from_utf8_lossy(&output.stdout)))
}

/// Fold one poll into the state, returning the NEW alerts it produced.
pub fn observe(
    state: &mut WatchState,
    slug: &str,
    snapshots: &[PrSnapshot],
    now_ms: i64,
) -> Vec<PrAlert> {
    let mut fresh: Vec<PrAlert> = Vec::new();
    let mut push =
        |state: &mut WatchState, pr: &PrSnapshot, kind: AlertKind, fresh: &mut Vec<PrAlert>| {
            let alert = PrAlert {
                id: format!("{}:{}", key(slug, pr.number), kind.id()),
                repo: slug.to_string(),
                number: pr.number,
                title: pr.title.clone(),
                kind,
                branch: pr.branch.clone(),
                url: pr.url.clone(),
                at_ms: now_ms,
                dismissed: false,
            };
            if !state.alerts.iter().any(|existing| existing.id == alert.id) {
                state.alerts.push(alert.clone());
                fresh.push(alert);
            }
        };
    for pr in snapshots {
        let seen_key = key(slug, pr.number);
        let previous = state.prs.get(&seen_key).cloned();
        match &previous {
            None => {
                // First sight: record silently, except already-merged PRs
                // still deserve their Clean up offer on first watch.
                if pr.state == "MERGED" {
                    push(state, pr, AlertKind::Merged, &mut fresh);
                }
            }
            Some(prev) => {
                if prev.state == "OPEN" && pr.state == "MERGED" {
                    push(state, pr, AlertKind::Merged, &mut fresh);
                } else if prev.state == "OPEN" && pr.state == "CLOSED" {
                    push(state, pr, AlertKind::Closed, &mut fresh);
                }
                if pr.review_decision.as_deref() != prev.review_decision.as_deref() {
                    match pr.review_decision.as_deref() {
                        Some("CHANGES_REQUESTED") => {
                            push(state, pr, AlertKind::ChangesRequested, &mut fresh)
                        }
                        Some("APPROVED") => push(state, pr, AlertKind::Approved, &mut fresh),
                        _ => {}
                    }
                }
                if pr.checks_pass != prev.checks_pass {
                    match pr.checks_pass {
                        Some(true) => push(state, pr, AlertKind::ChecksPassed, &mut fresh),
                        Some(false) => push(state, pr, AlertKind::ChecksFailed, &mut fresh),
                        None => {}
                    }
                }
            }
        }
        state.prs.insert(
            seen_key,
            PrSeen {
                state: pr.state.clone(),
                review_decision: pr.review_decision.clone(),
                checks_pass: pr.checks_pass,
                title: pr.title.clone(),
                branch: pr.branch.clone(),
                url: pr.url.clone(),
            },
        );
    }
    fresh
}

pub fn dismiss(state: &mut WatchState, alert_id: &str) {
    for alert in &mut state.alerts {
        if alert.id == alert_id {
            alert.dismissed = true;
        }
    }
}

/// The merged-PR "Clean up" action: safe-delete the local branch.
/// `git branch -d` refuses unmerged branches, so this can never throw
/// away unmerged work by accident.
pub fn cleanup_branch(repo_dir: &Path, branch: &str) -> Result<String, String> {
    if branch.is_empty() || branch.contains(char::is_whitespace) {
        return Err("invalid branch name".into());
    }
    let current = crate::session_groups::branch_of(repo_dir).unwrap_or_default();
    if current == branch {
        return Err(format!(
            "branch '{branch}' is checked out at {}; switch away first",
            repo_dir.display()
        ));
    }
    let output = Command::new("git")
        .args(["branch", "-d", branch])
        .current_dir(repo_dir)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        Ok(if text.is_empty() {
            format!("deleted local branch {branch}")
        } else {
            text
        })
    } else {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if error.is_empty() { text } else { error })
    }
}

/// Resolve a cwd (possibly a worktree/subdir) to (repo root, slug).
pub fn resolve_repo(cwd: &Path) -> Option<(PathBuf, String)> {
    let slug = crate::session_groups::github_slug(cwd)?;
    let mut dir = Some(cwd);
    while let Some(current) = dir {
        if current.join(".git").exists() {
            // For worktrees the repo root is the main checkout: follow
            // the commondir's parent when present.
            let git = current.join(".git");
            if git.is_file() {
                if let Ok(text) = std::fs::read_to_string(&git) {
                    if let Some(target) = text.trim().strip_prefix("gitdir:") {
                        let target = PathBuf::from(target.trim());
                        let target = if target.is_absolute() {
                            target
                        } else {
                            current.join(target)
                        };
                        if let Ok(common) = std::fs::read_to_string(target.join("commondir")) {
                            let common_path = {
                                let raw = PathBuf::from(common.trim());
                                if raw.is_absolute() {
                                    raw
                                } else {
                                    target.join(raw)
                                }
                            };
                            if let Some(root) = common_path.parent() {
                                return Some((root.to_path_buf(), slug));
                            }
                        }
                    }
                }
            }
            return Some((current.to_path_buf(), slug));
        }
        dir = current.parent();
    }
    None
}

const USAGE: &str = "Usage:
  monocode pr-watch status        Watched PRs and alerts for this repo
  monocode pr-watch poll          Poll GitHub now and show transitions";

pub fn cli(args: &[String], root: &Path) -> Result<(), String> {
    let verb = args.first().map(String::as_str).unwrap_or("status");
    match verb {
        "help" | "-h" | "--help" => println!("{USAGE}"),
        "status" => {
            let state = load_state(root);
            if state.prs.is_empty() && state.alerts.is_empty() {
                println!("No PRs watched yet — they appear after the app polls GitHub (or `pr-watch poll` here).");
                return Ok(());
            }
            for (seen_key, seen) in &state.prs {
                println!(
                    "{seen_key} {} [{}]{} — {}",
                    seen.title,
                    seen.state,
                    seen.branch
                        .is_empty()
                        .then(|| "".to_string())
                        .unwrap_or_else(|| format!(" @{}", seen.branch)),
                    seen.url
                );
            }
            for alert in state.alerts.iter().rev().take(10) {
                if !alert.dismissed {
                    println!(
                        "ALERT {}: {}#{} {}",
                        alert.kind.label(),
                        alert.repo,
                        alert.number,
                        alert.title
                    );
                }
            }
        }
        "poll" => {
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            let Some((repo_dir, slug)) = resolve_repo(&cwd) else {
                return Err(format!("no GitHub repo found at {}", cwd.display()));
            };
            let Some(snapshots) = poll_repo(&repo_dir, &slug) else {
                return Err("gh could not list PRs (offline or not signed in?)".to_string());
            };
            let mut state = load_state(root);
            let fresh = observe(&mut state, &slug, &snapshots, crate::time::now_ms() as i64);
            save_state(root, &state)?;
            if fresh.is_empty() {
                println!(
                    "Polled {slug}: no new transitions ({} PRs tracked).",
                    state.prs.len()
                );
            }
            for alert in &fresh {
                println!(
                    "NEW {}: {}#{} {}",
                    alert.kind.label(),
                    alert.repo,
                    alert.number,
                    alert.title
                );
            }
        }
        other => return Err(format!("unknown pr-watch command: {other}\n{USAGE}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(number: u64, state: &str, review: Option<&str>, checks: Option<bool>) -> PrSnapshot {
        PrSnapshot {
            number,
            title: format!("PR {number}"),
            state: state.into(),
            review_decision: review.map(str::to_string),
            checks_pass: checks,
            branch: format!("feat/{number}"),
            url: format!("https://github.com/o/r/pull/{number}"),
        }
    }

    #[test]
    fn transitions_alert_once_each() {
        let mut state = WatchState::default();
        // First sight: silent.
        let fresh = observe(&mut state, "o/r", &[snap(1, "OPEN", None, None)], 100);
        assert!(fresh.is_empty());
        // Checks fail, then changes requested.
        let fresh = observe(
            &mut state,
            "o/r",
            &[snap(1, "OPEN", Some("CHANGES_REQUESTED"), Some(false))],
            200,
        );
        assert_eq!(fresh.len(), 2, "{fresh:?}");
        // Same again: no re-alert.
        let fresh = observe(
            &mut state,
            "o/r",
            &[snap(1, "OPEN", Some("CHANGES_REQUESTED"), Some(false))],
            300,
        );
        assert!(fresh.is_empty());
        // Checks pass, approved, merged.
        let fresh = observe(
            &mut state,
            "o/r",
            &[snap(1, "OPEN", Some("APPROVED"), Some(true))],
            400,
        );
        assert_eq!(fresh.len(), 2);
        let fresh = observe(
            &mut state,
            "o/r",
            &[snap(1, "MERGED", Some("APPROVED"), Some(true))],
            500,
        );
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].kind, AlertKind::Merged);
        // Merge doesn't re-fire.
        let fresh = observe(
            &mut state,
            "o/r",
            &[snap(1, "MERGED", Some("APPROVED"), Some(true))],
            600,
        );
        assert!(fresh.is_empty());
        assert_eq!(state.alerts.len(), 5);
    }

    #[test]
    fn first_seen_merged_still_alerts() {
        let mut state = WatchState::default();
        let fresh = observe(&mut state, "o/r", &[snap(9, "MERGED", None, None)], 100);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].kind, AlertKind::Merged);
    }

    #[test]
    fn parse_pr_list_reads_gh_json() {
        let text = r#"[{"number":7,"title":"Add thing","state":"OPEN","reviewDecision":"CHANGES_REQUESTED","statusCheckRollup":[{"conclusion":"FAILURE"},{"conclusion":"SUCCESS"}],"headRefName":"feat/7","url":"https://github.com/o/r/pull/7"},{"number":8,"title":"Green","state":"MERGED","reviewDecision":"APPROVED","statusCheckRollup":[{"conclusion":"SUCCESS"}],"headRefName":"feat/8","url":"https://github.com/o/r/pull/8"}]"#;
        let snaps = parse_pr_list(text);
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].checks_pass, Some(false));
        assert_eq!(snaps[1].checks_pass, Some(true));
        assert_eq!(snaps[0].branch, "feat/7");
    }

    #[test]
    fn dismiss_and_state_round_trip() {
        let dir = std::env::temp_dir().join(format!("monocode-pr-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut state = WatchState::default();
        observe(&mut state, "o/r", &[snap(1, "MERGED", None, None)], 100);
        let id = state.alerts[0].id.clone();
        dismiss(&mut state, &id);
        assert!(state.alerts[0].dismissed);
        save_state(&dir, &state).unwrap();
        assert_eq!(load_state(&dir), state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
