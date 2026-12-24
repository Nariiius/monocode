use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::store::Store;

const DEFAULT_LIMIT: u32 = 32;
const MAX_OBJECTIVE_LEN: usize = 16 * 1024;
const MAX_PROGRESS_HISTORY: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Status {
    Running,
    Paused,
    Completed,
    Cancelled,
    Blocked,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Binding {
    pub provider: String,
    pub account: String,
    pub cwd: String,
    pub provider_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Progress {
    pub text: String,
    pub evidence: Vec<String>,
    pub timestamp: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Goal {
    pub id: String,
    pub objective: String,
    pub status: Status,
    pub revision: u64,
    pub iterations: u32,
    pub limit: u32,
    pub progress: Vec<Progress>,
    pub reason: Option<String>,
    pub binding: Binding,
    #[serde(default)]
    pub total_iterations: u32,
    #[serde(default)]
    pub native: bool,
    #[serde(default)]
    pub native_status: Option<String>,
    #[serde(default)]
    pub tokens_used: Option<u64>,
    /// Shell commands that must all succeed for the goal to be done. Monocode
    /// runs them after each local turn, so completion never rests on the
    /// model's own report.
    #[serde(default)]
    pub checks: Vec<String>,
}

/// The outcome of one done check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckOutcome {
    pub command: String,
    pub passed: bool,
    /// The last lines of its output, kept short.
    pub tail: String,
}

/// Splits `--check <command>` options from the objective text. A command is
/// quoted with single or double quotes, or is a single word.
pub fn parse_objective(text: &str) -> (String, Vec<String>) {
    let mut objective = Vec::new();
    let mut checks = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("--check") {
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                let after = after.trim_start();
                let (command, remainder) = match after.chars().next() {
                    Some(quote @ ('"' | '\'')) => match after[1..].find(quote) {
                        Some(end) => (&after[1..1 + end], &after[2 + end..]),
                        None => (&after[1..], ""),
                    },
                    Some(_) => match after.find(char::is_whitespace) {
                        Some(end) => (&after[..end], &after[end..]),
                        None => (after, ""),
                    },
                    None => ("", ""),
                };
                let command = command.trim();
                if !command.is_empty() {
                    checks.push(command.to_string());
                }
                rest = remainder.trim_start();
                continue;
            }
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        objective.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    (objective.join(" "), checks)
}

#[derive(Deserialize)]
struct GoalResultReport {
    goal_id: String,
    status: String,
    progress: Option<String>,
    evidence: Option<Vec<String>>,
}

fn current_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn store_mutex() -> &'static Mutex<()> {
    static MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
    MUTEX.get_or_init(|| Mutex::new(()))
}

fn lease_registry() -> &'static Mutex<HashSet<(PathBuf, i64)>> {
    static REGISTRY: OnceLock<Mutex<HashSet<(PathBuf, i64)>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

impl Goal {
    pub fn create(objective: &str, binding: Binding) -> Result<Self, String> {
        let trimmed = objective.trim();
        if trimmed.is_empty() {
            return Err("objective cannot be empty".to_string());
        }
        if objective.len() > MAX_OBJECTIVE_LEN {
            return Err(format!(
                "objective is too large ({} bytes; maximum is {})",
                objective.len(),
                MAX_OBJECTIVE_LEN
            ));
        }

        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            objective: trimmed.to_string(),
            status: Status::Running,
            revision: 1,
            iterations: 0,
            limit: DEFAULT_LIMIT,
            progress: Vec::new(),
            reason: None,
            binding,
            total_iterations: 0,
            native: false,
            native_status: None,
            tokens_used: None,
            checks: Vec::new(),
        })
    }

    /// Moves the goal to the provider or account now running the session.
    ///
    /// The goal belongs to the session, not to one provider. Progress and the
    /// objective carry over. A native goal becomes a local one, because another
    /// provider cannot continue its thread. A changed working directory is
    /// still refused: it means a different project. Returns a note describing
    /// the handover when something changed.
    pub fn rebind(&mut self, binding: &Binding) -> Result<Option<String>, String> {
        if self.status == Status::Cancelled {
            return Err("This goal was cancelled. Start a new objective with /goal.".into());
        }
        if self.binding.cwd != binding.cwd {
            return Err(format!(
                "binding cwd mismatch: goal has {}, resume provided {}",
                self.binding.cwd, binding.cwd
            ));
        }
        let provider_changed = self.binding.provider != binding.provider;
        let account_changed = self.binding.account != binding.account;
        let thread_changed = self.binding.provider_id != binding.provider_id
            && (provider_changed
                || (self.binding.provider_id.is_some() && binding.provider_id.is_some()));
        if !provider_changed && !account_changed && !thread_changed {
            return Ok(None);
        }
        let note = if provider_changed {
            format!(
                "Continued on {} (was {})",
                binding.provider, self.binding.provider
            )
        } else if account_changed {
            format!(
                "Continued on account {} (was {})",
                binding.account, self.binding.account
            )
        } else {
            "Continued in a new provider thread".to_string()
        };
        if provider_changed {
            self.native = false;
            self.native_status = None;
        }
        self.binding = binding.clone();
        self.progress.push(Progress {
            text: note.clone(),
            evidence: Vec::new(),
            timestamp: current_timestamp(),
        });
        if self.progress.len() > MAX_PROGRESS_HISTORY {
            let excess = self.progress.len() - MAX_PROGRESS_HISTORY;
            self.progress.drain(0..excess);
        }
        self.revision += 1;
        Ok(Some(note))
    }

    /// Applies the results of the done checks after a turn settled.
    ///
    /// All checks passing completes the goal even if the model said "continue".
    /// A failing check keeps the goal running, and its output goes back to the
    /// model, even when the model claimed completion. Paused, blocked and
    /// cancelled goals are left alone.
    pub fn apply_checks(&mut self, outcomes: &[CheckOutcome]) {
        if outcomes.is_empty() || !matches!(self.status, Status::Running | Status::Completed) {
            return;
        }
        let timestamp = current_timestamp();
        let failed: Vec<&CheckOutcome> = outcomes.iter().filter(|o| !o.passed).collect();
        let evidence: Vec<String> = outcomes
            .iter()
            .map(|o| {
                format!(
                    "{}: {}",
                    o.command,
                    if o.passed { "passed" } else { "failed" }
                )
            })
            .collect();
        self.revision += 1;
        if failed.is_empty() {
            self.status = Status::Completed;
            self.reason = None;
            self.progress.push(Progress {
                text: "All done checks passed".into(),
                evidence,
                timestamp,
            });
        } else {
            self.status = Status::Running;
            let mut feedback = String::from("Done checks failed. Fix these, then report again:");
            for outcome in &failed {
                feedback.push_str(&format!("\n$ {}\n{}", outcome.command, outcome.tail));
            }
            self.reason = Some(feedback);
            self.progress.push(Progress {
                text: format!("{} of {} done checks failed", failed.len(), outcomes.len()),
                evidence,
                timestamp,
            });
            if self.iterations >= self.limit {
                self.status = Status::Paused;
                self.reason = Some(format!(
                    "Continuation turn limit reached ({} iterations) with failing checks; paused",
                    self.limit
                ));
            }
        }
        if self.progress.len() > MAX_PROGRESS_HISTORY {
            let excess = self.progress.len() - MAX_PROGRESS_HISTORY;
            self.progress.drain(0..excess);
        }
    }

    pub fn pause(&mut self, reason: &str) {
        self.status = Status::Paused;
        self.reason = Some(reason.to_string());
        self.revision += 1;
    }

    pub fn cancel(&mut self) {
        self.status = Status::Cancelled;
        self.reason = Some("Cancelled by you".into());
        self.revision += 1;
    }

    pub fn resume(&mut self, binding: &Binding) -> Result<(), String> {
        if self.status == Status::Cancelled {
            return Err("This goal was cancelled. Start a new objective with /goal.".into());
        }
        if self.binding.provider != binding.provider {
            return Err(format!(
                "binding provider mismatch: goal has {}, resume provided {}",
                self.binding.provider, binding.provider
            ));
        }
        if self.binding.account != binding.account {
            return Err(format!(
                "binding account mismatch: goal has {}, resume provided {}",
                self.binding.account, binding.account
            ));
        }
        if self.binding.cwd != binding.cwd {
            return Err(format!(
                "binding cwd mismatch: goal has {}, resume provided {}",
                self.binding.cwd, binding.cwd
            ));
        }

        if self.binding.provider_id.is_none() && binding.provider_id.is_some() {
            self.binding.provider_id = binding.provider_id.clone();
        } else if self.binding.provider_id.is_some()
            && self.binding.provider_id != binding.provider_id
        {
            return Err(format!(
                "binding provider_id mismatch: goal has {:?}, resume provided {:?}",
                self.binding.provider_id, binding.provider_id
            ));
        }

        self.status = Status::Running;
        self.reason = None;
        self.iterations = 0;
        self.revision += 1;
        Ok(())
    }

    pub fn prompt(&self) -> String {
        let mut prompt = String::new();
        prompt.push_str(&format!("# Goal Objective\n{}\n\n", self.objective));
        prompt.push_str(&format!("Goal ID: {}\n", self.id));
        prompt.push_str(&format!("Status: {:?}\n\n", self.status));

        if !self.progress.is_empty() {
            prompt.push_str("# Prior Progress\n");
            let start = self.progress.len().saturating_sub(10);
            for p in &self.progress[start..] {
                if p.evidence.is_empty() {
                    prompt.push_str(&format!("- {}\n", p.text));
                } else {
                    prompt.push_str(&format!(
                        "- {}: evidence: [{}]\n",
                        p.text,
                        p.evidence.join("; ")
                    ));
                }
            }
            prompt.push('\n');
        }

        if !self.checks.is_empty() {
            prompt.push_str("# Done checks\nMonocode runs these after each turn. The goal is complete only when every one succeeds:\n");
            for check in &self.checks {
                prompt.push_str(&format!("- `{check}`\n"));
            }
            prompt.push('\n');
        }
        prompt.push_str("# Monocode-driven execution\n");
        prompt.push_str("Monocode owns this goal and automatically starts another turn when work remains. No native provider /goal command is needed. Work on the objective now; do not ask the user to send a continuation message.\n");
        prompt.push_str(&format!(
            "Run turn {} of {}. Report partial progress when more work remains.\n",
            self.iterations + 1,
            self.limit
        ));
        if let Some(reason) = &self.reason {
            prompt.push_str(&format!(
                "Controller feedback from the previous turn: {reason}\n"
            ));
        }
        prompt.push_str("\n# Explicit Reporting Contract\n");
        prompt.push_str("Execute necessary steps, edits, and commands to achieve the objective.\n");
        prompt.push_str("You must execute actual tests or verification commands and inspect results before reporting completion.\n");
        prompt.push_str("At the very end of your final response, on its own line, you MUST emit a structured report exactly formatted as:\n\n");
        prompt.push_str(&format!(
            "MONOCODE_GOAL_RESULT {{\"goal_id\":\"{}\",\"status\":\"continue|complete|blocked\",\"progress\":\"<text>\",\"evidence\":[\"<concrete verification or test evidence>\"]}}\n\n",
            self.id
        ));
        prompt.push_str("Rules:\n");
        prompt.push_str(&format!(
            "- \"goal_id\" MUST match \"{}\" exactly.\n",
            self.id
        ));
        prompt.push_str("- \"status\" MUST be \"continue\", \"complete\", or \"blocked\".\n");
        prompt.push_str("- Setting status to \"complete\" REQUIRES non-empty concrete evidence in the \"evidence\" array. Evidence must reflect actual observed command output or test passes. Never invent completion without verification.\n");
        prompt.push_str(
            "- If external input is required or you are blocked, set status to \"blocked\".\n",
        );
        prompt.push_str(
            "- If more turns are needed to continue progress, set status to \"continue\".\n",
        );

        prompt
    }

    pub fn settled(&mut self, answer: &str, success: bool) {
        if self.status == Status::Cancelled {
            return;
        }
        self.revision += 1;
        self.iterations += 1;
        self.total_iterations += 1;

        let timestamp = current_timestamp();

        if !success {
            self.status = Status::Paused;
            let reason_text = if answer.trim().is_empty() {
                "Transport failure".to_string()
            } else {
                format!("Transport failure: {}", answer.trim())
            };
            self.reason = Some(reason_text);
            return;
        }

        let last_line = answer
            .trim_end()
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");

        self.reason = Some("The previous turn did not provide a valid report for this goal. Continue the objective and finish with the exact reporting contract below; ordinary prose does not mark the goal complete.".into());
        let mut parsed_report: Option<GoalResultReport> = None;
        if let Some(rest) = last_line.strip_prefix("MONOCODE_GOAL_RESULT") {
            if let Ok(report) = serde_json::from_str::<GoalResultReport>(rest.trim()) {
                parsed_report = Some(report);
            }
        }

        if let Some(report) = parsed_report {
            if report.goal_id == self.id {
                let progress_text = report
                    .progress
                    .filter(|p| !p.trim().is_empty())
                    .unwrap_or_else(|| "Progress reported".to_string());

                let clean_evidence: Vec<String> = report
                    .evidence
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();

                match report.status.trim().to_ascii_lowercase().as_str() {
                    "complete" => {
                        if clean_evidence.is_empty() {
                            // "complete only with nonempty concrete evidence, unknown/malformed fields never invent completion"
                            self.status = Status::Running;
                            self.reason = Some("Completion was not accepted because no verification evidence was supplied. Verify the result, then report complete with concrete evidence; otherwise report continue or blocked.".into());
                            self.progress.push(Progress {
                                text: format!(
                                    "{}: attempted completion without concrete evidence",
                                    progress_text
                                ),
                                evidence: Vec::new(),
                                timestamp,
                            });
                        } else {
                            self.status = Status::Completed;
                            self.reason = None;
                            self.progress.push(Progress {
                                text: progress_text,
                                evidence: clean_evidence,
                                timestamp,
                            });
                        }
                    }
                    "blocked" => {
                        self.status = Status::Blocked;
                        self.reason = Some(progress_text.clone());
                        self.progress.push(Progress {
                            text: progress_text,
                            evidence: clean_evidence,
                            timestamp,
                        });
                    }
                    "continue" => {
                        self.status = Status::Running;
                        self.reason = None;
                        self.progress.push(Progress {
                            text: progress_text,
                            evidence: clean_evidence,
                            timestamp,
                        });
                    }
                    _ => {
                        // Unknown status never invents completion
                        self.progress.push(Progress {
                            text: progress_text,
                            evidence: clean_evidence,
                            timestamp,
                        });
                    }
                }
            } else {
                // Identity mismatch never invents completion
                let fallback_text = if answer.trim().is_empty() {
                    "Turn finished".to_string()
                } else {
                    last_line.to_string()
                };
                self.progress.push(Progress {
                    text: fallback_text,
                    evidence: Vec::new(),
                    timestamp,
                });
            }
        } else {
            // Malformed/missing structured report never invents completion
            let fallback_text = if answer.trim().is_empty() {
                "Turn finished".to_string()
            } else {
                last_line.to_string()
            };
            self.progress.push(Progress {
                text: fallback_text,
                evidence: Vec::new(),
                timestamp,
            });
        }

        // Bounded progress history
        if self.progress.len() > MAX_PROGRESS_HISTORY {
            let excess = self.progress.len() - MAX_PROGRESS_HISTORY;
            self.progress.drain(0..excess);
        }

        // Loop / no-progress guard
        if self.status == Status::Running && self.progress.len() >= 3 {
            let n = self.progress.len();
            let p0 = self.progress[n - 1].text.trim();
            let p1 = self.progress[n - 2].text.trim();
            let p2 = self.progress[n - 3].text.trim();
            if !p0.is_empty() && p0 == p1 && p1 == p2 {
                self.status = Status::Paused;
                self.reason = Some(
                    "No progress or repetition detected; paused to avoid infinite loop".to_string(),
                );
            }
        }

        // Hard run bound pauses rather than claims success
        if self.status == Status::Running && self.iterations >= self.limit {
            self.status = Status::Paused;
            self.reason = Some(format!(
                "Continuation turn limit reached ({} iterations); paused",
                self.limit
            ));
        }
    }
}

