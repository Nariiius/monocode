//! Cross-provider delegation handler (FR-010/011/012/014).
//!
//! The lead turn receives a per-session delegation capability (core
//! `delegation::bridge`). Calls run here on the UI side: the worker runs via
//! `provider::run` on the exact pinned provider/model/account, answers (and
//! for editing modes, its edits) come back inline to the lead, and a fresh
//! reviewer returns a structured PASS/FAIL/PARTIAL verdict. Read-only runs
//! are locked with the host access mode; approvals a worker cannot answer
//! fail the delegation loudly instead of hanging.
use super::*;
use monocode_core::{
    delegation::{self, Mode},
    provider,
};
use serde_json::json;
use std::{collections::HashMap, time::Duration};

enum DelegateUpdate {
    Progress {
        id: String,
        status: String,
        delta: String,
    },
    Done {
        id: String,
        owner: String,
        status: String,
        failed: bool,
    },
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct VerifyInput {
    commands: Vec<delegation::CommandSpec>,
    timeout_secs: Option<u64>,
}

/// Parse `/delegate` / `/review` arguments:
/// `<provider> <model> <task…>` or `@preset [model] <task…>`.
/// A model token must look like one (contains `-`, `.` or `/`), so plain
/// task words are never swallowed as the model in preset form.
pub(super) fn parse_delegate_args(args: &str, review: bool) -> Result<serde_json::Value, String> {
    fn looks_like_model(token: &str) -> bool {
        !token.is_empty()
            && token
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | ':'))
            && token.contains(['-', '.', '/'])
    }
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let usage = if review {
        "Usage: /review <provider> <model> [request] or /review @preset [model] [request]"
    } else {
        "Usage: /delegate <provider> <model> [shared|worktree|read_only] <task> or /delegate @preset [model] [mode] <task>"
    };
    if tokens.is_empty() {
        return Err(usage.into());
    }
    let mut provider = String::new();
    let mut preset: Option<String> = None;
    let mut model: Option<String> = None;
    let mut idx = 0usize;
    if let Some(name) = tokens[0].strip_prefix('@') {
        if name.is_empty() {
            return Err(usage.into());
        }
        preset = Some(name.to_string());
        idx = 1;
        if idx + 1 < tokens.len() && looks_like_model(tokens[idx]) {
            model = Some(tokens[idx].to_string());
            idx += 1;
        }
    } else {
        if tokens.len() < 2 {
            return Err(usage.into());
        }
        provider = tokens[0].to_string();
        model = Some(tokens[1].to_string());
        idx = 2;
    }
    // Optional mode token after the model (delegate only): the picker
    // inserts it; typed commands may too. Default is Shared so a plain
    // /delegate actually does the work in the lead's checkout.
    let mut mode_token: Option<&str> = None;
    if !review {
        if let Some(token) = tokens.get(idx) {
            let lowered = token.to_ascii_lowercase();
            let mode = match lowered.as_str() {
                "shared" => Some("shared"),
                "worktree" => Some("worktree"),
                "read_only" | "readonly" | "read-only" => Some("read_only"),
                _ => None,
            };
            if let Some(mode) = mode {
                mode_token = Some(mode);
                idx += 1;
            }
        }
    }
    let task = tokens[idx..].join(" ");
    let mut input = json!({
        "provider": provider,
        "model": model,
        "preset": preset,
    });
    if review {
        input["request"] = json!(if task.is_empty() {
            "Review the current changes.".to_string()
        } else {
            task
        });
        input["mode"] = json!("read_only");
    } else {
        if task.is_empty() {
            return Err(usage.into());
        }
        input["task"] = json!(task);
        input["mode"] = json!(mode_token.unwrap_or("shared"));
    }
    Ok(input)
}

impl Conversation {
    fn delegate_actor(&self) -> String {
        format!("session:{}", self.summary.id)
    }

