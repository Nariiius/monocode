//! Keep delegated traffic under its real parent, rather than merging it into
//! the assistant's answer or allowing a child completion to finish the turn.
use super::*;
use crate::tool::tasks::{AgentRun, AgentStep, Panel, TaskList};

#[derive(Default)]
pub(super) struct Activities {
    main_thread: Option<String>,
    owners: HashMap<String, String>,
    pending: Vec<Value>,
    reported_states: HashMap<String, ToolState>,
    pub(super) background_calls: std::collections::HashSet<String>,
    pub(super) claude_background: HashMap<String, String>,
    pub(super) claude_pending: std::collections::HashSet<String>,
    /// Every running Claude task in start order, as claude.ts's backgroundTasks.
    pub(super) claude_tasks: Vec<BackgroundTask>,
    /// What the UI was last told the yielded turn is waiting on.
    pub(super) published: Vec<BackgroundTask>,
}
fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}
fn state(status: &str) -> Option<ToolState> {
    match status.to_lowercase().as_str() {
        "completed" | "complete" | "done" | "finished" | "closed" | "stopped" => {
            Some(ToolState::Completed)
        }
        "failed" | "error" | "errored" | "notfound" | "not_found" => Some(ToolState::Failed),
        "interrupted" | "cancelled" | "canceled" | "killed" | "aborted" => {
            Some(ToolState::Cancelled)
        }
        "running" | "inprogress" | "in_progress" | "pending" => Some(ToolState::Running),
        _ => None,
    }
}
impl Protocol {
    pub(super) fn activity(&mut self, value: &Value, events: &mut Vec<Event>) -> bool {
        match self.request.kind {
            Kind::Codex => self.codex_activity(value, events),
            Kind::Claude => self.claude_activity(value, events),
            Kind::Pi | Kind::Omp => self.omp_activity(value, events),
            _ => false,
        }
    }
    fn agent_step(
        &mut self,
        parent: &str,
        step: AgentStep,
        model: Option<&str>,
        events: &mut Vec<Event>,
    ) {
        let Some(tool) = self.tools.get_mut(parent) else {
            return;
        };
        let Some(run) = tool.agent_mut() else { return };
        if let Some(model) = model {
            run.model = Some(model.into());
        }
        run.upsert(step);
        events.push(Event::Tool(tool.clone()));
    }
    fn codex_activity(&mut self, value: &Value, events: &mut Vec<Event>) -> bool {
        if value["id"] == 2 {
            if let Some(id) = text(&value["result"]["thread"]["id"]) {
                self.activities.main_thread = Some(id.into());
            }
        }
        let p = &value["params"];
        let method = value["method"].as_str().unwrap_or("");
        // Approval/question requests still go through the shared approval UI.
        if value.get("id").is_some()
            && (method.ends_with("/requestApproval") || method == "item/tool/requestUserInput")
        {
            return false;
        }
        let thread = text(&p["threadId"])
            .or_else(|| text(&p["thread_id"]))
            .or_else(|| text(&p["thread"]["id"]));
        if let Some(parent) = thread
            .and_then(|id| self.activities.owners.get(id))
            .cloned()
        {
            self.codex_child(&parent, method, p, events);
            return true;
        }
        if let (Some(thread), Some(main)) = (thread, self.activities.main_thread.as_deref()) {
            if thread != main {
                // A child can speak before its spawn snapshot identifies it.
                if matches!(
                    method,
                    "item/started"
                        | "item/completed"
                        | "turn/completed"
                        | "turn/aborted"
                        | "thread/started"
                ) && self.activities.pending.len() < 64
                    && value.to_string().len() <= 16 * 1024
                {
                    self.activities.pending.push(value.clone());
                }
                return true;
            }
        }
        if method == "turn/completed" {
            for item in p["turn"]["items"].as_array().into_iter().flatten() {
                if matches!(
                    item["type"].as_str(),
                    Some("collabAgentToolCall" | "subAgentActivity")
                ) {
                    self.codex_activity(&json!({"method":"item/completed","params":{"threadId":thread,"item":item}}), events);
                }
            }
        }
        if method == "turn/plan/updated" {
            let Some(list) = TaskList::from_value(p) else {
                return true;
            };
            let Some(turn) = text(&p["turnId"]).or(self.active_turn.as_deref()) else {
                return true;
            };
            let id = format!("plan:{turn}");
            let tool = self
                .tools
                .entry(id.clone())
                .or_insert_with(|| ToolCall::new(&id, "update_plan"));
            tool.input = p.to_string();
            tool.panel = Some(Panel::Tasks(list));
            tool.state = ToolState::Completed; // A received snapshot, not a claim its tasks finished.
            events.push(Event::Tool(tool.clone()));
            return true;
        }
        if !matches!(method, "item/started" | "item/completed") {
            return false;
        }
        let item = &p["item"];
        if !matches!(
            item["type"].as_str(),
            Some("collabAgentToolCall" | "subAgentActivity")
        ) {
            return false;
        }
        let Some(id) = text(&item["id"]) else {
            return true;
        };
        let action = item["tool"].as_str().unwrap_or("");
        let mut ids: Vec<String> = ["agentThreadId", "agent_thread_id"]
            .iter()
            .filter_map(|key| text(&item[*key]).map(str::to_owned))
            .collect();
        for receiver in item
            .get("receiverThreadIds")
            .or_else(|| item.get("receiver_thread_ids"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(receiver) = text(receiver) {
                ids.push(receiver.into());
            }
        }
        let states = item
            .get("agentsStates")
            .or_else(|| item.get("agents_states"))
            .and_then(Value::as_object);
        if let Some(states) = states {
            ids.extend(states.keys().cloned());
        }
        ids.sort();
        ids.dedup();
        let spawn =
            matches!(action, "spawnAgent" | "resumeAgent") || item["type"] == "subAgentActivity";
        if spawn {
            let existing = ids
                .iter()
                .find_map(|id| self.activities.owners.get(id))
                .cloned();
            let owner = existing.as_deref().unwrap_or(id);
            let tool = self
                .tools
                .entry(owner.into())
                .or_insert_with(|| ToolCall::new(owner, "collabAgentToolCall"));
            if tool.panel.is_none() {
                tool.panel = Some(Panel::Agent(Box::default()));
            }
            tool.input = item.to_string();
            if let Some(run) = tool.agent_mut() {
                for id in &ids {
                    if !run.ids.contains(id) {
                        run.ids.push(id.clone());
                    }
                    self.activities
                        .owners
                        .entry(id.clone())
                        .or_insert_with(|| owner.into());
                }
                // A second item may describe an already-named child. Keep the
                // original task title, but let it fill a missing path label.
                if owner == id || (run.name.is_none() && run.brief.is_empty()) {
                    if let Some(name) = AgentRun::from_input(item).name {
                        run.name = Some(name);
                    }
                }
                if let Some(model) = text(&item["model"]) {
                    run.model = Some(model.into());
                }
                if let Some(brief) = text(&item["prompt"]).or_else(|| text(&item["description"])) {
                    run.brief = brief.into();
                }
            }
            // The spawn RPC returning does not mean the agent has completed.
            if item["status"] == "failed" || item["kind"] == "interrupted" {
                tool.state = ToolState::Failed;
                if let Some(message) =
                    text(&item["error"]["message"]).or_else(|| text(&item["message"]))
                {
                    tool.output = message.into();
                    tool.bound_output();
                }
            }
            events.push(Event::Tool(tool.clone()));
        }
        if let Some(states) = states {
            for (thread, reported) in states {
                if let Some(status) = reported["status"].as_str().and_then(state) {
                    self.settle_child(thread, status, text(&reported["message"]), events);
                }
            }
        }
        let pending = std::mem::take(&mut self.activities.pending);
        for frame in pending {
            let thread =
                text(&frame["params"]["threadId"]).or_else(|| text(&frame["params"]["thread_id"]));
            if let Some(owner) = thread
                .and_then(|id| self.activities.owners.get(id))
                .cloned()
            {
                self.codex_child(
                    &owner,
                    frame["method"].as_str().unwrap_or(""),
                    &frame["params"],
                    events,
                );
            } else {
                self.activities.pending.push(frame);
            }
        }
        true
    }
    fn codex_child(&mut self, parent: &str, method: &str, params: &Value, events: &mut Vec<Event>) {
        if method == "thread/started" {
            if let Some(model) = text(&params["thread"]["model"]) {
                if let Some(tool) = self.tools.get_mut(parent) {
                    if let Some(run) = tool.agent_mut() {
                        run.model = Some(model.into());
                    }
                    events.push(Event::Tool(tool.clone()));
                }
            }
        } else if matches!(method, "item/started" | "item/completed") {
            let item = &params["item"];
            let Some(id) = text(&item["id"]) else { return };
            let kind = item["type"].as_str().unwrap_or("");
            if matches!(kind, "agentMessage" | "reasoning") {
                if method != "item/completed" {
                    return;
                }
                let narration = text(&item["text"]).map(str::to_owned).unwrap_or_else(|| {
                    item["summary"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|part| text(&part["text"]))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                if !narration.is_empty() {
                    self.agent_step(
                        parent,
                        AgentStep {
                            id: id.into(),
                            kind: if kind == "reasoning" {
                                "reasoning"
                            } else {
                                "message"
                            }
                            .into(),
                            text: narration,
                            state: None,
                            detail: String::new(),
                            ..AgentStep::default()
                        },
                        None,
                        events,
                    );
                }
            } else {
                let mut child_events = Vec::new();
                self.codex_tool(item, method == "item/completed", &mut child_events);
                for child in child_events {
                    if let Event::Tool(child) = child {
                        self.agent_step(parent, AgentStep::from_tool_call(&child), None, events);
                    }
                }
            }
        } else if matches!(method, "turn/completed" | "turn/aborted") {
            if let (Some(thread), Some(status)) = (
                text(&params["threadId"]).or_else(|| text(&params["thread_id"])),
                params["turn"]["status"]
                    .as_str()
                    .and_then(state)
                    .or_else(|| (method == "turn/aborted").then_some(ToolState::Cancelled)),
            ) {
                self.settle_child(
                    thread,
                    status,
                    text(&params["turn"]["error"]["message"]),
                    events,
                );
            }
        }
    }
    fn settle_child(
        &mut self,
        thread: &str,
        status: ToolState,
        message: Option<&str>,
        events: &mut Vec<Event>,
    ) {
        self.activities
            .reported_states
            .insert(thread.into(), status);
        let Some(owner) = self.activities.owners.get(thread) else {
            return;
        };
        let Some(tool) = self.tools.get_mut(owner) else {
            return;
        };
        if let Some(run) = tool.agent_mut() {
            let states = &self.activities.reported_states;
            tool.state = if run
                .ids
                .iter()
                .any(|id| states.get(id) == Some(&ToolState::Failed))
            {
                ToolState::Failed
            } else if !run.ids.is_empty()
                && run.ids.iter().all(|id| {
                    matches!(
                        states.get(id),
                        Some(ToolState::Completed | ToolState::Cancelled)
                    )
                })
                && run
                    .ids
                    .iter()
                    .any(|id| states.get(id) == Some(&ToolState::Cancelled))
            {
                ToolState::Cancelled
            } else if !run.ids.is_empty()
                && run
                    .ids
                    .iter()
                    .all(|id| states.get(id) == Some(&ToolState::Completed))
            {
                ToolState::Completed
            } else {
                ToolState::Running
            };
        }
        if let Some(message) = message {
            tool.output = message.into();
            tool.bound_output();
        }
        events.push(Event::Tool(tool.clone()));
    }
    fn claude_activity(&mut self, value: &Value, events: &mut Vec<Event>) -> bool {
        self.claude_background_list(value);
        let parent = text(&value["parent_tool_use_id"]);
        if let Some(parent) = parent {
            match value["type"].as_str() {
                Some("assistant") => {
                    let model = text(&value["message"]["model"]);
                    let message_id = text(&value["message"]["id"]);
                    for (index, block) in value["message"]["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        match block["type"].as_str() {
                            Some("tool_use") => {
                                let Some(id) = text(&block["id"]) else {
                                    continue;
                                };
                                let mut child =
                                    ToolCall::new(id, block["name"].as_str().unwrap_or("Tool"));
                                child.input = block["input"].to_string();
                                self.agent_step(
                                    parent,
                                    AgentStep::from_tool_call(&child),
                                    model,
                                    events,
                                );
                            }
                            Some("text" | "thinking") => {
                                let Some(message_id) = message_id else {
                                    continue;
                                };
                                let thinking = block["type"] == "thinking";
                                let narration = block[if thinking { "thinking" } else { "text" }]
                                    .as_str()
                                    .unwrap_or("");
                                if narration.is_empty() {
                                    continue;
                                }
                                self.agent_step(
                                    parent,
                                    AgentStep {
                                        id: format!("{message_id}:{index}"),
                                        kind: if thinking { "reasoning" } else { "message" }.into(),
                                        text: narration.into(),
                                        state: None,
                                        detail: String::new(),
                                        ..AgentStep::default()
                                    },
                                    model,
                                    events,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                Some("user") => {
                    for block in value["message"]["content"].as_array().into_iter().flatten() {
                        if block["type"] != "tool_result" {
                            continue;
                        }
                        let Some(id) = text(&block["tool_use_id"]) else {
                            continue;
                        };
                        let Some(tool) = self.tools.get_mut(parent) else {
                            continue;
                        };
                        let Some(run) = tool.agent_mut() else {
                            continue;
                        };
                        let Some(step) = run.steps.iter_mut().find(|step| step.id == id) else {
                            continue;
                        };
                        step.state = Some(if block["is_error"] == true {
                            ToolState::Failed
                        } else {
                            ToolState::Completed
                        });
                        step.detail = text_content(&block["content"]);
                        crate::tool::tasks::bound(&mut step.detail, 16 * 1024);
                        events.push(Event::Tool(tool.clone()));
                    }
                }
                Some("tool_progress") => self.claude_progress(value, parent, events),
                _ => {}
            }
            // Including nested stream deltas: the completed assistant snapshot
            // supplies stable message IDs and avoids duplicate streamed narration.
            return true;
        }
        if value["type"] == "system"
            && matches!(
                value["subtype"].as_str(),
                Some("task_started" | "task_progress" | "task_updated" | "task_notification")
            )
            && value["ambient"] != true
        {
            let subtype = value["subtype"].as_str().unwrap_or("");
            let patch = if subtype == "task_updated" {
                &value["patch"]
            } else {
                value
            };
            if let Some(id) = text(&value["task_id"]) {
                if patch["is_backgrounded"] == true {
                    self.activities.claude_background.insert(
                        id.into(),
                        text(&patch["description"])
                            .unwrap_or("Background task")
                            .into(),
                    );
                } else if patch["is_backgrounded"] == false {
                    self.activities.claude_background.remove(id);
                }
                if subtype == "task_started" {
                    self.activities.claude_pending.insert(id.into());
                }
                self.track_claude_task(id, subtype, value, patch);
                if subtype == "task_notification" {
                    let background = self.activities.claude_background.remove(id).is_some();
                    self.activities.claude_pending.remove(id);
                    if background && self.claude_result_seen {
                        // Claude may wake itself after a background result. The
                        // desktop adapter leaves a 15s window for that follow-up.
                        self.claude_resume_at = Some(Instant::now() + Duration::from_secs(15));
                    }
                }
            }
            let owner = text(&value["tool_use_id"]).map(str::to_owned).or_else(|| {
                text(&value["task_id"]).and_then(|id| self.activities.owners.get(id).cloned())
            });
            if let Some(tool) = owner.as_deref().and_then(|owner| self.tools.get_mut(owner)) {
                if tool.agent_mut().is_some() {
                    if let Some(id) = text(&value["task_id"]) {
                        if let Some(run) = tool.agent_mut() {
                            if !run.ids.iter().any(|old| old == id) {
                                run.ids.push(id.into());
                            }
                        }
                        self.activities.owners.insert(id.into(), tool.id.clone());
                    }
                    let subtype = value["subtype"].as_str().unwrap_or("");
                    let patch = if subtype == "task_updated" {
                        &value["patch"]
                    } else {
                        value
                    };
                    if patch["is_backgrounded"] == true {
                        self.activities.background_calls.insert(tool.id.clone());
                    } else if patch["is_backgrounded"] == false || subtype == "task_notification" {
                        self.activities.background_calls.remove(&tool.id);
                    }
                    if let Some(status) = patch["status"].as_str().and_then(state) {
                        tool.state = status;
                    } else if subtype == "task_started" {
                        tool.state = ToolState::Running;
                    }
                    if let Some(run) = tool.agent_mut() {
                        // Match React: keep the run's name once its trail starts.
                        if run.steps.is_empty() {
                            if let Some(description) = text(&patch["description"]) {
                                run.brief = description.into();
                            }
                        }
                        if let Some(summary) =
                            text(&value["summary"]).filter(|_| subtype == "task_progress")
                        {
                            if let Some(id) = text(&value["task_id"]) {
                                run.upsert(AgentStep {
                                    id: format!("task:{id}"),
                                    kind: "message".into(),
                                    text: summary.into(),
                                    state: None,
                                    detail: String::new(),
                                    ..AgentStep::default()
                                });
                            }
                        }
                    }
                    if subtype == "task_notification" {
                        if let Some(summary) = text(&value["summary"]) {
                            tool.output = summary.into();
                            tool.bound_output();
                        }
                    } else if let Some(error) = text(&patch["error"]) {
                        tool.output = error.into();
                        tool.bound_output();
                    }
                    events.push(Event::Tool(tool.clone()));
                }
            }
            if subtype == "task_notification" {
                if let Some(id) = text(&value["task_id"]) {
                    let status = text(&value["status"]).unwrap_or("completed");
                    let mut body = format!("Background task {id}: {status}");
                    if let Some(summary) = text(&value["summary"]) {
                        body.push('\n');
                        body.push_str(summary);
                    }
                    let severity = matches!(
                        state(status),
                        Some(ToolState::Failed | ToolState::Cancelled)
                    )
                    .then_some("concern");
                    self.notice("async-result", body, severity, Some(id), events);
                }
            }
            return true;
        }
        false
    }
    /// Mirrors claude.ts's backgroundTasks: a task runs from task_started
    /// until a terminal update, its notification, or a background_tasks_changed
    /// list that no longer has it.
    fn track_claude_task(&mut self, id: &str, subtype: &str, value: &Value, patch: &Value) {
        let tasks = &mut self.activities.claude_tasks;
        match subtype {
            "task_started" if !tasks.iter().any(|task| task.id == id) => {
                let source = text(&value["tool_use_id"]).and_then(|id| self.tools.get(id));
                let command = source
                    .filter(|tool| tool.name == "Bash")
                    .and_then(|tool| serde_json::from_str::<Value>(&tool.input).ok())
                    .and_then(|input| text(&input["command"]).map(str::to_owned));
                tasks.push(BackgroundTask {
                    id: id.into(),
                    description: text(&value["description"])
                        .unwrap_or(if command.is_some() {
                            "Background command"
                        } else {
                            "Background task"
                        })
                        .into(),
                    agent: is_agent_task(value["task_type"].as_str()),
                    command,
                    started_at: crate::time::now_ms(),
                });
            }
            "task_updated" => {
                if let Some(description) = text(&patch["description"]) {
                    if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
                        task.description = description.into();
                    }
                }
                let status = patch["status"].as_str().unwrap_or("").to_lowercase();
                if matches!(
                    status.as_str(),
                    "completed" | "failed" | "killed" | "stopped"
                ) {
                    tasks.retain(|task| task.id != id);
                }
            }
            "task_notification" => tasks.retain(|task| task.id != id),
            _ => {}
        }
    }
    /// Claude's full list of running tasks replaces the tracked one.
    pub(super) fn claude_background_list(&mut self, value: &Value) {
        if value["type"] != "system" || value["subtype"] != "background_tasks_changed" {
            return;
        }
        let rows: Vec<&Value> = value["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["ambient"] != true)
            .collect();
        let tasks = &mut self.activities.claude_tasks;
        tasks.retain(|task| rows.iter().any(|row| row["task_id"] == task.id.as_str()));
        for row in rows {
            let Some(id) = text(&row["task_id"]) else {
                continue;
            };
            if !tasks.iter().any(|task| task.id == id) {
                tasks.push(BackgroundTask {
                    id: id.into(),
                    description: text(&row["description"])
                        .unwrap_or("Background task")
                        .into(),
                    agent: is_agent_task(row["task_type"].as_str()),
                    command: None,
                    started_at: crate::time::now_ms(),
                });
            }
        }
    }
    /// Once Claude has yielded, tell the UI which tasks the turn still waits
    /// on, and clear the list when Claude picks the thread back up.
    pub(super) fn sync_background(&mut self, events: &mut Vec<Event>) {
        let waiting = if self.claude_result_seen && !self.done {
            self.activities.claude_tasks.clone()
        } else {
            Vec::new()
        };
        if waiting != self.activities.published {
            self.activities.published = waiting.clone();
            events.push(Event::Background(waiting));
        }
    }
    fn claude_progress(&mut self, value: &Value, parent: &str, events: &mut Vec<Event>) {
        let (Some(id), Some(name)) = (text(&value["tool_use_id"]), text(&value["tool_name"]))
        else {
            return;
        };
        // Progress is a child's step, never the parent Agent's final report.
        self.agent_step(
            parent,
            AgentStep {
                id: id.into(),
                kind: "tool".into(),
                text: name.into(),
                state: Some(ToolState::Running),
                detail: String::new(),
                tool_kind: Some(name.into()),
                ..AgentStep::default()
            },
            None,
            events,
        );
    }
    fn resolve_omp_parent(&mut self, child_id: &str, parent_hint: Option<&str>) -> Option<String> {
        if let Some(parent) = parent_hint {
            self.activities
                .owners
                .insert(child_id.into(), parent.into());
            let tool = self.tools.entry(parent.into()).or_insert_with(|| {
                let mut tool = ToolCall::new(parent, "task");
                tool.panel = Some(Panel::Agent(Box::default()));
                tool
            });
            if tool.panel.is_none() {
                tool.panel = Some(Panel::Agent(Box::default()));
            }
            return Some(parent.into());
        }
        if let Some(owner) = self.activities.owners.get(child_id).cloned() {
            return Some(owner);
        }
        let tool = self.tools.entry(child_id.into()).or_insert_with(|| {
            let mut tool = ToolCall::new(child_id, "task");
            tool.panel = Some(Panel::Agent(Box::default()));
            tool
        });
        if tool.panel.is_none() {
            tool.panel = Some(Panel::Agent(Box::default()));
        }
        self.activities
            .owners
            .insert(child_id.into(), child_id.into());
        Some(child_id.into())
    }

    fn omp_subagent_lifecycle(&mut self, payload: &Value, events: &mut Vec<Event>) -> bool {
        let Some(id) = text(&payload["id"]) else {
            return true;
        };
        let parent_hint = text(&payload["parentToolCallId"])
            .or_else(|| text(&payload["parentId"]))
            .or_else(|| text(&payload["parent_id"]));
        let Some(parent) = self.resolve_omp_parent(id, parent_hint) else {
            return true;
        };
        let Some(tool) = self.tools.get_mut(&parent) else {
            return true;
        };
        let status = text(&payload["status"]).unwrap_or("started");
        let terminal = matches!(
            tool.state,
            ToolState::Completed | ToolState::Failed | ToolState::Cancelled
        );
        let new_state = match status {
            "completed" => Some(ToolState::Completed),
            "failed" => Some(ToolState::Failed),
            "aborted" => Some(ToolState::Cancelled),
            _ => {
                if !terminal {
                    Some(ToolState::Running)
                } else {
                    None
                }
            }
        };
        if let Some(s) = new_state {
            tool.state = s;
        }
        let is_terminal = matches!(
            tool.state,
            ToolState::Completed | ToolState::Failed | ToolState::Cancelled
        );
        let Some(run) = tool.agent_mut() else {
            return true;
        };
        if !run.ids.iter().any(|existing| existing == id) {
            run.ids.push(id.into());
        }
        run.task_id = Some(id.into());
        if let Some(parent_id) =
            parent_hint.or_else(|| self.activities.owners.get(id).map(String::as_str))
        {
            run.parent_id = Some(parent_id.into());
        }
        if let Some(session_file) =
            text(&payload["sessionFile"]).or_else(|| text(&payload["sessionId"]))
        {
            run.session_id = Some(session_file.into());
            run.task_path = Some(session_file.into());
        }
        if let Some(agent) = text(&payload["agent"]).or_else(|| text(&payload["agentType"])) {
            run.agent_type = Some(agent.into());
            if run.name.is_none() {
                run.name = Some(agent.into());
            }
        }
        if let Some(name) = text(&payload["name"]).or_else(|| text(&payload["agentName"])) {
            run.name = Some(name.into());
        }
        if let Some(model) = text(&payload["model"]).or_else(|| text(&payload["resolvedModel"])) {
            run.model = Some(model.into());
        }
        if let Some(desc) = text(&payload["description"])
            .or_else(|| text(&payload["task"]))
            .or_else(|| text(&payload["assignment"]))
            .or_else(|| text(&payload["objective"]))
        {
            if run.brief.is_empty() {
                run.brief = desc.into();
            }
        }
        if !terminal || matches!(status, "completed" | "failed" | "aborted") {
            run.status = Some(status.into());
        }
        if is_terminal {
            run.current_tool = None;
        }
        events.push(Event::Tool(tool.clone()));
        true
    }

    fn omp_subagent_progress(&mut self, payload: &Value, events: &mut Vec<Event>) -> bool {
        let progress = &payload["progress"];
        let Some(id) = text(&progress["id"]).or_else(|| text(&payload["id"])) else {
            return true;
        };
        let parent_hint = text(&payload["parentToolCallId"])
            .or_else(|| text(&payload["parentId"]))
            .or_else(|| text(&payload["parent_id"]));
        let Some(parent) = self.resolve_omp_parent(id, parent_hint) else {
            return true;
        };
        let Some(tool) = self.tools.get_mut(&parent) else {
            return true;
        };
        let terminal = matches!(
            tool.state,
            ToolState::Completed | ToolState::Failed | ToolState::Cancelled
        );
        let status = text(&progress["status"]);
        if let Some(s) = status.and_then(|s| match s {
            "completed" => Some(ToolState::Completed),
            "failed" => Some(ToolState::Failed),
            "aborted" => Some(ToolState::Cancelled),
            _ => None,
        }) {
            tool.state = s;
        }
        let is_terminal = matches!(
            tool.state,
            ToolState::Completed | ToolState::Failed | ToolState::Cancelled
        );
        let Some(run) = tool.agent_mut() else {
            return true;
        };
        if !run.ids.iter().any(|existing| existing == id) {
            run.ids.push(id.into());
        }
        run.task_id = Some(id.into());
        if let Some(parent_id) =
            parent_hint.or_else(|| self.activities.owners.get(id).map(String::as_str))
        {
            run.parent_id = Some(parent_id.into());
        }
        if let Some(session_file) =
            text(&payload["sessionFile"]).or_else(|| text(&progress["sessionFile"]))
        {
            run.session_id = Some(session_file.into());
            run.task_path = Some(session_file.into());
        }
        if let Some(agent) = text(&payload["agent"]).or_else(|| text(&payload["agentType"])) {
            run.agent_type = Some(agent.into());
            if run.name.is_none() {
                run.name = Some(agent.into());
            }
        }
        if let Some(name) = text(&payload["name"]).or_else(|| text(&payload["agentName"])) {
            run.name = Some(name.into());
        }
        if let Some(model) = text(&progress["resolvedModel"]).or_else(|| text(&payload["model"])) {
            run.model = Some(model.into());
        }
        if let Some(brief) = text(&payload["assignment"])
            .or_else(|| text(&payload["task"]))
            .or_else(|| text(&progress["task"]))
            .or_else(|| text(&progress["description"]))
        {
            if run.brief.is_empty() {
                run.brief = brief.into();
            }
        }
        if let Some(status) = text(&progress["status"]) {
            if !terminal || matches!(status, "completed" | "failed" | "aborted") {
                run.status = Some(status.into());
            }
        }
        if let Some(intent) =
            text(&progress["lastIntent"]).or_else(|| text(&progress["currentToolIntent"]))
        {
            run.last_intent = Some(intent.into());
            if run.thinking.is_none() {
                run.thinking = Some(intent.into());
            }
        }
        if let Some(tool_name) = text(&progress["currentTool"]) {
            if !is_terminal {
                run.current_tool = Some(tool_name.into());
                let current_step = AgentStep {
                    id: format!("{id}-current"),
                    kind: "tool".into(),
                    text: format!(
                        "{tool_name} {}",
                        text(&progress["currentToolArgsKey"])
                            .or_else(|| text(&progress["currentToolArgs"]))
                            .unwrap_or("")
                    )
                    .trim()
                    .into(),
                    state: Some(ToolState::Running),
                    tool_kind: Some(tool_name.into()),
                    intent: text(&progress["currentToolIntent"]).map(str::to_owned),
                    args: text(&progress["currentToolArgs"]).map(str::to_owned),
                    ..AgentStep::default()
                };
                run.upsert(current_step);
            }
        }
        if let Some(count) = progress["toolCount"].as_u64() {
            run.tool_count = Some(count as usize);
        }
        if let Some(dur) = progress["durationMs"].as_u64() {
            run.duration_ms = Some(dur);
        }
        if let Some(cost) = progress["cost"].as_f64() {
            run.cost = Some(format!("{:.4}", cost));
        }
        if let Some(tools) = progress["recentTools"].as_array() {
            for (idx, item) in tools.iter().enumerate() {
                let Some(tool_name) = text(&item["tool"]) else {
                    continue;
                };
                let end_ms = item["endMs"].as_u64().unwrap_or(idx as u64);
                let args_display = text(&item["argsKey"])
                    .or_else(|| text(&item["args"]))
                    .unwrap_or("");
                let is_err = item["isError"].as_bool().unwrap_or(false);
                let step = AgentStep {
                    id: format!("{id}-step-{end_ms}"),
                    kind: "tool".into(),
                    text: format!("{tool_name} {args_display}").trim().into(),
                    state: Some(if is_err {
                        ToolState::Failed
                    } else {
                        ToolState::Completed
                    }),
                    tool_kind: Some(tool_name.into()),
                    intent: text(&item["intent"]).map(str::to_owned),
                    args: text(&item["args"]).map(str::to_owned),
                    is_error: Some(is_err),
                    ..AgentStep::default()
                };
                run.upsert(step);
            }
        }
        if is_terminal {
            run.current_tool = None;
        }
        events.push(Event::Tool(tool.clone()));
        true
    }

    fn omp_subagent_event(&mut self, payload: &Value, events: &mut Vec<Event>) -> bool {
        let Some(id) = text(&payload["id"]) else {
            return true;
        };
        let event = &payload["event"];
        let parent_hint = text(&payload["parentToolCallId"]).or_else(|| text(&payload["parentId"]));
        let Some(parent) = self.resolve_omp_parent(id, parent_hint) else {
            return true;
        };
        let Some(tool) = self.tools.get_mut(&parent) else {
            return true;
        };
        let Some(run) = tool.agent_mut() else {
            return true;
        };
        match event["type"].as_str() {
            Some("tool_execution_start") => {
                let step_id = text(&event["toolCallId"]).unwrap_or("tool-start");
                let tool_name = text(&event["toolName"]).unwrap_or("Tool");
                run.current_tool = Some(tool_name.into());
                let step = AgentStep {
                    id: step_id.into(),
                    kind: "tool".into(),
                    text: tool_name.into(),
                    state: Some(ToolState::Running),
                    tool_kind: Some(tool_name.into()),
                    intent: text(&event["intent"]).map(str::to_owned),
                    args: text(&event["args"])
                        .map(str::to_owned)
                        .or_else(|| Some(event["args"].to_string())),
                    ..AgentStep::default()
                };
                run.upsert(step);
            }
            Some("tool_execution_update") => {
                if let Some(step_id) = text(&event["toolCallId"]) {
                    if let Some(step) = run.steps.iter_mut().find(|s| s.id == step_id) {
                        step.detail = acp::content_text(&event["partialResult"]);
                    }
                }
            }
            Some("tool_execution_end") => {
                let step_id = text(&event["toolCallId"]).unwrap_or("tool-end");
                let tool_name = text(&event["toolName"]).unwrap_or("Tool");
                let is_err = event["isError"] == true;
                let step = AgentStep {
                    id: step_id.into(),
                    kind: "tool".into(),
                    text: tool_name.into(),
                    state: Some(if is_err {
                        ToolState::Failed
                    } else {
                        ToolState::Completed
                    }),
                    tool_kind: Some(tool_name.into()),
                    is_error: Some(is_err),
                    detail: acp::content_text(&event["result"]),
                    ..AgentStep::default()
                };
                if run.current_tool.as_deref() == Some(tool_name) {
                    run.current_tool = None;
                }
                run.upsert(step);
            }
            Some("message_update") => {
                let update_event = &event["assistantMessageEvent"];
                match update_event["type"].as_str() {
                    Some("thinking_delta") => {
                        let delta = text(&update_event["delta"])
                            .or_else(|| text(&update_event["delta"]["text"]))
                            .unwrap_or("");
                        if !delta.is_empty() {
                            let mut current = run.thinking.take().unwrap_or_default();
                            current.push_str(delta);
                            crate::tool::tasks::bound(&mut current, 16 * 1024);
                            run.thinking = Some(current);
                        }
                    }
                    Some("text_delta") => {
                        let delta = text(&update_event["delta"])
                            .or_else(|| text(&update_event["delta"]["text"]))
                            .unwrap_or("");
                        if !delta.is_empty() {
                            let step_id = format!("{id}:prose");
                            let mut prose_text = String::new();
                            if let Some(existing) = run.steps.iter().find(|s| s.id == step_id) {
                                prose_text.clone_from(&existing.text);
                            }
                            prose_text.push_str(delta);
                            crate::tool::tasks::bound(&mut prose_text, 16 * 1024);
                            let step = AgentStep {
                                id: step_id,
                                kind: "prose".into(),
                                text: prose_text,
                                state: None,
                                detail: String::new(),
                                ..AgentStep::default()
                            };
                            run.upsert(step);
                        }
                    }
                    _ => {}
                }
            }
            Some("message_end") => {
                if let Some(content) = event["message"]["content"].as_array() {
                    let mut text_acc = String::new();
                    let mut think_acc = String::new();
                    for part in content {
                        if part["type"] == "text" {
                            if let Some(t) = text(&part["text"]) {
                                text_acc.push_str(t);
                            }
                        } else if part["type"] == "thinking" {
                            if let Some(t) = text(&part["thinking"]) {
                                think_acc.push_str(t);
                            }
                        }
                    }
                    if !text_acc.is_empty() {
                        let step = AgentStep {
                            id: format!("{id}:prose"),
                            kind: "prose".into(),
                            text: text_acc,
                            state: None,
                            detail: String::new(),
                            ..AgentStep::default()
                        };
                        run.upsert(step);
                    }
                    if !think_acc.is_empty() {
                        run.thinking = Some(think_acc);
                    }
                }
            }
            Some("agent_end") => {
                run.status = Some("completed".into());
                // Child completion must NEVER finish main turn!
            }
            _ => {}
        }
        events.push(Event::Tool(tool.clone()));
        true
    }

    fn omp_agent_registry_update(&mut self, value: &Value, events: &mut Vec<Event>) -> bool {
        let items: Vec<&Value> = if let Some(arr) = value["agents"]
            .as_array()
            .or_else(|| value["subagents"].as_array())
        {
            arr.iter().collect()
        } else if let Some(arr) = value["payload"].as_array() {
            arr.iter().collect()
        } else if value.get("payload").is_some_and(Value::is_object) {
            vec![&value["payload"]]
        } else if value.get("id").is_some() {
            vec![value]
        } else {
            return true;
        };

        for item in items {
            let Some(id) = text(&item["id"]) else {
                continue;
            };
            let parent_hint = text(&item["parentId"])
                .or_else(|| text(&item["parent_id"]))
                .or_else(|| text(&item["parentToolCallId"]));
            let Some(parent) = self.resolve_omp_parent(id, parent_hint) else {
                continue;
            };
            let Some(tool) = self.tools.get_mut(&parent) else {
                continue;
            };
            let status = text(&item["status"]);
            if let Some(s) = status.and_then(|s| match s {
                "completed" => Some(ToolState::Completed),
                "failed" => Some(ToolState::Failed),
                "aborted" => Some(ToolState::Cancelled),
                _ => None,
            }) {
                tool.state = s;
            }
            let Some(run) = tool.agent_mut() else {
                continue;
            };
            if !run.ids.iter().any(|existing| existing == id) {
                run.ids.push(id.into());
            }
            run.task_id = Some(id.into());
            if let Some(parent_id) = parent_hint {
                run.parent_id = Some(parent_id.into());
            }
            if let Some(model) = text(&item["model"])
                .or_else(|| text(&item["resolvedModel"]))
                .or_else(|| text(&item["history"]["resolvedModel"]))
            {
                run.model = Some(model.into());
            }
            if let Some(session_id) = text(&item["sessionId"])
                .or_else(|| text(&item["session_id"]))
                .or_else(|| text(&item["sessionFile"]))
            {
                run.session_id = Some(session_id.into());
            }
            if let Some(task_path) = text(&item["taskPath"])
                .or_else(|| text(&item["task_path"]))
                .or_else(|| text(&item["agentPath"]))
                .or_else(|| text(&item["sessionFile"]))
            {
                run.task_path = Some(task_path.into());
            }
            if let Some(status) = text(&item["status"]) {
                run.status = Some(status.into());
            }
            // state already updated above
            if let Some(thinking) = text(&item["thinking"])
                .or_else(|| text(&item["thought"]))
                .or_else(|| text(&item["statusText"]))
                .or_else(|| text(&item["activity"]))
            {
                run.thinking = Some(thinking.into());
            }
            if let Some(agent_type) = text(&item["agent"])
                .or_else(|| text(&item["agentType"]))
                .or_else(|| text(&item["displayName"]))
            {
                run.agent_type = Some(agent_type.into());
                if run.name.is_none() {
                    run.name = Some(agent_type.into());
                }
            }
            if let Some(brief) = text(&item["task"])
                .or_else(|| text(&item["description"]))
                .or_else(|| text(&item["brief"]))
            {
                if run.brief.is_empty() {
                    run.brief = brief.into();
                }
            }
            if let Some(steps) = item["steps"].as_array() {
                for step_val in steps {
                    if let Some(step_id) = text(&step_val["id"]) {
                        let step = AgentStep {
                            id: step_id.into(),
                            kind: text(&step_val["kind"]).unwrap_or("tool").into(),
                            text: text(&step_val["text"]).unwrap_or("").into(),
                            state: text(&step_val["status"]).and_then(state),
                            detail: text(&step_val["detail"]).unwrap_or("").into(),
                            tool_kind: text(&step_val["toolKind"]).map(str::to_owned),
                            intent: text(&step_val["intent"]).map(str::to_owned),
                            args: text(&step_val["args"]).map(str::to_owned),
                            is_error: step_val["isError"].as_bool(),
                            duration_ms: step_val["durationMs"].as_u64(),
                            ..AgentStep::default()
                        };
                        run.upsert(step);
                    }
                }
            }
            if let Some(recent) = item["recentTools"]
                .as_array()
                .or_else(|| item["recent_tools"].as_array())
            {
                for (idx, r) in recent.iter().enumerate() {
                    let Some(tool_name) = text(&r["tool"]) else {
                        continue;
                    };
                    let end_ms = r["endMs"].as_u64().unwrap_or(idx as u64);
                    let args = text(&r["args"]).unwrap_or("");
                    let is_err = r["isError"].as_bool().unwrap_or(false);
                    let step = AgentStep {
                        id: format!("{id}-tool-{end_ms}"),
                        kind: "tool".into(),
                        text: format!("{tool_name} {args}").trim().into(),
                        state: Some(if is_err {
                            ToolState::Failed
                        } else {
                            ToolState::Completed
                        }),
                        tool_kind: Some(tool_name.into()),
                        intent: text(&r["intent"]).map(str::to_owned),
                        args: Some(args.into()),
                        is_error: Some(is_err),
                        ..AgentStep::default()
                    };
                    run.upsert(step);
                }
            }
            events.push(Event::Tool(tool.clone()));
        }
        true
    }

    fn omp_todo_update(&mut self, value: &Value, events: &mut Vec<Event>) -> bool {
        let data = if value["type"] == "response" {
            &value["data"]
        } else if value.get("payload").is_some() {
            &value["payload"]
        } else {
            value
        };
        let Some(list) = TaskList::from_value(data) else {
            return false;
        };
        let turn = self.active_turn.as_deref().unwrap_or("current");
        let id = format!("todo:{turn}");
        let tool = self
            .tools
            .entry(id.clone())
            .or_insert_with(|| ToolCall::new(&id, "todo"));
        tool.input = serde_json::to_string(data).unwrap_or_default();
        tool.panel = Some(Panel::Tasks(list));
        tool.state = ToolState::Completed;
        events.push(Event::Tool(tool.clone()));
        true
    }

    fn omp_activity(&mut self, value: &Value, events: &mut Vec<Event>) -> bool {
        let kind = value["type"].as_str().unwrap_or("");
        match kind {
            "subagent_lifecycle" => {
                self.omp_subagent_lifecycle(value.get("payload").unwrap_or(value), events)
            }
            "subagent_progress" => {
                self.omp_subagent_progress(value.get("payload").unwrap_or(value), events)
            }
            "subagent_event" => {
                self.omp_subagent_event(value.get("payload").unwrap_or(value), events)
            }
            "agent_registry_update" => self.omp_agent_registry_update(value, events),
            "todo_update" | "todos_update" | "set_todos" | "user_todo_edit" | "todo" => {
                self.omp_todo_update(value, events)
            }
            "response"
                if value["command"] == "get_state" && value["data"].get("todoPhases").is_some() =>
            {
                // This is a saved-state snapshot, not a model tool call. Text
                // responders have no task panel and must not appear to use tools.
                if !self.request.settings.text_only {
                    self.omp_todo_update(value, events);
                }
                // This is also the connection handshake. Preserve the task
                // snapshot, but let pi_frame configure and start the prompt.
                false
            }
            "response" if value["command"] == "set_todos" => self.omp_todo_update(value, events),
            _ => {
                if matches!(
                    kind,
                    "tool_execution_start" | "tool_execution_update" | "tool_execution_end"
                ) && matches!(
                    value["toolName"]
                        .as_str()
                        .or_else(|| value["tool"].as_str()),
                    Some("todo")
                ) {
                    let id = text(&value["toolCallId"]).unwrap_or("todo");
                    let tool = self
                        .tools
                        .entry(id.into())
                        .or_insert_with(|| ToolCall::new(id, "todo"));
                    if let Some(args) = value.get("args").or_else(|| value.get("arguments")) {
                        tool.input = args.to_string();
                    }
                    let details = &value["result"]["details"];
                    let source = if details.is_object() {
                        details
                    } else if value.get("details").is_some() {
                        &value["details"]
                    } else {
                        &value["args"]
                    };
                    if let Some(list) = TaskList::from_value(source) {
                        tool.panel = Some(Panel::Tasks(list));
                    }
                    if kind == "tool_execution_end" {
                        tool.state = ToolState::Completed;
                    } else {
                        tool.state = ToolState::Running;
                    }
                    events.push(Event::Tool(tool.clone()));
                    return true;
                }
                if (value.get("todoPhases").is_some() || value.get("phases").is_some())
                    && value.get("agents").is_none()
                    && self.omp_todo_update(value, events)
                {
                    return true;
                }
                let subagent_id = text(&value["subagentId"])
                    .or_else(|| text(&value["agentId"]).filter(|id| *id != "main"));
                if let Some(id) = subagent_id {
                    let payload = json!({
                        "id": id,
                        "event": value
                    });
                    self.omp_subagent_event(&payload, events)
                } else {
                    false
                }
            }
        }
    }
}
fn is_agent_task(task_type: Option<&str>) -> bool {
    matches!(
        task_type.map(str::to_lowercase).as_deref(),
        Some("local_agent" | "remote_agent")
    )
}
fn text_content(value: &Value) -> String {
    value.as_str().map(str::to_owned).unwrap_or_else(|| {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::tasks::TaskStatus;
    fn protocol(kind: Kind) -> Protocol {
        Protocol::new(Request {
            kind,
            binary: "unused".into(),
            cwd: "/tmp".into(),
            prompt: "Hello".into(),
            provider_id: None,
            model: None,
            settings: Default::default(),
        })
    }
    fn tool(events: &[Event]) -> &ToolCall {
        events
            .iter()
            .rev()
            .find_map(|e| {
                if let Event::Tool(tool) = e {
                    Some(tool)
                } else {
                    None
                }
            })
            .unwrap()
    }
    fn spawn(p: &mut Protocol) {
        p.frame(json!({"method":"item/completed","params":{"threadId":"main","item":{"id":"spawn-id","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","receiverThreadIds":["child"],"prompt":"Audit correctness","model":"child-model"}}}), &mut Vec::new()).unwrap();
    }
    #[test]
    fn codex_path_titles_match_tauri_for_both_item_formats() {
        for kind in ["collabAgentToolCall", "subAgentActivity"] {
            for (key, path, expected) in [
                ("agentPath", "/root/explore-auth", "Explore Auth subagent"),
                (
                    "agent_path",
                    "\\root\\pairing__dialog-parity\\",
                    "Pairing Dialog Parity subagent",
                ),
            ] {
                let mut p = protocol(Kind::Codex);
                let mut item = json!({
                    "id":"spawn-id", "type":kind, "tool":"spawnAgent", "kind":"started",
                    "receiverThreadIds":["child"], "agentThreadId":"child",
                    "prompt":"Full instructions for the delegated task.", "model":"child-model"
                });
                item[key] = json!(path);
                let events = p
                    .frame(
                        json!({"method":"item/completed","params":{"threadId":"main","item":item}}),
                        &mut Vec::new(),
                    )
                    .unwrap();
                let Some(Panel::Agent(run)) = tool(&events).panel() else {
                    panic!()
                };
                assert_eq!(run.display_name(), expected);
                assert_eq!(run.display_brief(), expected);
                assert_eq!(run.model.as_deref(), Some("child-model"));
                assert_eq!(tool(&events).state, ToolState::Running);

                // Sparse completion and child work must retain the title.
                let events = p
                    .frame(
                        json!({"method":"item/completed","params":{"threadId":"main","item":{
                            "id":"spawn-id", "type":kind, "tool":"spawnAgent", "kind":"interacted",
                            "receiverThreadIds":["child"], "agentThreadId":"child"
                        }}}),
                        &mut Vec::new(),
                    )
                    .unwrap();
                let Some(Panel::Agent(run)) = tool(&events).panel() else {
                    panic!()
                };
                assert_eq!(run.display_name(), expected);
                let events = p.frame(
                    json!({"method":"item/completed","params":{"threadId":"child","item":{
                        "id":"read", "type":"commandExecution", "command":"cat source.rs", "status":"completed"
                    }}}), &mut Vec::new(),
                ).unwrap();
                let Some(Panel::Agent(run)) = tool(&events).panel() else {
                    panic!()
                };
                assert_eq!(run.display_name(), expected);
                assert_eq!(run.steps.len(), 1);
                // Desktop persistence carries the same label back to native.
                let restored = crate::tool::tasks::from_desktop(&json!({
                    "role":"tool", "agentRun":crate::tool::tasks::desktop_agent(&run)
                }))
                .unwrap();
                assert_eq!(restored, Panel::Agent(run));
            }
        }
    }
    #[test]
    fn codex_duplicate_path_items_keep_the_original_task_title() {
        let mut p = protocol(Kind::Codex);
        spawn(&mut p);
        let events = p
            .frame(
                json!({"method":"item/completed","params":{"threadId":"main","item":{
                    "id":"activity-id", "type":"subAgentActivity", "kind":"started",
                    "agentPath":"/root/explore-auth", "agentThreadId":"child"
                }}}),
                &mut Vec::new(),
            )
            .unwrap();
        assert_eq!(tool(&events).id, "spawn-id");
        let Some(Panel::Agent(run)) = tool(&events).panel() else {
            panic!()
        };
        assert_eq!(run.display_name(), "Audit correctness");
        assert!(!p.tools.contains_key("activity-id"));
    }
    #[test]
    fn codex_completed_spawn_wait_and_child_lifecycle_keep_actual_owner() {
        let mut p = protocol(Kind::Codex);
        spawn(&mut p);
        assert_eq!(p.tools["spawn-id"].state, ToolState::Running);
        p.active_turn = Some("parent-turn".into());
        let child = p.frame(json!({"method":"item/completed","params":{"threadId":"child","item":{"id":"child-answer","type":"agentMessage","text":"Only the child said this"}}}), &mut Vec::new()).unwrap();
        assert_eq!(child.len(), 1);
        assert_eq!(tool(&child).id, "spawn-id");
        let Some(Panel::Agent(run)) = tool(&child).panel() else {
            panic!()
        };
        assert_eq!(run.ids, vec!["child"]);
        assert_eq!(run.display_name(), "Audit correctness");
        assert_eq!(run.model.as_deref(), Some("child-model"));
        assert_eq!(run.steps[0].id, "child-answer");
        assert_eq!(run.steps[0].text, "Only the child said this");
        let completed = p.frame(json!({"method":"turn/completed","params":{"threadId":"child","turn":{"id":"child-turn","status":"completed"}}}), &mut Vec::new()).unwrap();
        assert_eq!(tool(&completed).state, ToolState::Completed);
        assert_eq!(p.active_turn.as_deref(), Some("parent-turn"));
        assert!(!p.done);
        let settled = p.frame(json!({"method":"item/completed","params":{"threadId":"main","item":{"id":"wait-id","type":"collabAgentToolCall","tool":"wait","agentsStates":{"child":{"status":"failed","message":"Provider failure"}}}}}), &mut Vec::new()).unwrap();
        assert_eq!(tool(&settled).id, "spawn-id");
        assert_eq!(tool(&settled).state, ToolState::Failed);
        assert_eq!(tool(&settled).output, "Provider failure");
        assert!(!p.tools.contains_key("wait-id"));
    }
    #[test]
    fn codex_early_child_snapshots_replay_and_do_not_finish_main_turn() {
        let mut p = protocol(Kind::Codex);
        p.activities.main_thread = Some("main".into());
        let events = p.frame(json!({"method":"item/completed","params":{"threadId":"child","item":{"id":"early","type":"agentMessage","text":"Early snapshot"}}}), &mut Vec::new()).unwrap();
        assert!(events.is_empty());
        spawn(&mut p);
        let Some(Panel::Agent(run)) = p.tools["spawn-id"].panel() else {
            panic!()
        };
        assert_eq!(run.steps[0].id, "early");
        assert!(p.activities.pending.is_empty());
        let approval = p.frame(json!({"id":88,"method":"item/commandExecution/requestApproval","params":{"threadId":"child","command":"write"}}), &mut Vec::new()).unwrap();
        assert!(approval
            .iter()
            .any(|event| matches!(event, Event::Approval(_))));
    }
    #[test]
    fn codex_plan_snapshots_update_one_real_turn_and_clear_explicitly() {
        let mut p = protocol(Kind::Codex);
        let a = p.frame(json!({"method":"turn/plan/updated","params":{"turnId":"real-turn","explanation":"Inspect first","plan":[{"step":"Inspect","status":"in_progress"}]}}), &mut Vec::new()).unwrap();
        assert_eq!(tool(&a).id, "plan:real-turn");
        let b = p
            .frame(
                json!({"method":"turn/plan/updated","params":{"turnId":"real-turn","plan":[]}}),
                &mut Vec::new(),
            )
            .unwrap();
        assert_eq!(tool(&a).id, tool(&b).id);
        let Some(Panel::Tasks(list)) = tool(&b).panel() else {
            panic!()
        };
        assert!(list.items.is_empty());
    }
    #[test]
    fn claude_child_work_never_leaks_into_parent_answer_or_metrics() {
        let mut p = protocol(Kind::Claude);
        p.frame(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"agent-call","name":"Agent","input":{"description":"Correctness review","model":"requested"}}]}}), &mut Vec::new()).unwrap();
        let child = json!({"type":"assistant","parent_tool_use_id":"agent-call","message":{"id":"child-message","model":"actual-child-model","usage":{"input_tokens":999999},"content":[{"type":"text","text":"Child narration"},{"type":"tool_use","id":"child-tool","name":"Read","input":{"file_path":"source.rs"}}]}});
        let events = p.frame(child.clone(), &mut Vec::new()).unwrap();
        assert!(events.iter().all(|event| matches!(event, Event::Tool(_))));
        let Some(Panel::Agent(run)) = tool(&events).panel() else {
            panic!()
        };
        assert_eq!(run.model.as_deref(), Some("actual-child-model"));
        assert_eq!(run.steps.len(), 2);
        assert_eq!(run.steps[0].id, "child-message:0");
        p.frame(json!({"type":"user","parent_tool_use_id":"agent-call","message":{"content":[{"type":"tool_result","tool_use_id":"child-tool","content":"Read result"}]}}), &mut Vec::new()).unwrap();
        p.frame(child, &mut Vec::new()).unwrap();
        let Some(Panel::Agent(run)) = p.tools["agent-call"].panel() else {
            panic!()
        };
        assert_eq!(run.steps.len(), 2);
        assert_eq!(run.steps[1].state, Some(ToolState::Completed));
        assert_eq!(run.steps[1].detail, "Read result");
        assert!(p.tools["agent-call"].output.is_empty());
    }
    #[test]
    fn claude_task_descriptions_keep_the_name_after_child_work_starts() {
        let mut p = protocol(Kind::Claude);
        p.frame(
            json!({"type":"assistant","message":{"content":[{
                "type":"tool_use","id":"agent-call","name":"Agent",
                "input":{"description":"Review implementation"}
            }]}}),
            &mut Vec::new(),
        )
        .unwrap();
        // Task metadata can refine the name before the child starts working.
        p.frame(
            json!({"type":"system","subtype":"task_started","task_id":"review-task",
                "tool_use_id":"agent-call","description":"Correctness review"}),
            &mut Vec::new(),
        )
        .unwrap();
        p.frame(
            json!({"type":"assistant","parent_tool_use_id":"agent-call",
            "message":{"id":"child-message","content":[{
                "type":"tool_use","id":"child-read","name":"Read",
                "input":{"file_path":"source.rs"}
            }]}}),
            &mut Vec::new(),
        )
        .unwrap();

        for update in [
            json!({"type":"system","subtype":"task_progress","task_id":"review-task",
                "description":"Running cd /repo && cargo check",
                "summary":"Inspecting files"}),
            json!({"type":"system","subtype":"task_updated","task_id":"review-task",
                "patch":{"description":"Running Read phases."}}),
            json!({"type":"system","subtype":"task_notification","task_id":"review-task",
                "description":"Finished reviewing source.rs","status":"completed",
                "summary":"No regressions found."}),
        ] {
            let events = p.frame(update, &mut Vec::new()).unwrap();
            let call = tool(&events);
            let Some(Panel::Agent(run)) = call.panel() else {
                panic!()
            };
            assert_eq!(run.display_name(), "Correctness review");
            assert_eq!(run.display_brief(), "Correctness review");
            assert_eq!(run.status_line(&call.state), "1 step");
            assert!(run.steps.iter().any(|step| step.text == "Inspecting files"));
        }
        assert_eq!(p.tools["agent-call"].state, ToolState::Completed);
        assert_eq!(p.tools["agent-call"].output, "No regressions found.");
    }
    #[test]
    fn claude_task_ids_progress_and_reports_come_from_task_events() {
        let mut p = protocol(Kind::Claude);
        p.tools
            .insert("agent".into(), ToolCall::new("agent", "Agent"));
        p.frame(json!({"type":"system","subtype":"task_started","task_id":"actual-task","tool_use_id":"agent","description":"Review","is_backgrounded":true}), &mut Vec::new()).unwrap();
        p.frame(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"agent","content":"Background launch receipt"}]}}), &mut Vec::new()).unwrap();
        assert_eq!(p.tools["agent"].state, ToolState::Running);
        assert!(p.tools["agent"].output.is_empty());
        let progress = p.frame(json!({"type":"system","subtype":"task_progress","task_id":"actual-task","summary":"Inspecting files"}), &mut Vec::new()).unwrap();
        let Some(Panel::Agent(run)) = tool(&progress).panel() else {
            panic!()
        };
        assert_eq!(run.ids, vec!["actual-task"]);
        assert_eq!(run.steps[0].text, "Inspecting files");
        assert!(tool(&progress).output.is_empty());
        let done = p.frame(json!({"type":"system","subtype":"task_notification","task_id":"actual-task","status":"failed","summary":"Provider reported failure"}), &mut Vec::new()).unwrap();
        assert_eq!(tool(&done).state, ToolState::Failed);
        assert_eq!(tool(&done).output, "Provider reported failure");
        let orphan = p.frame(json!({"type":"assistant","parent_tool_use_id":"unknown","message":{"id":"x","content":[{"type":"text","text":"Unattributed child"}]}}), &mut Vec::new()).unwrap();
        assert!(orphan.is_empty());
    }
    #[test]
    fn claude_background_tasks_show_once_the_answer_yields_and_clear_as_they_finish() {
        let mut p = protocol(Kind::Claude);
        let tick = |p: &mut Protocol| {
            p.lifecycle_tick(Instant::now(), &mut Vec::new())
                .unwrap()
                .into_iter()
                .find_map(|event| match event {
                    Event::Background(tasks) => Some(tasks),
                    _ => None,
                })
        };
        p.frame(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"dev-call","name":"Bash","input":{"command":"npm run dev","run_in_background":true}}]}}), &mut Vec::new()).unwrap();
        p.frame(json!({"type":"system","subtype":"task_started","task_id":"dev","tool_use_id":"dev-call","description":"Start dev server","task_type":"local_bash","is_backgrounded":true}), &mut Vec::new()).unwrap();
        p.frame(json!({"type":"system","subtype":"task_started","task_id":"review","description":"Review","task_type":"local_agent"}), &mut Vec::new()).unwrap();
        // Work the agent is still doing in the foreground is not background.
        assert_eq!(tick(&mut p), None);

        p.frame(
            json!({"type":"result","result":"Started it."}),
            &mut Vec::new(),
        )
        .unwrap();
        let tasks = tick(&mut p).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].description, "Start dev server");
        assert_eq!(tasks[0].command.as_deref(), Some("npm run dev"));
        assert!(!tasks[0].agent && tasks[1].agent);
        assert_eq!(tick(&mut p), None, "an unchanged list is not sent again");

        p.frame(json!({"type":"system","subtype":"task_updated","task_id":"review","patch":{"status":"completed"}}), &mut Vec::new()).unwrap();
        let tasks = tick(&mut p).unwrap();
        assert_eq!(
            tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["dev"]
        );

        p.frame(
            json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(tick(&mut p), Some(Vec::new()));
    }
    #[test]
    fn omp_subagent_lifecycle_and_progress_track_metadata_and_steps() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();

        // 1. Parent starts a task tool
        p.frame(
            json!({"type":"tool_execution_start","toolCallId":"call_task_1","toolName":"task","args":{"task":"explore"}}),
            &mut out,
        )
        .unwrap();

        // 2. Subagent lifecycle started
        let events = p
            .frame(
                json!({
                    "type": "subagent_lifecycle",
                    "payload": {
                        "id": "scout-1",
                        "agent": "scout",
                        "parentToolCallId": "call_task_1",
                        "sessionFile": "/tmp/scout-1.jsonl",
                        "description": "Explore authentication",
                        "status": "started"
                    }
                }),
                &mut out,
            )
            .unwrap();

        assert!(!events.is_empty());
        let call1 = tool(&events);
        let run = call1
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(run.task_id.as_deref(), Some("scout-1"));
        assert_eq!(run.parent_id.as_deref(), Some("call_task_1"));
        assert_eq!(run.session_id.as_deref(), Some("/tmp/scout-1.jsonl"));
        assert_eq!(run.task_path.as_deref(), Some("/tmp/scout-1.jsonl"));
        assert_eq!(run.agent_type.as_deref(), Some("scout"));
        assert_eq!(run.brief, "Explore authentication");
        assert_eq!(run.status.as_deref(), Some("started"));

        // 3. Subagent progress with resolvedModel, cost, tools
        let events = p
            .frame(
                json!({
                    "type": "subagent_progress",
                    "payload": {
                        "index": 1,
                        "agent": "scout",
                        "parentToolCallId": "call_task_1",
                        "sessionFile": "/tmp/scout-1.jsonl",
                        "progress": {
                            "id": "scout-1",
                            "status": "running",
                            "resolvedModel": "claude-3-5-sonnet",
                            "lastIntent": "Inspecting auth.rs",
                            "currentTool": "read",
                            "currentToolArgs": "{\"path\":\"src/auth.rs\"}",
                            "currentToolArgsKey": "src/auth.rs",
                            "toolCount": 2,
                            "durationMs": 1500,
                            "cost": 0.0035,
                            "recentTools": [
                                {
                                    "tool": "grep",
                                    "args": "auth",
                                    "intent": "Find auth references",
                                    "isError": false,
                                    "endMs": 100
                                }
                            ]
                        }
                    }
                }),
                &mut out,
            )
            .unwrap();

        let call2 = tool(&events);
        let run = call2
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(run.model.as_deref(), Some("claude-3-5-sonnet"));
        assert_eq!(run.last_intent.as_deref(), Some("Inspecting auth.rs"));
        assert_eq!(run.thinking.as_deref(), Some("Inspecting auth.rs"));
        assert_eq!(run.tool_count, Some(2));
        assert_eq!(run.duration_ms, Some(1500));
        assert_eq!(run.cost.as_deref(), Some("0.0035"));
        assert!(run.steps.iter().any(|s| s.text.contains("grep auth")));

        // 4. Subagent event: text delta does not leak to main conversation
        let events = p
            .frame(
                json!({
                    "type": "subagent_event",
                    "payload": {
                        "id": "scout-1",
                        "event": {
                            "type": "message_update",
                            "assistantMessageEvent": {
                                "type": "text_delta",
                                "delta": "Child reasoning text"
                            }
                        }
                    }
                }),
                &mut out,
            )
            .unwrap();

        // No Event::Text emitted for main conversation!
        assert!(!events.iter().any(|e| matches!(e, Event::Text(_))));
        let call3 = tool(&events);
        let run = call3
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert!(run
            .steps
            .iter()
            .any(|s| s.text.contains("Child reasoning text")));

        // 5. Subagent completion does not finish main turn
        p.frame(
            json!({
                "type": "subagent_lifecycle",
                "payload": {
                    "id": "scout-1",
                    "status": "completed"
                }
            }),
            &mut out,
        )
        .unwrap();

        assert!(!p.is_finishing());
        assert!(!p.done);
    }

    #[test]
    fn omp_agent_registry_update_v2_extracts_metadata_and_unknown_schema_does_not_fabricate() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();

        p.frame(
            json!({"type":"tool_execution_start","toolCallId":"call_parent","toolName":"task"}),
            &mut out,
        )
        .unwrap();

        // Unknown / malformed schema without IDs must not fabricate state
        let events = p
            .frame(
                json!({"type":"agent_registry_update","unrecognized_field": 42}),
                &mut out,
            )
            .unwrap();
        assert!(events.is_empty());

        // Valid v2 agent_registry_update
        let events = p
            .frame(
                json!({
                    "type": "agent_registry_update",
                    "agents": [
                        {
                            "id": "agent-v2",
                            "parentId": "call_parent",
                            "agent": "reviewer",
                            "resolvedModel": "gpt-4o",
                            "sessionFile": "/path/to/transcript.jsonl",
                            "taskPath": "/path/to/transcript.jsonl",
                            "status": "running",
                            "thinking": "Deep analysis",
                            "task": "Review security",
                            "recentTools": [
                                {
                                    "tool": "search",
                                    "args": "eval",
                                    "intent": "check eval usage",
                                    "endMs": 500
                                }
                            ]
                        }
                    ]
                }),
                &mut out,
            )
            .unwrap();

        assert!(!events.is_empty());
        let call4 = tool(&events);
        let run = call4
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(run.task_id.as_deref(), Some("agent-v2"));
        assert_eq!(run.parent_id.as_deref(), Some("call_parent"));
        assert_eq!(run.model.as_deref(), Some("gpt-4o"));
        assert_eq!(run.session_id.as_deref(), Some("/path/to/transcript.jsonl"));
        assert_eq!(run.task_path.as_deref(), Some("/path/to/transcript.jsonl"));
        assert_eq!(run.thinking.as_deref(), Some("Deep analysis"));
        assert_eq!(run.status.as_deref(), Some("running"));
        assert_eq!(run.brief, "Review security");
        assert!(run.steps.iter().any(|s| s.text.contains("search eval")));
    }
    #[test]
    fn omp_todo_protocol_fixture_phase_updates_current_task_and_blockers() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();

        let todo_payload = json!({
            "type": "todo_update",
            "phases": [
                {
                    "name": "Audit",
                    "tasks": [
                        {"content": "Review current code", "status": "completed"},
                        {"content": "Legacy task to skip", "status": "abandoned"}
                    ]
                },
                {
                    "name": "Refactor",
                    "tasks": [
                        {"content": "Rewrite parsing", "status": "in_progress"},
                        {"content": "Benchmark tests", "status": "blocked", "blocker": "Waiting on test cluster"}
                    ]
                }
            ]
        });

        let events = p.frame(todo_payload, &mut out).unwrap();
        assert!(!events.is_empty());
        let t = tool(&events);
        assert_eq!(t.name, "todo");
        let Some(Panel::Tasks(list)) = t.panel() else {
            panic!("expected Tasks panel");
        };

        assert_eq!(list.phases.len(), 2);
        assert_eq!(list.items.len(), 4);
        assert_eq!(list.current_phase.as_deref(), Some("Refactor"));
        assert_eq!(list.current_task.as_deref(), Some("Rewrite parsing"));

        let abandoned = list
            .items
            .iter()
            .find(|i| i.text == "Legacy task to skip")
            .unwrap();
        assert_eq!(abandoned.status, TaskStatus::Abandoned);
        assert_ne!(abandoned.status, TaskStatus::Completed);
        assert_ne!(abandoned.status, TaskStatus::Pending);

        let blocked = list
            .items
            .iter()
            .find(|i| i.text == "Benchmark tests")
            .unwrap();
        assert_eq!(blocked.status, TaskStatus::Blocked);
        assert_eq!(blocked.blocker.as_deref(), Some("Waiting on test cluster"));

        // RPC response for set_todos also updates task state
        let rpc_response = json!({
            "type": "response",
            "command": "set_todos",
            "success": true,
            "data": {
                "todoPhases": [
                    {
                        "name": "Refactor",
                        "tasks": [
                            {"content": "Rewrite parsing", "status": "completed"}
                        ]
                    }
                ]
            }
        });
        let events2 = p.frame(rpc_response, &mut out).unwrap();
        let t2 = tool(&events2);
        let Some(Panel::Tasks(list2)) = t2.panel() else {
            panic!("expected Tasks panel");
        };
        assert_eq!(list2.items.len(), 1);
        assert_eq!(list2.items[0].status, TaskStatus::Completed);
    }

    #[test]
    fn omp_subagent_terminal_child_never_revived_on_late_progress() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();

        // 1. Child lifecycle started
        p.frame(
            json!({
                "type": "subagent_lifecycle",
                "payload": {
                    "id": "child-term-1",
                    "agent": "worker",
                    "status": "started",
                    "description": "Short task"
                }
            }),
            &mut out,
        )
        .unwrap();

        // 2. Child completes (terminal)
        let events = p
            .frame(
                json!({
                    "type": "subagent_lifecycle",
                    "payload": {
                        "id": "child-term-1",
                        "status": "completed"
                    }
                }),
                &mut out,
            )
            .unwrap();
        let t = tool(&events);
        assert_eq!(t.state, ToolState::Completed);
        let run = t
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(run.status.as_deref(), Some("completed"));
        assert!(run.current_tool.is_none());

        // 3. Stale progress arrives with running status and currentTool
        let events_stale = p
            .frame(
                json!({
                    "type": "subagent_progress",
                    "payload": {
                        "id": "child-term-1",
                        "progress": {
                            "id": "child-term-1",
                            "status": "running",
                            "currentTool": "late_bash",
                            "currentToolArgs": "-c 'echo late'"
                        }
                    }
                }),
                &mut out,
            )
            .unwrap();

        let t_stale = tool(&events_stale);
        // Tool state MUST remain Completed, NEVER revived to Running!
        assert_eq!(t_stale.state, ToolState::Completed);
        let run_stale = t_stale
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(run_stale.status.as_deref(), Some("completed"));
        assert!(run_stale.current_tool.is_none());

        // 4. Stale lifecycle "started" arrives late
        let events_stale_life = p
            .frame(
                json!({
                    "type": "subagent_lifecycle",
                    "payload": {
                        "id": "child-term-1",
                        "status": "started"
                    }
                }),
                &mut out,
            )
            .unwrap();
        let t_stale_life = tool(&events_stale_life);
        assert_eq!(t_stale_life.state, ToolState::Completed);
    }

    #[test]
    fn omp_subagent_never_infers_progress_from_prose() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();

        p.frame(
            json!({
                "type": "subagent_lifecycle",
                "payload": {
                    "id": "child-prose-1",
                    "agent": "coder",
                    "status": "started",
                    "description": "Code review"
                }
            }),
            &mut out,
        )
        .unwrap();

        // Assistant emits prose claiming work is done
        let events = p
            .frame(
                json!({
                    "type": "subagent_event",
                    "payload": {
                        "id": "child-prose-1",
                        "event": {
                            "type": "message_update",
                            "assistantMessageEvent": {
                                "type": "text_delta",
                                "delta": "I have completed all the work successfully. 100% done."
                            }
                        }
                    }
                }),
                &mut out,
            )
            .unwrap();

        let t = tool(&events);
        // State must NOT be inferred as Completed from prose! It remains Running.
        assert_eq!(t.state, ToolState::Running);
        let run = t
            .panel()
            .and_then(|p| match p {
                Panel::Agent(r) => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(run.status.as_deref(), Some("started"));
        let prose_step = run.steps.iter().find(|s| s.kind == "prose").unwrap();
        assert!(prose_step.state.is_none());
    }
}
