//! Experimental Native Freebuff PTY provider prototype with interactive tool approvals,
//! multiple-choice question menus, and virtual terminal screen grid extraction.
use super::*;
use crate::agent::{Question, QuestionItem, QuestionOption};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::io::FromRawFd;
#[cfg(unix)]
use std::process::{Command, Stdio};

#[cfg(unix)]
extern "C" {
    fn openpty(
        amaster: *mut libc::c_int,
        aslave: *mut libc::c_int,
        name: *mut libc::c_char,
        termp: *const libc::termios,
        winp: *const libc::winsize,
    ) -> libc::c_int;
}

/// Keep resumable admissions per model, separate from standalone CLI sessions.
/// A nonblocking lock prevents two turns from spending against the same slot.
#[cfg(unix)]
struct PrivateConfig {
    directory: std::path::PathBuf,
    _lock: std::fs::File,
    source: std::path::PathBuf,
}

#[cfg(unix)]
impl PrivateConfig {
    fn new(request: &Request) -> Result<Self, String> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let source = request
            .settings
            .environment
            .get("FREEBUFF_CONFIG_DIR")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("FREEBUFF_CONFIG_DIR").map(Into::into))
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".config/manicode"))
            })
            .ok_or("Cannot locate Freebuff configuration")?;
        let directory = runtime_directory(&source, request.model.as_deref());
        std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("turn.lock"))
            .map_err(|e| e.to_string())?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("Freebuff is already using this model in another chat. Wait for that turn to finish to reuse its session.".into());
        }
        let credentials_path = source.join("credentials.json");
        if let Ok(bytes) = std::fs::read(&credentials_path) {
            let mut credentials: Value = serde_json::from_slice(&bytes)
                .map_err(|_| "Freebuff credentials are unreadable")?;
            if let Some(accounts) = credentials.as_object_mut() {
                for account in accounts.values_mut() {
                    if account["tokenStore"] == "keychain" {
                        #[cfg(target_os = "macos")]
                        {
                            let output = std::process::Command::new("/usr/bin/security")
                                .args(["find-generic-password", "-s", "freebuff-cli", "-a"])
                                .arg(&credentials_path)
                                .arg("-w")
                                .output()
                                .map_err(|_| "Cannot read Freebuff authentication from Keychain")?;
                            if !output.status.success() {
                                return Err("Cannot read Freebuff authentication from Keychain. Open Freebuff and sign in, then retry.".into());
                            }
                            let token = String::from_utf8(output.stdout)
                                .map_err(|_| "Freebuff authentication is unreadable")?;
                            let token = token.trim().to_owned();
                            account["authToken"] = Value::String(token);
                            account.as_object_mut().unwrap().remove("tokenStore");
                        }
                        #[cfg(not(target_os = "macos"))]
                        return Err("Freebuff Keychain authentication requires macOS".into());
                    }
                }
            }
            Self::write_private(
                directory.as_path().join("credentials.json"),
                &serde_json::to_vec(&credentials).map_err(|e| e.to_string())?,
            )?;
        } else {
            // A signed-out source must not inherit an earlier account's copy.
            Self::write_private(directory.join("credentials.json"), b"{}")?;
        }
        let mut settings: Value = std::fs::read(source.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| serde_json::json!({}));
        apply_freebuff_model_setting(
            &mut settings,
            request.model.as_deref().unwrap_or("deepseek-v4.1-flash"),
        );
        apply_freebuff_effort_setting(&mut settings, request.settings.effort.as_deref());
        Self::write_private(
            directory.as_path().join("settings.json"),
            &serde_json::to_vec(&settings).map_err(|e| e.to_string())?,
        )?;
        for name in ["device-key.json", "analytics-id.json"] {
            if let Ok(bytes) = std::fs::read(source.join(name)) {
                Self::write_private(directory.as_path().join(name), &bytes)?;
            }
        }
        std::fs::create_dir_all(source.join("projects")).map_err(|e| e.to_string())?;
        if !directory.join("projects").exists() {
            symlink(source.join("projects"), directory.join("projects"))
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            directory,
            source,
            _lock: lock,
        })
    }

    fn write_private(path: std::path::PathBuf, bytes: &[u8]) -> Result<(), String> {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|e| e.to_string())
    }
}

#[cfg(unix)]
pub(crate) fn runtime_directory(
    source: &std::path::Path,
    model: Option<&str>,
) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let mut settings = serde_json::json!({});
    apply_freebuff_model_setting(&mut settings, model.unwrap_or("deepseek-v4.1-flash"));
    source.join("monocode-sessions").join(format!(
        "{:x}",
        Sha256::digest(
            settings["freebuffModel"]
                .as_str()
                .unwrap_or_default()
                .as_bytes()
        )
    ))
}

#[cfg(unix)]
pub(crate) fn live_admission(directory: &std::path::Path) -> Option<(String, i64)> {
    std::fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("freebuff-live-")
        })
        .filter_map(|entry| {
            let record: Value = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            let expiry = record["expiresAt"].as_i64()?;
            (expiry > (crate::time::now_ms() as i64)).then(|| {
                (
                    record["instanceId"].as_str().unwrap_or_default().to_owned(),
                    expiry,
                )
            })
        })
        .filter(|(id, _)| !id.is_empty())
        .max_by_key(|(_, expiry)| *expiry)
}

fn session_notice(text: String) -> Event {
    Event::Interjection {
        text,
        custom_type: "freebuff-session".into(),
        severity: Some("info".into()),
    }
}

#[cfg(unix)]
pub(super) fn run(
    request: Request,
    cancel: Arc<AtomicBool>,
    controls: Option<mpsc::Receiver<Control>>,
    _probe: bool,
    mut emit: impl FnMut(Vec<Event>) -> Result<(), String>,
) -> Result<Option<Value>, String> {
    let result = run_once(&request, &cancel, &controls, &mut emit);
    if result
        .as_ref()
        .is_err_and(|error| error == ADMISSION_TIMEOUT)
        && !cancel.load(Ordering::Relaxed)
    {
        emit(vec![Event::Status(
            "Freebuff connection timed out before accepting the message; reconnecting…".into(),
        )])?;
        return run_once(&request, &cancel, &controls, &mut emit);
    }
    result
}

const ADMISSION_TIMEOUT: &str =
    "Freebuff's model-session connection timed out before accepting this message. Please retry.";

