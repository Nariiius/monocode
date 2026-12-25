//! Cross-provider delegation, fresh read-only review, and deterministic
//! verification (FR-010/011/012/014, FR-044, FR-007; NFR-007/018).
//!
//! A lead agent on any provider can ask MonoCode to run a scoped subtask on
//! a *different* provider/model/account, have a fresh reviewer check changes,
//! or run configured commands and get a tamper-evident receipt. The model is
//! always pinned explicitly: a delegate never silently upgrades to a pricier
//! model (the T3 Code `#29470` failure). Patterns re-implemented clean-room
//! from public competitor behaviour; no competitor code is included.
pub mod bridge;

use crate::provider::Kind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Component, Path},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const MAX_TASK_BYTES: usize = 96_000;
pub const MAX_VERIFY_COMMANDS: usize = 16;
const TAIL_BYTES: usize = 128 * 1024;
const TAIL_CHARS: usize = 4_000;

/// Where a delegated worker may run. `ReadOnly` cannot edit files,
/// `Shared` edits the lead's checkout, `Worktree` edits an isolated checkout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    ReadOnly,
    Shared,
    Worktree,
}
impl Mode {
    pub fn id(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Shared => "shared",
            Self::Worktree => "worktree",
        }
    }
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "read_only" | "readonly" | "read-only" => Some(Self::ReadOnly),
            "shared" => Some(Self::Shared),
            "worktree" => Some(Self::Worktree),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandSpec {
    pub argv: Vec<String>,
}
impl CommandSpec {
    pub fn new(argv: &[&str]) -> Self {
        Self {
            argv: argv.iter().map(|s| s.to_string()).collect(),
        }
    }
    pub fn label(&self) -> String {
        self.argv.join(" ")
    }
}

/// One `delegate_task` call from a lead agent.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DelegateRequest {
    /// Provider id (`codex`, `claude`, `cursor`, `antigravity`, `kiro`, `omp`, …).
    pub provider: String,
    /// Exact model id to pin. Required: delegation never falls back to a
    /// different (possibly pricier) model.
    pub model: Option<String>,
    /// Named account on that provider. `None` uses the lead turn's account.
    pub account: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    pub task: String,
    /// Project-relative file scopes the worker may touch.
    pub files: Vec<String>,
    /// Deterministic commands whose receipt is attached to the result.
    pub verify_commands: Vec<CommandSpec>,
    pub timeout_secs: Option<u64>,
    /// Optional named preset supplying provider/model/mode defaults
    /// (explicit fields win). Resolved by MonoCode before validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

/// One `review_changes` call: a fresh, read-only reviewer (optionally on a
/// different provider than the author) returns PASS / FAIL / PARTIAL.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewRequest {
    pub provider: String,
    pub model: Option<String>,
    pub account: Option<String>,
    pub effort: Option<String>,
    /// What was asked of the author, so the reviewer judges against intent.
    pub request: String,
    pub files: Vec<String>,
    pub verify_commands: Vec<CommandSpec>,
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

/// A request after validation, with the model pinned and limits applied.
#[derive(Clone, Debug)]
pub struct Validated {
    pub kind: Kind,
    pub model: String,
    pub account: Option<String>,
    pub effort: Option<String>,
    pub mode: Mode,
    pub task: String,
    pub files: Vec<String>,
    pub verify_commands: Vec<CommandSpec>,
    pub timeout: Duration,
}

fn validate_common(
    provider: &str,
    model: &Option<String>,
    account: &Option<String>,
    task: &str,
    files: &[String],
    verify_commands: &[CommandSpec],
    timeout_secs: Option<u64>,
) -> Result<(Kind, String, Duration), String> {
    if let Some(label) = Kind::retired_label(provider) {
        return Err(format!(
            "{label} was removed from MonoCode and cannot run delegated work"
        ));
    }
    let kind = Kind::parse(provider).ok_or_else(|| {
        format!(
            "Unknown provider '{provider}'. Use one of: {}",
            ALL_PROVIDER_IDS
        )
    })?;
    if kind.is_web() {
        return Err(format!(
            "{} runs through MonoCode's embedded browser and cannot accept delegated CLI work; add it as a room participant instead",
            kind.label()
        ));
    }
    // FR-011 / NFR-018: the model is pinned by the caller, never guessed,
    // defaulted, or silently upgraded.
    let model = model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            "delegate_task requires an explicit model; MonoCode never picks or upgrades a model silently".to_string()
        })?
        .to_string();
    if model.len() > 200 || model.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Pinned model id is invalid".into());
    }
    if let Some(account) = account {
        crate::accounts::validate_id(account)?;
    }
    if task.trim().is_empty() {
        return Err("Delegated task text is empty".into());
    }
    if task.len() > MAX_TASK_BYTES {
        return Err(format!(
            "Delegated task exceeds {MAX_TASK_BYTES} bytes; scope it smaller"
        ));
    }
    if files.len() > 64 {
        return Err("Too many file scopes (max 64)".into());
    }
    for file in files {
        validate_scope(file)?;
    }
    if verify_commands.len() > MAX_VERIFY_COMMANDS {
        return Err(format!(
            "Too many verify commands (max {MAX_VERIFY_COMMANDS})"
        ));
    }
    for command in verify_commands {
        if command.argv.is_empty()
            || command.argv.len() > 64
            || command
                .argv
                .iter()
                .any(|a| a.len() > 4096 || a.contains('\0'))
        {
            return Err("Each verify command needs an argv array of 1..64 bounded args".into());
        }
    }
    let secs = timeout_secs.unwrap_or(600).clamp(10, 1800);
    Ok((kind, model, Duration::from_secs(secs)))
}

