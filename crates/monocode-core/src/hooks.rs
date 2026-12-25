//! Agent hooks (cmux-style): user shell commands that run when things
//! happen in MonoCode — a session opens, you submit a prompt, a turn
//! ends. Configured in `<data root>/hooks.json`:
//!
//! ```json
//! { "hooks": [
//!   { "event": "turn_end", "command": "notify-send done" },
//!   { "event": "prompt_submit", "matcher": "deploy", "command": "./ci.sh" }
//! ] }
//! ```
//!
//! Each run gets the event payload as JSON on stdin plus
//! `MONOCODE_HOOK_EVENT` / `MONOCODE_HOOK_SESSION_ID` /
//! `MONOCODE_HOOK_TITLE` / `MONOCODE_HOOK_CWD` environment variables, and
//! is killed after `timeout_ms` (default 5s). `matcher` is an optional
//! case-insensitive substring the payload text must contain.
//!
//! Hooks only ever come from the user's own data root — never from a
//! project directory — so opening an untrusted repo can't run code.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    PromptSubmit,
    TurnEnd,
}

impl HookEvent {
    pub fn from_cli(value: &str) -> Option<Self> {
        match value {
            "session_start" => Some(Self::SessionStart),
            "prompt_submit" => Some(Self::PromptSubmit),
            "turn_end" => Some(Self::TurnEnd),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::PromptSubmit => "prompt_submit",
            Self::TurnEnd => "turn_end",
        }
    }
}

impl std::fmt::Display for HookEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookDef {
    pub event: HookEvent,
    pub command: String,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
}

fn default_timeout_ms() -> u64 {
    5_000
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HooksConfig {
    #[serde(default)]
    pub hooks: Vec<HookDef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookPayload {
    pub event: HookEvent,
    pub session_id: i64,
    pub title: String,
    pub cwd: String,
    pub provider: String,
    /// Prompt text / last agent text for this event, truncated.
    pub text: String,
    pub ts: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookRun {
    pub ts: i64,
    pub event: HookEvent,
    pub session_id: i64,
    pub command: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join("hooks.json")
}

pub fn log_path(root: &Path) -> PathBuf {
    root.join("hooks.log.jsonl")
}

pub fn load_config(root: &Path) -> HooksConfig {
    std::fs::read_to_string(config_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn matches(hook: &HookDef, payload: &HookPayload) -> bool {
    hook.event == payload.event
        && hook
            .matcher
            .as_ref()
            .is_none_or(|needle| payload.text.to_lowercase().contains(&needle.to_lowercase()))
}

/// Whether any hook is configured for this event (cheap GPUI guard so
/// fire-and-forget stays a plain file read when hooks are unused).
pub fn any_for(root: &Path, event: HookEvent) -> bool {
    load_config(root)
        .hooks
        .iter()
        .any(|hook| hook.event == event)
}

/// Run every matching hook synchronously (bounded by each timeout).
/// Blocking — callers that must not stall fire via [`fire_detached`].
pub fn run_hooks(root: &Path, payload: &HookPayload) -> Vec<HookRun> {
    let config = load_config(root);
    let timeout_cap = Duration::from_millis(30_000);
    config
        .hooks
        .iter()
        .filter(|hook| matches(hook, payload))
        .map(|hook| run_one(root, hook, payload, timeout_cap))
        .collect()
}

fn run_one(root: &Path, hook: &HookDef, payload: &HookPayload, cap: Duration) -> HookRun {
    let started = Instant::now();
    let timeout = Duration::from_millis(hook.timeout_ms.min(cap.as_millis() as u64).max(1));
    let mut run = HookRun {
        ts: crate::time::now_ms() as i64,
        event: payload.event,
        session_id: payload.session_id,
        command: hook.command.clone(),
        ok: false,
        exit_code: None,
        output_tail: String::new(),
        duration_ms: 0,
        error: None,
    };
    let body = serde_json::to_string(payload).unwrap_or_default();
    let spawned = Command::new("/bin/sh")
        .arg("-c")
        .arg(&hook.command)
        .env("MONOCODE_HOOK_EVENT", payload.event.id())
        .env("MONOCODE_HOOK_SESSION_ID", payload.session_id.to_string())
        .env("MONOCODE_HOOK_TITLE", &payload.title)
        .env("MONOCODE_HOOK_CWD", &payload.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir(&payload.cwd)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            run.error = Some(error.to_string());
            run.duration_ms = started.elapsed().as_millis() as u64;
            append_log(root, &run);
            return run;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    break Err("timeout".to_string());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => break Err(error.to_string()),
        }
    };
    let mut output = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        use std::io::Read;
        let _ = stdout.read_to_string(&mut output);
    }
    if output.trim().is_empty() {
        if let Some(mut stderr) = child.stderr.take() {
            use std::io::Read;
            let _ = stderr.read_to_string(&mut output);
        }
    }
    run.output_tail = crate::response::limit(output.trim(), 300).to_string();
    run.duration_ms = started.elapsed().as_millis() as u64;
    match status {
        Ok(status) => {
            run.ok = status.success();
            run.exit_code = status.code();
            if !run.ok && run.error.is_none() {
                run.error = Some(format!("exit {}", status.code().unwrap_or(-1)));
            }
        }
        Err(error) => run.error = Some(error),
    }
    append_log(root, &run);
    run
}

fn append_log(root: &Path, run: &HookRun) {
    let path = log_path(root);
    if let Ok(line) = serde_json::to_string(run) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
    // Keep the log bounded: trim to the newest 200 lines past ~256KB.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 256 * 1024 {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
                let keep = &lines[lines.len().saturating_sub(200)..];
                let _ = std::fs::write(&path, format!("{}\n", keep.join("\n")));
            }
        }
    }
}