/// Runs each done check in `cwd`, one at a time. Output is trimmed to its tail.
pub fn run_checks(
    commands: &[String],
    cwd: &std::path::Path,
    timeout: std::time::Duration,
) -> Vec<CheckOutcome> {
    commands
        .iter()
        .map(|command| run_check(command, cwd, timeout))
        .collect()
}

fn run_check(command: &str, cwd: &std::path::Path, timeout: std::time::Duration) -> CheckOutcome {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let failed = |tail: String| CheckOutcome {
        command: command.to_string(),
        passed: false,
        tail,
    };
    #[cfg(windows)]
    let mut process = {
        let mut process = Command::new("cmd");
        process.arg("/C").arg(command);
        process
    };
    #[cfg(not(windows))]
    let mut process = {
        let mut process = Command::new("sh");
        process.arg("-c").arg(command);
        process
    };
    let mut child = match process
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return failed(format!("could not start: {error}")),
    };
    let reader = |stream: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let out = reader(child.stdout.take().map(|s| Box::new(s) as _));
    let err = reader(child.stderr.take().map(|s| Box::new(s) as _));
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                // Grandchildren may still hold the pipes; do not wait for them.
                return failed(format!("timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(40)),
            Err(error) => return failed(format!("could not wait: {error}")),
        }
    };
    let mut text = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    text.push_str(&String::from_utf8_lossy(&err.join().unwrap_or_default()));
    let lines: Vec<&str> = text.lines().collect();
    let mut tail = lines[lines.len().saturating_sub(20)..].join("\n");
    if tail.len() > 2000 {
        let mut start = tail.len() - 2000;
        while !tail.is_char_boundary(start) {
            start += 1;
        }
        tail = tail[start..].to_string();
    }
    CheckOutcome {
        command: command.to_string(),
        passed: status.is_some_and(|status| status.success()),
        tail,
    }
}