fn validate_scope(file: &str) -> Result<(), String> {
    if file.trim().is_empty()
        || file.len() > 512
        || file.contains('\\')
        || file.contains(':')
        || Path::new(file).is_absolute()
        || Path::new(file).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("Invalid project-relative file scope: {file}"));
    }
    Ok(())
}

const ALL_PROVIDER_IDS: &str =
    "codex, claude, cursor, antigravity, kiro, omp, pi, opencode, grok, devin, hermes, fx";

pub fn validate_delegate(req: &DelegateRequest) -> Result<Validated, String> {
    let (kind, model, timeout) = validate_common(
        &req.provider,
        &req.model,
        &req.account,
        &req.task,
        &req.files,
        &req.verify_commands,
        req.timeout_secs,
    )?;
    Ok(Validated {
        kind,
        model,
        account: req.account.clone(),
        effort: req.effort.clone(),
        mode: req.mode,
        task: req.task.clone(),
        files: req.files.clone(),
        verify_commands: req.verify_commands.clone(),
        timeout,
    })
}

pub fn validate_review(req: &ReviewRequest) -> Result<Validated, String> {
    let (kind, model, timeout) = validate_common(
        &req.provider,
        &req.model,
        &req.account,
        &req.request,
        &req.files,
        &req.verify_commands,
        req.timeout_secs,
    )?;
    // A reviewer is always fresh and read-only (FR-012, NFR-007).
    Ok(Validated {
        kind,
        model,
        account: req.account.clone(),
        effort: req.effort.clone(),
        mode: Mode::ReadOnly,
        task: req.request.clone(),
        files: req.files.clone(),
        verify_commands: req.verify_commands.clone(),
        timeout,
    })
}

/// Prompt for a delegated worker. Scope and mode rules are stated plainly;
/// read-only workers are additionally locked by the host's access mode.
pub fn delegate_prompt(v: &Validated, context_packet: Option<&str>) -> String {
    let mut p = String::new();
    p.push_str(&format!(
        "You are a delegated worker in MonoCode, running on {} ({}) at the lead agent's request. Complete exactly the task below and report back; the lead agent receives your report inline.\n\nTASK:\n{}\n",
        v.kind.label(),
        v.model,
        v.task
    ));
    if !v.files.is_empty() {
        p.push_str(&format!(
            "\nFile scopes: {}. Stay inside these project-relative scopes; if you must change something outside them, report it as a blocker instead of editing it.\n",
            v.files.join(", ")
        ));
    }
    match v.mode {
        Mode::ReadOnly => p.push_str(
            "\nYou are READ-ONLY: do not edit files, run mutating commands, or change git state. Answer from inspection.\n",
        ),
        Mode::Shared => p.push_str(
            "\nYou share the lead's checkout: preserve other agents' changes, never reset the repository, and never run destructive git commands.\n",
        ),
        Mode::Worktree => p.push_str(
            "\nYou are in an isolated worktree of the lead's checkout: edit freely inside it, but do not commit, push, or touch the main checkout.\n",
        ),
    }
    if let Some(packet) = context_packet.filter(|s| !s.trim().is_empty()) {
        p.push_str(&format!(
            "\nContext from the lead conversation:\n{packet}\n"
        ));
    }
    p.push_str(
        "\nReport format:\nSUMMARY: one or two sentences\nCHANGES: files changed and what changed (or 'none')\nVERIFY: checks you ran and their outcomes (or 'not run')\nBLOCKERS: anything incomplete (or 'none')\n",
    );
    p
}