#[cfg(unix)]
fn run_once(
    request: &Request,
    cancel: &Arc<AtomicBool>,
    controls: &Option<mpsc::Receiver<Control>>,
    mut emit: &mut impl FnMut(Vec<Event>) -> Result<(), String>,
) -> Result<Option<Value>, String> {
    let config = PrivateConfig::new(request)?;
    let mut last_admission = live_admission(&config.directory);
    emit(vec![session_notice(match &last_admission {
        Some((_, expiry)) => format!("Attempting to reuse the saved Freebuff model session (about {} minutes left); Freebuff verifies the account and availability.", (expiry - (crate::time::now_ms() as i64)).max(0) / 60_000),
        None => "No unexpired Freebuff session is saved for this model. Sending this message may start a new session and use your allowance; any Freebuff confirmation will appear here.".into(),
    })])?;
    let mut master: libc::c_int = 0;
    let mut slave: libc::c_int = 0;
    let mut win: libc::winsize = unsafe { std::mem::zeroed() };
    win.ws_col = 120;
    win.ws_row = 40;

    let res = unsafe {
        openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &win,
        )
    };
    if res != 0 {
        return Err(format!(
            "Failed to create PTY for Freebuff: errno {}",
            std::io::Error::last_os_error()
        ));
    }

    let slave_file = unsafe { std::fs::File::from_raw_fd(slave) };
    let slave_out = slave_file.try_clone().map_err(|e| e.to_string())?;
    let slave_err = slave_file.try_clone().map_err(|e| e.to_string())?;

    let mut command = Command::new(&request.binary);
    command.current_dir(&request.cwd);
    command.arg("--cwd").arg(&request.cwd);
    if let Some(session_id) = &request.provider_id {
        if !session_id.is_empty() && session_id != "freebuff-session" {
            command.arg("--continue").arg(session_id);
        }
    }
    if request.settings.access == AccessMode::FullAccess {
        command.arg("--trust-agents");
    }
    crate::scm::shell::apply_gui_env(&mut command);
    command.envs(&request.settings.environment);
    command.env("FREEBUFF_CONFIG_DIR", config.directory.as_path());
    command.stdin(Stdio::from(slave_file));
    command.stdout(Stdio::from(slave_out));
    command.stderr(Stdio::from(slave_err));
    crate::process::isolate(&mut command);

    let mut child = command
        .spawn()
        .map_err(|e| format!("Failed to launch Freebuff CLI: {e}"))?;
    let child_id = child.id();
    let _reg = crate::process::register(child_id);

    unsafe {
        let flags = libc::fcntl(master, libc::F_GETFL, 0);
        libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let mut master_file = unsafe { std::fs::File::from_raw_fd(master) };

    let result = (|| {
        let mut state = FreebuffState::WaitingReady;
        let mut startup_buf = Vec::new();
        let mut resp_buf = Vec::new();
        let mut grid = ScreenGrid::new(40, 120);
        let mut stream = ChatStream {
            started: Some(std::time::SystemTime::now()),
            ..Default::default()
        };
        let mut current_session_id: Option<String> = None;
        let requested_session_id = request.provider_id.clone();
        let mut initial_message_count = read_chat_message_count(
            &config.source,
            &request.cwd,
            requested_session_id.as_deref(),
        );
        let mut approval_counter = 0;
        let mut approval_offset = 0;
        let mut question_counter = 0;
        let mut question_offset = 0;
        let mut handled_admission = None;
        let started = Instant::now();
        let session_search_started = std::time::SystemTime::now();
        let mut prompt_sent_at = Instant::now();
        let mut completed = false;
        let mut ready_seen = false;
        let mut last_admission_probe = Instant::now();
        let mut last_notice_probe = Instant::now() - Duration::from_secs(1);

        loop {
            if last_notice_probe.elapsed() >= Duration::from_secs(1) {
                last_notice_probe = Instant::now();
                if let Some(admission) = live_admission(&config.directory) {
                    if last_admission.as_ref().map(|(id, _)| id) != Some(&admission.0) {
                        emit(vec![session_notice(format!("A new Freebuff model session has started (about {} minutes left). Check Freebuff usage for the remaining account allowance.", (admission.1 - (crate::time::now_ms() as i64)).max(0) / 60_000))])?;
                        last_admission = Some(admission);
                    }
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped".into());
            }
            if current_session_id.is_none()
                && state == FreebuffState::Streaming
                && last_admission_probe.elapsed() >= Duration::from_secs(1)
            {
                last_admission_probe = Instant::now();
                if requested_session_id.as_deref().is_some_and(|id| {
                    admission_transport_failed(
                        &config.source,
                        &request.cwd,
                        id,
                        session_search_started,
                        child.id(),
                    ) && read_chat_message_count(&config.source, &request.cwd, Some(id))
                        == initial_message_count
                }) {
                    return Err(ADMISSION_TIMEOUT.into());
                }
            }

            if let Ok(Some(exit)) = child.try_wait() {
                if !exit.success() {
                    return Err(format!(
                        "Freebuff exited with {exit} before completing the turn"
                    ));
                }
                break;
            }

            let mut read_buf = [0u8; 4096];
            match master_file.read(&mut read_buf) {
                Ok(n) if n > 0 => {
                    let chunk = &read_buf[..n];
                    grid.feed(&String::from_utf8_lossy(chunk));
                    if state == FreebuffState::Streaming {
                        if let Some(admission) = session_admission(&grid) {
                            if handled_admission.as_ref() != Some(&admission) {
                                handle_session_admission(
                                    &admission,
                                    controls,
                                    cancel,
                                    &mut master_file,
                                    &mut emit,
                                    &mut approval_counter,
                                )?;
                                handled_admission = Some(admission);
                            }
                        } else {
                            handled_admission = None;
                        }
                    }
                    match state {
                        FreebuffState::WaitingReady => {
                            startup_buf.extend_from_slice(chunk);

                            // Auto-dismiss promotional surveys
                            if startup_buf.windows(11).any(|w| w == b"esc not now") {
                                let _ = master_file.write_all(b"\x1b");
                                let _ = master_file.flush();
                            }

                            // Check for interactive approvals during startup
                            if let Some((end_idx, title, detail)) =
                                detect_approval_prompt(&startup_buf, approval_offset)
                            {
                                approval_offset = end_idx;
                                handle_approval(
                                    controls,
                                    cancel,
                                    &request.settings.access,
                                    &mut master_file,
                                    &mut emit,
                                    &mut approval_counter,
                                    (title, detail),
                                )?;
                            }

                            // Check for interactive question menus during startup
                            if let Some(menu) = detect_question_menu(&startup_buf, question_offset)
                            {
                                question_offset = menu.end_offset;
                                handle_question(
                                    controls,
                                    cancel,
                                    &mut master_file,
                                    &mut emit,
                                    &mut question_counter,
                                    menu,
                                )?;
                            }

                            ready_seen |= startup_buf.windows(9).any(|w| w == b"to change")
                                || startup_buf.windows(8).any(|w| w == b"New chat")
                                || startup_buf.windows(19).any(|w| w == b"Enter a coding task");
                        }
                        FreebuffState::Streaming => {
                            resp_buf.extend_from_slice(chunk);
                            let grid_has_survey = grid.grid.iter().any(|row| {
                                let line: String = row.iter().collect();
                                line.contains("esc not now")
                                    || line.contains("Shopping for any of these")
                            });
                            if grid_has_survey {
                                let _ = master_file.write_all(b"\x1b");
                                let _ = master_file.flush();
                            }

                            // Auto-dismiss promotional surveys
                            if chunk.windows(11).any(|w| w == b"esc not now") {
                                let _ = master_file.write_all(b"\x1b");
                                let _ = master_file.flush();
                            }

                            // Check for interactive tool approvals during turn
                            if let Some((end_idx, title, detail)) =
                                detect_approval_prompt(&resp_buf, approval_offset)
                            {
                                approval_offset = end_idx;
                                handle_approval(
                                    controls,
                                    cancel,
                                    &request.settings.access,
                                    &mut master_file,
                                    &mut emit,
                                    &mut approval_counter,
                                    (title, detail),
                                )?;
                            }

                            // Check for interactive question menus during turn
                            if let Some(menu) = detect_question_menu(&resp_buf, question_offset) {
                                question_offset = menu.end_offset;
                                handle_question(
                                    controls,
                                    cancel,
                                    &mut master_file,
                                    &mut emit,
                                    &mut question_counter,
                                    menu,
                                )?;
                            }

                            if current_session_id.is_none() {
                                if let Some(id) = active_project_chat(
                                    &config.source,
                                    &request.cwd,
                                    session_search_started,
                                    &request.prompt,
                                    requested_session_id.as_deref(),
                                    initial_message_count,
                                    child.id(),
                                ) {
                                    if requested_session_id.as_deref() != Some(&id) {
                                        initial_message_count = 0;
                                    }
                                    current_session_id = Some(id.clone());
                                    emit(vec![
                                        Event::SessionId(id),
                                        Event::Status("Working…".into()),
                                    ])?;
                                }
                            }
                            let is_complete = sync_freebuff_chat_events(
                                &config.source,
                                &request.cwd,
                                current_session_id.as_deref(),
                                initial_message_count,
                                &mut stream,
                                &mut emit,
                            )?;
                            if prompt_sent_at.elapsed() > Duration::from_secs(2) && is_complete {
                                completed = true;
                                break;
                            }
                        }
                    }
                }
                Ok(_) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if state == FreebuffState::Streaming {
                        if current_session_id.is_none() {
                            if let Some(id) = active_project_chat(
                                &config.source,
                                &request.cwd,
                                session_search_started,
                                &request.prompt,
                                requested_session_id.as_deref(),
                                initial_message_count,
                                child.id(),
                            ) {
                                if requested_session_id.as_deref() != Some(&id) {
                                    initial_message_count = 0;
                                }
                                current_session_id = Some(id.clone());
                                emit(vec![Event::SessionId(id), Event::Status("Working…".into())])?;
                            }
                        }
                        let is_complete = sync_freebuff_chat_events(
                            &config.source,
                            &request.cwd,
                            current_session_id.as_deref(),
                            initial_message_count,
                            &mut stream,
                            &mut emit,
                        )?;
                        if prompt_sent_at.elapsed() > Duration::from_secs(2) && is_complete {
                            completed = true;
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => {
                    break;
                }
            }

            // The first input frame is painted before continued history and model
            // admission hydrate. Pasting into that transient frame can lose the
            // prompt. Submit from the polling loop, after startup has settled.
            if state == FreebuffState::WaitingReady
                && ready_seen
                && started.elapsed() >= Duration::from_secs(5)
            {
                write_all_retry(&mut master_file, b"\x1b[200~").map_err(|e| e.to_string())?;
                write_all_retry(&mut master_file, request.prompt.as_bytes())
                    .map_err(|e| e.to_string())?;
                write_all_retry(&mut master_file, b"\x1b[201~").map_err(|e| e.to_string())?;
                std::thread::sleep(Duration::from_secs(1));
                write_all_retry(&mut master_file, b"\r").map_err(|e| e.to_string())?;
                prompt_sent_at = Instant::now();
                state = FreebuffState::Streaming;
                approval_offset = 0;
                question_offset = 0;
                emit(vec![
                    Event::BeginAssistant,
                    Event::Status("Starting Freebuff model session…".into()),
                ])?;
            }
            if (state == FreebuffState::WaitingReady && started.elapsed() > Duration::from_secs(45))
                || (state == FreebuffState::Streaming
                    && current_session_id.is_none()
                    && prompt_sent_at.elapsed() > Duration::from_secs(90))
            {
                return Err("Freebuff could not start this turn. Its model session or connection may be unavailable; retry or open Freebuff to check its status.".into());
            }
        }
        let final_sync = sync_freebuff_chat_events(
            &config.source,
            &request.cwd,
            current_session_id.as_deref(),
            initial_message_count,
            &mut stream,
            &mut emit,
        );
        completed |= final_sync?;
        if !completed {
            return Err(if current_session_id.is_none() {
                "Freebuff did not accept the prompt or create its chat log. Open Freebuff to check login or startup prompts, then retry.".into()
            } else {
                "Freebuff stopped or timed out before completing this turn. Retry to continue the chat.".into()
            });
        }
        emit(vec![Event::Done])?;
        Ok(None)
    })();
    // Keep the hour and its live record for the CLI's crash-resume protocol.
    // /end-session would release it after every message and waste the allowance.
    // Always reap the owned PTY process, including emitter and I/O errors.
    crate::process::terminate(&mut child);
    result
}

/// Chat-first CLI admission lives in its own bordered panel, before a user
/// message or chat snapshot exists. Read the current screen, not accumulated
/// terminal bytes: redraws can remove or replace an earlier refusal.
#[derive(Debug, PartialEq, Eq)]
struct SessionAdmission {
    action: String,
    detail: String,
}

fn session_admission(grid: &ScreenGrid) -> Option<SessionAdmission> {
    let lines: Vec<String> = grid.grid.iter().map(|row| row.iter().collect()).collect();
    let footer = lines
        .iter()
        .rposition(|line| line.contains("Esc: back to draft"))?;
    let top = lines[..footer].iter().rposition(|line| {
        let line = line.trim();
        line.starts_with('┌') || line.starts_with('╭')
    })?;
    let clean = |line: &str| line.trim().trim_matches(['│', '┃']).trim().to_owned();
    let detail = lines[top + 1..footer]
        .iter()
        .map(|line| clean(line))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if detail.is_empty() {
        return None;
    }
    let footer = clean(&lines[footer]);
    let action = footer.split("Esc: back to draft").next()?.trim().to_owned();
    Some(SessionAdmission { action, detail })
}

#[cfg(unix)]
fn handle_session_admission(
    admission: &SessionAdmission,
    controls: &Option<mpsc::Receiver<Control>>,
    cancel: &Arc<AtomicBool>,
    terminal: &mut std::fs::File,
    emit: &mut impl FnMut(Vec<Event>) -> Result<(), String>,
    counter: &mut usize,
) -> Result<(), String> {
    if !matches!(
        admission.action.as_str(),
        "Enter: confirm and send" | "Enter: take over"
    ) {
        // A refusal is not a running model turn. Retrying or choosing a model
        // implicitly would hide the provider's reason and change the request.
        if matches!(
            admission.action.as_str(),
            "Enter: retry" | "Enter: choose another model"
        ) {
            return Err(format!("Freebuff: {}", admission.detail));
        }
        return Ok(());
    }
    let Some(rx) = controls else {
        return Err(format!(
            "Freebuff requires session confirmation: {}",
            admission.detail
        ));
    };
    *counter += 1;
    let id = format!("freebuff-approval-{}", *counter);
    emit(vec![Event::Approval(Approval {
        id: id.clone(),
        title: "Freebuff Session Confirmation".into(),
        detail: admission.detail.clone(),
        can_remember: false,
    })])?;
    let decision = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped".into());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(control) if control.id == id => break control.decision,
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break Decision::Deny,
        }
    };
    emit(vec![Event::ApprovalResolved(id)])?;
    if matches!(decision, Decision::Allow | Decision::Session) {
        // Admission uses plain Enter, unlike a y/n tool approval.
        write_all_retry(terminal, b"\r").map_err(|e| e.to_string())
    } else {
        write_all_retry(terminal, b"\x1b").map_err(|e| e.to_string())?;
        Err("Freebuff session confirmation declined.".into())
    }
}

#[cfg(unix)]
fn apply_freebuff_model_setting(settings: &mut Value, model_id: &str) {
    let freebuff_id = match model_id {
        // The legacy wire id is migrated by the CLI into the 3-hour Fast
        // tier. Pin the standard catalog row so a normal selection stays normal.
        "deepseek-v4.1-flash" => "m-8db1ccbba6",
        "deepseek-v4.1-flash-slow" => "m-61c26317cc",
        "deepseek-v4.1-flash-fast" => "deepseek/deepseek-v4-flash-fast",
        "muse-spark-1.3" => "meta/muse-spark-1.3-contributor",
        "glm-5.3-flash" => "z-ai/glm-5.3-flash",
        "mimo-v2.6-flash-fast" => "mimo/mimo-v2.6-flash-fast",
        "gpt-6-luna" => "openai/gpt-6-luna",
        other => other,
    };

    if freebuff_id.starts_with("m-") {
        settings["freebuffModelKey"] = serde_json::json!(freebuff_id);
        settings["freebuffModel"] = serde_json::json!(freebuff_id);
    } else {
        settings["freebuffModel"] = serde_json::json!(freebuff_id);
        if let Some(obj) = settings.as_object_mut() {
            obj.remove("freebuffModelKey");
        }
    }
}

#[cfg(unix)]
fn apply_freebuff_effort_setting(settings: &mut Value, effort: Option<&str>) {
    let Some(key) = settings["freebuffModelKey"].as_str().map(str::to_owned) else {
        return;
    };
    if !settings["freebuffCatalogReasoningEfforts"].is_object() {
        settings["freebuffCatalogReasoningEfforts"] = json!({});
    }
    let efforts = settings["freebuffCatalogReasoningEfforts"]
        .as_object_mut()
        .unwrap();
    if let Some(effort) = effort {
        efforts.insert(key, Value::String(effort.into()));
    } else {
        efforts.remove(&key);
    }
}

#[cfg(unix)]
fn active_project_chat(
    config: &std::path::Path,
    cwd: &std::path::Path,
    since: std::time::SystemTime,
    prompt: &str,
    preferred: Option<&str>,
    previous_messages: usize,
    group: u32,
) -> Option<String> {
    let dir = config.join("projects").join(cwd.file_name()?).join("chats");
    let matches: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path().join("chat-messages.json");
            if path.metadata().ok()?.modified().ok()? < since {
                return None;
            }
            let messages: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            if !chat_belongs_to_group(&entry.path().join("log.jsonl"), group) {
                return None;
            }
            let from = if preferred.is_some_and(|id| entry.file_name() == id) {
                previous_messages
            } else {
                0
            };
            chat_matches_prompt(&messages, prompt, from)
                .then(|| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    if let Some(id) = preferred.filter(|id| matches.iter().any(|m| m == id)) {
        return Some(id.into());
    }
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

#[cfg(unix)]
fn chat_belongs_to_group(log: &std::path::Path, group: u32) -> bool {
    std::fs::read_to_string(log).ok().is_some_and(|log| {
        log.lines().rev().take(100).any(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|record| record["pid"].as_i64())
                .and_then(|pid| i32::try_from(pid).ok())
                .is_some_and(|pid| unsafe { libc::getpgid(pid) } == group as i32)
        })
    })
}

#[cfg(unix)]
fn chat_matches_prompt(messages: &Value, prompt: &str, from: usize) -> bool {
    messages
        .as_array()
        .and_then(|rows| {
            rows.get(from..)?
                .iter()
                .rev()
                .find(|m| m["variant"] == "user")
        })
        .is_some_and(|user| {
            user["content"].as_str() == Some(prompt)
                || user["textAttachments"].as_array().is_some_and(|a| {
                    a.iter()
                        .any(|item| item["content"].as_str() == Some(prompt))
                })
        })
}

#[cfg(unix)]
fn read_chat_message_count(
    config: &std::path::Path,
    cwd: &std::path::Path,
    session_id: Option<&str>,
) -> usize {
    // Use the same exact project binding as discovery and snapshot streaming.
    // Another project's chat cannot establish this invocation's resume offset.
    let (Some(project), Some(id)) = (cwd.file_name(), session_id) else {
        return 0;
    };
    let messages_file = config
        .join("projects")
        .join(project)
        .join("chats")
        .join(id)
        .join("chat-messages.json");
    let Ok(content) = std::fs::read_to_string(&messages_file) else {
        return 0;
    };
    let Ok(messages) = serde_json::from_str::<serde_json::Value>(&content) else {
        return 0;
    };
    messages.as_array().map_or(0, |a| a.len())
}
/// Snapshot cursors belong to individual blocks, not to concatenated messages.
/// Tool snapshots may gain output after their first appearance.
#[derive(Default)]
struct ChatStream {
    text: std::collections::HashMap<(usize, usize), String>,
    tools: std::collections::HashMap<String, Value>,
    started: Option<std::time::SystemTime>,
}

impl ChatStream {
    fn update(&mut self, messages: &Value, from: usize) -> Result<(Vec<Event>, bool), String> {
        let Some(messages) = messages.as_array() else {
            return Ok((Vec::new(), false));
        };
        let mut events = Vec::new();
        let mut complete = false;
        for (message_ix, message) in messages.iter().enumerate().skip(from) {
            if message["variant"] != "ai" {
                continue;
            }
            complete = message["isComplete"].as_bool().unwrap_or(false);
            let Some(blocks) = message["blocks"].as_array() else {
                continue;
            };
            for (block_ix, block) in blocks.iter().enumerate() {
                match block["type"].as_str() {
                    Some("tool") => {
                        let Some(id) = block["toolCallId"].as_str().filter(|id| !id.is_empty())
                        else {
                            continue;
                        };
                        if self.tools.get(id) == Some(block) {
                            continue;
                        }
                        let mut call = crate::tool::ToolCall::new(
                            id,
                            block["toolName"].as_str().unwrap_or("tool"),
                        );
                        call.input = block["input"].to_string();
                        call.output = block["output"]
                            .as_str()
                            .map(str::to_owned)
                            .or_else(|| {
                                block
                                    .get("output")
                                    .filter(|v| !v.is_null())
                                    .map(Value::to_string)
                            })
                            .unwrap_or_default();
                        call.state = if block.get("output").is_some_and(|v| !v.is_null()) {
                            crate::tool::ToolState::Completed
                        } else {
                            crate::tool::ToolState::Running
                        };
                        self.tools.insert(id.into(), block.clone());
                        events.push(Event::Tool(call));
                    }
                    Some("text") => {
                        let reasoning = block["textType"] == "reasoning";
                        if !reasoning
                            && !matches!(block["textType"].as_str(), None | Some("" | "text"))
                        {
                            continue;
                        }
                        let Some(content) = block["content"].as_str() else {
                            continue;
                        };
                        let previous = self.text.entry((message_ix, block_ix)).or_default();
                        let Some(delta) = content.strip_prefix(previous.as_str()) else {
                            return Err(
                                "Freebuff rewrote an already streamed text block; retry this turn."
                                    .into(),
                            );
                        };
                        if !delta.is_empty() {
                            events.push(if reasoning {
                                Event::Reasoning(delta.into())
                            } else {
                                Event::Text(delta.into())
                            });
                            *previous = content.into();
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok((events, complete))
    }
}

#[cfg(unix)]
fn sync_freebuff_chat_events(
    config: &std::path::Path,
    cwd: &std::path::Path,
    session_id: Option<&str>,
    min_message_index: usize,
    stream: &mut ChatStream,
    emit: &mut impl FnMut(Vec<Event>) -> Result<(), String>,
) -> Result<bool, String> {
    let Some(id) = session_id else {
        return Ok(false);
    };
    // Never substitute another project's most recent chat for a missing log.
    let Some(project) = cwd.file_name() else {
        return Ok(false);
    };
    let path = config
        .join("projects")
        .join(project)
        .join("chats")
        .join(id)
        .join("chat-messages.json");
    let Ok(content) = std::fs::read(&path) else {
        return Ok(false);
    };
    // Freebuff rewrites this file while streaming; an incomplete write is retried.
    let Ok(messages) = serde_json::from_slice(&content) else {
        return Ok(false);
    };
    let (events, complete) = stream.update(&messages, min_message_index)?;
    if !events.is_empty() {
        emit(events)?;
    }
    // Freebuff's message updater deliberately marks failed AI messages complete
    // and stores the error separately, preserving any answer already streamed.
    // Completion alone must therefore never turn that failure into Done.
    if let Some(message) = messages.as_array().and_then(|messages| {
        messages
            .iter()
            .skip(min_message_index)
            .rev()
            .find(|message| matches!(message["variant"].as_str(), Some("ai" | "error")))
    }) {
        let error = if message["variant"] == "error" {
            message["content"].as_str()
        } else {
            message["userError"].as_str()
        };
        if let Some(error) = error.filter(|error| !error.trim().is_empty()) {
            return Err(format!("Freebuff: {error}"));
        }
    }
    if !complete && runtime_settled(&path.with_file_name("log.jsonl"), stream.started) {
        let state = path.with_file_name("run-state.json");
        if stream.started.is_some_and(|started| {
            state
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|at| at >= started)
        }) {
            if let Some(state) = std::fs::read(state)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            {
                if state["output"]["type"] == "error" {
                    return Err(format!(
                        "Freebuff: {}",
                        state["output"]["message"]
                            .as_str()
                            .unwrap_or("The provider failed to complete this turn.")
                    ));
                }
            }
        }
    }
    Ok(complete)
}

fn runtime_settled(log: &std::path::Path, started: Option<std::time::SystemTime>) -> bool {
    let Some(started) = started else {
        return false;
    };
    let Ok(log) = std::fs::read_to_string(log) else {
        return false;
    };
    for line in log.lines().rev() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(at) = record["timestamp"]
            .as_str()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        else {
            continue;
        };
        let at: std::time::SystemTime = at.with_timezone(&chrono::Utc).into();
        if at < started {
            break;
        }
        match record["msg"].as_str() {
            Some("Main prompt finished") => return record["data"]["outputType"] != "lastMessage",
            Some("Agent execution failed") => return true,
            Some(
                "[message-queue] Processing next message from queue"
                | "[send-message] Sending message with sdk run config",
            ) => return false,
            _ => {}
        }
    }
    false
}

#[cfg(unix)]
fn admission_transport_failed(
    config: &std::path::Path,
    cwd: &std::path::Path,
    id: &str,
    started: std::time::SystemTime,
    group: u32,
) -> bool {
    let Some(project) = cwd.file_name() else {
        return false;
    };
    let path = config
        .join("projects")
        .join(project)
        .join("chats")
        .join(id)
        .join("log.jsonl");
    let Ok(log) = std::fs::read_to_string(path) else {
        return false;
    };
    for line in log.lines().rev().take(100) {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(at) = record["timestamp"]
            .as_str()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        else {
            continue;
        };
        let at: std::time::SystemTime = at.with_timezone(&chrono::Utc).into();
        if at < started {
            break;
        }
        let Some(pid) = record["pid"]
            .as_i64()
            .and_then(|pid| i32::try_from(pid).ok())
        else {
            continue;
        };
        if unsafe { libc::getpgid(pid) } != group as i32 {
            continue;
        }
        let error = record["data"]["error"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase();
        if record["msg"] == "[freebuff-session] fetch failed; automatic retry stopped"
            && (error.contains("timed out") || error.contains("fetch failed"))
        {
            return true;
        }
    }
    false
}
#[cfg(unix)]
fn write_all_retry(file: &mut std::fs::File, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        match file.write(data) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "zero bytes written",
                ))
            }
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
    file.flush()
}
#[cfg(unix)]
fn handle_approval(
    controls: &Option<mpsc::Receiver<Control>>,
    cancel: &Arc<AtomicBool>,
    access: &AccessMode,
    master_file: &mut std::fs::File,
    emit: &mut impl FnMut(Vec<Event>) -> Result<(), String>,
    approval_counter: &mut usize,
    prompt: (String, String),
) -> Result<(), String> {
    let (title, detail) = prompt;
    *approval_counter += 1;
    let approval_id = format!("freebuff-approval-{}", *approval_counter);

    emit(vec![Event::Approval(Approval {
        id: approval_id.clone(),
        title,
        detail,
        can_remember: false,
    })])?;

    let decision = match controls {
        Some(rx) => loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped".into());
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ctrl) if ctrl.id == approval_id => break ctrl.decision,
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Decision::Deny,
            }
        },
        None => {
            if *access == AccessMode::FullAccess {
                Decision::Allow
            } else {
                Decision::Deny
            }
        }
    };

    emit(vec![Event::ApprovalResolved(approval_id)])?;

    match decision {
        Decision::Allow | Decision::Session => {
            let _ = master_file.write_all(b"y\r\n");
            let _ = master_file.flush();
        }
        _ => {
            let _ = master_file.write_all(b"n\r\n");
            let _ = master_file.flush();
        }
    }

    Ok(())
}

