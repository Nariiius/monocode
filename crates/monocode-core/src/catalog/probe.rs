//! Explicit model probe backend using OMP configured binary JSON mode.
//! Reference: `packages/coding-agent/src/cli/models-cli.ts` in OMP.
//! Exact selected model only, 20s timeout, account/env inherited, never `--apply`,
//! never automatic probes or live checks in tests.

use crate::{
    process,
    provider::{self, Kind},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufReader, Read},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

const PROBE_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Result for an individual model tested during a probe run.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelCheckItem {
    pub provider: String,
    pub id: String,
    pub selector: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    pub ok: bool,
    #[serde(rename = "latencyMs")]
    pub latency_ms: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default, rename = "errorStatus")]
    pub error_status: Option<u16>,
}

/// Structured probe response from `omp models probe <pattern> --json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelCheckResponse {
    pub probed: usize,
    #[serde(default)]
    pub working: Vec<ModelCheckItem>,
    #[serde(default)]
    pub failed: Vec<ModelCheckItem>,
    #[serde(default)]
    pub applied: bool,
}

/// Parse raw CLI JSON probe response.
pub fn parse_probe_json(text: &str) -> Result<ModelCheckResponse, String> {
    let start = text
        .find(['{', '['])
        .ok_or_else(|| "Provider returned no JSON probe output".to_string())?;
    serde_json::from_str::<ModelCheckResponse>(&text[start..])
        .map_err(|e| format!("Invalid model probe response: {e}"))
}

