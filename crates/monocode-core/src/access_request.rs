//! Asking the user for browser or Computer Use access from the agent's shell.
//!
//! The agent runs `browser request-access` or `computer-use request-access`.
//! The command drops a small request file in the app's data directory and waits
//! for the app to write an answer. The app shows a prompt, and only the user's
//! click starts a transport or grants control. A request file carries no
//! authority: it cannot start anything by itself and holds no token.
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long the agent's command waits for the user to answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(90);
/// Requests older than this are ignored and cleaned up.
const STALE_AFTER: Duration = Duration::from_secs(5 * 60);
const MAX_REASON: usize = 300;
const MAX_TARGET: usize = 120;
/// Open requests kept at once. Further ones are refused until the user answers.
const MAX_OPEN: usize = 8;

pub const BROWSER: &str = "browser";
pub const COMPUTER_USE: &str = "computer-use";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    /// `browser` or `computer-use`.
    pub kind: String,
    pub reason: String,
    /// For Computer Use: an application name, or `full` for every desktop app.
    pub target: String,
    /// The agent's working directory.
    pub cwd: String,
    /// The browser profile directory the agent was given, to find its worktree.
    #[serde(default)]
    pub profile: String,
    pub created_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub approved: bool,
    pub message: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn directory(root: &Path) -> PathBuf {
    root.join("access-requests")
}

/// Strips control characters and bounds the length of text that came from an
/// agent, since it is shown to the user.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

fn request_path(root: &Path, id: &str) -> PathBuf {
    directory(root).join(format!("{id}.request.json"))
}
fn response_path(root: &Path, id: &str) -> PathBuf {
    directory(root).join(format!("{id}.response.json"))
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok()
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("Request directory missing")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    std::io::Write::write_all(&mut file, bytes).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Open requests that have not been answered yet, oldest first. Stale files
/// and answered pairs are removed.
pub fn pending(root: &Path) -> Vec<Request> {
    let Ok(entries) = std::fs::read_dir(directory(root)) else {
        return Vec::new();
    };
    let now = now_ms();
    let mut open = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(id) = name.strip_suffix(".request.json") else {
            // Answers the agent never collected age out too.
            if name.ends_with(".response.json")
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > STALE_AFTER)
            {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        };
        if !valid_id(id) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(mut request) = serde_json::from_slice::<Request>(&bytes) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        let age = now.saturating_sub(request.created_ms);
        if age > STALE_AFTER.as_millis() as u64 {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        // The file name is the identity. Never trust an id inside the file.
        request.id = id.to_string();
        if !matches!(request.kind.as_str(), BROWSER | COMPUTER_USE) {
            continue;
        }
        request.reason = clean(&request.reason, MAX_REASON);
        request.target = clean(&request.target, MAX_TARGET);
        if response_path(root, id).exists() || age > ANSWER_TIMEOUT.as_millis() as u64 {
            continue;
        }
        open.push(request);
    }
    open.sort_by_key(|request| request.created_ms);
    open
}

/// Records the user's answer. The waiting command picks it up.
pub fn respond(root: &Path, id: &str, approved: bool, message: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Invalid request id".into());
    }
    let bytes = serde_json::to_vec(&Response {
        approved,
        message: clean(message, 300),
    })
    .map_err(|e| e.to_string())?;
    write_private(&response_path(root, id), &bytes)
}