pub fn load(store: &Store, session: i64) -> Result<Option<Goal>, String> {
    let _guard = store_mutex()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let key = format!("goal:{session}");
    let raw = store.setting(&key)?;
    match raw {
        Some(val) if !val.trim().is_empty() => {
            let goal: Goal =
                serde_json::from_str(&val).map_err(|e| format!("corrupt goal data: {e}"))?;
            Ok(Some(goal))
        }
        _ => Ok(None),
    }
}

pub fn save(store: &Store, session: i64, goal: &Goal) -> Result<(), String> {
    save_checked(store, session, goal, false)
}

/// Provider-authoritative snapshots may update an objective only in the same
/// native goal and exact binding. This never starts or resumes provider work.
pub fn save_native_snapshot(store: &Store, session: i64, goal: &Goal) -> Result<(), String> {
    if !goal.native {
        return Err("Expected a native goal snapshot".into());
    }
    save_checked(store, session, goal, true)
}

fn save_checked(
    store: &Store,
    session: i64,
    goal: &Goal,
    native_snapshot: bool,
) -> Result<(), String> {
    let _guard = store_mutex()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let key = format!("goal:{session}");
    if let Some(val) = store.setting(&key)? {
        if !val.trim().is_empty() {
            let existing: Goal = serde_json::from_str(&val)
                .map_err(|e| format!("corrupt existing goal data: {e}"))?;
            if existing.id == goal.id {
                if native_snapshot
                    && (existing.binding.provider != goal.binding.provider
                        || existing.binding.account != goal.binding.account
                        || existing.binding.cwd != goal.binding.cwd
                        || (existing.binding.provider_id.is_some()
                            && existing.binding.provider_id != goal.binding.provider_id))
                {
                    return Err("Native goal snapshot binding changed".into());
                }
                let same_native_binding = native_snapshot
                    && existing.native
                    && goal.native
                    && existing.binding.provider == goal.binding.provider
                    && existing.binding.account == goal.binding.account
                    && existing.binding.cwd == goal.binding.cwd
                    && goal.binding.provider_id.is_some()
                    && (existing.binding.provider_id.is_none()
                        || existing.binding.provider_id == goal.binding.provider_id);
                if existing.status == Status::Running
                    && existing.objective != goal.objective
                    && !same_native_binding
                {
                    return Err("cannot modify objective of a running goal".to_string());
                }
                if goal.revision <= existing.revision {
                    return Err(format!(
                        "stale goal revision: stored revision is {}, attempted save revision is {}",
                        existing.revision, goal.revision
                    ));
                }
            } else if existing.status == Status::Running {
                return Err(
                    "cannot replace a running goal with a new objective; pause or complete the existing goal first".to_string()
                );
            }
        }
    }
    let serialized = serde_json::to_string(goal).map_err(|e| e.to_string())?;
    store.save_setting(&key, &serialized)?;
    Ok(())
}