/// Run an arbitrary command with output capture, timeout, and cancellation.
/// Terminates the child process on timeout or when cancellation is requested.
pub fn run_probe_command(
    command: &mut Command,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<ModelCheckResponse, String> {
    parse_probe_json(&capture_command(command, timeout, cancel)?)
}

fn capture_command(
    command: &mut Command,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<String, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::isolate(command);

    let mut child = command
        .spawn()
        .map_err(|e| format!("Failed to spawn probe process: {e}"))?;
    let _registration = process::register(child.id());

    let stdout = child.stdout.take().ok_or("Failed to open child stdout")?;
    let (tx, rx) = mpsc::sync_channel(1);

    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut bytes = Vec::new();
        let result = reader
            .by_ref()
            .take((PROBE_OUTPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes);
        let _ = tx.send(result.map(|_| bytes));
    });

    let start = Instant::now();
    let mut probe_bytes: Option<Result<Vec<u8>, std::io::Error>> = None;

    while start.elapsed() < timeout {
        if let Some(c) = &cancel {
            if c.load(Ordering::Relaxed) {
                process::terminate(&mut child);
                drop(rx);
                let _ = reader.join();
                return Err("Model check cancelled".to_string());
            }
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(res) => {
                probe_bytes = Some(res);
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    process::terminate(&mut child);
    drop(rx);
    let _ = reader.join();

    let bytes = match probe_bytes {
        Some(Ok(bytes)) => bytes,
        Some(Err(err)) => return Err(format!("Failed to read probe process output: {err}")),
        None => {
            return Err(format!(
                "Model check timed out after {}s",
                timeout.as_secs()
            ));
        }
    };

    if bytes.len() > PROBE_OUTPUT_BYTES {
        return Err("Model probe output exceeded limit".to_string());
    }

    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Explicit model check for a selected model.
///
/// Only supported for OMP configured binary. Other harnesses return an unsupported error.
/// Exact selected model only, 20s timeout, account/env inherited, never `--apply`.
/// Live checks in tests are strictly forbidden.
pub fn check_model(
    kind: Kind,
    model_selector: &str,
    account: &crate::accounts::Profile,
) -> Result<ModelCheckResponse, String> {
    check_model_with_cancel(kind, model_selector, account, Duration::from_secs(20), None)
}

/// Explicit model check with caller-provided timeout and optional cancel flag.
pub fn check_model_with_cancel(
    kind: Kind,
    model_selector: &str,
    account: &crate::accounts::Profile,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<ModelCheckResponse, String> {
    if kind != Kind::Omp {
        return Err(format!(
            "Model check is unsupported for provider '{}'. Only OMP supports configured binary probe mode.",
            kind.label()
        ));
    }

    if cfg!(test) {
        return Err("Live model checks are disabled in test mode".to_string());
    }

    let binary =
        provider::resolve(kind).ok_or_else(|| format!("{} CLI not installed", kind.label()))?;
    // OMP's pattern matcher is substring-based. Validate a read-only listing
    // before issuing the paid request, so "model" cannot probe "model-1m" too.
    let mut listing = Command::new(&binary);
    crate::scm::shell::apply_gui_env(&mut listing);
    account.apply(kind, &mut listing)?;
    listing.args(["models", "list", model_selector, "--json"]);
    let text = capture_command(&mut listing, timeout, cancel.clone())?;
    let catalog: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Invalid model listing: {e}"))?;
    ensure_single_model(&catalog, model_selector)?;
    let mut command = Command::new(binary);
    crate::scm::shell::apply_gui_env(&mut command);
    account.apply(kind, &mut command)?;

    let timeout_secs = timeout.as_secs().max(1).to_string();
    // Reference: omp models probe <pattern> --json --timeout <seconds>
    // NEVER pass --apply!
    command.args([
        "models",
        "probe",
        model_selector,
        "--json",
        "--timeout",
        &timeout_secs,
    ]);

    let response = run_probe_command(&mut command, timeout, cancel)?;
    if response.probed != 1
        || response
            .working
            .iter()
            .chain(&response.failed)
            .any(|item| !item.selector.eq_ignore_ascii_case(model_selector))
    {
        return Err("OMP returned a check for a different model; no result was accepted".into());
    }
    Ok(response)
}

fn ensure_single_model(catalog: &serde_json::Value, selector: &str) -> Result<(), String> {
    let models = catalog
        .get("models")
        .unwrap_or(catalog)
        .as_array()
        .ok_or("OMP did not return a model list")?;
    if models.len() != 1 {
        return Err(
            "OMP's model filter is ambiguous or unavailable; refusing to probe multiple models"
                .into(),
        );
    }
    let model = &models[0];
    let identity = model["selector"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "{}/{}",
                model["provider"].as_str().unwrap_or(""),
                model["id"].as_str().unwrap_or("")
            )
        });
    if !identity.eq_ignore_ascii_case(selector) {
        return Err("OMP resolved a different model; the check was not sent".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambiguous_substring_and_wrong_model_are_refused_before_a_paid_probe() {
        let one = serde_json::json!({"models":[{"provider":"google","id":"flash","selector":"google/flash"}]});
        assert!(ensure_single_model(&one, "google/flash").is_ok());
        assert!(ensure_single_model(&one, "google/pro").is_err());
        let many = serde_json::json!({"models":[{"selector":"google/flash"},{"selector":"google/flash-1m"}]});
        assert!(ensure_single_model(&many, "google/flash").is_err());
    }

    #[test]
    fn parse_successful_probe_json() {
        let raw = r#"{
            "probed": 1,
            "working": [{
                "provider": "anthropic",
                "id": "claude-3-5-sonnet",
                "selector": "anthropic/claude-3-5-sonnet",
                "name": "Claude 3.5 Sonnet",
                "account": "default",
                "ok": true,
                "latencyMs": 850
            }],
            "failed": [],
            "applied": false
        }"#;

        let res = parse_probe_json(raw).expect("parsed");
        assert_eq!(res.probed, 1);
        assert_eq!(res.working.len(), 1);
        assert!(res.failed.is_empty());
        assert!(!res.applied);
        assert_eq!(res.working[0].selector, "anthropic/claude-3-5-sonnet");
        assert_eq!(res.working[0].latency_ms, 850);
        assert!(res.working[0].ok);
    }

    #[test]
    fn parse_failed_probe_json() {
        let raw = r#"{
            "probed": 1,
            "working": [],
            "failed": [{
                "provider": "openai",
                "id": "gpt-4o",
                "selector": "openai/gpt-4o",
                "name": "GPT-4o",
                "ok": false,
                "latencyMs": 1200,
                "error": "HTTP 401: Invalid API key",
                "errorStatus": 401
            }],
            "applied": false
        }"#;

        let res = parse_probe_json(raw).expect("parsed");
        assert_eq!(res.probed, 1);
        assert!(res.working.is_empty());
        assert_eq!(res.failed.len(), 1);
        assert!(!res.failed[0].ok);
        assert_eq!(res.failed[0].error_status, Some(401));
        assert_eq!(
            res.failed[0].error.as_deref(),
            Some("HTTP 401: Invalid API key")
        );
    }

    #[test]
    fn non_omp_harness_returns_unsupported() {
        let account = crate::accounts::Profile::default();
        let res = check_model_with_cancel(
            Kind::Claude,
            "claude-3-5-sonnet",
            &account,
            Duration::from_secs(20),
            None,
        );
        assert!(res.is_err());
        let err = res.err().unwrap();
        assert!(err.contains("unsupported"), "err: {err}");
    }

    #[test]
    fn omp_live_check_disabled_in_test_mode() {
        let account = crate::accounts::Profile::default();
        let res = check_model(Kind::Omp, "openai/gpt-4o", &account);
        assert!(res.is_err());
        assert!(res.err().unwrap().contains("disabled in test mode"));
    }

    #[test]
    fn mock_process_json_execution() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            r#"echo '{"probed":1,"working":[{"provider":"openai","id":"gpt-4o","selector":"openai/gpt-4o","name":"GPT-4o","ok":true,"latencyMs":350}],"failed":[],"applied":false}'"#,
        ]);

        let res =
            run_probe_command(&mut cmd, Duration::from_secs(5), None).expect("mock probe success");
        assert_eq!(res.probed, 1);
        assert_eq!(res.working[0].latency_ms, 350);
    }

    #[test]
    fn mock_process_error_handling() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'Internal Server Error' >&2; exit 1"]);

        let res = run_probe_command(&mut cmd, Duration::from_secs(5), None);
        assert!(res.is_err());
    }

    #[test]
    fn mock_process_timeout_handling() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 5; echo '{}'"]);

        let res = run_probe_command(&mut cmd, Duration::from_millis(100), None);
        assert!(res.is_err());
        let err = res.err().unwrap();
        assert!(
            err.contains("timed out"),
            "expected timeout error, got {err}"
        );
    }

    #[test]
    fn mock_process_cancellation() {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_clone = cancel.clone();

        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 5; echo '{}'"]);

        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            cancel_clone.store(true, Ordering::Relaxed);
        });

        let res = run_probe_command(&mut cmd, Duration::from_secs(5), Some(cancel));
        assert!(res.is_err());
        let err = res.err().unwrap();
        assert!(
            err.contains("cancelled"),
            "expected cancelled error, got {err}"
        );
    }
}