/// Files a request and waits for the answer. Runs in the agent's shell.
pub fn submit(
    root: &Path,
    kind: &str,
    reason: &str,
    target: &str,
    cwd: &str,
    profile: &str,
    wait: Duration,
) -> Result<Response, String> {
    if !matches!(kind, BROWSER | COMPUTER_USE) {
        return Err("Unknown access kind".into());
    }
    if pending(root).len() >= MAX_OPEN {
        return Err("Too many access requests are waiting for the user".into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let request = Request {
        id: id.clone(),
        kind: kind.into(),
        reason: clean(reason, MAX_REASON),
        target: clean(target, MAX_TARGET),
        cwd: clean(cwd, 1024),
        profile: clean(profile, 1024),
        created_ms: now_ms(),
    };
    write_private(
        &request_path(root, &id),
        &serde_json::to_vec(&request).map_err(|e| e.to_string())?,
    )?;
    let deadline = std::time::Instant::now() + wait;
    let result = loop {
        if let Ok(bytes) = std::fs::read(response_path(root, &id)) {
            break serde_json::from_slice::<Response>(&bytes).map_err(|e| e.to_string());
        }
        if std::time::Instant::now() >= deadline {
            break Err(
                "No answer. The user did not respond, or Monocode is not running. Do not ask again unless the user asks you to."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let _ = std::fs::remove_file(request_path(root, &id));
    let _ = std::fs::remove_file(response_path(root, &id));
    result
}

/// Parses `--reason`, `--target` and `--data` for the `request-access` commands.
pub struct CliOptions {
    pub reason: String,
    pub target: String,
    pub data: Option<PathBuf>,
}

pub fn parse_options(args: &[String]) -> CliOptions {
    let option = |name: &str| args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone());
    CliOptions {
        reason: option("--reason").unwrap_or_default(),
        target: option("--target").unwrap_or_default(),
        data: option("--data").map(PathBuf::from),
    }
}

/// Runs the command shared by both CLIs and prints the answer.
pub fn cli(root: &Path, kind: &str, profile: &str, args: &[String]) -> Result<(), String> {
    let options = parse_options(args);
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let answer = submit(
        root,
        kind,
        &options.reason,
        &options.target,
        &cwd,
        profile,
        ANSWER_TIMEOUT,
    )?;
    if answer.approved {
        println!(
            "{}",
            serde_json::json!({"approved":true,"message":answer.message})
        );
        Ok(())
    } else {
        Err(format!(
            "Access denied by the user{}. Do not ask again unless the user asks you to.",
            if answer.message.is_empty() {
                String::new()
            } else {
                format!(": {}", answer.message)
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_reaches_the_waiting_command_and_files_are_cleaned_up() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_path_buf();
        let waiter = {
            let path = path.clone();
            std::thread::spawn(move || {
                submit(
                    &path,
                    BROWSER,
                    "Check the page\nnow",
                    "",
                    "/work",
                    "",
                    Duration::from_secs(10),
                )
            })
        };
        let mut open = Vec::new();
        for _ in 0..100 {
            open = pending(&path);
            if !open.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(open.len(), 1);
        assert_eq!(
            open[0].reason, "Check the page now",
            "control characters are removed"
        );
        respond(&path, &open[0].id, true, "ok").unwrap();
        let answer = waiter.join().unwrap().unwrap();
        assert!(answer.approved);
        assert!(pending(&path).is_empty());
        assert_eq!(std::fs::read_dir(directory(&path)).unwrap().count(), 0);
    }

    #[test]
    fn unanswered_requests_time_out_and_bad_input_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let error = submit(
            root.path(),
            COMPUTER_USE,
            "",
            "full",
            "/w",
            "",
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert!(error.contains("No answer"));
        assert!(submit(root.path(), "shell", "", "", "", "", Duration::ZERO).is_err());
        assert!(respond(root.path(), "../escape", true, "").is_err());
    }

    #[test]
    fn requests_with_a_forged_identity_or_kind_are_ignored() {
        let root = tempfile::tempdir().unwrap();
        let dir = directory(root.path());
        std::fs::create_dir_all(&dir).unwrap();
        let forged = Request {
            id: "other".into(),
            kind: "shell".into(),
            reason: String::new(),
            target: String::new(),
            cwd: String::new(),
            profile: String::new(),
            created_ms: now_ms(),
        };
        let id = uuid::Uuid::new_v4().to_string();
        std::fs::write(
            request_path(root.path(), &id),
            serde_json::to_vec(&forged).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("not-a-uuid.request.json"), b"{}").unwrap();
        assert!(pending(root.path()).is_empty());
    }
}