#[cfg(unix)]
fn handle_question(
    controls: &Option<mpsc::Receiver<Control>>,
    cancel: &Arc<AtomicBool>,
    master_file: &mut std::fs::File,
    emit: &mut impl FnMut(Vec<Event>) -> Result<(), String>,
    question_counter: &mut usize,
    menu: FreebuffMenu,
) -> Result<(), String> {
    *question_counter += 1;
    let question_id = format!("freebuff-question-{}", *question_counter);

    let item = QuestionItem {
        id: "item-0".into(),
        prompt: menu.question.clone(),
        multiple: menu.multiple,
        allow_custom: menu.options.is_empty(),
        options: menu
            .options
            .iter()
            .enumerate()
            .map(|(ix, label)| QuestionOption {
                id: ix.to_string(),
                label: label.clone(),
                description: String::new(),
            })
            .collect(),
    };

    let question = Question {
        id: question_id.clone(),
        title: "Freebuff Questions".into(),
        items: vec![item],
        auto_resolve_at: None,
    };

    emit(vec![Event::Question(question)])?;

    let decision = match controls {
        Some(rx) => loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped".into());
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ctrl) if ctrl.id == question_id => break ctrl.decision,
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Decision::Deny,
            }
        },
        None => Decision::Deny,
    };

    emit(vec![Event::QuestionResolved(question_id)])?;

    match decision {
        Decision::Answer(answers) => {
            let selected_answers = answers.first().cloned().unwrap_or_default();
            if menu.options.is_empty() {
                // Freeform open-ended text input
                if let Some(text) = selected_answers.first() {
                    master_file
                        .write_all(text.as_bytes())
                        .map_err(|e| e.to_string())?;
                    master_file.write_all(b"\r\n").map_err(|e| e.to_string())?;
                    master_file.flush().map_err(|e| e.to_string())?;
                    return Ok(());
                }
                let _ = master_file.write_all(b"\x1b");
                let _ = master_file.flush();
            } else if menu.multiple {
                // Multi-select checkboxes
                let mut cursor = menu.current_index;
                for (ix, opt) in menu.options.iter().enumerate() {
                    let should_be_checked = selected_answers
                        .iter()
                        .any(|ans| ans == opt || ans == &ix.to_string());
                    let is_checked = menu.checked.get(ix).copied().unwrap_or(false);
                    if should_be_checked != is_checked {
                        let diff = ix as isize - cursor as isize;
                        if diff > 0 {
                            for _ in 0..diff {
                                master_file
                                    .write_all(b"\x1b[B")
                                    .map_err(|e| e.to_string())?;
                                std::thread::sleep(Duration::from_millis(25));
                            }
                        } else if diff < 0 {
                            for _ in 0..(-diff) {
                                master_file
                                    .write_all(b"\x1b[A")
                                    .map_err(|e| e.to_string())?;
                                std::thread::sleep(Duration::from_millis(25));
                            }
                        }
                        cursor = ix;
                        master_file.write_all(b" ").map_err(|e| e.to_string())?;
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                master_file.write_all(b"\r\n").map_err(|e| e.to_string())?;
                master_file.flush().map_err(|e| e.to_string())?;
            } else {
                // Single-select radio
                if let Some(selected) = selected_answers.first() {
                    let target_opt = menu
                        .options
                        .iter()
                        .enumerate()
                        .find(|(ix, opt)| *opt == selected || ix.to_string() == *selected);
                    if let Some((target_idx, _)) = target_opt {
                        let diff = target_idx as isize - menu.current_index as isize;
                        if diff > 0 {
                            for _ in 0..diff {
                                master_file
                                    .write_all(b"\x1b[B")
                                    .map_err(|e| e.to_string())?;
                                std::thread::sleep(Duration::from_millis(30));
                            }
                        } else if diff < 0 {
                            for _ in 0..(-diff) {
                                master_file
                                    .write_all(b"\x1b[A")
                                    .map_err(|e| e.to_string())?;
                                std::thread::sleep(Duration::from_millis(30));
                            }
                        }
                        master_file.write_all(b"\r\n").map_err(|e| e.to_string())?;
                        master_file.flush().map_err(|e| e.to_string())?;
                        return Ok(());
                    }
                }
                let _ = master_file.write_all(b"\x1b");
                let _ = master_file.flush();
            }
        }
        _ => {
            let _ = master_file.write_all(b"\x1b");
            let _ = master_file.flush();
        }
    }

    Ok(())
}

#[cfg(not(unix))]
pub(super) fn run(
    _request: Request,
    _cancel: Arc<AtomicBool>,
    _controls: Option<mpsc::Receiver<Control>>,
    _probe: bool,
    _emit: impl FnMut(Vec<Event>) -> Result<(), String>,
) -> Result<Option<Value>, String> {
    Err("Freebuff PTY prototype is only supported on macOS and Linux".into())
}

#[derive(PartialEq, Eq)]
enum FreebuffState {
    WaitingReady,
    Streaming,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FreebuffMenu {
    pub end_offset: usize,
    pub question: String,
    pub options: Vec<String>,
    pub checked: Vec<bool>,
    pub multiple: bool,
    pub current_index: usize,
}

pub(crate) fn detect_question_menu(bytes: &[u8], offset: usize) -> Option<FreebuffMenu> {
    if offset >= bytes.len() {
        return None;
    }
    let slice = &bytes[offset..];
    let raw = String::from_utf8_lossy(slice);
    let re_ansi =
        regex::Regex::new(r"\x1b(?:[@-Z\\-_]|\[[0-?]*[ -/]*[@-~]|\].*?(?:\x07|\x1b\\))").ok()?;
    let stripped = re_ansi.replace_all(&raw, "");

    // Check for open-ended "Your answer:" text input
    if stripped.contains("Your answer:")
        && !stripped
            .to_lowercase()
            .contains("shopping for any of these")
    {
        let mut prompt = "Your answer:".to_string();
        for line in stripped.lines() {
            let cleaned = line.trim().trim_matches(|c| c == '│' || c == '┃').trim();
            if cleaned.is_empty()
                || cleaned.starts_with('╭')
                || cleaned.starts_with('╰')
                || cleaned.starts_with('┌')
                || cleaned.starts_with('└')
            {
                continue;
            }
            if !cleaned.contains("Your answer:")
                && !cleaned.contains("navigate")
                && !cleaned.contains("Some questions for you")
            {
                prompt = cleaned.to_string();
                break;
            }
        }
        return Some(FreebuffMenu {
            end_offset: bytes.len(),
            question: prompt,
            options: Vec::new(),
            checked: Vec::new(),
            multiple: false,
            current_index: 0,
        });
    }

    let has_nav = stripped.contains("navigate")
        || stripped.contains("Some questions for you")
        || (stripped.contains("enter") && stripped.contains("toggle"));
    if !has_nav
        || stripped
            .to_lowercase()
            .contains("shopping for any of these")
    {
        return None;
    }

    let is_multiple_hint =
        stripped.to_lowercase().contains("space") && stripped.to_lowercase().contains("toggle");

    let mut question: Option<String> = None;
    let mut options = Vec::new();
    let mut checked = Vec::new();
    let mut current_index = 0;
    let mut is_multiple = is_multiple_hint;

    let re_prompt = regex::Regex::new(r"^[▶▼▸▾►]\s*(.+)$").ok()?;
    let re_radio = regex::Regex::new(r"^(?:[▶▼▸▾►]\s*)?([●○])\s+(.+)$").ok()?;
    let re_box =
        regex::Regex::new(r"^(?:[▶▼▸▾►]\s*)?(?:\[([ xX✓✔])\]|([◻◽☑◼◾✔✓]))\s+(.+)$").ok()?;

    for line in stripped.lines() {
        let cleaned = line.trim().trim_matches(|c| c == '│' || c == '┃').trim();
        if cleaned.is_empty()
            || cleaned.starts_with('╭')
            || cleaned.starts_with('╰')
            || cleaned.starts_with('┌')
            || cleaned.starts_with('└')
            || cleaned.contains("↑↓")
            || cleaned.contains("navigate")
            || cleaned.contains("Some questions for you")
        {
            continue;
        }

        if let Some(cap) = re_box.captures(cleaned) {
            is_multiple = true;
            let m1 = cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let m2 = cap.get(2).map(|m| m.as_str()).unwrap_or("");
            let label = cap
                .get(3)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            let is_checked =
                matches!(m1, "x" | "X" | "✓" | "✔") || matches!(m2, "☑" | "◼" | "◾" | "✔" | "✓");
            if cleaned.starts_with('▶')
                || cleaned.starts_with('▼')
                || cleaned.starts_with('▸')
                || cleaned.starts_with('▾')
                || cleaned.starts_with('►')
            {
                current_index = options.len();
            }
            checked.push(is_checked);
            options.push(label);
            continue;
        }

        if let Some(cap) = re_radio.captures(cleaned) {
            let bullet = cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let label = cap
                .get(2)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            let is_active = bullet == "●"
                || cleaned.starts_with('▶')
                || cleaned.starts_with('▼')
                || cleaned.starts_with('▸')
                || cleaned.starts_with('▾')
                || cleaned.starts_with('►');
            if is_active {
                current_index = options.len();
            }
            checked.push(bullet == "●");
            options.push(label);
            continue;
        }

        if let Some(cap) = re_prompt.captures(cleaned) {
            question = Some(
                cap.get(1)
                    .map(|m| m.as_str().trim().to_string())
                    .unwrap_or_default(),
            );
        }
    }

    if question.is_none() && !options.is_empty() {
        question = Some("Please choose an option:".to_string());
    }

    if let (Some(q), false) = (question, options.is_empty()) {
        Some(FreebuffMenu {
            end_offset: bytes.len(),
            question: q,
            options,
            checked,
            multiple: is_multiple,
            current_index,
        })
    } else {
        None
    }
}

pub(crate) fn detect_approval_prompt(
    bytes: &[u8],
    offset: usize,
) -> Option<(usize, String, String)> {
    if offset >= bytes.len() {
        return None;
    }
    let slice = &bytes[offset..];
    let raw = String::from_utf8_lossy(slice);
    let re_ansi =
        regex::Regex::new(r"\x1b(?:[@-Z\\-_]|\[[0-?]*[ -/]*[@-~]|\].*?(?:\x07|\x1b\\))").ok()?;
    let stripped = re_ansi.replace_all(&raw, "");

    let re_yn =
        regex::Regex::new(r"(?i)([^\n│┌└╰╭]*?(?:\[y/n\]|\(y/n\)|\[y/N\])[^\n│┌└╰╭]*)").ok()?;
    if let Some(cap) = re_yn.captures(&stripped) {
        let question_line = cap.get(1)?.as_str().trim();
        let lower = question_line.to_lowercase();
        if lower.contains("shopping for any of these") || lower.contains("toggle · enter continue")
        {
            return None;
        }
        let title = if lower.contains("agent") || lower.contains("trust") {
            "Trust Repository Agents".to_string()
        } else if lower.contains("command")
            || lower.contains("run")
            || lower.contains("execute")
            || lower.contains("bash")
            || lower.contains("sh")
        {
            "Command Execution Approval".to_string()
        } else if lower.contains("edit") || lower.contains("write") || lower.contains("file") {
            "File Modification Approval".to_string()
        } else {
            "Action Approval Required".to_string()
        };
        return Some((bytes.len(), title, question_line.to_string()));
    }
    None
}

/// Lightweight virtual terminal screen grid for ANSI-accurate text extraction
pub(crate) struct ScreenGrid {
    pub rows: usize,
    pub cols: usize,
    pub grid: Vec<Vec<char>>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub pending_escape: String,
}

impl ScreenGrid {
    pub fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            grid: vec![vec![' '; cols]; rows],
            cursor_row: 0,
            cursor_col: 0,
            pending_escape: String::new(),
        }
    }

    pub fn feed(&mut self, text: &str) {
        let combined = if self.pending_escape.is_empty() {
            text.to_string()
        } else {
            let mut s = std::mem::take(&mut self.pending_escape);
            s.push_str(text);
            s
        };
        let chars: Vec<char> = combined.chars().collect();
        let mut i = 0;
        let n = chars.len();

        while i < n {
            let ch = chars[i];
            if ch == '\r' {
                self.cursor_col = 0;
                i += 1;
            } else if ch == '\n' {
                self.cursor_row = (self.cursor_row + 1).min(self.rows.saturating_sub(1));
                i += 1;
            } else if ch == '\x08' {
                self.cursor_col = self.cursor_col.saturating_sub(1);
                i += 1;
            } else if ch == '\x1b' {
                if i + 1 >= n {
                    self.pending_escape = chars[i..].iter().collect();
                    break;
                }
                if chars[i + 1] == '[' {
                    // CSI sequence
                    let mut j = i + 2;
                    while j < n && !(chars[j] >= '@' && chars[j] <= '~') {
                        j += 1;
                    }
                    if j >= n {
                        self.pending_escape = chars[i..].iter().collect();
                        break;
                    }
                    let mut j = i + 2;
                    while j < n && !(chars[j] >= '@' && chars[j] <= '~') {
                        j += 1;
                    }
                    if j < n {
                        let cmd = chars[j];
                        let param_str: String = chars[i + 2..j].iter().collect();
                        match cmd {
                            'H' | 'f' => {
                                let parts: Vec<&str> = param_str.split(';').collect();
                                let r = parts
                                    .first()
                                    .and_then(|s| s.parse::<usize>().ok())
                                    .unwrap_or(1);
                                let c = parts
                                    .get(1)
                                    .and_then(|s| s.parse::<usize>().ok())
                                    .unwrap_or(1);
                                self.cursor_row =
                                    r.saturating_sub(1).min(self.rows.saturating_sub(1));
                                self.cursor_col =
                                    c.saturating_sub(1).min(self.cols.saturating_sub(1));
                            }
                            'G' => {
                                let c = param_str.parse::<usize>().unwrap_or(1);
                                self.cursor_col =
                                    c.saturating_sub(1).min(self.cols.saturating_sub(1));
                            }
                            'K' => {
                                let mode = param_str.parse::<usize>().unwrap_or(0);
                                if mode == 0 {
                                    for c in self.cursor_col..self.cols {
                                        self.grid[self.cursor_row][c] = ' ';
                                    }
                                } else if mode == 1 {
                                    for c in 0..=self.cursor_col.min(self.cols.saturating_sub(1)) {
                                        self.grid[self.cursor_row][c] = ' ';
                                    }
                                } else if mode == 2 {
                                    for c in 0..self.cols {
                                        self.grid[self.cursor_row][c] = ' ';
                                    }
                                }
                            }
                            'J' => {
                                let mode = param_str.parse::<usize>().unwrap_or(0);
                                if mode == 2 || mode == 3 {
                                    for r in 0..self.rows {
                                        for c in 0..self.cols {
                                            self.grid[r][c] = ' ';
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        i = j + 1;
                    } else {
                        i = n;
                    }
                } else if chars[i + 1] == ']' {
                    // OSC sequence
                    let mut j = i + 2;
                    while j < n && chars[j] != '\x07' && chars[j] != '\x1b' {
                        j += 1;
                    }
                    if j >= n {
                        self.pending_escape = chars[i..].iter().collect();
                        break;
                    }
                    if chars[j] == '\x1b' && j + 1 < n && chars[j + 1] == '\\' {
                        j += 1;
                    }
                    i = j + 1;
                } else {
                    i += 2;
                }
            } else {
                if self.cursor_row < self.rows && self.cursor_col < self.cols && ch >= ' ' {
                    self.grid[self.cursor_row][self.cursor_col] = ch;
                    self.cursor_col += 1;
                    if self.cursor_col >= self.cols {
                        self.cursor_col = 0;
                        self.cursor_row = (self.cursor_row + 1).min(self.rows.saturating_sub(1));
                    }
                }
                i += 1;
            }
        }
    }

    #[cfg(test)]
    pub fn extract_thinking_text(&self, prompt_fragment: &str) -> String {
        let chat_rows = self.rows.min(27);
        let lines: Vec<String> = self.grid[..chat_rows]
            .iter()
            .map(|row| row.iter().collect::<String>().trim_end().to_string())
            .collect();

        let prompt_row = find_prompt_row(&lines, prompt_fragment);
        let prompt_row = match prompt_row {
            Some(r) => r,
            None => return String::new(),
        };

        let mut end_row = lines.len();
        for (r, l) in lines.iter().enumerate().skip(prompt_row + 1) {
            if l.contains("⎘ •") || l.contains("⎘  •") {
                end_row = r;
                break;
            }
        }

        let mut thinking_lines = Vec::new();
        let mut in_thinking = false;
        for raw_line in lines.iter().take(end_row).skip(prompt_row + 1) {
            let trimmed = raw_line.trim();
            if trimmed.starts_with("• Thinking") || trimmed.starts_with("• thinking") {
                in_thinking = true;
                let after = trimmed
                    .trim_start_matches("• Thinking")
                    .trim_start_matches("• thinking")
                    .trim();
                if !after.is_empty() {
                    thinking_lines.push(after);
                }
                continue;
            }
            if in_thinking {
                if raw_line.starts_with("    ")
                    || raw_line.starts_with("     ")
                    || trimmed.is_empty()
                {
                    if !trimmed.is_empty() {
                        thinking_lines.push(trimmed);
                    }
                } else {
                    in_thinking = false;
                }
            }
        }

        thinking_lines.join("\n")
    }

    #[cfg(test)]
    pub fn extract_assistant_text(&self, prompt_fragment: &str) -> String {
        let chat_rows = self.rows.min(27);
        let lines: Vec<String> = self.grid[..chat_rows]
            .iter()
            .map(|row| row.iter().collect::<String>().trim_end().to_string())
            .collect();

        let prompt_row = find_prompt_row(&lines, prompt_fragment);
        let prompt_row = match prompt_row {
            Some(r) => r,
            None => return String::new(),
        };

        let mut start_row = prompt_row + 1;

        for (r, line) in lines.iter().enumerate().skip(prompt_row + 1) {
            let l = line.trim();
            if l.contains("• Thinking") || l.contains("• thinking") {
                start_row = r + 1;
                while start_row < lines.len()
                    && (lines[start_row].starts_with("    ") || lines[start_row].trim().is_empty())
                {
                    start_row += 1;
                }
            }
        }

        let mut end_row = lines.len();
        for (r, l) in lines.iter().enumerate().skip(start_row) {
            if l.contains("⎘ •") || l.contains("⎘  •") {
                end_row = r;
                break;
            }
        }

        let text_lines: Vec<&str> = lines[start_row..end_row]
            .iter()
            .map(|l| l.trim())
            .filter(|l| {
                if l.is_empty() {
                    return false;
                }
                if l.starts_with('╭')
                    || l.starts_with('╰')
                    || l.starts_with('┌')
                    || l.starts_with('└')
                    || l.starts_with('■')
                    || l.starts_with("• List")
                    || l.starts_with("• Thinking")
                    || l.contains("Ad [Report")
                    || l.contains("dashboard.exa.ai")
                    || l.contains("coderabbit.ai")
                    || l.contains("appypie.com")
                    || l.contains("apps.apple.com")
                    || l.contains("quick question")
                    || l.contains("Shopping for any of these")
                    || l.contains("toggle · enter continue")
                    || l.contains("esc not now")
                {
                    return false;
                }
                !l.chars().all(|c| {
                    matches!(
                        c,
                        '─' | '│'
                            | '┌'
                            | '┐'
                            | '└'
                            | '┘'
                            | '╭'
                            | '╮'
                            | '╰'
                            | '╯'
                            | ' '
                            | '┃'
                    )
                })
            })
            .collect();

        text_lines.join("\n")
    }

    #[cfg(test)]
    pub fn is_completed(&self, prompt_fragment: &str) -> bool {
        let chat_rows = self.rows.min(27);
        let lines: Vec<String> = self.grid[..chat_rows]
            .iter()
            .map(|row| row.iter().collect::<String>())
            .collect();

        let prompt_row = find_prompt_row(&lines, prompt_fragment);
        let Some(prompt_row) = prompt_row else {
            return false;
        };

        lines[(prompt_row + 1)..]
            .iter()
            .any(|line| line.contains("⎘ •") || line.contains("⎘  •"))
    }
}
#[cfg(test)]
fn find_prompt_row(lines: &[String], prompt_fragment: &str) -> Option<usize> {
    let needle = prompt_fragment.trim();
    // If we have a prompt fragment, prefer finding the matching row with ⎘
    if !needle.is_empty() {
        for (r, l) in lines.iter().enumerate().rev() {
            if l.contains('⎘') && !l.contains("⎘ •") && !l.contains("⎘  •") && l.contains(needle)
            {
                return Some(r);
            }
        }
        // Fallback: check if the row immediately before or at ⎘ contains words from needle
        let first_word = needle.split_whitespace().next().unwrap_or("");
        if !first_word.is_empty() {
            for (r, l) in lines.iter().enumerate().rev() {
                if l.contains('⎘')
                    && !l.contains("⎘ •")
                    && !l.contains("⎘  •")
                    && l.contains(first_word)
                {
                    return Some(r);
                }
            }
        }
    }
    // Default fallback: return the latest prompt row
    for (r, l) in lines.iter().enumerate().rev() {
        if l.contains('⎘') && !l.contains("⎘ •") && !l.contains("⎘  •") {
            return Some(r);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_selection_matches_the_latest_prompt_or_attachment() {
        let messages = serde_json::json!([
            {"variant":"user", "content":"old"},
            {"variant":"user", "content":"", "textAttachments":[{"content":"current\nrequest"}]},
            {"variant":"ai", "blocks":[]}
        ]);
        assert!(chat_matches_prompt(&messages, "current\nrequest", 0));
        assert!(!chat_matches_prompt(&messages, "old", 0));
        assert!(!chat_matches_prompt(&messages, "other", 0));
        assert!(chat_matches_prompt(
            &serde_json::json!([{"variant":"user","content":"plain"}]),
            "plain",
            0
        ));
    }

    #[test]
    fn reopening_a_chat_does_not_accept_an_old_identical_prompt() {
        let mut messages = serde_json::json!([
            {"variant":"user", "content":"What marker did you read?"},
            {"variant":"ai", "isComplete":true, "blocks":[]}
        ]);
        let baseline = messages.as_array().unwrap().len();
        assert!(
            !chat_matches_prompt(&messages, "What marker did you read?", baseline),
            "a rewritten history file is not acceptance of the new turn"
        );
        messages
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"variant":"user","content":"What marker did you read?"}));
        assert!(chat_matches_prompt(
            &messages,
            "What marker did you read?",
            baseline
        ));
    }

    #[test]
    fn session_discovery_requires_a_new_prompt_written_by_the_launched_process() {
        let config = tempfile::tempdir().unwrap();
        let chats = config.path().join("projects/project/chats");
        let messages =
            serde_json::json!([{"variant":"user","content":"repeat"},{"variant":"ai","blocks":[]}]);
        for (id, pid) in [("chat-a", std::process::id()), ("chat-b", i32::MAX as u32)] {
            let path = chats.join(id);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("chat-messages.json"), messages.to_string()).unwrap();
            std::fs::write(
                path.join("log.jsonl"),
                serde_json::json!({"pid":pid,"msg":"startup"}).to_string(),
            )
            .unwrap();
        }
        let group = unsafe { libc::getpgrp() } as u32;
        let cwd = std::path::Path::new("/tmp/project");
        assert!(active_project_chat(
            config.path(),
            cwd,
            std::time::SystemTime::UNIX_EPOCH,
            "repeat",
            Some("chat-a"),
            2,
            group
        )
        .is_none());
        let mut next = messages;
        next.as_array_mut()
            .unwrap()
            .push(serde_json::json!({"variant":"user","content":"repeat"}));
        std::fs::write(chats.join("chat-a/chat-messages.json"), next.to_string()).unwrap();
        assert_eq!(
            active_project_chat(
                config.path(),
                cwd,
                std::time::SystemTime::UNIX_EPOCH,
                "repeat",
                Some("chat-a"),
                2,
                group
            )
            .as_deref(),
            Some("chat-a")
        );
        assert_eq!(
            active_project_chat(
                config.path(),
                cwd,
                std::time::SystemTime::UNIX_EPOCH,
                "repeat",
                None,
                0,
                group
            )
            .as_deref(),
            Some("chat-a"),
            "another CLI's identical prompt must never be selected"
        );
    }

    #[test]
    fn admission_retry_only_recognizes_current_owned_transport_failures() {
        let config = tempfile::tempdir().unwrap();
        let chat = config.path().join("projects/project/chats/chat-a");
        std::fs::create_dir_all(&chat).unwrap();
        let group = unsafe { libc::getpgrp() } as u32;
        let write = |pid, error| {
            std::fs::write(chat.join("log.jsonl"), serde_json::json!({"timestamp":chrono::Utc::now().to_rfc3339(),"pid":pid,"msg":"[freebuff-session] fetch failed; automatic retry stopped","data":{"error":error}}).to_string()).unwrap()
        };
        write(std::process::id(), "The operation timed out.");
        assert!(admission_transport_failed(
            config.path(),
            std::path::Path::new("/tmp/project"),
            "chat-a",
            std::time::SystemTime::UNIX_EPOCH,
            group
        ));
        assert!(!admission_transport_failed(
            config.path(),
            std::path::Path::new("/tmp/project"),
            "chat-a",
            std::time::SystemTime::now() + Duration::from_secs(1),
            group
        ));
        write(i32::MAX as u32, "The operation timed out.");
        assert!(!admission_transport_failed(
            config.path(),
            std::path::Path::new("/tmp/project"),
            "chat-a",
            std::time::SystemTime::UNIX_EPOCH,
            group
        ));
        write(std::process::id(), "Unauthorized");
        assert!(!admission_transport_failed(
            config.path(),
            std::path::Path::new("/tmp/project"),
            "chat-a",
            std::time::SystemTime::UNIX_EPOCH,
            group
        ));
    }
    #[test]
    fn snapshots_keep_thinking_tools_and_answers_ordered_without_duplicates() {
        let mut stream = ChatStream::default();
        let mut messages = serde_json::json!([
            {"variant":"user", "content":"old"},
            {"variant":"ai", "isComplete":true,"blocks":[{"type":"text","content":"old answer"}]},
            {"variant":"user", "content":"current"},
            {"variant":"ai", "blocks":[
                {"type":"text","textType":"reasoning","content":"Check café"},
                {"type":"tool","toolCallId":"read-1","toolName":"read","input":{}}
            ]}
        ]);
        let (events, complete) = stream.update(&messages, 3).unwrap();
        assert!(!complete);
        assert!(
            matches!(&events[..], [Event::Reasoning(text), Event::Tool(call)] if text == "Check café" && call.state == crate::tool::ToolState::Running)
        );
        assert!(stream.update(&messages, 3).unwrap().0.is_empty());
        messages[3]["blocks"][1]["output"] = serde_json::json!("found");
        messages[3]["blocks"].as_array_mut().unwrap().extend([
            serde_json::json!({"type":"text","textType":"reasoning","content":"Now test 🙂"}),
            serde_json::json!({"type":"text","textType":"text","content":"Fixed"}),
        ]);
        let (events, _) = stream.update(&messages, 3).unwrap();
        assert!(
            matches!(&events[..], [Event::Tool(call), Event::Reasoning(text), Event::Text(answer)] if call.output == "found" && call.state == crate::tool::ToolState::Completed && text == "Now test 🙂" && answer == "Fixed")
        );
        messages[3]["blocks"][3]["content"] = serde_json::json!("Fixed and verified");
        messages[3]["isComplete"] = serde_json::json!(true);
        let (events, complete) = stream.update(&messages, 3).unwrap();
        assert!(complete);
        assert!(matches!(&events[..], [Event::Text(text)] if text == " and verified"));
        assert!(stream.update(&messages, 3).unwrap().0.is_empty());
    }

    #[test]
    fn snapshots_do_not_drop_earlier_assistant_messages_between_polls() {
        let mut stream = ChatStream::default();
        let messages = serde_json::json!([
            {"variant":"ai","isComplete":true,"blocks":[{"type":"text","textType":"reasoning","content":"Investigate"}]},
            {"variant":"ai","isComplete":true,"blocks":[{"type":"text","textType":"text","content":"Done"}]}
        ]);
        let (events, complete) = stream.update(&messages, 0).unwrap();
        assert!(complete);
        assert!(
            matches!(&events[..], [Event::Reasoning(text), Event::Text(answer)] if text == "Investigate" && answer == "Done")
        );
    }

    #[test]
    fn completed_snapshot_errors_preserve_partial_answers_and_fail_the_turn() {
        let config = tempfile::tempdir().unwrap();
        let chat = config.path().join("projects/project/chats/chat-1");
        std::fs::create_dir_all(&chat).unwrap();
        // This is setError()'s real persisted shape: isComplete does not mean
        // success, and run-state/log receipts need not have arrived yet.
        let messages = serde_json::json!([
            {"variant":"ai","isComplete":true,"userError":"Old failure","blocks":[]},
            {"variant":"user","content":"current"},
            {"variant":"ai","isComplete":true,"userError":"Your free session ended before this message was processed.","blocks":[
                {"type":"text","textType":"reasoning","content":"Investigating"},
                {"type":"text","textType":"text","content":"Partial answer"}
            ]}
        ]);
        std::fs::write(chat.join("chat-messages.json"), messages.to_string()).unwrap();
        let mut received = Vec::new();
        let error = sync_freebuff_chat_events(
            config.path(),
            std::path::Path::new("/tmp/project"),
            Some("chat-1"),
            1,
            &mut ChatStream::default(),
            &mut |events| {
                received.extend(events);
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error.contains("Your free session ended"));
        assert!(!error.contains("Old failure"));
        assert!(
            matches!(&received[..], [Event::Reasoning(reasoning), Event::Text(answer)] if reasoning == "Investigating" && answer == "Partial answer")
        );
        assert!(!received.iter().any(|event| matches!(event, Event::Done)));

        let mut recovered = messages;
        recovered[2].as_object_mut().unwrap().remove("userError");
        std::fs::write(chat.join("chat-messages.json"), recovered.to_string()).unwrap();
        assert!(
            sync_freebuff_chat_events(
                config.path(),
                std::path::Path::new("/tmp/project"),
                Some("chat-1"),
                1,
                &mut ChatStream::default(),
                &mut |_| Ok(()),
            )
            .unwrap(),
            "an earlier turn's error must not fail a completed new response"
        );
    }

    #[test]
    fn explicit_error_messages_fail_without_requiring_a_runtime_receipt() {
        let config = tempfile::tempdir().unwrap();
        let chat = config.path().join("projects/project/chats/chat-1");
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(
            chat.join("chat-messages.json"),
            br#"[{"variant":"error","content":"Connection lost"}]"#,
        )
        .unwrap();
        assert_eq!(
            sync_freebuff_chat_events(
                config.path(),
                std::path::Path::new("/tmp/project"),
                Some("chat-1"),
                0,
                &mut ChatStream::default(),
                &mut |_| Ok(()),
            )
            .unwrap_err(),
            "Freebuff: Connection lost"
        );
    }

    #[test]
    fn resume_offsets_never_come_from_a_different_project() {
        let config = tempfile::tempdir().unwrap();
        let foreign = config.path().join("projects/foreign/chats/chat-1");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("chat-messages.json"), b"[{},{},{}]").unwrap();
        let cwd = std::path::Path::new("/tmp/project");
        assert_eq!(
            read_chat_message_count(config.path(), cwd, Some("chat-1")),
            0
        );
        let local = config.path().join("projects/project/chats/chat-1");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("chat-messages.json"), b"[{},{}]").unwrap();
        assert_eq!(
            read_chat_message_count(config.path(), cwd, Some("chat-1")),
            2
        );
        assert_eq!(read_chat_message_count(config.path(), cwd, None), 0);
    }

    #[test]
    fn a_child_exit_without_a_completed_response_is_an_error() {
        let source = tempfile::tempdir().unwrap();
        for binary in ["/usr/bin/true", "/usr/bin/false"] {
            let mut done = false;
            let result = run(
                Request {
                    kind: Kind::Freebuff,
                    binary: binary.into(),
                    cwd: std::env::temp_dir(),
                    prompt: "not sent to a provider".into(),
                    provider_id: None,
                    model: None,
                    settings: crate::agent::Settings {
                        environment: [(
                            "FREEBUFF_CONFIG_DIR".into(),
                            source.path().to_string_lossy().into_owned(),
                        )]
                        .into(),
                        ..Default::default()
                    },
                },
                Arc::new(AtomicBool::new(false)),
                None,
                false,
                |events| {
                    done |= events.iter().any(|event| matches!(event, Event::Done));
                    Ok(())
                },
            );
            assert!(
                result.is_err(),
                "a process exit alone is not a successful response"
            );
            assert!(!done);
        }
    }

    #[test]
    fn admission_panels_read_wrapped_details_and_current_redraws() {
        let mut grid = ScreenGrid::new(12, 120);
        grid.feed("\x1b[2;1H┌────────┐\x1b[3;1H│ Not enough hours for DeepSeek. │\x1b[4;1H│ Choose another model. │\x1b[5;1H│ Enter: choose another model  Esc: back to draft │\x1b[6;1H└────────┘");
        assert_eq!(
            session_admission(&grid),
            Some(SessionAdmission {
                action: "Enter: choose another model".into(),
                detail: "Not enough hours for DeepSeek. Choose another model.".into(),
            })
        );
        grid.feed("\x1b[2J\x1b[1;1HStarting your model session… Your message is saved.");
        assert_eq!(session_admission(&grid), None);
        grid.feed("\x1b[2J\x1b[1;1HNot enough hours for a model.\x1b[2;1HEnter: retry");
        assert_eq!(
            session_admission(&grid),
            None,
            "ordinary reply text is not an admission panel"
        );
    }

    #[test]
    fn admission_confirmation_uses_enter_and_decline_uses_escape() {
        use std::io::{Seek, SeekFrom};
        for (decision, expected, succeeds) in [
            (Decision::Allow, b"\r".as_slice(), true),
            (Decision::Deny, b"\x1b".as_slice(), false),
        ] {
            let mut terminal = tempfile::tempfile().unwrap();
            let (tx, rx) = mpsc::channel();
            tx.send(Control {
                id: "freebuff-approval-1".into(),
                decision,
            })
            .unwrap();
            let mut events = Vec::new();
            let result = handle_session_admission(
                &SessionAdmission {
                    action: "Enter: confirm and send".into(),
                    detail: "Uses 3 hours from your wallet.".into(),
                },
                &Some(rx),
                &Arc::new(AtomicBool::new(false)),
                &mut terminal,
                &mut |batch| {
                    events.extend(batch);
                    Ok(())
                },
                &mut 0,
            );
            assert_eq!(result.is_ok(), succeeds);
            assert!(
                matches!(&events[0], Event::Approval(a) if a.detail.contains("3 hours") && !a.can_remember)
            );
            assert!(matches!(&events[1], Event::ApprovalResolved(_)));
            terminal.seek(SeekFrom::Start(0)).unwrap();
            let mut bytes = Vec::new();
            terminal.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, expected);
        }
        let mut terminal = tempfile::tempfile().unwrap();
        let error = handle_session_admission(
            &SessionAdmission {
                action: "Enter: take over".into(),
                detail: "Already running elsewhere.".into(),
            },
            &None,
            &Arc::new(AtomicBool::new(false)),
            &mut terminal,
            &mut |_| panic!("must not auto-confirm"),
            &mut 0,
        )
        .unwrap_err();
        assert!(error.contains("requires session confirmation"));
        assert_eq!(terminal.metadata().unwrap().len(), 0);
    }

    #[test]
    fn admission_refusal_ends_pty_turn_before_a_chat_snapshot_exists() {
        use std::os::unix::fs::PermissionsExt;
        let source = tempfile::tempdir().unwrap();
        let binary = source.path().join("fake-freebuff");
        std::fs::write(&binary, "#!/bin/sh\nstty -echo\nprintf 'Enter a coding task'\nread -r prompt\nprintf '\\033[2J\\033[2;1H┌────────┐\\033[3;1H│ Not enough hours for DeepSeek. │\\033[4;1H│ Enter: choose another model  Esc: back to draft │\\033[5;1H└────────┘'\nsleep 30\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        let mut done = false;
        let result = run(
            Request {
                kind: Kind::Freebuff,
                binary,
                cwd: source.path().into(),
                prompt: "test prompt".into(),
                provider_id: None,
                model: None,
                settings: crate::agent::Settings {
                    environment: [(
                        "FREEBUFF_CONFIG_DIR".into(),
                        source.path().to_string_lossy().into_owned(),
                    )]
                    .into(),
                    ..Default::default()
                },
            },
            Arc::new(AtomicBool::new(false)),
            None,
            false,
            |events| {
                done |= events.iter().any(|event| matches!(event, Event::Done));
                Ok(())
            },
        );
        assert_eq!(
            result.unwrap_err(),
            "Freebuff: Not enough hours for DeepSeek."
        );
        assert!(!done);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn selected_catalog_effort_overrides_saved_settings_and_default_clears_it() {
        let mut settings = json!({"freebuffModelKey":"m-fast", "freebuffCatalogReasoningEfforts":{"m-fast":"high", "m-other":"low"}});
        apply_freebuff_effort_setting(&mut settings, Some("max"));
        assert_eq!(settings["freebuffCatalogReasoningEfforts"]["m-fast"], "max");
        assert_eq!(
            settings["freebuffCatalogReasoningEfforts"]["m-other"],
            "low"
        );
        apply_freebuff_effort_setting(&mut settings, None);
        assert!(settings["freebuffCatalogReasoningEfforts"]
            .get("m-fast")
            .is_none());
    }

    #[test]
    fn standard_model_is_pinned_without_migrating_to_fast_pricing() {
        for (id, key) in [
            ("deepseek-v4.1-flash", "m-8db1ccbba6"),
            ("deepseek-v4.1-flash-slow", "m-61c26317cc"),
            ("m-69307952f8", "m-69307952f8"),
        ] {
            let mut settings = serde_json::json!({"freebuffModelKey":"m-old"});
            apply_freebuff_model_setting(&mut settings, id);
            assert_eq!(settings["freebuffModelKey"], key);
            assert_eq!(settings["freebuffModel"], key);
        }
        let mut settings = serde_json::json!({"freebuffModelKey":"m-old"});
        apply_freebuff_model_setting(&mut settings, "deepseek-v4.1-flash-fast");
        assert_eq!(settings["freebuffModel"], "deepseek/deepseek-v4-flash-fast");
        assert!(settings.get("freebuffModelKey").is_none());
    }

    #[test]
    fn runtime_state_is_shared_by_equivalent_models_and_isolates_other_models() {
        let source = std::path::Path::new("/tmp/freebuff-test");
        assert_eq!(
            runtime_directory(source, Some("deepseek-v4.1-flash")),
            runtime_directory(source, Some("m-8db1ccbba6"))
        );
        assert_ne!(
            runtime_directory(source, Some("m-a")),
            runtime_directory(source, Some("m-b"))
        );
        assert_ne!(
            runtime_directory(source, Some("m-a")),
            runtime_directory(std::path::Path::new("/other-account"), Some("m-a"))
        );
    }

    #[test]
    fn expired_admissions_do_not_appear_reusable() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("freebuff-live-1.json"),
            br#"{"instanceId":"expired","expiresAt":1}"#,
        )
        .unwrap();
        std::fs::write(
            directory.path().join("freebuff-live-2.json"),
            b"partial JSON",
        )
        .unwrap();
        assert_eq!(live_admission(directory.path()), None);
    }

    #[test]
    fn private_config_preserves_admissions_and_serializes_turns() {
        use std::os::unix::fs::PermissionsExt;
        let source = tempfile::tempdir().unwrap();
        let original = br#"{"freebuffModel":"old","freebuffModelKey":"m-stale"}"#;
        std::fs::write(source.path().join("settings.json"), original).unwrap();
        std::fs::write(
            source.path().join("freebuff-live-1.json"),
            "foreign admission",
        )
        .unwrap();
        let request = Request {
            kind: Kind::Freebuff,
            binary: "/usr/bin/true".into(),
            cwd: source.path().into(),
            prompt: "test".into(),
            provider_id: None,
            model: Some("deepseek-v4.1-flash".into()),
            settings: crate::agent::Settings {
                environment: [(
                    "FREEBUFF_CONFIG_DIR".into(),
                    source.path().to_string_lossy().into_owned(),
                )]
                .into(),
                ..Default::default()
            },
        };
        let config = PrivateConfig::new(&request).unwrap();
        assert_eq!(
            std::fs::read(source.path().join("settings.json")).unwrap(),
            original
        );
        let settings: Value = serde_json::from_slice(
            &std::fs::read(config.directory.as_path().join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(settings["freebuffModel"], "m-8db1ccbba6");
        assert_eq!(settings["freebuffModelKey"], "m-8db1ccbba6");
        assert!(!config
            .directory
            .as_path()
            .join("freebuff-live-1.json")
            .exists());
        std::fs::write(
            config.directory.as_path().join("projects/history"),
            "retained",
        )
        .unwrap();
        assert_eq!(
            std::fs::read(source.path().join("projects/history")).unwrap(),
            b"retained"
        );
        assert_eq!(
            config
                .directory
                .as_path()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let temporary = config.directory.as_path().to_owned();
        std::fs::write(
            temporary.join("credentials.json"),
            br#"{"default":{"authToken":"old-fixture-account"}}"#,
        )
        .unwrap();
        let expiry = (crate::time::now_ms() as i64) + 60_000;
        std::fs::write(
            temporary.join("freebuff-live-999.json"),
            serde_json::to_vec(&serde_json::json!({"instanceId":"saved-hour","expiresAt":expiry}))
                .unwrap(),
        )
        .unwrap();
        drop(config);
        assert!(temporary.exists());
        let resumed = PrivateConfig::new(&request).unwrap();
        assert_eq!(resumed.directory, temporary);
        assert_eq!(
            std::fs::read(resumed.directory.join("credentials.json")).unwrap(),
            b"{}"
        );
        assert_eq!(
            live_admission(&resumed.directory),
            Some(("saved-hour".into(), expiry))
        );
        assert!(PrivateConfig::new(&request).is_err());
        assert!(source.path().join("projects/history").exists());
    }

    #[test]
    fn provider_error_receipt_ends_the_turn_instead_of_waiting_for_completion() {
        let config = tempfile::tempdir().unwrap();
        let chat = config.path().join("projects/project/chats/chat-1");
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(
            chat.join("chat-messages.json"),
            br#"[{"variant":"ai","blocks":[]}]"#,
        )
        .unwrap();
        std::fs::write(chat.join("run-state.json"), br#"{"output":{"type":"error","message":"This session is bound to a different model","statusCode":409}}"#).unwrap();
        std::fs::write(
            chat.join("log.jsonl"),
            format!(
                "{{\"timestamp\":\"{}\",\"msg\":\"Main prompt finished\"}}\n",
                chrono::Utc::now().to_rfc3339()
            ),
        )
        .unwrap();
        let mut stream = ChatStream {
            started: Some(std::time::SystemTime::UNIX_EPOCH),
            ..Default::default()
        };
        let error = sync_freebuff_chat_events(
            config.path(),
            std::path::Path::new("/tmp/project"),
            Some("chat-1"),
            0,
            &mut stream,
            &mut |_| Ok(()),
        )
        .unwrap_err();
        assert!(error.contains("bound to a different model"));
        std::fs::write(chat.join("log.jsonl"), format!("{{\"timestamp\":\"{}\",\"msg\":\"Main prompt finished\",\"data\":{{\"outputType\":\"lastMessage\"}}}}\n", chrono::Utc::now().to_rfc3339())).unwrap();
        assert!(!sync_freebuff_chat_events(config.path(), std::path::Path::new("/tmp/project"), Some("chat-1"), 0, &mut stream, &mut |_| Ok(())).unwrap(), "a successful completion log can arrive before its snapshot replaces the recovery placeholder");
        std::fs::write(chat.join("log.jsonl"), format!("{{\"timestamp\":\"{}\",\"msg\":\"[message-queue] Processing next message from queue\"}}\n", chrono::Utc::now().to_rfc3339())).unwrap();
        assert!(
            !sync_freebuff_chat_events(
                config.path(),
                std::path::Path::new("/tmp/project"),
                Some("chat-1"),
                0,
                &mut stream,
                &mut |_| Ok(())
            )
            .unwrap(),
            "the CLI's initial recovery placeholder is not a failure of this turn"
        );
        stream.started = Some(std::time::SystemTime::now() + Duration::from_secs(1));
        assert!(!sync_freebuff_chat_events(
            config.path(),
            std::path::Path::new("/tmp/project"),
            Some("chat-1"),
            0,
            &mut stream,
            &mut |_| Ok(())
        )
        .unwrap());
    }
    #[test]
    fn cleans_freebuff_virtual_terminal_grid() {
        let mut grid = ScreenGrid::new(40, 120);
        grid.feed("\x1b[14;3H[04:19 AM]\n   Hi? ⎘\n\n\x1b[17;3HHey! I'm Buffy, your coding agent. What can I help you with?\n\x1b[21;1H⎘ • 3s • △▽\n\x1b[28;1H╭── Ad [Report 1] ──╮");
        let extracted = grid.extract_assistant_text("Hi?");
        assert_eq!(
            extracted,
            "Hey! I'm Buffy, your coding agent. What can I help you with?"
        );
        assert!(grid.is_completed("Hi?"));
    }
    #[test]
    fn multiturn_does_not_prematurely_complete_from_prior_turn_badge() {
        let mut grid = ScreenGrid::new(40, 120);
        // Turn 1
        grid.feed("\x1b[1;1HHi ⎘\n\x1b[3;1HHey there!\n\x1b[5;1H⎘ • 2s • △▽\n");
        assert!(grid.is_completed("Hi"));
        assert_eq!(grid.extract_assistant_text("Hi"), "Hey there!");

        // Turn 2 in progress: prompt sent, but turn 2 completion badge not yet printed
        grid.feed("\x1b[7;1HRun cargo test ⎘\n\x1b[9;1H• Thinking\n    Checking tests...\n");
        // Must NOT report completed just because Turn 1's badge is on the screen!
        assert!(
            !grid.is_completed("Run cargo test"),
            "must not complete on prior turn badge"
        );
        assert_eq!(
            grid.extract_thinking_text("Run cargo test"),
            "Checking tests..."
        );
        assert_eq!(grid.extract_assistant_text("Run cargo test"), "");

        // Turn 2 finishes: badge printed AFTER turn 2 prompt
        grid.feed("\x1b[12;1HTests passed!\n\x1b[14;1H⎘ • 5s • △▽\n");
        assert!(
            grid.is_completed("Run cargo test"),
            "must complete when turn 2 badge appears"
        );
        assert_eq!(
            grid.extract_assistant_text("Run cargo test"),
            "Tests passed!"
        );
    }
    #[test]
    fn extracts_thinking_blocks_separately_from_assistant_prose() {
        let mut grid = ScreenGrid::new(40, 120);
        grid.feed("\x1b[1;1HCreate a file /tmp/test.txt ⎘\n\x1b[3;1H• Thinking\n    Let's check the directory.\n    Writing the file.\n\x1b[7;1HDone! The file was created.\n\x1b[9;1H⎘ • 2s • △▽");
        let thinking = grid.extract_thinking_text("Create a file /tmp/test.txt");
        assert_eq!(thinking, "Let's check the directory.\nWriting the file.");
        let assistant = grid.extract_assistant_text("Create a file /tmp/test.txt");
        assert_eq!(assistant, "Done! The file was created.");
    }

    #[test]
    fn detects_tool_and_agent_approvals_while_ignoring_marketing_surveys() {
        let agent_prompt = b"These run with your permissions.\nLoad and run these? [y/N]";
        let (end, title, detail) = detect_approval_prompt(agent_prompt, 0).unwrap();
        assert_eq!(end, agent_prompt.len());
        assert_eq!(title, "Command Execution Approval");
        assert_eq!(detail, "Load and run these? [y/N]");

        let trust_prompt = b"Trust repository agent files? [y/N]";
        let (_, title2, detail2) = detect_approval_prompt(trust_prompt, 0).unwrap();
        assert_eq!(title2, "Trust Repository Agents");
        assert_eq!(detail2, "Trust repository agent files? [y/N]");

        let cmd_prompt = b"Run command 'cargo check'? (y/n)";
        let (_, title3, detail3) = detect_approval_prompt(cmd_prompt, 0).unwrap();
        assert_eq!(title3, "Command Execution Approval");
        assert_eq!(detail3, "Run command 'cargo check'? (y/n)");

        let survey = b"Shopping for any of these in the next 3 months? 1-9 toggle \xc2\xb7 enter continue \xc2\xb7 esc not now";
        assert!(detect_approval_prompt(survey, 0).is_none());

        let normal = b"All done! No questions asked.";
        assert!(detect_approval_prompt(normal, 0).is_none());
    }

    #[test]
    #[cfg(unix)]
    fn handles_interactive_approval_allow_and_deny_round_trip() {
        use std::io::Seek;
        let mut tmp_file = tempfile::tempfile().unwrap();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut events = Vec::new();
        let mut counter = 0;

        let tx_allow = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let _ = tx_allow.send(Control {
                id: "freebuff-approval-1".into(),
                decision: Decision::Allow,
            });
        });

        handle_approval(
            &Some(rx),
            &cancel,
            &AccessMode::Supervised,
            &mut tmp_file,
            &mut |evs| {
                events.extend(evs);
                Ok(())
            },
            &mut counter,
            (
                "Command Execution Approval".into(),
                "Run 'cargo test'? (y/n)".into(),
            ),
        )
        .unwrap();

        assert_eq!(counter, 1);
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[0], Event::Approval(a) if a.id == "freebuff-approval-1"));
        assert!(matches!(&events[1], Event::ApprovalResolved(id) if id == "freebuff-approval-1"));

        tmp_file.seek(std::io::SeekFrom::Start(0)).unwrap();
        let mut written = Vec::new();
        tmp_file.read_to_end(&mut written).unwrap();
        assert_eq!(written, b"y\r\n");
    }

    #[test]
    fn detects_and_parses_single_choice_radio_question_menus() {
        let raw = b"\x1b[?2026h\xe2\x95\xad\xe2\x94\x80\xe2\x94\x80 Some questions for you \xe2\x94\x80\xe2\x94\x80\xe2\x95\xae\n\xe2\x94\x82 \xe2\x96\xb6 Which database driver should be configured? \xe2\x94\x82\n\xe2\x94\x82   \xe2\x97\x8f PostgreSQL (pg)                          \xe2\x94\x82\n\xe2\x94\x82   \xe2\x97\x8b SQLite (better-sqlite3)                  \xe2\x94\x82\n\xe2\x94\x82   \xe2\x97\x8b MySQL (mysql2)                           \xe2\x94\x82\n\xe2\x94\x82 \xe2\x86\x91\xe2\x86\x93 navigate \xc2\xb7 enter select                   \xe2\x94\x82\n\xe2\x95\xb0\xe2\x94\x80\xe2\x94\x80\xe2\x95\xaf\x1b[?2026l";
        let menu = detect_question_menu(raw, 0).unwrap();
        assert_eq!(menu.question, "Which database driver should be configured?");
        assert_eq!(
            menu.options,
            vec![
                "PostgreSQL (pg)",
                "SQLite (better-sqlite3)",
                "MySQL (mysql2)"
            ]
        );
        assert!(!menu.multiple);
        assert_eq!(menu.current_index, 0);
    }

    #[test]
    fn detects_and_parses_multi_select_checkbox_question_menus() {
        let raw = b"Some questions for you\n\xe2\x96\xb6 Select features to install:\n[ ] ESLint and Prettier\n[x] Tailwind CSS\n[ ] TypeScript strict mode\n[x] Docker compose setup\n\xe2\x86\x91\xe2\x86\x93 navigate \xc2\xb7 space toggle \xc2\xb7 enter submit";
        let menu = detect_question_menu(raw, 0).unwrap();
        assert_eq!(menu.question, "Select features to install:");
        assert_eq!(menu.options.len(), 4);
        assert!(menu.multiple);
        assert_eq!(menu.checked, vec![false, true, false, true]);
    }

    #[test]
    #[cfg(unix)]
    fn handles_question_menu_arrow_key_selection_round_trip() {
        use std::io::Seek;
        let mut tmp_file = tempfile::tempfile().unwrap();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut events = Vec::new();
        let mut counter = 0;

        let menu = FreebuffMenu {
            end_offset: 100,
            question: "Which database driver should be configured?".into(),
            options: vec![
                "PostgreSQL (pg)".into(),
                "SQLite (better-sqlite3)".into(),
                "MySQL (mysql2)".into(),
            ],
            checked: vec![true, false, false],
            multiple: false,
            current_index: 0,
        };

        let tx_ans = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let _ = tx_ans.send(Control {
                id: "freebuff-question-1".into(),
                decision: Decision::Answer(vec![vec!["SQLite (better-sqlite3)".into()]]),
            });
        });

        handle_question(
            &Some(rx),
            &cancel,
            &mut tmp_file,
            &mut |evs| {
                events.extend(evs);
                Ok(())
            },
            &mut counter,
            menu,
        )
        .unwrap();

        assert_eq!(counter, 1);
        assert_eq!(events.len(), 2);
        assert!(
            matches!(&events[0], Event::Question(q) if q.id == "freebuff-question-1" && q.items[0].options.len() == 3)
        );
        assert!(matches!(&events[1], Event::QuestionResolved(id) if id == "freebuff-question-1"));

        tmp_file.seek(std::io::SeekFrom::Start(0)).unwrap();
        let mut written = Vec::new();
        tmp_file.read_to_end(&mut written).unwrap();
        assert_eq!(written, b"\x1b[B\r\n");
    }

    #[test]
    #[cfg(unix)]
    fn handles_multi_select_checkbox_toggles_and_submit_round_trip() {
        use std::io::Seek;
        let mut tmp_file = tempfile::tempfile().unwrap();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut events = Vec::new();
        let mut counter = 0;

        let menu = FreebuffMenu {
            end_offset: 100,
            question: "Select features:".into(),
            options: vec!["ESLint".into(), "Tailwind".into(), "Docker".into()],
            checked: vec![false, true, false],
            multiple: true,
            current_index: 0,
        };

        let tx_ans = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let _ = tx_ans.send(Control {
                id: "freebuff-question-1".into(),
                decision: Decision::Answer(vec![vec!["ESLint".into()]]),
            });
        });

        handle_question(
            &Some(rx),
            &cancel,
            &mut tmp_file,
            &mut |evs| {
                events.extend(evs);
                Ok(())
            },
            &mut counter,
            menu,
        )
        .unwrap();

        assert_eq!(counter, 1);
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[0], Event::Question(q) if q.items[0].multiple));

        tmp_file.seek(std::io::SeekFrom::Start(0)).unwrap();
        let mut written = Vec::new();
        tmp_file.read_to_end(&mut written).unwrap();
        assert_eq!(written, b" \x1b[B \r\n");
    }

    #[test]
    #[cfg(unix)]
    fn handles_freeform_text_question_input_round_trip() {
        use std::io::Seek;
        let mut tmp_file = tempfile::tempfile().unwrap();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut events = Vec::new();
        let mut counter = 0;

        let menu = FreebuffMenu {
            end_offset: 50,
            question: "Please provide a commit message:".into(),
            options: Vec::new(),
            checked: Vec::new(),
            multiple: false,
            current_index: 0,
        };

        let tx_ans = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let _ = tx_ans.send(Control {
                id: "freebuff-question-1".into(),
                decision: Decision::Answer(vec![vec!["feat: initial commit".into()]]),
            });
        });

        handle_question(
            &Some(rx),
            &cancel,
            &mut tmp_file,
            &mut |evs| {
                events.extend(evs);
                Ok(())
            },
            &mut counter,
            menu,
        )
        .unwrap();

        assert_eq!(counter, 1);
        assert_eq!(events.len(), 2);
        assert!(
            matches!(&events[0], Event::Question(q) if q.items[0].allow_custom && q.items[0].options.is_empty())
        );
        assert!(matches!(&events[1], Event::QuestionResolved(id) if id == "freebuff-question-1"));

        tmp_file.seek(std::io::SeekFrom::Start(0)).unwrap();
        let mut written = Vec::new();
        tmp_file.read_to_end(&mut written).unwrap();
        assert_eq!(written, b"feat: initial commit\r\n");
    }
}
