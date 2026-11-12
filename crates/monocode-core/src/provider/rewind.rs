//! Explicit provider rollback. This never starts a prompt or edits local history.
//! The methods and message shapes mirror the checked-in Codex and Pi adapters.
use super::*;

#[derive(Clone, Debug)]
pub struct RewindTarget {
    pub user_index: usize,
    pub user_count: usize,
    pub prompt: String,
}

#[derive(Debug)]
pub struct RewindError {
    pub message: String,
    /// A destructive request may have reached the provider without its reply.
    pub provider_may_have_changed: bool,
}
impl From<String> for RewindError {
    fn from(message: String) -> Self {
        Self {
            message,
            provider_may_have_changed: false,
        }
    }
}
impl From<&str> for RewindError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl std::fmt::Display for RewindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RewindError {}
fn transport_error(message: String, mutating: bool) -> RewindError {
    RewindError {
        message,
        provider_may_have_changed: mutating,
    }
}

pub fn supports_rewind(kind: Kind) -> bool {
    matches!(kind, Kind::Codex | Kind::Pi | Kind::Omp | Kind::OpenCode)
}

/// Runs on a worker, after the caller has reserved its conversation. Returns the
/// provider binding to persist with the confirmed local truncation. Pi forks to
/// a new session; Codex keeps the current thread. No prompt is sent here.
pub fn rewind_last_turn(
    request: Request,
    before_turn: Option<&str>,
) -> Result<String, RewindError> {
    if !supports_rewind(request.kind) || request.settings.text_only {
        return Err("This provider does not support editing the last turn".into());
    }
    if request.kind == Kind::OpenCode {
        return super::opencode::rewind(&request, before_turn);
    }
    let session = request
        .provider_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .ok_or("The conversation has no saved provider session to rewind")?;
    // Remove the previous warm process before reverting its underlying session.
    // It must not later resume with a pre-revert in-memory context.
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
    let mut rpc = Rpc {
        wire: &mut wire,
        serial: 100,
        pi: request.kind.is_pi(),
    };
    if rpc.pi {
        let state = rpc.call("get_state", json!({}))?;
        let expected = request
            .settings
            .external_session
            .as_ref()
            .map(|binding| binding.session_id.as_str())
            .unwrap_or(session);
        if pi_binding(&state).as_deref() != Some(expected) {
            return Err("Pi resumed a different session; history was preserved".into());
        }
        if state["isStreaming"] == true || state["isCompacting"] == true {
            return Err("Stop the current turn before editing the last message".into());
        }
        let omp = request.kind == Kind::Omp;
        let messages = rpc.call(
            if omp {
                "get_branch_messages"
            } else {
                "get_fork_messages"
            },
            json!({}),
        )?;
        let entry = if let Some(target) = &request.settings.rewind_target {
            selected_fork_entry(&messages, target)?
        } else {
            last_fork_entry(&messages)?
        };
        let fork = rpc.call(
            if omp { "branch" } else { "fork" },
            json!({"entryId":entry}),
        )?;
        if fork["cancelled"] == true {
            return Err("Edit cancelled".into());
        }
        let state = rpc
            .call("get_state", json!({}))
            .map_err(|error| transport_error(error.to_string(), true))?;
        let binding = pi_binding(&state).ok_or_else(|| {
            transport_error("Provider did not expose the rewound session".into(), true)
        })?;
        if binding == expected {
            return Err(transport_error(
                "Provider did not confirm a distinct rewound session; local history was preserved"
                    .into(),
                true,
            ));
        }
        let retained = rpc
            .call(
                if omp {
                    "get_branch_messages"
                } else {
                    "get_fork_messages"
                },
                json!({}),
            )
            .map_err(|error| transport_error(error.to_string(), true))?;
        let selected = messages["messages"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .position(|row| row["entryId"].as_str() == Some(entry.as_str()))
            })
            .ok_or_else(|| transport_error("Selected rewind boundary disappeared".into(), true))?;
        let actual = retained["messages"].as_array().ok_or_else(|| {
            transport_error("Provider did not confirm retained history".into(), true)
        })?;
        let prior = messages["messages"].as_array().unwrap();
        if actual.len() != selected
            || actual
                .iter()
                .zip(&prior[..selected])
                .any(|(a, b)| a["entryId"] != b["entryId"] || a["text"] != b["text"])
        {
            return Err(transport_error(
                "Provider retained discarded messages; local history was preserved".into(),
                true,
            ));
        }
        return Ok(binding);
    }
    rpc.call("initialize", json!({"clientInfo":{"name":"monocode_native","title":"MonoCode Native","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))?;
    write_json(&mut rpc.wire.stdin, json!({"method":"initialized"}))?;
    let resumed = rpc.call(
        "thread/resume",
        json!({"threadId":session,"cwd":request.cwd}),
    )?;
    if resumed["thread"]["id"].as_str() != Some(session) {
        return Err("Codex resumed a different thread; history was preserved".into());
    }
    if resumed["thread"]["turns"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|turn| matches!(turn["status"].as_str(), Some("inProgress" | "running")))
    {
        return Err("Stop the current turn before editing the last message".into());
    }
    let before_turn = if let Some(id) = before_turn.filter(|id| !id.trim().is_empty()) {
        id.to_owned()
    } else {
        codex_rewind_turn(&mut rpc, session, request.settings.rewind_target.as_ref())?
    };
    rpc.call(
        "thread/revert",
        json!({"threadId":session,"beforeTurnId":before_turn}),
    )?;
    Ok(session.into())
}

/// Full items are required: summary pages intentionally omit userMessage rows.
/// A selected edit without a recorded turn ID must match its original prompt;
/// never silently revert the newest turn when an older message was selected.
fn codex_rewind_turn(
    rpc: &mut Rpc<'_>,
    session: &str,
    target: Option<&RewindTarget>,
) -> Result<String, RewindError> {
    let mut cursor: Option<String> = None;
    let mut seen = std::collections::HashSet::new();
    let mut users = Vec::new();
    for _ in 0..100 {
        let page = rpc.call("thread/turns/list", json!({"threadId":session,"cursor":cursor,"limit":100,"sortDirection":"desc","itemsView":"full"}))?;
        let rows = page["data"]
            .as_array()
            .ok_or("Codex did not return its turn history; history was preserved")?;
        for turn in rows {
            let Some(items) = turn["items"].as_array() else {
                continue;
            };
            // Pages list turns newest first, while each turn's items remain
            // chronological. Reverse the user items too, including steers.
            let first_user = items.iter().position(|item| item["type"] == "userMessage");
            for (index, item) in items
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, item)| item["type"] == "userMessage")
            {
                let id = turn["id"]
                    .as_str()
                    .filter(|id| !id.trim().is_empty())
                    .ok_or("Codex returned a user turn without an identity")?;
                let text = item["content"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter(|part| {
                                matches!(part["type"].as_str(), Some("inputText" | "text"))
                            })
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .or_else(|| item["text"].as_str().map(str::to_owned));
                let matches = target.is_none_or(|target| {
                    text.as_deref()
                        .is_some_and(|text| codex_prompt_matches(text, &target.prompt))
                });
                // Keep identities and comparison results, not every full prompt
                // from every page of a long provider conversation.
                users.push((id.to_owned(), matches, first_user == Some(index)));
                if target.is_none() {
                    return Ok(id.into());
                }
            }
        }
        cursor = page["nextCursor"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            if let Some(target) = target {
                if users.len() != target.user_count {
                    return Err("Codex history differs from the displayed conversation; history was preserved".into());
                }
                let (id, matches, first_in_turn) = users
                    .iter()
                    .rev()
                    .nth(target.user_index)
                    .ok_or("Selected Codex message is unavailable")?;
                if !matches {
                    return Err(
                        "Selected Codex message no longer matches; history was preserved".into(),
                    );
                }
                if !first_in_turn {
                    return Err("Selected Codex message shares an earlier provider turn; history was preserved".into());
                }
                return Ok(id.clone());
            }
            break;
        }
        if !seen.insert(cursor.clone()) {
            return Err("Codex returned a repeated history cursor; history was preserved".into());
        }
    }
    Err("Codex did not expose a matching user turn to edit; history was preserved".into())
}

fn codex_prompt_matches(mut actual: &str, original: &str) -> bool {
    for _ in 0..8 {
        if actual == original {
            return true;
        }
        let mut next = None;
        for tag in ["monocode_tasks", "monocode_automation", "monocode_history"] {
            let prefix = format!("<{tag}>\n");
            if let Some(body) = actual.strip_prefix(&prefix) {
                let end = format!("\n</{tag}>\n\n");
                next = body.split_once(&end).map(|(_, message)| message);
                break;
            }
        }
        if next.is_none()
            && actual.starts_with("Optional native visuals are available; API reference: ")
        {
            next = actual
                .split_once(" visual docs.\n\n")
                .map(|(_, message)| message);
        }
        if next.is_none() && actual.starts_with("\n[Monocode context: ") {
            next = actual
                .rsplit_once("\n[Current message]\n")
                .map(|(_, message)| message);
        }
        if next.is_none()
            && actual.starts_with("Copied conversation context from Monocode session ")
        {
            next = actual
                .rsplit_once("\n\n[New user request]\n")
                .map(|(_, message)| message);
        }
        let Some(message) = next else {
            return false;
        };
        actual = message;
    }
    actual == original
}
impl RewindError {
    /// A verified pre-mutation comparison failure can continue in a separate
    /// copied branch. Ambiguous destructive responses must never take this path.
    pub fn allows_copied_edit(&self) -> bool {
        !self.provider_may_have_changed
            && [
                "Provider history differs from the displayed conversation",
                "Codex history differs from the displayed conversation",
                "Selected provider message no longer matches",
                "Selected Codex message no longer matches",
                "Selected Codex message shares an earlier provider turn",
            ]
            .iter()
            .any(|prefix| self.message.starts_with(prefix))
    }
}

fn last_fork_entry(data: &Value) -> Result<String, String> {
    data["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find_map(|item| item["entryId"].as_str().filter(|id| !id.trim().is_empty()))
        .map(str::to_owned)
        .ok_or_else(|| "No user message to edit".into())
}
fn selected_fork_entry(data: &Value, target: &RewindTarget) -> Result<String, String> {
    let messages = data["messages"]
        .as_array()
        .ok_or("Provider did not expose user message identities")?;
    if messages.len() != target.user_count {
        return Err(
            "Provider history differs from the displayed conversation; history was preserved"
                .into(),
        );
    }
    let selected = messages
        .get(target.user_index)
        .ok_or("Selected provider message is unavailable")?;
    if !selected["text"]
        .as_str()
        .is_some_and(|text| codex_prompt_matches(text, &target.prompt))
    {
        return Err("Selected provider message no longer matches; history was preserved".into());
    }
    selected["entryId"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or("Provider did not expose the selected message identity".into())
}
fn pi_binding(state: &Value) -> Option<String> {
    let id = state["sessionId"]
        .as_str()
        .or_else(|| state["session_id"].as_str())?
        .trim();
    (!id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then(|| id.to_owned())
}
pub(super) struct Rpc<'a> {
    pub(super) wire: &'a mut parked::Wire,
    pub(super) serial: u64,
    pub(super) pi: bool,
}
impl Rpc<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, RewindError> {
        self.call_inner(method, params, None)
    }
    pub(super) fn call_bounded(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, RewindError> {
        self.call_inner(method, params, Some(Duration::from_secs(45)))
    }
    fn call_inner(
        &mut self,
        method: &str,
        params: Value,
        deadline: Option<Duration>,
    ) -> Result<Value, RewindError> {
        let mutating = matches!(method, "thread/revert" | "thread/fork" | "fork" | "branch");
        self.serial += 1;
        let id = if self.pi {
            json!(format!("native-edit-{}", self.serial))
        } else {
            json!(self.serial)
        };
        let message = if self.pi {
            let mut message = params;
            message["id"] = id.clone();
            message["type"] = method.into();
            message
        } else {
            json!({"id":id,"method":method,"params":params})
        };
        write_json(&mut self.wire.stdin, message)
            .map_err(|error| transport_error(error, mutating))?;
        let started = Instant::now();
        loop {
            let timeout = deadline.unwrap_or_else(|| {
                Duration::from_secs(if self.pi && method != "get_state" {
                    15
                } else {
                    45
                })
            });
            if started.elapsed() > timeout {
                return Err(transport_error(
                    format!("Provider did not confirm {method}; local history was preserved"),
                    mutating,
                ));
            }
            match self.wire.rx.recv_timeout(TICK) {
                Ok(Ok(line)) => {
                    let Ok(value) = serde_json::from_slice::<Value>(&line) else {
                        continue;
                    };
                    if !self.pi
                        && value["method"] == "currentTime/read"
                        && value.get("id").is_some()
                    {
                        write_json(
                            &mut self.wire.stdin,
                            json!({"id":value["id"],"result":{"currentTimeAt":crate::time::now_ms()/1000}}),
                        )?;
                        continue;
                    }
                    if value["id"] != id {
                        continue;
                    }
                    if let Some(error) = value
                        .get("error")
                        .filter(|error| !self.pi && !error.is_null())
                    {
                        return Err(codex_error(error, "Provider rejected rewind").into());
                    }
                    if self.pi {
                        if value["type"] != "response" {
                            continue;
                        }
                        if value["success"] != true {
                            return Err(value["error"]
                                .as_str()
                                .unwrap_or("Provider rejected rewind")
                                .into());
                        }
                        return Ok(value["data"].clone());
                    }
                    if let Some(result) = value.get("result") {
                        return Ok(result.clone());
                    }
                }
                Ok(Err(error)) => return Err(transport_error(error, mutating)),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(transport_error(
                        format!(
                            "Provider exited before confirming {method}; local history was preserved"
                        ),
                        mutating,
                    ));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pi_selection_accepts_only_explicit_app_prefixes_and_mismatch_fallback_never_mutates() {
        let actual = "<monocode_tasks>\nKeep tasks\n</monocode_tasks>\n\n<monocode_automation>\nInstructions\n</monocode_automation>\n\nhello";
        let data = json!({"messages":[{"entryId":"chosen","text":actual}]});
        let target = RewindTarget {
            user_index: 0,
            user_count: 1,
            prompt: "hello".into(),
        };
        assert_eq!(selected_fork_entry(&data, &target).unwrap(), "chosen");
        assert!(!codex_prompt_matches("different prefix hello", "hello"));
        let mismatch = RewindError::from(
            "Provider history differs from the displayed conversation; history was preserved",
        );
        assert!(mismatch.allows_copied_edit());
        let mut changed = mismatch;
        changed.provider_may_have_changed = true;
        assert!(!changed.allows_copied_edit());
        assert!(!RewindError::from("Provider did not confirm branch").allows_copied_edit());
    }
    #[test]
    fn selected_message_rewind_requires_exact_history_and_text() {
        let data = json!({"messages":[{"entryId":"first","text":"same"},{"entryId":"second","text":"same"},{"entryId":"third","text":"last"}]});
        let mut target = RewindTarget {
            user_index: 1,
            user_count: 3,
            prompt: "same".into(),
        };
        assert_eq!(selected_fork_entry(&data, &target).unwrap(), "second");
        target.user_count = 2;
        assert!(selected_fork_entry(&data, &target).is_err());
        target.user_count = 3;
        target.prompt = "changed".into();
        assert!(selected_fork_entry(&data, &target).is_err());
        assert!(transport_error("lost branch confirmation".into(), true).provider_may_have_changed);
    }
    #[test]
    fn lost_destructive_confirmation_requires_recovery_but_explicit_rejection_does_not() {
        assert!(transport_error("Lost reply".into(), true).provider_may_have_changed);
        assert!(!transport_error("Resume failed".into(), false).provider_may_have_changed);
        assert!(!RewindError::from("Provider rejected rewind").provider_may_have_changed);
    }
    #[test]
    fn only_native_transports_with_an_explicit_rewind_protocol_advertise_support() {
        for kind in Kind::ALL {
            assert_eq!(
                supports_rewind(kind),
                matches!(kind, Kind::Codex | Kind::Pi | Kind::Omp | Kind::OpenCode)
            );
        }
    }
    #[test]
    fn pi_fork_uses_the_last_valid_user_entry_and_rejects_missing_entries() {
        assert_eq!(
            last_fork_entry(&json!({"messages":[{"entryId":"first"},{"entryId":"last"},{}]}))
                .unwrap(),
            "last"
        );
        assert!(last_fork_entry(&json!({"messages":[]})).is_err());
        assert!(last_fork_entry(&json!([])).is_err());
    }
    #[test]
    fn pi_binding_never_persists_a_session_file_as_an_id() {
        assert_eq!(
            pi_binding(&json!({"sessionId":"fork-123"})),
            Some("fork-123".into())
        );
        assert_eq!(pi_binding(&json!({"sessionId":"/tmp/session.jsonl"})), None);
        assert_eq!(pi_binding(&json!({"sessionId":" "})), None);
    }
}

#[cfg(all(test, unix))]
mod wire_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn codex_original_prompt_matching_requires_trusted_prefix_boundaries() {
        assert!(codex_prompt_matches(
            "<monocode_automation>\nUse local browser\n</monocode_automation>\n\nhello",
            "hello"
        ));
        assert!(codex_prompt_matches(
            "\n[Monocode context: /tmp/instructions]\nrules\n\n[Current message]\nhello",
            "hello"
        ));
        assert!(!codex_prompt_matches("different hello", "hello"));
        assert!(!codex_prompt_matches("<monocode_automation>hello", "hello"));
        assert!(codex_prompt_matches(
            "<monocode_history>\nOriginal task and recent discussion\n</monocode_history>\n\n<monocode_tasks>\nTask capability\n</monocode_tasks>\n\nhello",
            "hello"
        ));
        assert!(!codex_prompt_matches("Original task\n\nhello", "hello"));
        assert!(!codex_prompt_matches("<monocode_history>\nhello", "hello"));
    }

    #[test]
    fn codex_rewind_reads_full_paged_items_and_matches_the_selected_prompt() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("codex-mock");
        std::fs::write(&binary, r#"#!/usr/bin/env python3
import json,sys
for line in sys.stdin:
 r=json.loads(line)
 if r.get('method')=='initialized': continue
 method=r['method']; p=r.get('params',{})
 if method=='initialize': result={}
 elif method=='thread/resume': result={'thread':{'id':'source','turns':[]}}
 elif method=='thread/turns/list':
  assert p['itemsView']=='full', 'Summary views contain no user items'
  if not p.get('cursor'): result={'data':[{'id':'second','items':[{'type':'userMessage','content':[{'type':'inputText','text':'second prompt'}]}]}],'nextCursor':'older'}
  else:
   assert p['cursor']=='older'
   result={'data':[{'id':'first','items':[{'type':'userMessage','content':[{'type':'inputText','text':'first prompt'}]}]}],'nextCursor':None}
 elif method=='thread/revert':
  assert p['beforeTurnId']=='first', 'Must not edit the newest turn when an older prompt was selected'
  open('reverted','w').write('first')
  result={}
 else: raise RuntimeError(method)
 print(json.dumps({'id':r['id'],'result':result}),flush=True)
"#).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut request = Request {
            kind: Kind::Codex,
            binary,
            cwd: directory.path().into(),
            prompt: String::new(),
            provider_id: Some("source".into()),
            model: None,
            settings: Settings {
                rewind_target: Some(RewindTarget {
                    user_index: 0,
                    user_count: 2,
                    prompt: "first prompt".into(),
                }),
                ..Default::default()
            },
        };
        assert_eq!(rewind_last_turn(request.clone(), None).unwrap(), "source");
        assert_eq!(
            std::fs::read_to_string(directory.path().join("reverted")).unwrap(),
            "first"
        );
        std::fs::remove_file(directory.path().join("reverted")).unwrap();
        request.settings.rewind_target.as_mut().unwrap().prompt = "different prompt".into();
        let error = rewind_last_turn(request, None).unwrap_err();
        assert!(!error.provider_may_have_changed);
        assert!(error.message.contains("no longer matches"));
        assert!(!directory.path().join("reverted").exists());
    }

    #[test]
    fn codex_missing_receipts_verify_steered_message_order_and_preserve_earlier_context() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("codex-mock");
        std::fs::write(
            &binary,
            r#"#!/usr/bin/env python3
import json,sys
def user(text): return {'type':'userMessage','content':[{'type':'text','text':text}]}
for line in sys.stdin:
 r=json.loads(line)
 if r.get('method')=='initialized': continue
 method=r['method']; p=r.get('params',{})
 if method=='initialize': result={}
 elif method=='thread/resume': result={'thread':{'id':'source','turns':[]}}
 elif method=='thread/turns/list':
  assert p['itemsView']=='full'
  result={'data':[{'id':'grouped','items':[user('original'),user('steer')]}],'nextCursor':None}
 elif method=='thread/revert':
  assert p['beforeTurnId']=='grouped'
  open('reverted','w').write('confirmed')
  result={'thread':{'id':'source'}}
 else: raise RuntimeError(method)
 print(json.dumps({'id':r['id'],'result':result}),flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        for (index, prompt, allowed) in [
            (1, "steer", false),
            (0, "steer", false),
            (0, "original", true),
        ] {
            let request = Request {
                kind: Kind::Codex,
                binary: binary.clone(),
                cwd: directory.path().into(),
                prompt: String::new(),
                provider_id: Some("source".into()),
                model: None,
                settings: Settings {
                    rewind_target: Some(RewindTarget {
                        user_index: index,
                        user_count: 2,
                        prompt: prompt.into(),
                    }),
                    ..Default::default()
                },
            };
            let result = rewind_last_turn(request, None);
            assert_eq!(result.is_ok(), allowed);
            assert_eq!(directory.path().join("reverted").exists(), allowed);
            if let Err(error) = result {
                assert!(!error.provider_may_have_changed);
                assert!(error.allows_copied_edit());
            }
        }
    }

    #[test]
    fn silent_codex_rpc_times_out_and_marks_destructive_requests_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silent-provider");
        std::fs::write(
            &path,
            "#!/usr/bin/env python3\nimport sys,time\nfor line in sys.stdin:\n time.sleep(60)\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let request = Request {
            kind: Kind::Codex,
            binary: path.clone(),
            cwd: dir.path().into(),
            prompt: String::new(),
            provider_id: Some("source".into()),
            model: None,
            settings: Settings::default(),
        };
        let mut command = Command::new(path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        process::isolate(&mut command);
        let mut wire = parked::Wire::spawn(&mut command, &request).unwrap();
        let mut rpc = Rpc {
            wire: &mut wire,
            serial: 0,
            pi: false,
        };
        for (method, mutating) in [("thread/resume", false), ("thread/revert", true)] {
            let started = Instant::now();
            let error = rpc
                .call_inner(method, json!({}), Some(Duration::from_millis(50)))
                .unwrap_err();
            assert!(error.message.contains("did not confirm"));
            assert_eq!(error.provider_may_have_changed, mutating);
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }

    fn fixture(kind: Kind, retains_discarded: bool) -> (tempfile::TempDir, Request) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mock-rewind-provider");
        let code = format!(
            r#"#!/usr/bin/env python3
import json,sys
branched=False
messages=[{{'entryId':'hello-id','text':'hello'}},{{'entryId':'hmm-id','text':'hmm'}},{{'entryId':'s-id','text':'s'}}]
for line in sys.stdin:
 r=json.loads(line)
 method=r.get('type')
 if method=='get_state': data={{'sessionId':'rewound' if branched else 'source','isStreaming':False}}
 elif method=='{messages_method}': data={{'messages':messages if not branched or {retains_discarded} else messages[:1]}}
 elif method=='{fork_method}':
  assert r['entryId']=='hmm-id'
  branched=True
  data={{'cancelled':False}}
 else: raise RuntimeError('Unexpected method '+str(method))
 print(json.dumps({{'type':'response','id':r['id'],'success':True,'data':data}}),flush=True)
"#,
            retains_discarded = if retains_discarded { "True" } else { "False" },
            messages_method = if kind == Kind::Pi {
                "get_fork_messages"
            } else {
                "get_branch_messages"
            },
            fork_method = if kind == Kind::Pi { "fork" } else { "branch" }
        );
        std::fs::write(&path, code).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let request = Request {
            kind,
            binary: path,
            cwd: dir.path().into(),
            prompt: String::new(),
            provider_id: Some("source".into()),
            model: None,
            settings: Settings {
                rewind_target: Some(RewindTarget {
                    user_index: 1,
                    user_count: 3,
                    prompt: "hmm".into(),
                }),
                ..Default::default()
            },
        };
        (dir, request)
    }

    #[test]
    fn pi_and_omp_rewind_confirm_only_hello_survives_before_edited_second_prompt() {
        for kind in [Kind::Pi, Kind::Omp] {
            let (_dir, request) = fixture(kind, false);
            assert_eq!(rewind_last_turn(request, None).unwrap(), "rewound");
        }
    }

    #[test]
    fn pi_and_omp_rewind_refuse_a_branch_that_keeps_hmm_and_s() {
        for kind in [Kind::Pi, Kind::Omp] {
            let (_dir, request) = fixture(kind, true);
            let error = rewind_last_turn(request, None).unwrap_err();
            assert!(error.message.contains("retained discarded messages"));
            assert!(error.provider_may_have_changed);
        }
    }
}