#[derive(Debug)]
pub struct Lease {
    key: (PathBuf, i64),
}

impl Lease {
    pub fn acquire(store: &Store, session: i64) -> Result<Lease, String> {
        let path = store
            .database_path()
            .canonicalize()
            .unwrap_or_else(|_| store.database_path().to_path_buf());
        let key = (path, session);
        let mut registry = lease_registry()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !registry.insert(key.clone()) {
            return Err(format!("goal lease for session {session} is already held"));
        }
        Ok(Lease { key })
    }

    pub fn session(&self) -> i64 {
        self.key.1
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut registry) = lease_registry().lock() {
            registry.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancelled_goal_is_terminal_and_does_not_accept_late_completion() {
        let mut goal = Goal::create("Test cancellation", sample_binding()).unwrap();
        goal.cancel();
        goal.settled("late result", true);
        assert_eq!(goal.status, Status::Cancelled);
        assert!(goal.resume(&sample_binding()).is_err());
    }

    #[test]
    fn host_driver_repairs_missing_reports_and_demands_completion_evidence() {
        let mut goal = Goal::create("Finish the work", sample_binding()).unwrap();
        assert!(goal.prompt().contains("automatically starts another turn"));
        goal.settled("I inspected the source", true);
        assert_eq!(goal.status, Status::Running);
        assert!(goal.prompt().contains("Controller feedback"));
        assert!(goal.prompt().contains("Run turn 2 of 32"));
        goal.settled(
            &format!(
                "MONOCODE_GOAL_RESULT {}",
                serde_json::json!({
                    "goal_id": goal.id, "status": "complete", "progress": "Finished", "evidence": []
                })
            ),
            true,
        );
        assert_eq!(goal.status, Status::Running);
        assert!(goal.prompt().contains("Completion was not accepted"));
        goal.settled(&format!("MONOCODE_GOAL_RESULT {}", serde_json::json!({
            "goal_id": goal.id, "status": "continue", "progress": "Running verification", "evidence": []
        })), true);
        assert_eq!(goal.status, Status::Running);
        assert!(goal.reason.is_none());
    }

    #[test]
    fn native_goal_snapshots_accept_authoritative_objectives_only_in_the_same_binding() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/isolated-native-goal").unwrap();
        let mut binding = sample_binding();
        binding.provider_id = Some("thread".into());
        let mut goal = Goal::create("Original objective", binding).unwrap();
        goal.native = true;
        save_native_snapshot(&store, session.id, &goal).unwrap();
        goal.objective = "Provider updated objective".into();
        goal.revision += 1;
        assert!(save(&store, session.id, &goal).is_err());
        save_native_snapshot(&store, session.id, &goal).unwrap();
        assert_eq!(
            load(&store, session.id).unwrap().unwrap().objective,
            goal.objective
        );
        goal.revision += 1;
        for field in ["provider", "account", "cwd", "thread"] {
            let mut foreign = goal.clone();
            match field {
                "provider" => foreign.binding.provider = "foreign".into(),
                "account" => foreign.binding.account = "foreign".into(),
                "cwd" => foreign.binding.cwd = "foreign".into(),
                _ => foreign.binding.provider_id = Some("foreign".into()),
            }
            assert!(save_native_snapshot(&store, session.id, &foreign).is_err());
        }
        assert!(
            save_native_snapshot(
                &store,
                session.id,
                &load(&store, session.id).unwrap().unwrap()
            )
            .is_err(),
            "stale revisions still fail"
        );
    }
    use super::*;
    use std::path::Path;