/// Prompt for a fresh reviewer. It did not write the code, gets no lead
/// conversation, and must end with a machine-readable verdict (FR-012).
pub fn reviewer_prompt(request: &str, diff: &str, receipt: Option<&Receipt>) -> String {
    let mut p = String::new();
    p.push_str(
        "You are an independent reviewer in MonoCode. You did NOT write these changes and you cannot edit anything: you are read-only. Judge the changes against the request below.\n",
    );
    p.push_str(&format!("\nREQUEST THE AUTHOR WAS GIVEN:\n{request}\n"));
    match receipt {
        Some(r) => p.push_str(&format!(
            "\nDETERMINISTIC VERIFICATION (already run by MonoCode, zero model judgement):\n{}\nErrors here are an automatic FAIL; do not re-run these commands.\n",
            r.summary()
        )),
        None => p.push_str("\nNo deterministic verification was run.\n"),
    }
    p.push_str(&format!(
        "\nCHANGES TO REVIEW (tracked diff):\n{}\n",
        crate::response::limit(diff, 48_000)
    ));
    p.push_str(
        "\nCheck: does the change do what was requested? Missing edge cases? Wrong imports or signatures? Security problems?\nReply with a short summary, then:\nFINDINGS:\n- [bug|perf|security|clarity] path:line: what is wrong (one line per finding, or '- none')\nCOULD_NOT_CHECK:\n- what you could not verify (one per line, or '- none')\nVERDICT: PASS — one-line summary\n(or VERDICT: FAIL — … / VERDICT: PARTIAL — …)\nApplying fixes is a separate step; never edit files yourself.\n",
    );
    p
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass,
    Fail,
    Partial,
}
impl Verdict {
    pub fn id(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Partial => "partial",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Finding {
    pub severity: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Review {
    pub verdict: Verdict,
    pub summary: String,
    pub findings: Vec<Finding>,
    pub could_not_check: Vec<String>,
    pub answer: String,
}

/// Parse a reviewer's answer. A reply without an explicit VERDICT line is
/// downgraded to PARTIAL — MonoCode never invents a PASS.
pub fn parse_verdict(answer: &str) -> Review {
    let mut verdict = Verdict::Partial;
    let mut summary = "Reviewer did not return a VERDICT line".to_string();
    let mut section = "";
    let mut findings = Vec::new();
    let mut could_not_check = Vec::new();
    for raw in answer.lines() {
        let line = raw.trim();
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("VERDICT:") {
            let rest = line[8..].trim();
            let rest_upper = rest.to_ascii_uppercase();
            verdict = if rest_upper.starts_with("PASS") {
                Verdict::Pass
            } else if rest_upper.starts_with("FAIL") {
                Verdict::Fail
            } else {
                Verdict::Partial
            };
            summary = rest.trim_start_matches(['—', '-', ':']).trim().to_string();
            if summary.is_empty() {
                summary = format!("Reviewer returned {}", verdict.id());
            }
            section = "";
            continue;
        }
        if upper.starts_with("FINDINGS:") {
            section = "findings";
            continue;
        }
        if upper.starts_with("COULD_NOT_CHECK:")
            || upper.starts_with("COULD NOT CHECK:")
            || upper.starts_with("UNVERIFIED:")
        {
            section = "could_not_check";
            let rest = line.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
            if !rest.is_empty() && rest != "- none" {
                could_not_check.push(rest.to_string());
            }
            continue;
        }
        let item = line.trim_start_matches('-').trim();
        if item.is_empty() || item.eq_ignore_ascii_case("none") {
            continue;
        }
        match section {
            "findings" => findings.push(parse_finding(item)),
            "could_not_check" => could_not_check.push(item.to_string()),
            _ => {}
        }
    }
    if verdict == Verdict::Partial && summary.starts_with("Reviewer did not return") {
        could_not_check.push("reviewer returned no VERDICT line".into());
    }
    Review {
        verdict,
        summary,
        findings,
        could_not_check,
        answer: answer.to_string(),
    }
}

fn parse_finding(item: &str) -> Finding {
    let (severity, rest) = match item.strip_prefix('[').and_then(|s| s.split_once(']')) {
        Some((sev, rest)) if matches!(sev, "bug" | "perf" | "security" | "clarity" | "style") => {
            (sev.to_string(), rest.trim())
        }
        _ => ("bug".to_string(), item),
    };
    // `path:line: text` or `path:line — text`: scan for the first `:<digits>` pair.
    let mut file = None;
    let mut line_no = None;
    let mut text = rest.to_string();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b':' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && (bytes[j] == b':' || bytes[j] == b' ') {
                if let Ok(n) = rest[i + 1..j].parse::<u32>() {
                    file = Some(rest[..i].trim().to_string());
                    line_no = Some(n);
                    text = rest[j..]
                        .trim_start_matches(':')
                        .trim_start_matches('—')
                        .trim_start_matches('-')
                        .trim()
                        .to_string();
                    break;
                }
            }
        }
        i += 1;
    }
    Finding {
        severity,
        file,
        line: line_no,
        text,
    }
}

/// Deterministic failure overrides an LLM PASS (Empryo verifier rule).
pub fn combine_verdict(mut review: Review, receipt: Option<&Receipt>) -> Review {
    if let Some(r) = receipt {
        if r.verdict() == Verdict::Fail && review.verdict == Verdict::Pass {
            review.verdict = Verdict::Fail;
            review.summary = format!(
                "Deterministic verification failed; reviewer PASS overridden. {}",
                review.summary
            );
            review.findings.insert(
                0,
                Finding {
                    severity: "bug".into(),
                    file: None,
                    line: None,
                    text: "a configured verification command exited non-zero (see receipt)".into(),
                },
            );
        }
    }
    review
}

// ── Deterministic verifier + receipt (FR-014) ─────────────────────────────

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandResult {
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub timed_out: bool,
    pub spawn_error: Option<String>,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Receipt {
    pub commands: Vec<CommandResult>,
    pub commit: Option<String>,
    pub started_ms: i64,
    pub finished_ms: i64,
    /// sha256 over argv + exit codes + output tails + commit. Any later edit
    /// to the recorded evidence changes the digest.
    pub digest: String,
}
impl Receipt {
    pub fn verdict(&self) -> Verdict {
        if self.commands.is_empty() {
            return Verdict::Partial;
        }
        if self.commands.iter().all(|c| c.success) {
            Verdict::Pass
        } else {
            Verdict::Fail
        }
    }
    pub fn summary(&self) -> String {
        if self.commands.is_empty() {
            return "no verification commands configured".into();
        }
        self.commands
            .iter()
            .map(|c| {
                let state = if c.success {
                    "PASS"
                } else if c.timed_out {
                    "TIMEOUT"
                } else {
                    "FAIL"
                };
                format!("{}: exit {:?} ({state})", c.argv.join(" "), c.exit_code)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn tail_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let redacted = redact_secrets(&text);
    if redacted.chars().count() <= TAIL_CHARS {
        redacted
    } else {
        let skip = redacted.chars().count() - TAIL_CHARS;
        format!(
            "…[truncated]\n{}",
            redacted.chars().skip(skip).collect::<String>()
        )
    }
}

/// Mask obvious secret assignments so receipts are safe to show or share.
pub fn redact_secrets(text: &str) -> String {
    let keys = [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
        "cookie",
        "access_key",
        "private_key",
    ];
    text.lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            for key in keys {
                if let Some(pos) = lower.find(key) {
                    let after = &line[pos + key.len()..];
                    if let Some(eq) = after.find(['=', ':']) {
                        let cut = pos + key.len() + eq + 1;
                        return format!("{}***", &line[..cut]);
                    }
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_tail<R: Read>(mut reader: R) -> Vec<u8> {
    let mut buf = vec![0u8; 8192];
    let mut kept: Vec<u8> = Vec::new();
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&buf[..n]);
                if kept.len() > TAIL_BYTES {
                    kept.drain(..kept.len() - TAIL_BYTES);
                }
            }
        }
    }
    kept
}

fn git_commit(cwd: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["-C", &cwd.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha)
}

/// Run each command (argv form, no shell) in `cwd` with a per-command
/// timeout, capturing bounded, redacted output tails into a receipt.
pub fn run_verifier(cwd: &Path, commands: &[CommandSpec], per_command: Duration) -> Receipt {
    let started_ms = crate::time::now_ms();
    let mut results = Vec::new();
    for spec in commands {
        if spec.argv.is_empty() {
            continue;
        }
        let begin = Instant::now();
        let (program, args) = spec.argv.split_first().unwrap();
        let spawned = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        match spawned {
            Err(e) => results.push(CommandResult {
                argv: spec.argv.clone(),
                exit_code: None,
                success: false,
                timed_out: false,
                spawn_error: Some(e.to_string()),
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                duration_ms: begin.elapsed().as_millis() as u64,
            }),
            Ok(mut child) => {
                let out_reader = child
                    .stdout
                    .take()
                    .map(|s| std::thread::spawn(move || read_tail(s)));
                let err_reader = child
                    .stderr
                    .take()
                    .map(|s| std::thread::spawn(move || read_tail(s)));
                let mut timed_out = false;
                let status = loop {
                    match child.try_wait() {
                        Ok(Some(status)) => break Ok(status),
                        Ok(None) => {
                            if begin.elapsed() >= per_command {
                                timed_out = true;
                                let _ = child.kill();
                                break child.wait();
                            }
                            std::thread::sleep(Duration::from_millis(15));
                        }
                        Err(e) => break Err(e),
                    }
                };
                let stdout = out_reader.and_then(|h| h.join().ok()).unwrap_or_default();
                let stderr = err_reader.and_then(|h| h.join().ok()).unwrap_or_default();
                let (exit_code, success) = match &status {
                    Ok(s) => (s.code(), s.success() && !timed_out),
                    Err(_) => (None, false),
                };
                results.push(CommandResult {
                    argv: spec.argv.clone(),
                    exit_code,
                    success,
                    timed_out,
                    spawn_error: None,
                    stdout_tail: tail_text(&stdout),
                    stderr_tail: tail_text(&stderr),
                    duration_ms: begin.elapsed().as_millis() as u64,
                });
            }
        }
    }
    let finished_ms = crate::time::now_ms();
    let commit = git_commit(cwd);
    let mut hasher = Sha256::new();
    for c in &results {
        hasher.update(c.argv.join("\u{1f}").as_bytes());
        hasher
            .update(format!("{:?}|{}|{}\n", c.exit_code, c.stdout_tail, c.stderr_tail).as_bytes());
    }
    hasher.update(commit.as_deref().unwrap_or("").as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    Receipt {
        commands: results,
        commit,
        started_ms: started_ms as i64,
        finished_ms: finished_ms as i64,
        digest,
    }
}

// ── File ownership claims (FR-044) ─────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claim {
    /// Normalized project-relative path (`src/a.rs`), or `.` for everything.
    pub file: String,
    pub owner: String,
    pub provider: String,
    pub claimed_ms: i64,
}

/// In-memory, serializable registry of which session is editing which file,
/// so parallel agents in one checkout warn instead of overwriting each other.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Claims {
    map: BTreeMap<String, Claim>,
}
impl Claims {
    /// Normalize separators and `.` segments so `src/./a.rs`, `./src/a.rs`,
    /// and `src//a.rs` are the same claim.
    pub fn normalize(file: &str) -> Result<String, String> {
        let file = file.trim().replace('\\', "/");
        if file.is_empty() || file.contains(':') || file.starts_with('/') {
            return Err(format!("Invalid claim path: {file}"));
        }
        let mut parts = Vec::new();
        for part in file.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(format!("Claim path escapes the project: {file}")),
                other => parts.push(other),
            }
        }
        if parts.is_empty() {
            return Ok(".".into());
        }
        Ok(parts.join("/"))
    }

    /// Claim each file for `owner`. Errors with the conflicting claim when a
    /// different owner already holds an overlapping path. Claiming with the
    /// same owner refreshes the claim.
    pub fn claim(
        &mut self,
        owner: &str,
        provider: &str,
        files: &[String],
        now_ms: i64,
    ) -> Result<(), Claim> {
        let normalized: Vec<String> = files
            .iter()
            .map(|f| Self::normalize(f).unwrap_or_else(|_| f.clone()))
            .collect();
        for want in &normalized {
            for existing in self.map.values() {
                if existing.owner != owner && overlaps_path(want, &existing.file) {
                    return Err(existing.clone());
                }
            }
        }
        for file in normalized {
            self.map.insert(
                file.clone(),
                Claim {
                    file,
                    owner: owner.into(),
                    provider: provider.into(),
                    claimed_ms: now_ms,
                },
            );
        }
        Ok(())
    }

    pub fn conflicts(&self, owner: &str, files: &[String]) -> Vec<Claim> {
        let mut out = Vec::new();
        for file in files {
            let Ok(want) = Self::normalize(file) else {
                continue;
            };
            for existing in self.map.values() {
                if existing.owner != owner && overlaps_path(&want, &existing.file) {
                    out.push(existing.clone());
                }
            }
        }
        out
    }

    pub fn release_owner(&mut self, owner: &str) {
        self.map.retain(|_, c| c.owner != owner);
    }

    pub fn claims(&self) -> Vec<Claim> {
        self.map.values().cloned().collect()
    }
}

fn overlaps_path(a: &str, b: &str) -> bool {
    a == "."
        || b == "."
        || a == b
        || a.starts_with(&format!("{b}/"))
        || b.starts_with(&format!("{a}/"))
}

// ── Structured context packet (FR-007) ─────────────────────────────────────

/// Build the small, deterministic handoff packet sent behind a cross-provider
/// switch or delegation, instead of replaying the whole transcript.
pub fn context_packet(
    goal: &str,
    conversation: &[(String, String)],
    modified_files: &[String],
    open_questions: &[String],
    failed_attempts: &[String],
    budget_bytes: usize,
) -> String {
    let budget = budget_bytes.clamp(512, 64 * 1024);
    let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let take = |items: &[String], cap_each: usize, cap_count: usize| -> Vec<String> {
        items
            .iter()
            .take(cap_count)
            .map(|i| {
                let c = collapse(i);
                if c.chars().count() > cap_each {
                    format!("{}…", c.chars().take(cap_each).collect::<String>())
                } else {
                    c
                }
            })
            .collect()
    };
    let mut recent: Vec<String> = conversation
        .iter()
        .map(|(who, text)| format!("{who}: {}", collapse(text)))
        .collect();
    let modified = take(modified_files, 200, 64);
    let questions = take(open_questions, 300, 16);
    let failed = take(failed_attempts, 300, 16);

    let render = |recent: &[String]| -> String {
        let mut p = String::from("# MonoCode handoff packet\n");
        p.push_str(&format!("\n## Goal\n{}\n", collapse(goal)));
        if !modified.is_empty() {
            p.push_str(&format!("\n## Modified files\n{}\n", modified.join("\n")));
        }
        if !recent.is_empty() {
            p.push_str(&format!(
                "\n## Recent conversation\n{}\n",
                recent.join("\n")
            ));
        }
        if !questions.is_empty() {
            p.push_str(&format!("\n## Open questions\n{}\n", questions.join("\n")));
        }
        if !failed.is_empty() {
            p.push_str(&format!(
                "\n## Failed attempts (do not repeat)\n{}\n",
                failed.join("\n")
            ));
        }
        p
    };
    let mut packet = render(&recent);
    while packet.len() > budget && !recent.is_empty() {
        recent.remove(0);
        packet = render(&recent);
    }
    if packet.len() > budget {
        let marker = "\n[packet truncated]\n";
        let keep = budget.saturating_sub(marker.len());
        packet.truncate(keep);
        packet.push_str(marker);
    }
    packet
}

/// Settings for a delegated worker derived purely from the validated
/// request. The GPUI overlays lead-session settings on top of these; the
/// standalone CLI uses them as-is.
pub fn worker_settings(v: &Validated) -> crate::agent::Settings {
    let mut settings = crate::agent::Settings::default();
    settings.model = Some(v.model.clone());
    settings.effort = v.effort.clone();
    let can_text = crate::room::can_answer(v.kind.id());
    match v.mode {
        // Read-only workers keep their inspection tools; the harness
        // access mode (not text_only) is what denies edits. text_only
        // would blind the worker entirely (live-verified failure).
        Mode::ReadOnly => {
            settings.access = crate::agent::AccessMode::ReadOnly;
            settings.text_only = false;
            settings.plan = !can_text;
        }
        // Editing workers are autonomous by design: approvals cannot be
        // answered mid-delegation, so Supervised deadlocks on first edit.
        Mode::Shared | Mode::Worktree => {
            settings.access = crate::agent::AccessMode::AutoAcceptEdits;
        }
    }
    settings
}

fn git_diff(cwd: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .args([
            "-C",
            &cwd.to_string_lossy(),
            "--no-pager",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "Could not capture tracked Git changes for review: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn has_untracked(cwd: &Path) -> bool {
    Command::new("git")
        .args([
            "-C",
            &cwd.to_string_lossy(),
            "ls-files",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false)
}

/// The one delegation engine: worktree setup, (review) diff capture and
/// deterministic pre-verification, the provider run with progress deltas,
/// post-run verification receipts, and verdict folding. Used by the GPUI
/// command path, the in-turn bridge handler, and the standalone CLI.
/// `progress` receives each text delta as it streams.
#[allow(clippy::too_many_arguments)]
pub fn execute_delegate(
    v: &Validated,
    review: bool,
    mut request: crate::provider::Request,
    cwd: &Path,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    controls: Option<std::sync::mpsc::Receiver<crate::agent::Control>>,
    progress: &mut dyn FnMut(&str),
    call_id: &str,
) -> Result<serde_json::Value, String> {
    use std::sync::atomic::Ordering;
    let mut run_cwd = cwd.to_path_buf();
    let mut worktree_path: Option<std::path::PathBuf> = None;
    if v.mode == Mode::Worktree && !review {
        let dir = cwd.join(".monocode").join("delegations").join(call_id);
        let out = Command::new("git")
            .args([
                "-C",
                &cwd.to_string_lossy(),
                "worktree",
                "add",
                "--detach",
                &dir.to_string_lossy(),
                "HEAD",
            ])
            .output()
            .map_err(|e| format!("Could not create delegation worktree: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "Could not create delegation worktree: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        worktree_path = Some(dir.clone());
        run_cwd = dir;
    }

    // Deterministic verification first for reviews (errors force FAIL);
    // for delegate tasks it runs after the worker and attaches as a receipt.
    let pre_receipt = if review && !v.verify_commands.is_empty() {
        Some(run_verifier(cwd, &v.verify_commands, v.timeout))
    } else {
        None
    };

    request.cwd = run_cwd.clone();
    if review {
        let diff = git_diff(cwd)?;
        let mut prompt = reviewer_prompt(&v.task, &diff, pre_receipt.as_ref());
        prompt.push_str("\nAnswer directly with your verdict; inspection is read-only.");
        request.prompt = prompt;
        request.settings.access = crate::agent::AccessMode::ReadOnly;
        request.settings.text_only = false;
        request.settings.plan = !crate::room::can_answer(request.kind.id());
    }

    let mut answer = String::new();
    let mut tools_seen = 0u64;
    let result = crate::provider::run_with_controls(request, cancel.clone(), controls, |events| {
        for event in events {
            match event {
                crate::provider::Event::Text(text) => {
                    if answer.len() + text.len() > 256 * 1024 {
                        return Err("Delegated worker reply exceeded its size limit".into());
                    }
                    answer.push_str(&text);
                    progress(&text);
                }
                crate::provider::Event::Tool(_) => {
                    tools_seen += 1;
                }
                crate::provider::Event::Approval(_) | crate::provider::Event::Question(_) => {
                    return Err(
                            "The delegated worker asked for approval or input, which delegation cannot answer. Run it as its own turn instead."
                                .into(),
                        );
                }
                _ => {}
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        if cancel.load(Ordering::Relaxed) {
            return Err("Delegation stopped".into());
        }
        return Err(e);
    }

    let receipt = if review {
        pre_receipt
    } else if !v.verify_commands.is_empty() {
        Some(run_verifier(&run_cwd, &v.verify_commands, v.timeout))
    } else {
        None
    };

    let mut out = serde_json::json!({
        "outcome": "completed",
        "provider": v.kind.id(),
        "model": v.model,
        "account": v.account,
        "mode": v.mode.id(),
        "tools_seen": tools_seen,
        "answer": answer,
    });
    if let Some(receipt) = &receipt {
        out["verify_receipt"] = serde_json::to_value(receipt).unwrap_or(serde_json::Value::Null);
        out["verify_verdict"] = serde_json::json!(receipt.verdict().id());
    }
    if let Some(path) = &worktree_path {
        out["worktree"] = serde_json::json!(path.to_string_lossy());
        out["instruction"] = serde_json::json!(
            "The worker edited this isolated worktree. Review its diff there and merge or discard it from the lead session."
        );
    }
    if review {
        let mut review = parse_verdict(&answer);
        if has_untracked(cwd) {
            review
                .could_not_check
                .push("untracked files are not included in the captured tracked diff".into());
            if review.verdict == Verdict::Pass {
                review.verdict = Verdict::Partial;
                review
                    .summary
                    .push_str(" (untracked files were not reviewed)");
            }
        }
        let review = combine_verdict(review, receipt.as_ref());
        out["verdict"] = serde_json::json!(review.verdict.id());
        out["summary"] = serde_json::json!(review.summary);
        out["findings"] = serde_json::to_value(&review.findings).unwrap_or(serde_json::json!([]));
        out["could_not_check"] = serde_json::json!(review.could_not_check);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delegate() -> DelegateRequest {
        DelegateRequest {
            provider: "cursor".into(),
            model: Some("muse-ember-1.1".into()),
            mode: Mode::Shared,
            task: "Add a retry button".into(),
            files: vec!["src/ui.rs".into()],
            ..Default::default()
        }
    }

    #[test]
    fn worker_settings_map_modes_to_access() {
        let base = DelegateRequest {
            provider: "codex".into(),
            model: Some("gpt-test".into()),
            task: "do it".into(),
            ..Default::default()
        };
        let read_only = validate_delegate(&base).unwrap();
        let settings = worker_settings(&read_only);
        assert_eq!(settings.access, crate::agent::AccessMode::ReadOnly);
        assert!(
            !settings.text_only,
            "read-only workers keep inspection tools"
        );
        assert!(!settings.plan);
        assert_eq!(settings.model.as_deref(), Some("gpt-test"));
        let mut shared_req = base.clone();
        shared_req.mode = Mode::Shared;
        let shared = validate_delegate(&shared_req).unwrap();
        let settings = worker_settings(&shared);
        assert_eq!(settings.access, crate::agent::AccessMode::AutoAcceptEdits);
        assert!(!settings.text_only);
    }

    #[test]
    fn delegation_requires_a_pinned_model_and_known_provider() {
        let mut req = delegate();
        req.model = None;
        let err = validate_delegate(&req).unwrap_err();
        assert!(err.contains("explicit model"), "{err}");
        req.model = Some("  ".into());
        assert!(validate_delegate(&req).is_err());
        req.model = Some("muse-ember-1.1".into());
        req.provider = "nope".into();
        assert!(validate_delegate(&req)
            .unwrap_err()
            .contains("Unknown provider"));
        req.provider = "freebuff".into();
        assert!(validate_delegate(&req).unwrap_err().contains("removed"));
        req.provider = "claude-web".into();
        assert!(validate_delegate(&req)
            .unwrap_err()
            .contains("embedded browser"));
        req.provider = "kiro".into();
        req.files = vec!["../escape".into()];
        assert!(validate_delegate(&req).is_err());
        req.files = vec!["src".into()];
        let v = validate_delegate(&req).unwrap();
        assert_eq!(v.kind, Kind::Kiro);
        assert_eq!(v.model, "muse-ember-1.1");
        assert_eq!(v.timeout, Duration::from_secs(600));
    }

    #[test]
    fn reviewer_is_always_read_only() {
        let v = validate_review(&ReviewRequest {
            provider: "codex".into(),
            model: Some("gpt-5.6-sol".into()),
            request: "Check the diff".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(v.mode, Mode::ReadOnly);
        let prompt = reviewer_prompt(&v.task, "diff body", None);
        assert!(prompt.contains("VERDICT: PASS"));
        assert!(prompt.contains("did NOT write"));
    }

    #[test]
    fn verdict_parsing_extracts_findings_and_never_invents_pass() {
        let answer = "Looks mostly fine.\nFINDINGS:\n- [security] src/auth.rs:42: token logged\n- [bug] src/ui.rs:7 — button retries forever\nCOULD_NOT_CHECK:\n- database migrations\nVERDICT: FAIL — token leak\n";
        let r = parse_verdict(answer);
        assert_eq!(r.verdict, Verdict::Fail);
        assert_eq!(r.findings.len(), 2);
        assert_eq!(r.findings[0].file.as_deref(), Some("src/auth.rs"));
        assert_eq!(r.findings[0].line, Some(42));
        assert_eq!(r.findings[0].severity, "security");
        assert_eq!(r.findings[1].file.as_deref(), Some("src/ui.rs"));
        assert_eq!(r.could_not_check, vec!["database migrations".to_string()]);
        let vague = parse_verdict("Great job, all good!");
        assert_eq!(vague.verdict, Verdict::Partial);
        assert!(vague
            .could_not_check
            .iter()
            .any(|c| c.contains("no VERDICT")));
    }

    #[test]
    fn deterministic_failure_overrides_an_llm_pass() {
        let receipt = Receipt {
            commands: vec![CommandResult {
                argv: vec!["cargo".into(), "test".into()],
                exit_code: Some(101),
                success: false,
                timed_out: false,
                spawn_error: None,
                stdout_tail: String::new(),
                stderr_tail: "token=supersecretvalue\n".into(),
                duration_ms: 5,
            }],
            commit: None,
            started_ms: 0,
            finished_ms: 1,
            digest: "x".into(),
        };
        let mut review = parse_verdict("FINDINGS:\n- none\nVERDICT: PASS — looks good");
        review = combine_verdict(review, Some(&receipt));
        assert_eq!(review.verdict, Verdict::Fail);
        assert!(review.findings[0].text.contains("verification command"));
        assert_eq!(receipt.verdict(), Verdict::Fail);
    }

    #[test]
    fn verifier_runs_real_commands_and_redacts_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let receipt = run_verifier(
            dir.path(),
            &[
                CommandSpec::new(&["sh", "-c", "echo token=abc123secret; exit 0"]),
                CommandSpec::new(&["sh", "-c", "exit 3"]),
                CommandSpec::new(&["no-such-program-monocode-test"]),
            ],
            Duration::from_secs(10),
        );
        assert_eq!(receipt.commands.len(), 3);
        assert!(receipt.commands[0].success);
        assert!(!receipt.commands[0].stdout_tail.contains("abc123secret"));
        assert!(receipt.commands[0].stdout_tail.contains("***"));
        assert_eq!(receipt.commands[1].exit_code, Some(3));
        assert!(receipt.commands[2].spawn_error.is_some());
        assert_eq!(receipt.verdict(), Verdict::Fail);
        assert_eq!(receipt.digest.len(), 64);
        let empty = run_verifier(dir.path(), &[], Duration::from_secs(1));
        assert_eq!(empty.verdict(), Verdict::Partial);
    }

    #[test]
    fn verifier_times_out_instead_of_hanging() {
        let dir = tempfile::tempdir().unwrap();
        let receipt = run_verifier(
            dir.path(),
            &[CommandSpec::new(&["sh", "-c", "sleep 30"])],
            Duration::from_millis(200),
        );
        assert!(receipt.commands[0].timed_out);
        assert!(!receipt.commands[0].success);
    }

    #[test]
    fn claims_detect_overlap_after_normalization() {
        let mut claims = Claims::default();
        claims
            .claim("session-a", "codex", &["src/./ui.rs".into()], 100)
            .unwrap();
        let conflict = claims
            .claim("session-b", "cursor", &["./src/ui.rs".into()], 101)
            .unwrap_err();
        assert_eq!(conflict.owner, "session-a");
        // Same owner may re-claim and extend.
        claims
            .claim(
                "session-a",
                "codex",
                &["src/ui.rs".into(), "src/lib.rs".into()],
                102,
            )
            .unwrap();
        // Directory claim overlaps children, but not siblings.
        assert_eq!(
            claims.conflicts("session-b", &["src/ui.rs".into()]).len(),
            1
        );
        assert!(claims
            .conflicts("session-b", &["src2/ui.rs".into()])
            .is_empty());
        claims.release_owner("session-a");
        assert!(claims.claims().is_empty());
        assert!(Claims::normalize("../escape").is_err());
        assert_eq!(Claims::normalize("./a//b/./c.rs").unwrap(), "a/b/c.rs");
    }

    #[test]
    fn context_packet_is_budgeted_and_deterministic() {
        let convo: Vec<(String, String)> = (0..50)
            .map(|i| {
                (
                    "user".to_string(),
                    format!("message {i} {}", "x".repeat(200)),
                )
            })
            .collect();
        let a = context_packet(
            "Fix the login bug",
            &convo,
            &["src/auth.rs".into()],
            &["retry?".into()],
            &["tried restart".into()],
            1200,
        );
        let b = context_packet(
            "Fix the login bug",
            &convo,
            &["src/auth.rs".into()],
            &["retry?".into()],
            &["tried restart".into()],
            1200,
        );
        assert_eq!(a, b);
        assert!(a.len() <= 1200, "packet {} bytes", a.len());
        assert!(a.contains("Fix the login bug"));
        assert!(a.contains("src/auth.rs"));
        assert!(a.contains("do not repeat"));
    }

    #[test]
    fn delegate_prompt_carries_scope_and_mode_rules() {
        let v = validate_delegate(&delegate()).unwrap();
        let p = delegate_prompt(&v, Some("packet"));
        assert!(p.contains("muse-ember-1.1"));
        assert!(p.contains("src/ui.rs"));
        assert!(p.contains("share the lead's checkout"));
        let mut ro = delegate();
        ro.mode = Mode::ReadOnly;
        let v = validate_delegate(&ro).unwrap();
        assert!(delegate_prompt(&v, None).contains("READ-ONLY"));
    }
}