    /// Start the delegation capability server once per conversation and add
    /// its environment to every local turn (including non-room chats, which
    /// is the whole point: Kiro lead → Cursor worker without a room).
    pub(super) fn delegation_turn_environment(
        &mut self,
        settings: &mut Settings,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote() {
            return;
        }
        if self.room.delegate_server.is_none() {
            match delegation::bridge::Server::start() {
                Ok((server, calls)) => {
                    self.room.delegate_server = Some(server);
                    cx.spawn(async move |this, cx| {
                        loop {
                            while let Ok(call) = calls.try_recv() {
                                if this
                                    .update(cx, |this, cx| this.delegate_call(call, cx))
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            if this.update(cx, |_, _| ()).is_err() {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(100))
                                .await;
                        }
                    })
                    .detach();
                }
                Err(error) => {
                    self.status = format!("Could not connect delegation tools: {error}");
                    return;
                }
            }
        }
        if let (Some(server), Ok(executable)) =
            (&self.room.delegate_server, std::env::current_exe())
        {
            #[cfg(test)]
            let executable = std::env::var_os("MONOCODE_DELEGATE_TEST_EXE")
                .map(std::path::PathBuf::from)
                .unwrap_or(executable);
            settings
                .environment
                .extend(server.environment(&self.delegate_actor(), &executable.to_string_lossy()));
        }
    }

    pub(super) fn delegate_profile(
        &self,
        _kind: Kind,
        account: &Option<String>,
    ) -> Result<monocode_core::accounts::Profile, String> {
        // Like room actors, the named profile travels in settings and the
        // provider launch applies it where the CLI supports isolating homes
        // (Codex/Claude today); other CLIs use their own account state.
        match account {
            None => Ok(self.settings.account.clone()),
            Some(id) => {
                let root = self
                    .settings
                    .account
                    .root
                    .clone()
                    .ok_or("Account storage is unavailable for this profile")?;
                Ok(monocode_core::accounts::Profile::new(id, &root))
            }
        }
    }

    /// Build the worker request. Read-only workers can never write: text-only
    /// transports get no tools at all, other CLIs get plan + read-only access
    /// (the CLI enforces mode; MonoCode never claims more than that — NFR-006).
    /// Editing workers inherit the lead's access policy, never a stronger one.
    fn delegate_request(
        &self,
        v: &delegation::Validated,
        cwd: std::path::PathBuf,
        prompt: String,
    ) -> Result<provider::Request, String> {
        let kind = v.kind;
        let mut settings = monocode_core::room::clean_settings(self.settings.clone());
        settings.model = Some(v.model.clone());
        settings.effort = v.effort.clone();
        settings.account = self.delegate_profile(kind, &v.account)?;
        settings.environment = HashMap::new();
        let can_text = monocode_core::room::can_answer(kind.id());
        match v.mode {
            Mode::ReadOnly => {
                settings.access = AccessMode::ReadOnly;
                settings.text_only = false;
                settings.plan = !can_text;
            }
            Mode::Shared | Mode::Worktree => {
                if self.settings.plan || self.settings.access == AccessMode::ReadOnly {
                    settings.access = AccessMode::ReadOnly;
                    settings.text_only = false;
                    settings.plan = !can_text;
                } else {
                    // Autonomous by design: delegation cannot answer
                    // approval prompts mid-run (Supervised deadlocks).
                    settings.access = AccessMode::AutoAcceptEdits;
                    settings.text_only = false;
                    settings.plan = false;
                }
            }
        }
        Ok(provider::Request {
            kind,
            binary: provider::resolve(kind).ok_or_else(|| kind.unavailable_hint())?,
            cwd,
            prompt,
            provider_id: None,
            model: Some(v.model.clone()),
            settings,
        })
    }

    /// `/delegate` / `/review` composer commands: user-invoked delegation
    /// through the same handler the bridge uses, with results landing in
    /// the status line, Needs You outcomes, and transcripts.
    pub(super) fn delegate_command(&mut self, args: String, review: bool, cx: &mut Context<Self>) {
        let input = match parse_delegate_args(&args, review) {
            Ok(input) => input,
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
        };
        let who = match (
            input.get("preset").and_then(|v| v.as_str()),
            input.get("provider").and_then(|v| v.as_str()),
            input.get("model").and_then(|v| v.as_str()),
        ) {
            (Some(preset), _, _) => format!("Delegating via @{preset}…"),
            (_, Some(provider), Some(model)) => format!("Delegating to {provider} ({model})…"),
            _ => "Delegating…".to_string(),
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let call = delegation::bridge::Call {
            actor: "command".into(),
            id: monocode_core::mono::new_id(),
            action: if review {
                "review_changes".into()
            } else {
                "delegate_task".into()
            },
            input,
            reply: reply_tx,
        };
        let waiting = cx
            .background_executor()
            .spawn(async move { reply_rx.recv() });
        // Visible start row in the transcript (the outcome row follows).
        {
            let at = self.transcript.read(cx).source_rows().len();
            self.transcript.update(cx, |view, cx| {
                view.patch(
                    at,
                    vec![monocode_core::transcript::Row {
                        role: "assistant".into(),
                        text: who,
                        first: true,
                        sent_at: Some(monocode_core::time::now_ms()),
                    }],
                    cx,
                )
            });
        }
        cx.spawn(async move |this, cx| {
            let result = waiting.await;
            let _ = this.update(cx, |this, cx| {
                // Permanent result row: the full answer lands in the
                // transcript, not just a status-line preview.
                let result_row = match &result {
                    Ok(Ok(value)) => {
                        let answer = value["answer"].as_str().unwrap_or("");
                        let provider = value["provider"].as_str().unwrap_or_default();
                        let model = value["model"].as_str().unwrap_or_default();
                        let text = match value.get("verdict").and_then(|v| v.as_str()) {
                            Some(verdict) => format!(
                                "Review by {provider} ({model}) — {verdict}\n\n{}",
                                value
                                    .get("summary")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or(answer)
                            ),
                            None => format!(
                                "Delegated to {provider} ({model}) · {}\n\n{answer}",
                                value["mode"].as_str().unwrap_or_default()
                            ),
                        };
                        Some(monocode_core::transcript::Row {
                            role: "assistant".into(),
                            text,
                            first: true,
                            sent_at: Some(monocode_core::time::now_ms()),
                        })
                    }
                    Ok(Err(error)) => Some(monocode_core::transcript::Row {
                        role: "error".into(),
                        text: format!("Delegation failed: {error}"),
                        first: true,
                        sent_at: Some(monocode_core::time::now_ms()),
                    }),
                    Err(_) => None,
                };
                if let Some(row) = result_row {
                    let at = this.transcript.read(cx).source_rows().len();
                    this.transcript
                        .update(cx, |view, cx| view.patch(at, vec![row], cx));
                }
                this.status = match result {
                    Ok(Ok(value)) => {
                        let verdict = value.get("verdict").and_then(|v| v.as_str());
                        let answer = value.get("answer").and_then(|v| v.as_str()).unwrap_or("");
                        let preview: String = answer.chars().take(160).collect();
                        match verdict {
                            Some(verdict) => format!("Review {verdict}: {preview}"),
                            None => format!("Delegation done: {preview}"),
                        }
                    }
                    Ok(Err(error)) => format!("Delegation failed: {error}"),
                    Err(_) => "Delegation channel closed".into(),
                };
                cx.notify();
            });
        })
        .detach();
        self.delegate_call(call, cx);
    }

    fn delegate_call(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let guard: Result<(), String> = (|| {
            if !call.input.is_object() {
                return Err("Delegation input must be an object".into());
            }
            if (!self.busy && call.actor != "command" && call.actor != "plan") || self.stopping {
                return Err("This delegation capability belongs to an inactive turn".into());
            }
            Ok(())
        })();
        if let Err(error) = guard {
            let _ = call.reply.send(Err(error));
            return;
        }
        match call.action.as_str() {
            "steer_task" => self.delegate_steer(call, cx),
            "verify_changes" => self.delegate_verify(call, cx),
            "message_agent" => self.delegate_mesh_message(call, cx),
            "plan_create" => self.delegate_plan_create(call, cx),
            "plan_status" => self.delegate_plan_status(call, cx),
            "plan_complete" => self.delegate_plan_complete(call, cx),
            "project_tasks" => self.delegate_project_tasks(call, cx),
            "delegate_async" => self.delegate_async(call, cx),
            "delegate_task" => self.delegate_run(call, false, cx),
            "review_changes" => self.delegate_run(call, true, cx),
            _ => {
                let _ = call
                    .reply
                    .send(Err("Unknown delegation action; run delegate help".into()));
            }
        }
    }

    /// Agent-to-agent mesh message: append to the durable mailbox; the
    /// Shell delivery ticker routes it to the target session(s).
    pub(super) fn plan_root(&self) -> std::path::PathBuf {
        let root = crate::runtime::locked(&self.store)
            .map(|store| store.discovery_data_dir())
            .unwrap_or_default();
        monocode_core::mesh::resolve_root(&root)
    }

    fn delegate_plan_create(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let result: Result<monocode_core::orchestrate::Plan, String> = (|| {
            let goal = call
                .input
                .get("goal")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let title = call
                .input
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let tasks: Vec<monocode_core::orchestrate::PlanTask> = serde_json::from_value(
                call.input
                    .get("tasks")
                    .cloned()
                    .unwrap_or_else(|| json!([])),
            )
            .map_err(|e| format!("Invalid plan tasks: {e}"))?;
            monocode_core::orchestrate::create_plan(
                &self.plan_root(),
                &title,
                &goal,
                self.summary.id,
                self.execution_cwd(),
                tasks,
            )
        })();
        match result {
            Ok(plan) => {
                let dispatched = self.dispatch_ready_plan(&plan, cx);
                let _ = call.reply.send(Ok(json!({
                    "plan": plan,
                    "dispatched": dispatched,
                })));
            }
            Err(error) => {
                let _ = call.reply.send(Err(error));
            }
        }
        cx.notify();
    }

    fn delegate_plan_status(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let plans = monocode_core::orchestrate::load_plans(&self.plan_root());
        let wanted = call.input.get("plan_id").and_then(|v| v.as_str());
        let task_id = call.input.get("task_id").and_then(|v| v.as_str());
        let plan = plans.iter().rev().find(|plan| {
            (wanted.is_none_or(|want| plan.id == want))
                && (task_id.is_none_or(|task| plan.tasks.iter().any(|t| t.id == task)))
                && plan.coordinator_session == self.summary.id
        });
        match plan {
            Some(plan) => {
                let _ = call.reply.send(Ok(json!({"plan": plan})));
            }
            None => {
                let _ = call
                    .reply
                    .send(Err("No such orchestration plan for this session".into()));
            }
        }
        cx.notify();
    }

    fn delegate_plan_complete(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let task_id = call
            .input
            .get("task_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if task_id.is_empty() {
            let _ = call
                .reply
                .send(Err("plan_complete requires task_id".into()));
            return;
        }
        let success = call
            .input
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let result = call
            .input
            .get("result")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let root = self.plan_root();
        let mut plans = monocode_core::orchestrate::load_plans(&root);
        let wanted = call.input.get("plan_id").and_then(|v| v.as_str());
        let Some(plan) = plans.iter_mut().rev().find(|plan| {
            (wanted.is_none_or(|want| plan.id == want))
                && plan.coordinator_session == self.summary.id
                && plan.tasks.iter().any(|task| task.id == task_id)
        }) else {
            let _ = call
                .reply
                .send(Err("No orchestration plan contains that task".into()));
            return;
        };
        plan.complete(&task_id, success, result);
        let plan = plan.clone();
        let _ = monocode_core::orchestrate::update_plan(&root, &plan);
        let dispatched = self.dispatch_ready_plan(&plan, cx);
        self.conclude_plan_if_complete(&plan, cx);
        let _ = call
            .reply
            .send(Ok(json!({"plan": plan, "dispatched": dispatched})));
        cx.notify();
    }

    /// Mark a dispatched delegate task finished, persist, dispatch
    /// newly-ready tasks, and prompt the coordinator when the plan ends.
    fn finish_plan_task(
        &mut self,
        plan_id: &str,
        task_id: &str,
        success: bool,
        result: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let root = self.plan_root();
        let mut plans = monocode_core::orchestrate::load_plans(&root);
        let Some(plan) = plans.iter_mut().find(|plan| plan.id == plan_id) else {
            return;
        };
        plan.complete(task_id, success, result);
        let plan = plan.clone();
        let _ = monocode_core::orchestrate::update_plan(&root, &plan);
        self.dispatch_ready_plan(&plan, cx);
        self.conclude_plan_if_complete(&plan, cx);
        cx.notify();
    }

    /// Fire-and-forget delegation: spawn the worker, reply NOW, and let
    /// the collector message this session when it finishes — the lead
    /// keeps thinking/talking while workers run (GrokBot-style async).
    fn delegate_async(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let task_id = format!("async-{}", monocode_core::time::now_ms());
        let label: String = call
            .input
            .get("task")
            .and_then(|v| v.as_str())
            .unwrap_or("task")
            .chars()
            .take(60)
            .collect();
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let worker_call = delegation::bridge::Call {
            actor: "async".into(),
            id: task_id.clone(),
            action: "delegate_task".into(),
            input: call.input.clone(),
            reply: reply_tx,
        };
        self.delegate_run(worker_call, false, cx);
        let _ = call.reply.send(Ok(json!({
            "spawned": true,
            "id": task_id,
            "note": "Worker running in background; its result will arrive here as a message. Keep working.",
        })));
        let waiting = cx
            .background_executor()
            .spawn(async move { reply_rx.recv() });
        cx.spawn(async move |this, cx| {
            let result = waiting.await;
            let _ = this.update(cx, |this, cx| {
                let text = match result {
                    Ok(Ok(value)) => format!(
                        "[Async worker done: {label}] {}",
                        value["answer"]
                            .as_str()
                            .or_else(|| value["outcome"].as_str())
                            .unwrap_or("(no summary returned)")
                    ),
                    Ok(Err(error)) => format!("[Async worker failed: {label}] {error}"),
                    Err(_) => format!("[Async worker channel closed: {label}]"),
                };
                this.enqueue_prompt_from_shell(text, cx);
            });
        })
        .detach();
    }

    fn delegate_project_tasks(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let _ = cx;
        let root = call
            .input
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(self.execution_cwd()));
        let _ = call
            .reply
            .send(Ok(monocode_core::orchestrate::project_tasks(&root)));
    }

    /// Project floating window: delegate one selected task to a fresh
    /// worker in its own worktree; the outcome lands back in this chat.
    pub(crate) fn float_delegate_task(&mut self, task_text: String, cx: &mut Context<Self>) {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let call = delegation::bridge::Call {
            actor: "float".into(),
            id: format!("float-{}", monocode_core::time::now_ms()),
            action: "delegate_task".into(),
            input: json!({
                "provider": self.summary.provider.clone(),
                "model": self.settings.model.clone(),
                "mode": "worktree",
                "task": task_text,
            }),
            reply: reply_tx,
        };
        self.delegate_run(call, false, cx);
        let waiting = cx
            .background_executor()
            .spawn(async move { reply_rx.recv() });
        cx.spawn(async move |this, cx| {
            let result = waiting.await;
            let _ = this.update(cx, |this, cx| {
                let text = match result {
                    Ok(Ok(value)) => format!(
                        "Project delegate finished:\n{}",
                        value["answer"]
                            .as_str()
                            .or_else(|| value["outcome"].as_str())
                            .unwrap_or("(no summary returned)")
                    ),
                    Ok(Err(error)) => format!("Project delegate failed: {error}"),
                    Err(_) => "Project delegate channel closed".to_string(),
                };
                this.enqueue_prompt_from_shell(text, cx);
            });
        })
        .detach();
    }

    /// Task Board: mark a task from the board, then dispatch what unblocked.
    pub(crate) fn board_mark_plan_task(
        &mut self,
        plan_id: &str,
        task_id: &str,
        success: bool,
        cx: &mut Context<Self>,
    ) {
        self.finish_plan_task(
            plan_id,
            task_id,
            success,
            Some(if success {
                "done from Task Board".to_string()
            } else {
                "failed from Task Board".to_string()
            }),
            cx,
        );
    }

    /// Task Board: dispatch every ready task in the plan now.
    pub(crate) fn board_dispatch_plan(&mut self, plan_id: &str, cx: &mut Context<Self>) {
        let root = self.plan_root();
        let plans = monocode_core::orchestrate::load_plans(&root);
        if let Some(plan) = plans.iter().find(|plan| plan.id == plan_id) {
            let plan = plan.clone();
            self.dispatch_ready_plan(&plan, cx);
            self.conclude_plan_if_complete(&plan, cx);
        }
    }

    fn conclude_plan_if_complete(
        &mut self,
        plan: &monocode_core::orchestrate::Plan,
        cx: &mut Context<Self>,
    ) {
        if plan.is_complete() {
            let text = format!(
                "Orchestration plan \"{}\" finished. Board:\n{}",
                plan.title,
                plan.summary()
            );
            self.enqueue_prompt_from_shell(text, cx);
        }
    }

    /// Dispatch every ready task in the plan; returns dispatched task ids.
    fn dispatch_ready_plan(
        &mut self,
        plan: &monocode_core::orchestrate::Plan,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        use monocode_core::orchestrate::{PlanTask, TaskKind, TaskStatus};
        let root = self.plan_root();
        let mut dispatched = Vec::new();
        for task in plan.ready() {
            let task: &PlanTask = task;
            match &task.kind {
                TaskKind::Delegate {
                    provider,
                    model,
                    mode,
                } => {
                    let mut updated = plan.clone();
                    if !updated.mark_running(&task.id) {
                        continue;
                    }
                    let _ = monocode_core::orchestrate::update_plan(&root, &updated);
                    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                    let mode = if mode.trim().is_empty() {
                        // ETA rule: every plan task runs in its own
                        // clean worktree workspace unless the plan
                        // explicitly pins a mode.
                        "worktree".to_string()
                    } else {
                        mode.clone()
                    };
                    let call = delegation::bridge::Call {
                        actor: "plan".into(),
                        id: task.id.clone(),
                        action: "delegate_task".into(),
                        input: json!({
                            "provider": provider,
                            "model": model,
                            "mode": mode,
                            "task": format!("{}\n\nGoal: {}", task.title, plan.goal),
                        }),
                        reply: reply_tx,
                    };
                    self.delegate_run(call, false, cx);
                    let plan_id = plan.id.clone();
                    let task_id = task.id.clone();
                    let waiting = cx
                        .background_executor()
                        .spawn(async move { reply_rx.recv() });
                    cx.spawn(async move |this, cx| {
                        let result = waiting.await;
                        let _ = this.update(cx, |this, cx| {
                            let (success, text) = match result {
                                Ok(Ok(value)) => (
                                    true,
                                    value["answer"]
                                        .as_str()
                                        .map(str::to_string)
                                        .or_else(|| value["outcome"].as_str().map(str::to_string)),
                                ),
                                Ok(Err(error)) => (false, Some(error)),
                                Err(_) => (false, Some("delegate channel closed".to_string())),
                            };
                            this.finish_plan_task(&plan_id, &task_id, success, text, cx);
                        });
                    })
                    .detach();
                    dispatched.push(task.id.clone());
                }
                TaskKind::Session { session_id } => {
                    let mut updated = plan.clone();
                    if !updated.mark_running(&task.id) {
                        continue;
                    }
                    let _ = monocode_core::orchestrate::update_plan(&root, &updated);
                    let msg = monocode_core::mesh::Message {
                        id: monocode_core::mesh::new_message_id(
                            monocode_core::time::now_ms() as i64
                        ),
                        from_session: self.summary.id,
                        from_label: self.summary.title.clone(),
                        to_query: session_id.to_string(),
                        text: format!(
                            "Orchestration task {}: {}\n\nGoal: {}\nWhen done, message_agent back to session {} with your result.",
                            task.id, task.title, plan.goal, self.summary.id
                        ),
                        created_at: monocode_core::time::now_ms() as i64,
                    };
                    let _ = monocode_core::mesh::send(&root, &msg);
                    dispatched.push(task.id.clone());
                }
                TaskKind::Manual => {}
            }
            let _ = TaskStatus::Pending;
        }
        dispatched
    }

    fn delegate_mesh_message(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let result: Result<monocode_core::mesh::Message, String> = (|| {
            let to = call
                .input
                .get("to")
                .and_then(|v| v.as_str())
                .filter(|t| !t.trim().is_empty())
                .ok_or("message_agent requires to")?
                .trim()
                .to_string();
            let text = call
                .input
                .get("text")
                .and_then(|v| v.as_str())
                .filter(|t| !t.trim().is_empty())
                .ok_or("message_agent requires text")?
                .trim()
                .to_string();
            let now = monocode_core::time::now_ms() as i64;
            let msg = monocode_core::mesh::Message {
                id: monocode_core::mesh::new_message_id(now),
                from_session: self.summary.id,
                from_label: self.summary.title.clone(),
                to_query: to,
                text,
                created_at: now,
            };
            let root = crate::runtime::locked(&self.store)
                .map(|store| store.discovery_data_dir())
                .unwrap_or_default();
            let root = monocode_core::mesh::resolve_root(&root);
            monocode_core::mesh::send(&root, &msg)?;
            Ok(msg)
        })();
        match result {
            Ok(msg) => {
                let _ = call.reply.send(Ok(json!({
                    "outcome": "queued",
                    "message_id": msg.id,
                    "to": msg.to_query,
                })));
            }
            Err(error) => {
                let _ = call.reply.send(Err(error));
            }
        }
        cx.notify();
    }

    fn delegate_steer(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let result: Result<String, String> = (|| {
            let text = call.input["text"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .ok_or("steer_task requires text")?
                .to_string();
            let requested = call.input["call_id"].as_str().map(str::to_string);
            let target = match requested {
                Some(id) => Some(id),
                None if self.room.delegate_controls.len() == 1 => {
                    self.room.delegate_controls.keys().next().cloned()
                }
                None => None,
            };
            let target = target.ok_or_else(|| {
                format!(
                    "No unique running delegation to steer (running: {}); pass call_id",
                    self.room
                        .delegate_controls
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            let sender = self
                .room
                .delegate_controls
                .get(&target)
                .ok_or_else(|| format!("Delegation {target} is not running"))?;
            let message = monocode_core::follow_up::Message {
                id: monocode_core::mono::new_id(),
                text,
                steer: true,
                ..Default::default()
            };
            sender
                .send(monocode_core::agent::Control {
                    id: message.id.clone(),
                    decision: monocode_core::agent::Decision::Steer(message),
                })
                .map_err(|_| format!("Delegation {target} stopped before the steer arrived"))?;
            Ok(target)
        })();
        match result {
            Ok(target) => {
                self.status = format!("Steered delegation {target}");
                let _ = call.reply.send(Ok(json!({
                    "outcome": "steered",
                    "call_id": target,
                    "delivery": "control channel; the worker applies it at its next step (text-only workers may only see it afterwards)",
                })));
            }
            Err(error) => {
                let _ = call.reply.send(Err(error));
            }
        }
        cx.notify();
    }

    fn delegate_verify(&mut self, call: delegation::bridge::Call, cx: &mut Context<Self>) {
        let input: VerifyInput = match serde_json::from_value(call.input.clone()) {
            Ok(v) => v,
            Err(e) => {
                let _ = call
                    .reply
                    .send(Err(format!("Invalid verify_changes input: {e}")));
                return;
            }
        };
        // Reuse delegate validation for command bounds.
        let probe = delegation::DelegateRequest {
            provider: "codex".into(),
            model: Some("verify".into()),
            task: "verify".into(),
            verify_commands: input.commands.clone(),
            timeout_secs: input.timeout_secs,
            ..Default::default()
        };
        let validated = match delegation::validate_delegate(&probe) {
            Ok(v) => v,
            Err(e) => {
                let _ = call.reply.send(Err(e));
                return;
            }
        };
        let cwd = std::path::PathBuf::from(self.execution_cwd().to_owned());
        let id = call.id.clone();
        let owner = format!("delegate:{id}");
        self.status = "Running verification commands…".into();
        let (send, receive) = async_channel::bounded(4);
        cx.background_executor()
            .spawn(async move {
                let receipt = delegation::run_verifier(&cwd, &input.commands, validated.timeout);
                let verdict = receipt.verdict();
                let _ = call.reply.send(Ok(json!({
                    "outcome": verdict.id(),
                    "receipt": receipt,
                })));
                let _ = send.send_blocking(DelegateUpdate::Done {
                    id: id.clone(),
                    owner,
                    status: format!(
                        "Verification {} ({} command(s))",
                        verdict.id(),
                        receipt.commands.len()
                    ),
                    failed: verdict == delegation::Verdict::Fail,
                });
            })
            .detach();
        self.spawn_delegate_updates(receive, cx);
        cx.notify();
    }

    fn delegate_run(
        &mut self,
        call: delegation::bridge::Call,
        review: bool,
        cx: &mut Context<Self>,
    ) {
        let presets = monocode_core::presets::load(std::path::Path::new(self.execution_cwd()));
        let parsed: Result<delegation::Validated, String> = if review {
            serde_json::from_value::<delegation::ReviewRequest>(call.input.clone())
                .map_err(|e| format!("Invalid review_changes input: {e}"))
                .and_then(|mut r| {
                    monocode_core::presets::resolve_review(&mut r, &presets)?;
                    delegation::validate_review(&r)
                })
        } else {
            serde_json::from_value::<delegation::DelegateRequest>(call.input.clone())
                .map_err(|e| format!("Invalid delegate_task input: {e}"))
                .and_then(|mut r| {
                    monocode_core::presets::resolve(&mut r, &presets)?;
                    delegation::validate_delegate(&r)
                })
        };
        let validated = match parsed {
            Ok(v) => v,
            Err(e) => {
                let _ = call.reply.send(Err(e));
                return;
            }
        };
        // Same-provider re-delegation of the lead's own turn would deadlock
        // against the busy conversation only for the *same session*; a worker
        // is a fresh provider process, so any provider is allowed. File
        // claims still serialize overlapping scopes across delegates.
        let id = call.id.clone();
        let owner = format!("delegate:{id}");
        let now = monocode_core::time::now_ms();
        let claim_result = if validated.files.is_empty() {
            Ok(())
        } else {
            self.room
                .file_claims
                .claim(&owner, validated.kind.id(), &validated.files, now as i64)
        };
        if let Err(conflict) = claim_result {
            let _ = call.reply.send(Err(format!(
                "File scope {} is already claimed by {} ({}); wait for it or narrow the scope",
                conflict.file, conflict.owner, conflict.provider
            )));
            return;
        }
        let cwd = std::path::PathBuf::from(self.execution_cwd().to_owned());
        let rows = self.transcript.read(cx).source_rows().to_vec();
        let packet = delegation::context_packet(
            &self.summary.title,
            &rows
                .iter()
                .rev()
                .take(12)
                .map(|r| (r.role.clone(), r.text.clone()))
                .collect::<Vec<_>>(),
            &validated.files,
            &[],
            &[],
            6000,
        );
        let prompt = if review {
            // Filled in the background once the diff + receipt exist.
            String::new()
        } else {
            delegation::delegate_prompt(&validated, Some(&packet))
        };
        let request = match self.delegate_request(&validated, cwd.clone(), prompt) {
            Ok(r) => Some(r),
            Err(e) => {
                self.room.file_claims.release_owner(&owner);
                let _ = call.reply.send(Err(e));
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.room.delegates.insert(id.clone(), cancel.clone());
        let (control_tx, control_rx) = std::sync::mpsc::channel();
        self.room.delegate_controls.insert(id.clone(), control_tx);
        self.room
            .delegate_titles
            .insert(id.clone(), validated.task.chars().take(80).collect());
        self.status = format!(
            "{} {} ({})…",
            if review {
                "Reviewing with"
            } else {
                "Delegating to"
            },
            validated.kind.label(),
            validated.model
        );
        let (send, receive) = async_channel::bounded(4);
        let v = validated.clone();
        cx.background_executor()
            .spawn(async move {
                let result = run_delegation(
                    &v,
                    review,
                    request,
                    cwd,
                    cancel,
                    Some(control_rx),
                    Some(send.clone()),
                    &call,
                );
                let (status, _) = match &result {
                    Ok(value) => (
                        format!(
                            "Delegation to {} {}",
                            v.kind.label(),
                            if review {
                                format!(
                                    "reviewed: {}",
                                    value["verdict"].as_str().unwrap_or("partial")
                                )
                            } else {
                                "finished".into()
                            }
                        ),
                        (),
                    ),
                    Err(e) => (format!("Delegation to {} failed: {e}", v.kind.label()), ()),
                };
                let failed = result.is_err();
                match result {
                    Ok(value) => {
                        let _ = call.reply.send(Ok(value));
                    }
                    Err(e) => {
                        let _ = call.reply.send(Err(e));
                    }
                }
                let _ = send.send_blocking(DelegateUpdate::Done {
                    id: id.clone(),
                    owner: owner.clone(),
                    status,
                    failed,
                });
            })
            .detach();
        self.spawn_delegate_updates(receive, cx);
        cx.notify();
    }

    fn spawn_delegate_updates(
        &self,
        receive: async_channel::Receiver<DelegateUpdate>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Ok(update) = receive.recv().await {
                let done = matches!(update, DelegateUpdate::Done { .. });
                let _ = this.update(cx, |this, cx| {
                    match update {
                        DelegateUpdate::Progress { id, status, delta } => {
                            const CAP: usize = 64 * 1024;
                            let entry = this.room.delegate_transcripts.entry(id).or_default();
                            entry.push_str(&delta);
                            if entry.len() > CAP {
                                let excess = entry.len() - CAP;
                                entry.drain(..excess);
                            }
                            this.status = status;
                        }
                        DelegateUpdate::Done {
                            id,
                            owner,
                            status,
                            failed,
                        } => {
                            this.room.delegates.remove(&id);
                            this.room.delegate_controls.remove(&id);
                            this.room.delegate_titles.remove(&id);
                            this.room.file_claims.release_owner(&owner);
                            // Tern-style lens over the worker transcript:
                            // surface structured findings (errors, warnings,
                            // test counts) in the Needs You detail line.
                            let lens_note = this
                                .room
                                .delegate_transcripts
                                .get(&id)
                                .map(|text| monocode_core::lenses::lens_output("delegate", text))
                                .filter(|report| {
                                    report.errors > 0
                                        || report.warnings > 0
                                        || report.tests_passed.is_some()
                                })
                                .map(|report| format!(" \u{00b7} {}", report.headline));
                            this.room.delegate_outcomes.push_back(
                                monocode_core::resilience::AttentionItem {
                                    id: format!("delegate:{id}"),
                                    kind: if failed {
                                        monocode_core::resilience::AttentionKind::Failed
                                    } else {
                                        monocode_core::resilience::AttentionKind::Finished
                                    },
                                    session_id: this.summary.id,
                                    provider: this.summary.provider.clone(),
                                    title: status.clone(),
                                    detail: match &lens_note {
                                        Some(note) => format!("delegate {id}{note}"),
                                        None => format!("delegate {id}"),
                                    },
                                    created_ms: monocode_core::time::now_ms() as i64,
                                    read: false,
                                },
                            );
                            while this.room.delegate_outcomes.len() > 20 {
                                this.room.delegate_outcomes.pop_front();
                            }
                            this.status = status;
                        }
                    }
                    cx.notify();
                });
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    /// Everything in this conversation currently waiting on the human,
    /// for the shell's cross-session Needs You queue (FR-019).
    /// Files this session edited, relative to its execution cwd when
    /// possible — the active set for the Graphify view's node detail.
    pub(crate) fn touched_files(&self) -> Vec<String> {
        let cwd = std::path::Path::new(self.execution_cwd());
        self.session_edits
            .iter()
            .filter_map(|path| {
                std::path::Path::new(path)
                    .strip_prefix(cwd)
                    .ok()
                    .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            })
            .collect()
    }

    pub(crate) fn attention_items(
        &self,
        cx: &gpui::App,
    ) -> Vec<monocode_core::resilience::AttentionItem> {
        use monocode_core::resilience::{AttentionItem, AttentionKind};
        let mut out = Vec::new();
        let now = monocode_core::time::now_ms() as i64;
        fn snippet(text: &str) -> String {
            text.chars().take(140).collect()
        }
        let base = |id: String, kind: AttentionKind, title: String, detail: String| AttentionItem {
            id,
            kind,
            session_id: self.summary.id,
            provider: self.summary.provider.clone(),
            title,
            detail,
            created_ms: now,
            read: false,
        };
        if let Some(approval) = self.approvals.front() {
            out.push(base(
                format!("approval:{}:{}", self.summary.id, approval.id),
                AttentionKind::Approval,
                approval.title.clone(),
                approval.detail.clone(),
            ));
        }
        if !self.questions.is_empty() {
            out.push(base(
                format!("question:{}:{}", self.summary.id, self.questions.len()),
                AttentionKind::Question,
                "Agent needs an answer".into(),
                self.summary.title.clone(),
            ));
        }
        if self
            .settings
            .usage_limit
            .as_ref()
            .is_some_and(|limit| limit.resume_at_reset)
        {
            out.push(base(
                format!("rate-limit:{}", self.summary.id),
                AttentionKind::RateLimited,
                "Waiting for quota reset".into(),
                "Resume-at-reset is armed for this session".into(),
            ));
        }
        // External CLI conflict (FR-055): a bound provider transcript that
        // changed on disk after this session's last activity was probably
        // also driven from another terminal.
        if let Some(binding) = &self.settings.external_session {
            if let Some(path) = monocode_core::conflict::locate_transcript(binding) {
                if let Some(fp) = monocode_core::conflict::fingerprint_path(&path) {
                    let last_activity = self
                        .settings
                        .turns
                        .iter()
                        .map(|(_, info)| info.completed_at.unwrap_or(info.started_at.unwrap_or(0)))
                        .max()
                        .unwrap_or(0)
                        .max(self.summary.updated_at);
                    if monocode_core::conflict::externally_modified(true, &fp, last_activity as i64)
                    {
                        out.push(base(
                            format!("external-conflict:{}", self.summary.id),
                            AttentionKind::Blocked,
                            "Changed in another terminal?".into(),
                            format!(
                                "The {} transcript changed on disk after this session's last turn ({} bytes). Sending here may diverge the two histories — check the other terminal first.",
                                binding.source.harness, fp.len
                            ),
                        ));
                    }
                }
            }
        }
        out.extend(self.room.delegate_outcomes.iter().cloned());
        // Running delegates are visible (and their live transcript
        // viewable) until their outcome item replaces them.
        for id in self.room.delegate_controls.keys() {
            if self
                .room
                .delegate_outcomes
                .iter()
                .any(|item| item.id == format!("delegate:{id}"))
            {
                continue;
            }
            out.push(base(
                format!("delegate:{id}"),
                AttentionKind::Running,
                self.room
                    .delegate_titles
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| "Delegate running".into()),
                "In progress — transcript updates live.".into(),
            ));
        }
        // Failed last turn, classified (FR-030/031): hard stops are labelled
        // as never-auto-retry, rate limits point at their reset wake.
        if !self.busy && self.has_interrupted_turn(cx) {
            let rows = self.transcript.read(cx).source_rows();
            let start = rows
                .iter()
                .rposition(|row| row.first && row.is_prompt())
                .unwrap_or(0);
            if let Some((index, row)) = rows
                .iter()
                .enumerate()
                .skip(start)
                .find(|(_, row)| row.role == "error")
            {
                let class = monocode_core::resilience::classify_failure(&row.text);
                let detail = match &class {
                    monocode_core::resilience::FailureClass::HardStop { message, .. } => {
                        format!(
                            "Will not auto-retry (restriction/auth): {}",
                            snippet(message)
                        )
                    }
                    monocode_core::resilience::FailureClass::RateLimited { .. } => {
                        let plan = monocode_core::resilience::plan_resume(
                            &class,
                            self.summary.id,
                            &self.summary.provider,
                            1,
                            now,
                        );
                        match plan.wake_at_ms {
                            Some(wake) => {
                                format!("Rate-limited; resume-at-reset wake at {wake} if armed.")
                            }
                            None => "Rate-limited.".to_string(),
                        }
                    }
                    other => {
                        format!("Transient/unknown failure: {}", snippet(other.message()))
                    }
                };
                out.push(base(
                    format!("failed:{}:{index}", self.summary.id),
                    AttentionKind::Failed,
                    "Last turn failed".into(),
                    detail,
                ));
            }
        }
        out
    }

    /// `/export`: write a redacted Markdown + JSON copy of this conversation
    /// under `<cwd>/.monocode/exports/` and report the path in the status line.
    pub(super) fn export_conversation(&mut self, cx: &mut Context<Self>) {
        if self.input.read(cx).is_composing() {
            return;
        }
        let rows = self.transcript.read(cx).source_rows().to_vec();
        if rows.is_empty() {
            self.status = "Nothing to export yet.".into();
            cx.notify();
            return;
        }
        let title = self.summary.title.clone();
        let provider = self.summary.provider.clone();
        let model = self.model.clone();
        let session_id = self.summary.id;
        let cwd = self.execution_cwd().to_owned();
        let work = cx.background_executor().spawn(async move {
            let dir = std::path::Path::new(&cwd).join(".monocode").join("exports");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let stamp = monocode_core::time::now_ms();
            let stem = format!("conversation-{session_id}-{stamp}");
            let markdown =
                monocode_core::export::session_markdown(&title, &provider, model.as_deref(), &rows);
            let bundle = monocode_core::export::session_bundle(
                &title,
                &provider,
                model.as_deref(),
                Some(session_id),
                &rows,
            );
            let md_path = dir.join(format!("{stem}.md"));
            let json_path = dir.join(format!("{stem}.json"));
            std::fs::write(&md_path, &markdown).map_err(|e| e.to_string())?;
            std::fs::write(
                &json_path,
                serde_json::to_string_pretty(&bundle).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            Ok::<_, String>((md_path, json_path))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.status = match result {
                    Ok((md, _json)) => format!("Exported to {}", md.display()),
                    Err(error) => format!("Export failed: {error}"),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Live/finished delegate transcripts by call id (for Needs You rows).
    pub(crate) fn delegate_transcripts(&self) -> HashMap<String, String> {
        self.room.delegate_transcripts.clone()
    }

    /// Communication edges for the Needs You activity graph (FR-024 lite):
    /// room exchanges plus delegate outcomes, as (from, to, kind) labels.
    pub(crate) fn comm_edges(&self) -> Vec<(String, String, String)> {
        let mut edges = Vec::new();
        if let Some(state) = &self.room.saved {
            let label = |id: &str| match state.actor(id) {
                Ok(actor) => format!("{} ({})", actor.name, actor.provider),
                Err(_) => id.to_string(),
            };
            for exchange in state.exchanges.iter().rev().take(50) {
                let from = exchange
                    .from
                    .as_deref()
                    .map(&label)
                    .unwrap_or_else(|| "You".into());
                edges.push((from, label(&exchange.to), exchange.kind.clone()));
            }
        }
        for outcome in self.room.delegate_outcomes.iter().rev().take(20) {
            edges.push((
                "Lead agent".into(),
                outcome.title.clone(),
                outcome.kind.label().to_lowercase(),
            ));
        }
        edges
    }

    pub(super) fn cancel_delegates(&mut self) {
        for cancel in self.room.delegates.values() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Background worker (adapter): the shared core engine
/// (`delegation::execute_delegate`) does the run; this feeds its deltas
/// into the GPUI progress channel and transcript capture.
#[allow(clippy::too_many_arguments)]
fn run_delegation(
    v: &delegation::Validated,
    review: bool,
    request: Option<provider::Request>,
    cwd: std::path::PathBuf,
    cancel: Arc<AtomicBool>,
    controls: Option<std::sync::mpsc::Receiver<monocode_core::agent::Control>>,
    progress: Option<async_channel::Sender<DelegateUpdate>>,
    call: &delegation::bridge::Call,
) -> Result<serde_json::Value, String> {
    let request = request.ok_or("delegate_run always builds a request")?;
    let mut answer = String::new();
    let mut progress_cb = |delta: &str| {
        answer.push_str(delta);
        if let Some(progress) = &progress {
            let tail: String = answer
                .chars()
                .rev()
                .take(100)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let _ = progress.try_send(DelegateUpdate::Progress {
                id: call.id.clone(),
                status: format!(
                    "{} ({})… {}",
                    v.kind.label(),
                    v.model,
                    tail.replace('\n', " ")
                ),
                delta: delta.to_string(),
            });
        }
    };
    delegation::execute_delegate(
        v,
        review,
        request,
        &cwd,
        cancel,
        controls,
        &mut progress_cb,
        &call.id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegate_args_parse_provider_model_task_and_presets() {
        let v = parse_delegate_args("codex gpt-6-luna reply exactly DELEGATE_OK", false).unwrap();
        assert_eq!(v["provider"], "codex");
        assert_eq!(v["model"], "gpt-6-luna");
        assert_eq!(v["task"], "reply exactly DELEGATE_OK");

        let v = parse_delegate_args("@worker-cursor muse-ember-1.1 fix the typo", false).unwrap();
        assert_eq!(v["preset"], "worker-cursor");
        assert_eq!(v["model"], "muse-ember-1.1");

        assert_eq!(v["task"], "fix the typo");

        let v = parse_delegate_args("@worker-cursor fix the typo please", false).unwrap();
        assert_eq!(v["preset"], "worker-cursor");
        assert_eq!(v["task"], "fix the typo please");
        assert!(v["model"].is_null());

        let v = parse_delegate_args("kiro opus-5.6", true).unwrap();
        assert_eq!(v["request"], "Review the current changes.");
        assert_eq!(v["mode"], "read_only");

        assert!(parse_delegate_args("", false).is_err());
        assert!(parse_delegate_args("codex", false).is_err());
        assert!(parse_delegate_args("@worker-cursor", false).is_err());
    }

    fn named_account_profile_is_isolated_where_supported() {
        // Honest capability boundary: only Codex/Claude isolate homes today.
        assert!(monocode_core::accounts::supports_profiles(Kind::Codex));
        assert!(monocode_core::accounts::supports_profiles(Kind::Claude));
        assert!(!monocode_core::accounts::supports_profiles(Kind::Cursor));
        let root = std::env::temp_dir().join("monocode-delegate-profile-test");
        let profile = monocode_core::accounts::Profile::new("work", &root);
        let home = profile.directory(Kind::Codex).unwrap().unwrap();
        assert!(home.ends_with("work"));
        assert!(profile.directory(Kind::Cursor).is_err());
        // Mode token after the model; default is shared for /delegate.
        let v = parse_delegate_args("codex gpt-6-luna shared fix it", false).unwrap();
        assert_eq!(v["mode"], "shared");
        assert_eq!(v["task"], "fix it");
        let v = parse_delegate_args("codex gpt-6-luna worktree fix it", false).unwrap();
        assert_eq!(v["mode"], "worktree");
        let v = parse_delegate_args("codex gpt-6-luna fix shared_ptr crash", false).unwrap();
        assert_eq!(v["mode"], "shared", "default mode");
        assert_eq!(v["task"], "fix shared_ptr crash");
        let v = parse_delegate_args("@worker-codex read_only look around", false).unwrap();
        assert_eq!(v["mode"], "read_only");
        assert_eq!(v["task"], "look around");
        // Review ignores mode words (always read-only) and keeps them as request text.
        let v = parse_delegate_args("codex gpt-6-luna shared notes", true).unwrap();
        assert_eq!(v["mode"], "read_only");
        assert_eq!(v["request"], "shared notes");
    }

    #[test]
    fn verify_input_parses_argv_commands() {
        let input: VerifyInput =
            serde_json::from_value(json!({"commands":[{"argv":["cargo","test"]}]})).unwrap();
        assert_eq!(input.commands.len(), 1);
        assert_eq!(input.commands[0].argv, vec!["cargo", "test"]);
    }
}