    fn sample_binding() -> Binding {
        Binding {
            provider: "codex".into(),
            account: "default".into(),
            cwd: "/workspace/project".into(),
            provider_id: None,
        }
    }

    #[test]
    fn test_create_and_validation() {
        let binding = sample_binding();
        assert!(Goal::create("", binding.clone()).is_err());
        assert!(Goal::create("   \n\t  ", binding.clone()).is_err());

        let huge = "a".repeat(MAX_OBJECTIVE_LEN + 1);
        assert!(Goal::create(&huge, binding.clone()).is_err());

        let goal = Goal::create("Implement goal mode", binding.clone()).unwrap();
        assert_eq!(goal.objective, "Implement goal mode");
        assert_eq!(goal.status, Status::Running);
        assert_eq!(goal.revision, 1);
        assert_eq!(goal.iterations, 0);
        assert_eq!(goal.limit, 32);
        assert!(goal.progress.is_empty());
        assert!(goal.reason.is_none());
        assert!(!goal.id.is_empty());
    }

    #[test]
    fn test_pause_and_resume() {
        let binding = sample_binding();
        let mut goal = Goal::create("Fix bug", binding.clone()).unwrap();

        goal.pause("Need user confirmation");
        assert_eq!(goal.status, Status::Paused);
        assert_eq!(goal.reason.as_deref(), Some("Need user confirmation"));
        assert_eq!(goal.revision, 2);

        // Binding mismatches
        let mut wrong_provider = binding.clone();
        wrong_provider.provider = "claude".into();
        assert!(goal.resume(&wrong_provider).is_err());

        let mut wrong_account = binding.clone();
        wrong_account.account = "other".into();
        assert!(goal.resume(&wrong_account).is_err());

        let mut wrong_cwd = binding.clone();
        wrong_cwd.cwd = "/other".into();
        assert!(goal.resume(&wrong_cwd).is_err());

        // Confirmed first provider_id adoption
        let mut confirmed_binding = binding.clone();
        confirmed_binding.provider_id = Some("thread-123".into());
        assert!(goal.resume(&confirmed_binding).is_ok());
        assert_eq!(goal.status, Status::Running);
        assert_eq!(goal.reason, None);
        assert_eq!(goal.revision, 3);
        assert_eq!(goal.binding.provider_id.as_deref(), Some("thread-123"));

        // Subsequent resume with mismatched provider_id fails
        let mut mismatched_binding = confirmed_binding.clone();
        mismatched_binding.provider_id = Some("thread-456".into());
        assert!(goal.resume(&mismatched_binding).is_err());
    }

