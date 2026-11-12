//! Native goal lifecycle. Acknowledging a mutation never starts a Monocode turn.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeGoalAction {
    Create {
        objective: String,
        fallback_id: String,
        fallback_prompt: String,
    },
    Resume {
        objective: String,
    },
    Get,
    Pause,
    Clear,
    Complete,
}
impl NativeGoalAction {
    pub fn runs(&self) -> bool {
        matches!(self, Self::Create { .. } | Self::Resume { .. })
    }
    pub(super) fn omp_op(&self) -> &'static str {
        match self {
            Self::Create { .. } => "create",
            Self::Resume { .. } => "resume",
            Self::Get => "get",
            Self::Pause => "pause",
            Self::Clear | Self::Complete => "drop",
        }
    }
    pub(super) fn claude_command(&self) -> String {
        match self {
            Self::Create { objective, .. } | Self::Resume { objective } => {
                format!("/goal {objective}")
            }
            Self::Get => "/goal".into(),
            _ => "/goal clear".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeGoalUpdate {
    pub status: String,
    pub objective: Option<String>,
    pub tokens_used: Option<u64>,
    pub native: bool,
}
pub fn supports_native_goal(kind: Kind) -> bool {
    matches!(kind, Kind::Omp | Kind::Codex | Kind::Claude)
}

#[derive(Default)]
pub(super) struct State {
    pub(super) checked: bool,
    pub(super) mutated: bool,
    pub(super) deadline: Option<Instant>,
    pub(super) existing_active: bool,
    pub(super) acknowledged: bool,
}

/// This overlay has process lifetime and never changes account/project settings.
pub(super) fn omp_overlay(
    command: &mut Command,
    request: &Request,
) -> Result<Option<tempfile::NamedTempFile>, String> {
    if request.kind != Kind::Omp || request.settings.native_goal.is_none() {
        return Ok(None);
    }
    let mut file = tempfile::Builder::new()
        .prefix("monocode-goal-")
        .suffix(".yml")
        .tempfile()
        .map_err(|e| e.to_string())?;
    let modes = if request
        .settings
        .native_goal
        .as_ref()
        .is_some_and(NativeGoalAction::runs)
    {
        "[rpc]"
    } else {
        "[]"
    };
    file.write_all(format!("goal:\n  enabled: true\n  continuationModes: {modes}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    command.arg("--config").arg(file.path());
    Ok(Some(file))
}

pub(super) fn unsupported(error: &Value) -> bool {
    error["code"] == -32601
        || error.as_str().is_some_and(|s| {
            let s = s.to_ascii_lowercase();
            s.contains("unknown command: goal")
                || s.contains("unknown command 'goal'")
                || s.contains("unknown command \"goal\"")
                || s == "unknown command: goal"
        })
}

impl Protocol {
    pub(super) fn goal_update(&mut self, goal: &Value) -> Result<Event, String> {
        if !goal.is_null()
            && (!goal.is_object()
                || goal["status"]
                    .as_str()
                    .is_none_or(|status| status.trim().is_empty()))
        {
            return Err(
                "Malformed native goal snapshot; expected null or an object with a status".into(),
            );
        }
        if self.request.kind == Kind::Codex
            && !goal.is_null()
            && goal["threadId"].as_str().is_none()
        {
            return Err("Codex goal response is missing its thread binding".into());
        }
        if let Some(thread) = goal["threadId"].as_str() {
            if self.request.provider_id.as_deref() != Some(thread) {
                return Err("Native goal belongs to a different thread".into());
            }
        }
        Ok(Event::Goal(NativeGoalUpdate {
            status: goal["status"].as_str().unwrap_or("cleared").into(),
            objective: goal["objective"].as_str().map(str::to_owned),
            tokens_used: goal["tokensUsed"].as_u64(),
            native: true,
        }))
    }
    pub(super) fn goal_fallback(&mut self) -> Result<Vec<Event>, String> {
        if self.goal.existing_active {
            return Err("Pause the existing provider goal before using Monocode fallback; no prompt was sent".into());
        }
        if self.goal.mutated {
            return Err(
                "Native goal outcome is uncertain; inspect its status before retrying".into(),
            );
        }
        let Some(NativeGoalAction::Create {
            fallback_id,
            fallback_prompt,
            ..
        }) = self.request.settings.native_goal.clone()
        else {
            return Err(
                "Native goal control is unavailable in this provider version; no mutation was sent"
                    .into(),
            );
        };
        self.request.settings.native_goal = None;
        self.request.settings.local_goal_id = Some(fallback_id);
        self.request.prompt = fallback_prompt;
        self.goal.deadline = None;
        Ok(vec![Event::Goal(NativeGoalUpdate {
            status: "Monocode fallback: installed provider has no native goal API".into(),
            objective: None,
            tokens_used: None,
            native: false,
        })])
    }
    pub(super) fn codex_goal_read(
        &mut self,
        id: &str,
        stdin: &mut impl Write,
    ) -> Result<(), String> {
        self.goal.deadline = Some(Instant::now() + Duration::from_secs(30));
        write_json(
            stdin,
            json!({"id":id,"method":"thread/goal/get","params":{"threadId":self.request.provider_id}}),
        )
    }
    pub(super) fn codex_goal_start(&mut self, stdin: &mut impl Write) -> Result<bool, String> {
        if self.request.settings.native_goal.is_none() || self.goal.checked {
            return Ok(false);
        }
        self.codex_goal_read("native-goal-check", stdin)?;
        Ok(true)
    }
    pub(super) fn omp_goal_start(&mut self, stdin: &mut impl Write) -> Result<bool, String> {
        let Some(action) = self.request.settings.native_goal.clone() else {
            return Ok(false);
        };
        if action == NativeGoalAction::Complete {
            return Err("OMP has no host mark-complete operation; use clear".into());
        }
        let id = if !self.goal.checked {
            "native-goal-check"
        } else {
            "native-goal-mutate"
        };
        let mut frame =
            json!({"type":"goal","op":if !self.goal.checked {"get"} else {action.omp_op()}});
        if self.goal.checked {
            if let NativeGoalAction::Create { objective, .. } = action {
                frame["objective"] = objective.into();
            }
            self.goal.mutated = true;
            self.pi.provider_owns_continuation = true;
        }
        self.pi_send(id, frame, 30, stdin)?;
        Ok(true)
    }
    pub(super) fn omp_goal_response(
        &mut self,
        id: &str,
        v: &Value,
        stdin: &mut impl Write,
    ) -> Result<Vec<Event>, String> {
        let action = self
            .request
            .settings
            .native_goal
            .clone()
            .ok_or("No explicit native goal action")?;
        let goal = v["data"]
            .get("goal")
            .ok_or("Malformed OMP goal response: missing data.goal")?
            .clone();
        if goal.is_null() && id == "native-goal-mutate" && action != NativeGoalAction::Clear {
            return Err("Malformed OMP goal mutation acknowledgement: missing goal".into());
        }
        let update = self.goal_update(&goal)?;
        if id == "native-goal-check" {
            self.goal.checked = true;
            if matches!(action, NativeGoalAction::Get) {
                self.done = true;
                return Ok(vec![update, Event::Done]);
            }
            self.omp_goal_start(stdin)?;
            return Ok(Vec::new());
        }
        let mut events = vec![update];
        if !action.runs() {
            self.done = true;
            events.push(Event::Done);
        }
        Ok(events)
    }
    pub(super) fn native_goal_frame(
        &mut self,
        v: &Value,
        stdin: &mut impl Write,
    ) -> Result<Option<Vec<Event>>, String> {
        if self.request.kind == Kind::Claude && v["type"] == "system" && v["subtype"] == "init" {
            if let Some(expected) = self.request.required_session_id() {
                if v["session_id"].as_str() != Some(expected) {
                    return Err(
                        "Claude resumed a different session; no goal command was sent".into(),
                    );
                }
            }
            if let Some(action) = self.request.settings.native_goal.clone() {
                let mut events = Vec::new();
                if let Some(id) = v["session_id"].as_str() {
                    events.push(Event::SessionId(id.into()));
                }
                if let Some(commands) = self.command_updates(v) {
                    events.push(Event::Commands(commands));
                }
                if v["slash_commands"].as_array().is_some_and(|commands| {
                    !commands.iter().any(|c| {
                        c.as_str()
                            .or_else(|| c["name"].as_str())
                            .is_some_and(|s| s.trim_start_matches('/') == "goal")
                    })
                }) {
                    events.extend(self.goal_fallback()?);
                } else {
                    self.goal.checked = true;
                    self.goal.mutated = true;
                    events.push(Event::Goal(NativeGoalUpdate {
                        status: if action.runs() {
                            "active"
                        } else {
                            "status requested"
                        }
                        .into(),
                        objective: None,
                        tokens_used: None,
                        native: true,
                    }));
                }
                self.claude_prompt(stdin)?;
                return Ok(Some(events));
            }
        }
        if self.request.kind == Kind::Codex {
            let id = v["id"].as_str().unwrap_or("");
            if id.starts_with("native-goal-") {
                self.goal.deadline = None;
                if let Some(error) = v.get("error").filter(|v| !v.is_null()) {
                    if id == "native-goal-check" && unsupported(error) {
                        let events = self.goal_fallback()?;
                        self.goal.checked = true;
                        let thread = self.request.provider_id.clone();
                        let mut events = events;
                        events.extend(
                            self.frame(json!({"id":2,"result":{"thread":{"id":thread}}}), stdin)?,
                        );
                        return Ok(Some(events));
                    }
                    return Err(codex_error(
                        error,
                        "Native goal RPC failed; no fallback was started",
                    ));
                }
                if id == "native-goal-stop" {
                    let goal = v["result"]
                        .get("goal")
                        .ok_or("Malformed Codex pause acknowledgement: missing result.goal")?;
                    if goal.is_null() {
                        return Err("Malformed Codex pause acknowledgement: null goal".into());
                    }
                    self.goal_update(goal)?;
                    if self.active_turn.is_none() {
                        self.done = true;
                        return Ok(Some(vec![Event::Done]));
                    }
                    return Ok(Some(Vec::new()));
                }
                let clearing = id == "native-goal-mutate"
                    && self.request.settings.native_goal == Some(NativeGoalAction::Clear);
                let goal = if clearing && v["result"]["cleared"].is_boolean() {
                    &Value::Null
                } else {
                    v["result"]
                        .get("goal")
                        .ok_or("Malformed Codex goal response: missing result.goal")?
                };
                if goal.is_null() && id == "native-goal-mutate" && !clearing {
                    return Err("Malformed Codex goal mutation acknowledgement: null goal".into());
                }
                if id == "native-goal-check" {
                    self.goal.checked = true;
                    // Validate a response binding before any mutation.
                    let update = self.goal_update(goal)?;
                    let action = self
                        .request
                        .settings
                        .native_goal
                        .clone()
                        .ok_or("No explicit goal action")?;
                    if action == NativeGoalAction::Get {
                        self.done = true;
                        return Ok(Some(vec![update, Event::Done]));
                    }
                    if matches!(action, NativeGoalAction::Create { .. }) && !goal.is_null() {
                        return Err(
                            "Codex already has a goal. Resume or clear it before creating another"
                                .into(),
                        );
                    }
                    if matches!(action, NativeGoalAction::Resume { .. }) && goal.is_null() {
                        return Err("No native Codex goal to resume".into());
                    }
                    let mut params = json!({"threadId":self.request.provider_id,"origin":"user"});
                    let method = if action == NativeGoalAction::Clear {
                        "thread/goal/clear"
                    } else {
                        params["status"] = match action {
                            NativeGoalAction::Pause => "paused",
                            NativeGoalAction::Complete => "complete",
                            _ => "active",
                        }
                        .into();
                        if let NativeGoalAction::Create { objective, .. } = action {
                            params["objective"] = objective.into();
                        }
                        "thread/goal/set"
                    };
                    self.goal.mutated = true;
                    self.goal.deadline = Some(Instant::now() + Duration::from_secs(30));
                    write_json(
                        stdin,
                        json!({"id":"native-goal-mutate","method":method,"params":params}),
                    )?;
                    return Ok(Some(Vec::new()));
                }
                let update = self.goal_update(goal)?;
                if id == "native-goal-mutate" {
                    self.goal.acknowledged = true;
                }
                let mut events = vec![update];
                let runs = self
                    .request
                    .settings
                    .native_goal
                    .as_ref()
                    .is_some_and(NativeGoalAction::runs);
                if !runs || goal["status"] != "active" {
                    self.done = true;
                    events.push(Event::Done);
                }
                return Ok(Some(events));
            }
            if matches!(
                v["method"].as_str(),
                Some("thread/goal/updated" | "thread/goal/cleared")
            ) {
                if v["params"]["threadId"].as_str() != self.request.provider_id.as_deref() {
                    return Err("Native goal notification belongs to a different thread".into());
                }
                let goal = if v["method"] == "thread/goal/cleared" {
                    &Value::Null
                } else {
                    v["params"]
                        .get("goal")
                        .ok_or("Malformed Codex goal notification: missing goal")?
                };
                let update = self.goal_update(goal)?;
                let mut events = vec![update];
                if self.goal.acknowledged
                    && self.active_turn.is_none()
                    && goal["status"] != "active"
                {
                    self.done = true;
                    events.push(Event::Done);
                }
                return Ok(Some(events));
            }
        }
        Ok(None)
    }
    pub(super) fn native_goal_tick(&self) -> Result<(), String> {
        if self.goal.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(
                "Native goal RPC timed out; its outcome is uncertain. No fallback was started"
                    .into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_goal_malformed_responses_never_complete_or_fallback() {
        for kind in [Kind::Codex, Kind::Omp] {
            for payload in [
                json!({}),
                json!({"goal":false}),
                json!({"goal":[]}),
                json!({"goal":"bad"}),
                json!({"goal":{}}),
                json!({"goal":{"threadId":"bound"}}),
                json!({"goal":{"status":42}}),
                json!({"goal":null}),
            ] {
                let mut p = protocol(kind, create());
                p.goal.mutated = true;
                let frame = if kind == Kind::Codex {
                    json!({"id":"native-goal-mutate","result":payload})
                } else {
                    json!({"type":"response","id":"native-goal-mutate","success":true,"data":payload})
                };
                let mut out = Vec::new();
                assert!(
                    p.frame(frame, &mut out).is_err(),
                    "{kind:?} accepted malformed mutation"
                );
                assert!(!p.done);
                assert!(p.request.settings.native_goal.is_some());
                assert!(out.is_empty());
            }
            let mut p = protocol(kind, NativeGoalAction::Get);
            let frame = if kind == Kind::Codex {
                json!({"id":"native-goal-check","result":{"goal":null}})
            } else {
                json!({"type":"response","id":"native-goal-check","success":true,"data":{"goal":null}})
            };
            assert!(p
                .frame(frame, &mut Vec::new())
                .unwrap()
                .contains(&Event::Done));
            let mut p = protocol(kind, NativeGoalAction::Clear);
            let frame = if kind == Kind::Codex {
                json!({"id":"native-goal-mutate","result":{"cleared":true}})
            } else {
                json!({"type":"response","id":"native-goal-mutate","success":true,"data":{"goal":null}})
            };
            assert!(p
                .frame(frame, &mut Vec::new())
                .unwrap()
                .contains(&Event::Done));
        }
    }
    fn create() -> NativeGoalAction {
        NativeGoalAction::Create {
            objective: "Verify fixtures".into(),
            fallback_id: "local-id".into(),
            fallback_prompt: "LOCAL REPORT CONTRACT".into(),
        }
    }
    fn protocol(kind: Kind, action: NativeGoalAction) -> Protocol {
        Protocol::new(Request {
            kind,
            binary: "unused".into(),
            cwd: "/isolated".into(),
            prompt: "unused".into(),
            provider_id: Some("bound".into()),
            model: None,
            settings: Settings {
                native_goal: Some(action),
                access: AccessMode::ReadOnly,
                ..Default::default()
            },
        })
    }
    fn codex_goal(status: &str) -> Value {
        json!({"threadId":"bound","objective":"Verify fixtures","status":status,"tokensUsed":42})
    }
    fn frames(out: &[u8]) -> Vec<Value> {
        String::from_utf8_lossy(out)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    #[test]
    fn native_goal_codex_setter_is_the_only_initial_driver_and_streams_multiple_turns() {
        let mut p = protocol(Kind::Codex, create());
        let mut out = Vec::new();
        p.frame(json!({"id":2,"result":{"thread":{"id":"bound"}}}), &mut out)
            .unwrap();
        assert_eq!(frames(&out)[0]["method"], "thread/goal/get");
        p.frame(
            json!({"id":"native-goal-check","result":{"goal":null}}),
            &mut out,
        )
        .unwrap();
        let wire = frames(&out);
        assert_eq!(wire[1]["method"], "thread/goal/set");
        assert_eq!(wire[1]["params"]["origin"], "user");
        p.frame(
            json!({"id":"native-goal-mutate","result":{"goal":codex_goal("active")}}),
            &mut out,
        )
        .unwrap();
        assert!(!p.done);
        for (turn, status) in [("one", "active"), ("two", "complete")] {
            p.frame(
                json!({"method":"turn/started","params":{"turn":{"id":turn}}}),
                &mut out,
            )
            .unwrap();
            let events = p.frame(json!({"method":"turn/completed","params":{"turn":{"id":turn,"status":"completed"}}}), &mut out).unwrap();
            assert!(!events.contains(&Event::Done));
            let events = p
                .frame(
                    json!({"id":"native-goal-settled","result":{"goal":codex_goal(status)}}),
                    &mut out,
                )
                .unwrap();
            assert_eq!(events.contains(&Event::Done), status == "complete");
        }
        assert!(!String::from_utf8(out).unwrap().contains("turn/start\""));
        assert_eq!(p.request.settings.access, AccessMode::ReadOnly);
    }
    #[test]
    fn native_goal_codex_status_and_controls_never_resume_or_start_a_thread() {
        for action in [
            NativeGoalAction::Get,
            NativeGoalAction::Pause,
            NativeGoalAction::Clear,
            NativeGoalAction::Complete,
        ] {
            let mut p = protocol(Kind::Codex, action.clone());
            let mut out = Vec::new();
            p.frame(json!({"id":1,"result":{}}), &mut out).unwrap();
            p.frame(
                json!({"id":"native-goal-check","result":{"goal":codex_goal("active")}}),
                &mut out,
            )
            .unwrap();
            let wire = String::from_utf8(out).unwrap();
            assert!(wire.contains("thread/goal/get"));
            assert!(!wire.contains("thread/resume"));
            assert!(!wire.contains("thread/start"));
            assert!(!wire.contains("turn/start"));
            assert_eq!(
                wire.contains("thread/goal/set"),
                matches!(action, NativeGoalAction::Pause | NativeGoalAction::Complete)
            );
            assert_eq!(
                wire.contains("thread/goal/clear"),
                action == NativeGoalAction::Clear
            );
            if action == NativeGoalAction::Get {
                assert!(p.done);
            }
        }
    }
    #[test]
    fn native_goal_wrong_or_missing_thread_is_refused_before_mutation() {
        for goal in [
            json!({"threadId":"foreign","status":"active"}),
            json!({"status":"active"}),
        ] {
            let mut p = protocol(Kind::Codex, NativeGoalAction::Pause);
            let mut out = Vec::new();
            assert!(p
                .frame(
                    json!({"id":"native-goal-check","result":{"goal":goal}}),
                    &mut out
                )
                .is_err());
            assert!(out.is_empty());
        }
        let mut p = protocol(Kind::Codex, create());
        assert!(p
            .frame(
                json!({"id":2,"result":{"thread":{"id":"foreign"}}}),
                &mut Vec::new()
            )
            .is_err());
        let mut p = protocol(Kind::Omp, create());
        assert!(p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"sessionId":"foreign"}}), &mut Vec::new()).is_err());
    }
    #[test]
    fn native_goal_only_an_unsupported_preflight_create_can_fallback() {
        let mut p = protocol(Kind::Codex, create());
        let mut out = Vec::new();
        let events = p.frame(json!({"id":"native-goal-check","error":{"code":-32601,"message":"Method not found"}}), &mut out).unwrap();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Goal(update) if !update.native)));
        assert!(p.request.settings.native_goal.is_none());
        assert_eq!(
            p.request.settings.local_goal_id.as_deref(),
            Some("local-id")
        );
        assert_eq!(
            frames(&out)
                .iter()
                .filter(|f| f["method"] == "turn/start")
                .count(),
            1
        );
        for id in ["native-goal-check", "native-goal-mutate"] {
            let mut p = protocol(Kind::Codex, create());
            assert!(p
                .frame(
                    json!({"id":id,"error":{"code":-32000,"message":"transport error"}}),
                    &mut Vec::new()
                )
                .is_err());
            assert!(p.request.settings.native_goal.is_some());
        }
        let mut p = protocol(Kind::Codex, create());
        p.goal.mutated = true;
        assert!(p.goal_fallback().is_err());
        p.goal.deadline = Some(Instant::now() - Duration::from_secs(1));
        assert!(p.native_goal_tick().is_err());
        let mut p = protocol(Kind::Codex, NativeGoalAction::Get);
        assert!(p.goal_fallback().is_err());
    }
    #[test]
    fn native_goal_omp_overlay_has_no_read_or_stop_continuation_and_is_temporary() {
        for action in [
            create(),
            NativeGoalAction::Resume {
                objective: "x".into(),
            },
            NativeGoalAction::Get,
            NativeGoalAction::Pause,
            NativeGoalAction::Clear,
            NativeGoalAction::Complete,
        ] {
            let p = protocol(Kind::Omp, action.clone());
            let mut command = Command::new("unused");
            let overlay = omp_overlay(&mut command, &p.request).unwrap().unwrap();
            let path = overlay.path().to_path_buf();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(if action.runs() {
                "continuationModes: [rpc]"
            } else {
                "continuationModes: []"
            }));
            assert!(command.get_args().any(|arg| arg == "--config"));
            drop(overlay);
            assert!(!path.exists());
        }
    }
    #[test]
    fn native_goal_omp_create_get_pause_resume_use_rpc_without_a_prompt() {
        for action in [
            create(),
            NativeGoalAction::Get,
            NativeGoalAction::Pause,
            NativeGoalAction::Resume {
                objective: "x".into(),
            },
            NativeGoalAction::Clear,
        ] {
            let mut p = protocol(Kind::Omp, action.clone());
            let mut out = Vec::new();
            p.omp_goal_start(&mut out).unwrap();
            p.frame(json!({"type":"response","id":"native-goal-check","success":true,"data":{"goal":{"status":"paused","objective":"Verify fixtures"}}}), &mut out).unwrap();
            let wire = frames(&out);
            assert_eq!(wire[0]["type"], "goal");
            assert_eq!(wire[0]["op"], "get");
            if action != NativeGoalAction::Get {
                assert_eq!(wire[1]["op"], action.omp_op());
                p.frame(json!({"type":"response","id":"native-goal-mutate","success":true,"data":{"goal":{"status":"active"}}}), &mut out).unwrap();
                assert_eq!(p.done, !action.runs());
                if action.runs() {
                    let mut settle = Vec::new();
                    p.frame(json!({"type":"agent_end"}), &mut settle).unwrap();
                    assert!(
                        settle.is_empty(),
                        "only session_settled may end a native run"
                    );
                }
            }
            assert!(frames(&out).iter().all(|frame| frame["type"] != "prompt"));
        }
    }
    #[test]
    fn native_goal_claude_uses_real_slash_command_and_preserves_access_and_streaming() {
        let mut p = protocol(Kind::Claude, create());
        p.request.settings.effort = Some("ultrathink".into());
        let mut out = Vec::new();
        p.frame(json!({"type":"control_response"}), &mut out)
            .unwrap();
        assert!(
            out.is_empty(),
            "initialize ack cannot send an unverified command"
        );
        p.frame(json!({"type":"system","subtype":"init","session_id":"bound","slash_commands":["goal"]}), &mut out).unwrap();
        assert_eq!(
            frames(&out)[0]["message"]["content"],
            "/goal Verify fixtures"
        );
        assert_eq!(p.request.settings.access, AccessMode::ReadOnly);
        for id in ["first", "second"] {
            let events = p.frame(json!({"type":"assistant","message":{"id":id,"content":[{"type":"text","text":id}]}}), &mut out).unwrap();
            assert!(events
                .iter()
                .any(|event| matches!(event, Event::Text(text) if text == id)));
            assert!(!p.done);
        }
        let mut p = protocol(Kind::Claude, create());
        assert!(p.frame(json!({"type":"system","subtype":"init","session_id":"foreign","slash_commands":["goal"]}), &mut Vec::new()).is_err());
    }
    #[test]
    fn native_goal_claude_unsupported_catalog_falls_back_before_goal_command() {
        let mut p = protocol(Kind::Claude, create());
        let mut out = Vec::new();
        let events = p.frame(json!({"type":"system","subtype":"init","session_id":"bound","slash_commands":["compact"]}), &mut out).unwrap();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Goal(update) if !update.native)));
        let wire = String::from_utf8(out).unwrap();
        assert!(wire.contains("LOCAL REPORT CONTRACT"));
        assert!(!wire.contains("/goal"));
    }
    #[test]
    fn native_goal_action_is_never_persisted_and_other_providers_are_not_advertised() {
        let p = protocol(Kind::Codex, create());
        let json = serde_json::to_string(&p.request.settings).unwrap();
        assert!(!json.contains("native_goal"));
        assert!(serde_json::from_str::<Settings>(&json)
            .unwrap()
            .native_goal
            .is_none());
        for kind in Kind::ALL {
            assert_eq!(
                supports_native_goal(kind),
                matches!(kind, Kind::Codex | Kind::Claude | Kind::Omp)
            );
        }
    }
}
