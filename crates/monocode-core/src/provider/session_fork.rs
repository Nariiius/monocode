//! Fork provider state without sending a prompt or reverting the source.
use super::*;
#[derive(Clone, Debug)]
pub struct ForkBinding {
    pub provider_id: String,
    pub external_session: Option<crate::session_discovery::Binding>,
}
pub fn supports_session_fork(kind: Kind) -> bool {
    matches!(kind, Kind::Omp | Kind::Pi | Kind::Codex | Kind::OpenCode)
}
fn confirmed_binding(
    request: &Request,
    child: &str,
    resume: Option<&str>,
) -> Result<ForkBinding, String> {
    if child.trim().is_empty() || request.provider_id.as_deref() == Some(child) {
        return Err("Provider did not confirm a new session identity".into());
    }
    let external_session = request
        .settings
        .external_session
        .clone()
        .map(|mut binding| {
            binding.session_id = child.into();
            binding.resume_id = resume.unwrap_or(child).into();
            binding.resumable = true;
            binding
        });
    Ok(ForkBinding {
        provider_id: child.into(),
        external_session,
    })
}
pub fn fork_session(request: Request) -> Result<ForkBinding, String> {
    if !supports_session_fork(request.kind) || request.settings.text_only {
        return Err("This harness supports copied context instead of native session forks".into());
    }
    let source = request
        .provider_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No saved provider session to fork")?;
    if request.kind == Kind::OpenCode {
        let child = opencode::fork_session(&request)?;
        return confirmed_binding(&request, &child, None);
    }
    parked::discard_session(&request);
    let mut command = Command::new(&request.binary);
    crate::scm::shell::apply_gui_env(&mut command);
    command.envs(&request.settings.environment);
    request.settings.account.apply(request.kind, &mut command)?;
    if let Some(binding) = &request.settings.external_session {
        command.envs(binding.environment());
        if request.kind == Kind::Omp {
            command.env_remove("OMP_PROFILE");
        }
    }
    if request.kind == Kind::Codex {
        command.arg("app-server");
    } else {
        pi::configure(&mut command, &request, false);
    }
    command
        .current_dir(&request.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process::isolate(&mut command);
    let mut wire = parked::Wire::spawn(&mut command, &request)?;
    let mut rpc = rewind::Rpc {
        wire: &mut wire,
        serial: 400,
        pi: request.kind.is_pi(),
    };
    let mut call =
        |method: &str, params: Value| rpc.call_bounded(method, params).map_err(|e| e.to_string());
    if request.kind.is_pi() {
        let harness = request.kind.label();
        let before = call("get_state", json!({}))?;
        let expected = request
            .settings
            .external_session
            .as_ref()
            .map(|b| b.session_id.as_str())
            .unwrap_or(source);
        if before["sessionId"].as_str() != Some(expected) {
            return Err(format!(
                "{harness} resumed a different source; no fork was committed"
            ));
        }
        require_settled_omp_snapshot(&before)?;
        // Pi's fork selects a prompt; clone preserves the current leaf. OMP's
        // fork without an entry ID clones its settled current session.
        let method = if request.kind == Kind::Pi {
            "clone"
        } else {
            "fork"
        };
        let fork = call(method, json!({}))?;
        if fork["cancelled"] == true {
            return Err(format!("{harness} cancelled the session fork"));
        }
        let after = call("get_state", json!({}))?;
        let child = after["sessionId"]
            .as_str()
            .ok_or_else(|| format!("{harness} did not expose the forked session ID"))?;
        let file = after["sessionFile"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| format!("{harness} did not expose the forked session file"))?;
        if before["sessionFile"].as_str() == Some(file) || !Path::new(file).is_absolute() {
            return Err(format!("{harness} did not create a different session file"));
        }
        return confirmed_binding(&request, child, Some(file));
    }
    call(
        "initialize",
        json!({"clientInfo":{"name":"monocode_native","title":"Monocode Native","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}),
    )?;
    write_json(&mut rpc.wire.stdin, json!({"method":"initialized"}))?;
    let fork = rpc
        .call_bounded("thread/fork", json!({"threadId":source,"cwd":request.cwd}))
        .map_err(|e| e.to_string())?;
    let child = fork["thread"]["id"]
        .as_str()
        .ok_or("Codex did not confirm the forked thread ID")?;
    confirmed_binding(&request, child, None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cannot_reuse_source_binding_or_empty_id() {
        let req = Request {
            kind: Kind::Omp,
            binary: "unused".into(),
            cwd: "/project".into(),
            prompt: String::new(),
            provider_id: Some("source".into()),
            model: None,
            settings: Settings::default(),
        };
        assert!(confirmed_binding(&req, "source", None).is_err());
        assert!(confirmed_binding(&req, "", None).is_err());
        assert_eq!(
            confirmed_binding(&req, "child", None).unwrap().provider_id,
            "child"
        );
    }
    #[test]
    fn imported_copy_retains_account_root_but_not_source_session() {
        let settings = Settings {
            external_session: Some(crate::session_discovery::Binding {
                source: crate::session_discovery::Source {
                    harness: "omp".into(),
                    root: "/isolated/account".into(),
                    account: "account".into(),
                    label: "OMP".into(),
                },
                session_id: "source".into(),
                resume_id: "/isolated/account/source.jsonl".into(),
                resumable: true,
            }),
            ..Default::default()
        };
        let req = Request {
            kind: Kind::Omp,
            binary: "unused".into(),
            cwd: "/project".into(),
            prompt: String::new(),
            provider_id: Some("source".into()),
            model: None,
            settings,
        };
        let result = confirmed_binding(&req, "child", Some("/isolated/account/child.jsonl"))
            .unwrap()
            .external_session
            .unwrap();
        assert_eq!(result.source, req.settings.external_session.unwrap().source);
        assert_eq!(result.session_id, "child");
        assert_eq!(result.resume_id, "/isolated/account/child.jsonl");
    }
}

#[cfg(all(test, unix))]
mod wire_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture(kind: Kind, cancelled: bool) -> (tempfile::TempDir, Request) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mock-provider");
        let code = format!(
            r#"#!/usr/bin/env python3
import json,sys
forked=False
for line in sys.stdin:
 r=json.loads(line)
 method=r.get('type',r.get('method'))
 if method=='initialized': continue
 if method=='initialize': data={{}}
 elif method=='get_state': data={{'sessionId':'child' if forked else 'source','sessionFile':'/tmp/child.jsonl' if forked else '/tmp/source.jsonl','isStreaming':False}}
 elif method in ('fork','clone'):
  assert method == '{fork_method}'
  forked=True
  data={{'cancelled':{cancelled}}}
 elif method=='thread/fork':
  assert r['params']['threadId']=='source'
  data={{'thread':{{'id':'codex-child'}}}}
 else: raise RuntimeError('Unexpected method '+str(method))
 if 'type' in r: result={{'type':'response','id':r['id'],'success':True,'data':data}}
 else: result={{'id':r['id'],'result':data}}
 print(json.dumps(result),flush=True)
"#,
            cancelled = if cancelled { "True" } else { "False" },
            fork_method = if kind == Kind::Pi { "clone" } else { "fork" }
        );
        std::fs::write(&path, code).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let request = Request {
            kind,
            binary: path,
            cwd: dir.path().into(),
            prompt: String::new(),
            provider_id: Some("source".into()),
            model: None,
            settings: Settings::default(),
        };
        (dir, request)
    }
    #[test]
    fn omp_pi_and_codex_confirm_fresh_native_bindings_without_sending_prompts() {
        for kind in [Kind::Omp, Kind::Pi, Kind::Codex] {
            let (_dir, request) = fixture(kind, false);
            let result = fork_session(request).unwrap();
            assert_eq!(
                result.provider_id,
                if kind.is_pi() { "child" } else { "codex-child" }
            );
        }
    }
    #[test]
    fn cancelled_fork_never_commits_a_binding() {
        for kind in [Kind::Omp, Kind::Pi] {
            let (_dir, request) = fixture(kind, true);
            assert!(fork_session(request).unwrap_err().contains("cancelled"));
        }
    }
}

/// Provider-confirmed todo snapshots/edits on a settled OMP session. The caller
/// reserves the conversation for this short operation, just like a fork.
pub fn omp_todos(request: Request, update: Option<(Value, Value)>) -> Result<Value, String> {
    if request.kind != Kind::Omp {
        return Err("Task editing requires an OMP session".into());
    }
    let source = request
        .provider_id
        .as_deref()
        .ok_or("No saved OMP session to inspect")?;
    parked::discard_session(&request);
    let mut command = Command::new(&request.binary);
    crate::scm::shell::apply_gui_env(&mut command);
    command.envs(&request.settings.environment);
    request.settings.account.apply(request.kind, &mut command)?;
    if let Some(binding) = &request.settings.external_session {
        command.envs(binding.environment());
        command.env_remove("OMP_PROFILE");
    }
    pi::configure(&mut command, &request, false);
    command
        .current_dir(&request.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process::isolate(&mut command);
    let mut wire = parked::Wire::spawn(&mut command, &request)?;
    let mut rpc = rewind::Rpc {
        wire: &mut wire,
        serial: 600,
        pi: true,
    };
    let state = rpc
        .call_bounded("get_state", json!({}))
        .map_err(|e| e.to_string())?;
    let expected = request
        .settings
        .external_session
        .as_ref()
        .map(|b| b.session_id.as_str())
        .unwrap_or(source);
    if state["sessionId"].as_str() != Some(expected)
        || state["isStreaming"] == true
        || state["isCompacting"] == true
    {
        return Err("OMP session changed or is busy; tasks were preserved".into());
    }
    require_settled_omp_snapshot(&state)?;
    let phases = state["todoPhases"]
        .as_array()
        .ok_or("OMP did not report structured task phases")?;
    if let Some((before, after)) = update {
        if before != Value::Array(phases.clone()) {
            return Err("Tasks changed in OMP; reopen the task editor before saving".into());
        }
        let rows = after.as_array().ok_or("Task phases must be an array")?;
        for phase in rows {
            if phase["name"].as_str().is_none() {
                return Err("A task phase needs a name".into());
            }
            for task in phase["tasks"]
                .as_array()
                .ok_or("A task phase needs a task list")?
            {
                if task["content"].as_str().is_none()
                    || !matches!(
                        task["status"].as_str(),
                        Some("pending" | "in_progress" | "completed" | "abandoned" | "blocked")
                    )
                {
                    return Err("A task has invalid content or status".into());
                }
            }
        }
        let result = rpc
            .call_bounded("set_todos", json!({"phases":after}))
            .map_err(|e| e.to_string())?;
        return result
            .get("todoPhases")
            .filter(|p| p.is_array())
            .cloned()
            .ok_or("OMP did not confirm the edited task list".into());
    }
    Ok(Value::Array(phases.clone()))
}

fn require_settled_omp_snapshot(state: &Value) -> Result<(), String> {
    if state["isStreaming"] == true
        || state["isCompacting"] == true
        || state["hasPendingAsyncWork"] == true
        || state["queuedMessageCount"]
            .as_u64()
            .is_some_and(|count| count > 0)
        || state["isSettled"] == false
    {
        return Err(
            "OMP still has pending work; wait before copying or editing its snapshot".into(),
        );
    }
    if state["goal"]["enabled"] == true {
        return Err("Pause OMP's autonomous goal before taking a native snapshot, or duplicate with copied context".into());
    }
    Ok(())
}