    #[test]
    fn resume_refuses_losing_an_existing_provider_session() {
        let mut binding = sample_binding();
        binding.provider_id = Some("original-thread".into());
        let mut goal =
            Goal::create("Keep working in the original conversation", binding.clone()).unwrap();
        goal.pause("Restarted");
        binding.provider_id = None;
        assert!(goal.resume(&binding).is_err());
        assert_eq!(goal.status, Status::Paused);
        assert_eq!(goal.binding.provider_id.as_deref(), Some("original-thread"));
    }

    #[test]
    fn test_report_identity_and_evidence() {
        let binding = sample_binding();
        let mut goal = Goal::create("Build feature", binding).unwrap();

        // Transport failure pauses goal
        goal.settled("connection reset by peer", false);
        assert_eq!(goal.status, Status::Paused);
        assert!(goal.reason.as_ref().unwrap().contains("connection reset"));

        // Resume for continuation
        let current_binding = goal.binding.clone();
        goal.resume(&current_binding).unwrap();
        assert_eq!(goal.status, Status::Running);

        // Settled with mismatched goal_id does not complete
        let mismatched_report = "Output...\nMONOCODE_GOAL_RESULT {\"goal_id\":\"different-id\",\"status\":\"complete\",\"progress\":\"Done\",\"evidence\":[\"passed\"]}".to_string();
        goal.settled(&mismatched_report, true);
        assert_eq!(goal.status, Status::Running);

        // Settled with complete status but empty evidence does not complete
        let no_evidence_report = format!(
            "Output...\nMONOCODE_GOAL_RESULT {{\"goal_id\":\"{}\",\"status\":\"complete\",\"progress\":\"Done\",\"evidence\":[]}}",
            goal.id
        );
        goal.settled(&no_evidence_report, true);
        assert_eq!(goal.status, Status::Running);

        // Settled with blocked status sets Blocked
        let blocked_report = format!(
            "Output...\nMONOCODE_GOAL_RESULT {{\"goal_id\":\"{}\",\"status\":\"blocked\",\"progress\":\"Waiting for API key\",\"evidence\":[]}}",
            goal.id
        );
        goal.settled(&blocked_report, true);
        assert_eq!(goal.status, Status::Blocked);
        assert_eq!(goal.reason.as_deref(), Some("Waiting for API key"));

        // Settled with complete status and valid evidence completes
        let complete_report = format!(
            "Output...\nMONOCODE_GOAL_RESULT {{\"goal_id\":\"{}\",\"status\":\"complete\",\"progress\":\"Finished with tests\",\"evidence\":[\"cargo test ok\"]}}",
            goal.id
        );
        goal.settled(&complete_report, true);
        assert_eq!(goal.status, Status::Completed);
        assert_eq!(goal.reason, None);
        assert_eq!(
            goal.progress.last().unwrap().evidence,
            vec!["cargo test ok"]
        );
    }