/// Fire matching hooks on a detached thread (the app's send/finish paths
/// must never wait on user scripts).
pub fn fire_detached(root: PathBuf, payload: HookPayload) {
    std::thread::spawn(move || {
        let _ = run_hooks(&root, &payload);
    });
}

/// The newest log entries (for `hooks list` / the panel).
pub fn recent_runs(root: &Path, n: usize) -> Vec<HookRun> {
    let Ok(text) = std::fs::read_to_string(log_path(root)) else {
        return Vec::new();
    };
    let mut runs: Vec<HookRun> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<HookRun>(line).ok())
        .collect();
    if runs.len() > n {
        runs.drain(..runs.len() - n);
    }
    runs
}

pub const EXAMPLE_CONFIG: &str = "{\n  \"hooks\": [\n    { \"event\": \"turn_end\", \"command\": \"YOUR-NOTIFY-COMMAND\" },\n    { \"event\": \"prompt_submit\", \"matcher\": \"deploy\", \"command\": \"./scripts/pre-deploy.sh\" }\n  ]\n}";

const USAGE: &str = "Usage:
  monocode hooks list                Configured hooks + recent runs
  monocode hooks run <event> [--text \"...\"] [--session N]
                                   Fire an event now and show results
Events: session_start | prompt_submit | turn_end
Config: <data root>/hooks.json (user config only, never project files)";

pub fn cli(args: &[String], root: &Path) -> Result<(), String> {
    let verb = args.first().map(String::as_str).unwrap_or("list");
    let rest: Vec<String> = if args.len() > 1 {
        args[1..].to_vec()
    } else {
        Vec::new()
    };
    match verb {
        "help" | "-h" | "--help" => println!("{USAGE}"),
        "list" => {
            let config = load_config(root);
            if config.hooks.is_empty() {
                println!(
                    "No hooks configured. Put this in {}:\n{EXAMPLE_CONFIG}",
                    config_path(root).display()
                );
            } else {
                for hook in &config.hooks {
                    let matcher = hook
                        .matcher
                        .as_deref()
                        .map(|matcher| format!(" when text contains \"{matcher}\""))
                        .unwrap_or_default();
                    println!(
                        "[{}] {}{} (timeout {}ms)",
                        hook.event, hook.command, matcher, hook.timeout_ms
                    );
                }
            }
            let runs = recent_runs(root, 5);
            if !runs.is_empty() {
                println!("\nRecent runs:");
                for run in &runs {
                    println!(
                        "[{}] {} session #{} in {}ms{}",
                        if run.ok { "ok" } else { "FAILED" },
                        run.event,
                        run.session_id,
                        run.duration_ms,
                        run.error
                            .as_deref()
                            .map(|error| format!(" ({error})"))
                            .unwrap_or_default()
                    );
                }
            }
        }
        "run" => {
            let event_name = rest
                .iter()
                .find(|arg| !arg.starts_with("--"))
                .cloned()
                .unwrap_or_default();
            let Some(event) = HookEvent::from_cli(&event_name) else {
                return Err(format!(
                    "unknown event '{event_name}' (session_start | prompt_submit | turn_end)"
                ));
            };
            let flag = |name: &str| {
                rest.windows(2)
                    .find(|pair| pair[0] == name)
                    .map(|pair| pair[1].clone())
            };
            let payload = HookPayload {
                event,
                session_id: flag("--session").and_then(|v| v.parse().ok()).unwrap_or(0),
                title: "hooks test".to_string(),
                cwd: std::env::current_dir()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                provider: String::new(),
                text: flag("--text").unwrap_or_default(),
                ts: crate::time::now_ms() as i64,
            };
            let runs = run_hooks(root, &payload);
            if runs.is_empty() {
                println!("No hooks matched {event} (check hooks.json).");
            }
            for run in &runs {
                println!(
                    "[{}] {} -> {}{}",
                    if run.ok { "ok" } else { "FAILED" },
                    run.command,
                    run.output_tail,
                    run.error
                        .as_deref()
                        .map(|error| format!(" ({error})"))
                        .unwrap_or_default()
                );
            }
        }
        other => return Err(format!("unknown hooks command: {other}\n{USAGE}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("monocode-hooks-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn write_config(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(config_path(dir), text).unwrap();
    }

    fn payload(event: HookEvent, text: &str) -> HookPayload {
        HookPayload {
            event,
            session_id: 7,
            title: "T".into(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: "test".into(),
            text: text.into(),
            ts: 1,
        }
    }

    #[test]
    fn empty_config_runs_nothing() {
        let dir = root("empty");
        assert!(load_config(&dir).hooks.is_empty());
        assert!(run_hooks(&dir, &payload(HookEvent::TurnEnd, "hi")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matching_and_matcher_gate_execution() {
        let dir = root("match");
        write_config(
            &dir,
            r#"{"hooks":[
                {"event":"prompt_submit","command":"echo any"},
                {"event":"prompt_submit","matcher":"Deploy","command":"echo matched"},
                {"event":"turn_end","command":"echo other-event"}
            ]}"#,
        );
        let runs = run_hooks(&dir, &payload(HookEvent::PromptSubmit, "please deploy now"));
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|run| run.ok));
        assert!(runs[1].output_tail.contains("matched"));
        // Matcher miss: only the unfiltered hook runs.
        let runs = run_hooks(&dir, &payload(HookEvent::PromptSubmit, "hello"));
        assert_eq!(runs.len(), 1);
        assert!(runs[0].output_tail.contains("any"));
        // Event isolation.
        assert_eq!(
            run_hooks(&dir, &payload(HookEvent::SessionStart, "x")).len(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failing_and_timeout_hooks_report_not_ok() {
        let dir = root("fail");
        write_config(
            &dir,
            r#"{"hooks":[
                {"event":"turn_end","command":"exit 3"},
                {"event":"turn_end","command":"sleep 2","timeout_ms":150}
            ]}"#,
        );
        let runs = run_hooks(&dir, &payload(HookEvent::TurnEnd, "x"));
        assert_eq!(runs.len(), 2);
        assert!(!runs[0].ok);
        assert_eq!(runs[0].exit_code, Some(3));
        assert!(!runs[1].ok);
        assert!(
            runs[1]
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("timeout"),
            "{:?}",
            runs[1].error
        );
        assert!(
            runs[1].duration_ms < 1500,
            "timeout hook ran {}",
            runs[1].duration_ms
        );
        // Runs are logged.
        assert_eq!(recent_runs(&dir, 5).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn payload_arrives_on_stdin_and_env() {
        let dir = root("payload");
        write_config(
            &dir,
            r#"{"hooks":[{"event":"session_start","command":"cat; echo \"env=$MONOCODE_HOOK_SESSION_ID $MONOCODE_HOOK_EVENT\""}]}"#,
        );
        let runs = run_hooks(&dir, &payload(HookEvent::SessionStart, "hello hooks"));
        assert_eq!(runs.len(), 1);
        assert!(
            runs[0].output_tail.contains("hello hooks"),
            "{}",
            runs[0].output_tail
        );
        assert!(
            runs[0].output_tail.contains("env=7 session_start"),
            "{}",
            runs[0].output_tail
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
