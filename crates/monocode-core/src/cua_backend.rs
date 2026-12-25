//! Cua driver backend for computer use: a persistent MCP stdio client
//! for TryCUA's `cua-driver mcp` server (open-source Rust driver).
//!
//! MonoCode's native backend drives accessibility directly (precise node
//! addressing, but slow tree walks and macOS-only). The Cua backend is
//! the fast path for actions: screenshots, clicks, typing, keys, scroll
//! and drags go over one long-lived MCP session (no per-action process
//! spawns), while inspect/node resolution stays native. Any Cua error
//! falls back to the native driver for that action.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CuBackend {
    #[default]
    Native,
    Cua,
}

pub fn backend_path(root: &Path) -> PathBuf {
    root.join("security").join("cu-backend.json")
}

pub fn load_backend(root: &Path) -> CuBackend {
    std::fs::read_to_string(backend_path(root))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| match value["backend"].as_str() {
            Some("cua") => Some(CuBackend::Cua),
            _ => None,
        })
        .unwrap_or_default()
}

pub fn save_backend(root: &Path, backend: CuBackend) -> Result<(), String> {
    let path = backend_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let text = serde_json::to_string_pretty(&json!({
        "backend": if backend == CuBackend::Cua { "cua" } else { "native" }
    }))
    .map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Persistent `cua-driver mcp` session (one spawn, many tool calls).
pub struct CuaClient {
    child: Child,
    daemon: Option<Child>,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: i64,
    started: bool,
    /// Last pointer position we drove to (for drag/scroll origins).
    pub last_x: f64,
    pub last_y: f64,
}

const SESSION_LABEL: &str = "monocode";

impl CuaClient {
    pub fn spawn(binary: &Path) -> Result<Self, String> {
        // Embedded mode (official cua-driver embedding contract): the
        // daemon runs as a direct child and stays in MonoCode's TCC
        // responsibility chain — MonoCode's own Accessibility/Screen
        // Recording grants answer for it; no second permission prompt.
        let socket = std::env::temp_dir().join(format!("monocode-cua-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let mut daemon_cmd = Command::new(binary);
        daemon_cmd
            .args(["serve", "--embedded", "--socket"])
            .arg(&socket)
            .env("CUA_DRIVER_EMBEDDED", "1")
            .env("CUA_DRIVER_HOST_BUNDLE_ID", host_bundle_id())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::process::isolate(&mut daemon_cmd);
        let mut daemon = daemon_cmd
            .spawn()
            .map_err(|e| format!("cua-driver serve: {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !socket.exists() {
            if Instant::now() >= deadline {
                let _ = daemon.kill();
                return Err("cua-driver daemon did not open its socket".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut command = Command::new(binary);
        command
            .args(["mcp", "--embedded", "--socket"])
            .arg(&socket)
            .env("CUA_DRIVER_EMBEDDED", "1")
            .env("CUA_DRIVER_HOST_BUNDLE_ID", host_bundle_id())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::process::isolate(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| format!("cua-driver mcp: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("cua stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("cua stdout unavailable")?;
        let (tx, rx) = std::sync::mpsc::sync_channel::<String>(64);
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            daemon: Some(daemon),
            stdin,
            lines: rx,
            next_id: 0,
            started: false,
            last_x: 0.0,
            last_y: 0.0,
        };
        client.request(
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
            Duration::from_secs(15),
        )?;
        let _ = writeln!(
            client.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}})
        );
        let _ = client.stdin.flush();
        Ok(client)
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let wire = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{wire}").map_err(|e| format!("cua write: {e}"))?;
        self.stdin.flush().map_err(|e| format!("cua write: {e}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(format!("cua-driver {method} timed out"));
            }
            match self.lines.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if value["id"] != id {
                        continue; // notifications and stragglers
                    }
                    if let Some(error) = value.get("error") {
                        return Err(error["message"]
                            .as_str()
                            .unwrap_or("cua-driver error")
                            .to_string());
                    }
                    return Ok(value["result"].clone());
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("cua-driver exited unexpectedly".into());
                }
            }
        }
    }

    /// One MCP tool call on the shared `monocode` session.
    pub fn call(&mut self, tool: &str, mut arguments: Value) -> Result<Value, String> {
        if !self.started {
            // Best-effort lifecycle session; ordinary actions may also
            // create it implicitly when they carry the label.
            let _ = self.request(
                "tools/call",
                json!({"name": "start_session", "arguments": {"session": SESSION_LABEL}}),
                Duration::from_secs(15),
            );
            self.started = true;
        }
        arguments["session"] = json!(SESSION_LABEL);
        let result = self.request(
            "tools/call",
            json!({"name": tool, "arguments": arguments}),
            Duration::from_secs(30),
        )?;
        if result["isError"].as_bool() == Some(true) {
            let text = result["content"]
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .find_map(|item| item["text"].as_str().map(str::to_string))
                })
                .unwrap_or_else(|| "cua-driver tool error".to_string());
            return Err(text);
        }
        Ok(result)
    }
}

impl Drop for CuaClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
        }
    }
}

/// CFBundleIdentifier of the containing app bundle (advisory label the
/// embedded daemon echoes; trust comes from the responsibility chain).
fn host_bundle_id() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(plist) = exe
            .parent()
            .and_then(|macos| macos.parent())
            .map(|contents| contents.join("Info.plist"))
        {
            if let Ok(text) = std::fs::read_to_string(&plist) {
                if let Some(ix) = text.find("CFBundleIdentifier") {
                    let rest = &text[ix..];
                    if let Some(start) = rest.find("<string>") {
                        let value = &rest[start + "<string>".len()..];
                        if let Some(end) = value.find('<') {
                            return value[..end].trim().to_string();
                        }
                    }
                }
            }
        }
    }
    "dev.usemono.gpui.preview".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_cua(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("monocode-cua-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-cua-driver");
        std::fs::write(
            &script,
            "#!/bin/sh\ncase \"$*\" in *serve*) prev=\"\"; for a in \"$@\"; do if [ \"$prev\" = \"--socket\" ]; then : > \"$a\"; fi; prev=\"$a\"; done; cat >/dev/null; exit 0;; esac\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *initialize*) echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":1}}' ;;\n    *\\\"name\\\":\\\"click\\\"*) echo '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"clicked\"}]}}' ;;\n    *\\\"name\\\":\\\"start_session\\\"*) echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}' ;;\n    *tools/call*) echo '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}' ;;\n  esac\ndone\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    }

    #[test]
    fn client_spawns_and_calls_tools() {
        let binary = fake_cua("call");
        let mut client = CuaClient::spawn(&binary).unwrap();
        let result = client.call("click", json!({"x": 1, "y": 2})).unwrap();
        assert_eq!(result["content"][0]["text"], "clicked");
    }

    #[test]
    fn backend_persistence_defaults_native() {
        let dir = std::env::temp_dir().join(format!("monocode-cu-backend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_backend(&dir), CuBackend::Native);
        save_backend(&dir, CuBackend::Cua).unwrap();
        assert_eq!(load_backend(&dir), CuBackend::Cua);
        save_backend(&dir, CuBackend::Native).unwrap();
        assert_eq!(load_backend(&dir), CuBackend::Native);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