    #[test]
    fn test_bounded_loops_and_limits() {
        let binding = sample_binding();
        let mut goal = Goal::create("Run loop test", binding.clone()).unwrap();

        // 3 consecutive identical progress reports triggers loop guard
        let report = format!(
            "Work\nMONOCODE_GOAL_RESULT {{\"goal_id\":\"{}\",\"status\":\"continue\",\"progress\":\"Same step\",\"evidence\":[]}}",
            goal.id
        );
        goal.settled(&report, true);
        assert_eq!(goal.status, Status::Running);
        goal.settled(&report, true);
        assert_eq!(goal.status, Status::Running);
        goal.settled(&report, true);
        assert_eq!(goal.status, Status::Paused);
        assert!(goal
            .reason
            .as_ref()
            .unwrap()
            .contains("No progress or repetition detected"));

        // Reset and test continuation limit
        let mut goal2 = Goal::create("Turn limit test", binding).unwrap();
        goal2.limit = 3;
        for i in 1..=3 {
            let unique_report = format!(
                "Work\nMONOCODE_GOAL_RESULT {{\"goal_id\":\"{}\",\"status\":\"continue\",\"progress\":\"Step {}\",\"evidence\":[]}}",
                goal2.id, i
            );
            goal2.settled(&unique_report, true);
        }
        assert_eq!(goal2.status, Status::Paused);
        assert!(goal2.reason.as_ref().unwrap().contains("limit reached"));
        assert_eq!(goal2.iterations, 3);
        assert_eq!(goal2.total_iterations, 3);

        // Resuming clears run iterations but keeps total iterations
        let b = goal2.binding.clone();
        goal2.resume(&b).unwrap();
        assert_eq!(goal2.iterations, 0);
        assert_eq!(goal2.total_iterations, 3);
        assert_eq!(goal2.status, Status::Running);
    }

    #[test]
    fn test_save_load_persistence_and_stale_writes() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = 42;

        let binding = sample_binding();
        let mut goal = Goal::create("Persist test", binding.clone()).unwrap();

        // Initial save
        save(&store, session, &goal).unwrap();

        // Load matches
        let loaded = load(&store, session).unwrap().unwrap();
        assert_eq!(loaded.id, goal.id);
        assert_eq!(loaded.revision, goal.revision);
        assert_eq!(loaded.status, Status::Running);

        // Stale write rejected
        assert!(save(&store, session, &goal).is_err());

        // Valid mutation advances revision and saves
        goal.pause("Taking a break");
        assert!(goal.revision > loaded.revision);
        save(&store, session, &goal).unwrap();

        let loaded2 = load(&store, session).unwrap().unwrap();
        assert_eq!(loaded2.status, Status::Paused);
        assert_eq!(loaded2.revision, goal.revision);

        // Refuse replacing running goal with new id
        goal.resume(&binding).unwrap();
        save(&store, session, &goal).unwrap();

        let new_goal = Goal::create("Different objective", binding.clone()).unwrap();
        assert!(save(&store, session, &new_goal).is_err());

        // Allow new goal when current is paused
        goal.pause("Paused to allow new goal");
        save(&store, session, &goal).unwrap();
        assert!(save(&store, session, &new_goal).is_ok());

        let loaded3 = load(&store, session).unwrap().unwrap();
        assert_eq!(loaded3.id, new_goal.id);
        assert_eq!(loaded3.objective, "Different objective");
    }

    #[test]
    fn test_duplicate_lease_and_release() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = 100;

        let lease1 = Lease::acquire(&store, session).unwrap();
        assert_eq!(lease1.session(), session);

        // Duplicate acquire fails
        let lease2 = Lease::acquire(&store, session);
        assert!(lease2.is_err());

        // Acquire on a different session succeeds
        let lease_other = Lease::acquire(&store, 200).unwrap();
        assert_eq!(lease_other.session(), 200);

        // Drop first lease, acquire again succeeds
        drop(lease1);
        let lease3 = Lease::acquire(&store, session);
        assert!(lease3.is_ok());
    }

    #[test]
    fn test_prompt_contract() {
        let binding = sample_binding();
        let mut goal = Goal::create("Run smoke tests", binding).unwrap();
        goal.progress.push(Progress {
            text: "Checked files".into(),
            evidence: vec!["file exists".into()],
            timestamp: 1000,
        });

        let prompt = goal.prompt();
        assert!(prompt.contains("# Goal Objective"));
        assert!(prompt.contains("Run smoke tests"));
        assert!(prompt.contains(&goal.id));
        assert!(prompt.contains("MONOCODE_GOAL_RESULT"));
        assert!(prompt.contains("evidence"));
        assert!(prompt.contains("Checked files"));
    }

    #[test]
    fn switching_provider_hands_the_goal_over_instead_of_failing() {
        let mut goal = Goal::create("Ship the parser", sample_binding()).unwrap();
        goal.native = true;
        goal.native_status = Some("active".into());
        let mut other = sample_binding();
        other.provider = "kiro".into();
        other.provider_id = None;
        assert!(goal.resume(&other).is_err(), "strict resume is unchanged");
        let note = goal.rebind(&other).unwrap().expect("a handover note");
        assert!(note.contains("kiro"));
        assert!(!goal.native && goal.native_status.is_none());
        assert_eq!(goal.binding.provider, "kiro");
        assert!(goal.resume(&other).is_ok());
        assert!(goal
            .progress
            .iter()
            .any(|p| p.text.contains("Continued on kiro")));
        assert_eq!(goal.rebind(&other).unwrap(), None);
    }

    #[test]
    fn rebind_keeps_project_and_cancellation_boundaries() {
        let mut goal = Goal::create("Stay in project", sample_binding()).unwrap();
        let mut elsewhere = sample_binding();
        elsewhere.cwd = "/other/project".into();
        assert!(goal.rebind(&elsewhere).unwrap_err().contains("cwd"));
        goal.cancel();
        assert!(goal.rebind(&sample_binding()).is_err());
    }

    #[test]
    fn done_checks_decide_completion_not_the_model() {
        let mut goal = Goal::create("Make tests pass", sample_binding()).unwrap();
        goal.checks = vec!["cargo test".into()];
        goal.settled("I think it is done", true);
        let fail = CheckOutcome {
            command: "cargo test".into(),
            passed: false,
            tail: "1 failed".into(),
        };
        goal.apply_checks(std::slice::from_ref(&fail));
        assert_eq!(goal.status, Status::Running);
        assert!(goal.reason.as_deref().unwrap().contains("1 failed"));
        let pass = CheckOutcome {
            passed: true,
            tail: String::new(),
            ..fail
        };
        goal.apply_checks(&[pass]);
        assert_eq!(goal.status, Status::Completed);
        assert!(goal.prompt().contains("Done checks") || goal.checks.len() == 1);
    }

    #[test]
    fn objective_parser_extracts_quoted_and_bare_checks() {
        let (objective, checks) =
            parse_objective("fix the build --check \"cargo test -q\" now --check ls");
        assert_eq!(objective, "fix the build now");
        assert_eq!(checks, vec!["cargo test -q".to_string(), "ls".to_string()]);
        assert_eq!(parse_objective("plain goal"), ("plain goal".into(), vec![]));
    }

    #[test]
    fn run_checks_reports_exit_status_and_output_tail() {
        let dir = std::env::temp_dir();
        let results = run_checks(
            &["echo ok".to_string(), "echo bad >&2; exit 3".to_string()],
            &dir,
            std::time::Duration::from_secs(10),
        );
        assert!(results[0].passed && results[0].tail.contains("ok"));
        assert!(!results[1].passed && results[1].tail.contains("bad"));
        let slow = run_checks(
            &["sleep 5".to_string()],
            &dir,
            std::time::Duration::from_millis(200),
        );
        assert!(!slow[0].passed && slow[0].tail.contains("timed out"));
    }
}
