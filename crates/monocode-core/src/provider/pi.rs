//! Pi/omp's NDJSON RPC. Kept separate from JSON-RPC: acknowledgements are not
//! turn completion, and retries/compaction can outlive an individual agent_end.
use super::*;
pub(crate) mod errors;

#[derive(Default)]
pub(super) struct State {
    message: usize,
    cache_mode_applied: bool,
    window: Option<u64>,
    retrying: bool,
    compacting: bool,
    pub(super) finishing: bool,
    error: Option<String>,
    account_restricted: bool,
    deadlines: HashMap<&'static str, Instant>,
    cancelling: bool,
    generation: u64,
    pending: HashMap<String, &'static str>,
    prompt_id: String,
    catalog_started: Option<Instant>,
    catalog_changed: Option<Instant>,
    catalog_poll: Option<Instant>,
    catalog_signature: String,
    catalog_models: HashMap<String, Value>,
    fast_supported: bool,
    pub(super) provider_owns_continuation: bool,
}

pub(super) fn configure(command: &mut Command, request: &Request, probe: bool) {
    command.args(["--mode", "rpc"]);
    if probe || request.settings.text_only {
        command.arg("--no-session");
    }
    if request.settings.text_only {
        command.args(["--no-extensions", "--no-tools", "--no-skills"]);
        command.arg(if request.kind == Kind::Omp {
            "--no-rules"
        } else {
            "--no-context-files"
        });
    } else if request.settings.plan || request.settings.access == AccessMode::ReadOnly {
        command.args([
            "--tools",
            if request.kind == Kind::Omp {
                "read,grep,glob,lsp"
            } else {
                "read,grep,find,ls"
            },
        ]);
    }
    if let Some(id) = &request.provider_id {
        command.args([
            if request.kind == Kind::Omp {
                "--resume"
            } else {
                "--session"
            },
            id,
        ]);
    }
    if !probe && !request.settings.text_only {
        if let Some(text) =
            crate::delegation::bridge::pi_instructions(&request.settings.environment)
        {
            command.arg(format!("--append-system-prompt={text}"));
        }
    }
    if let Some(model) = request.model.as_ref().filter(|model| {
        (request.kind == Kind::Omp && !model.trim().is_empty())
            || model
                .split_once('/')
                .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
    }) {
        command.args(["--model", model]);
    }
}
impl Protocol {
    #[cfg(test)]
    pub fn set_provider_owns_continuation(&mut self, enabled: bool) {
        self.pi.provider_owns_continuation = enabled;
    }
    #[cfg(test)]
    pub fn is_finishing(&self) -> bool {
        self.pi.finishing
    }
    pub(super) fn pi_send(
        &mut self,
        id: &'static str,
        mut request: Value,
        seconds: u64,
        stdin: &mut impl Write,
    ) -> Result<(), String> {
        let wire = if self.pi.generation <= 1 {
            id.into()
        } else {
            format!("{id}:{}", self.pi.generation)
        };
        request["id"] = wire.clone().into();
        self.pi.pending.retain(|_, pending| *pending != id);
        self.pi.pending.insert(wire.clone(), id);
        if id == "native-prompt" {
            self.pi.prompt_id = wire;
        }
        self.pi
            .deadlines
            .insert(id, Instant::now() + Duration::from_secs(seconds));
        write_json(stdin, request)
    }
    pub(super) fn pi_cancel(&mut self, stdin: &mut impl Write) -> Result<(), String> {
        self.pi.cancelling = true;
        self.pi.deadlines.clear();
        self.pi.pending.clear();
        for id in self
            .approvals
            .keys()
            .chain(self.questions.keys())
            .cloned()
            .collect::<Vec<_>>()
        {
            self.respond(
                Control {
                    id,
                    decision: Decision::Deny,
                },
                stdin,
            )?;
        }
        self.pi_send("native-abort", json!({"type":"abort"}), 5, stdin)
    }
    pub(super) fn pi_tick(&mut self, stdin: &mut impl Write) -> Result<Vec<Event>, String> {
        if self.probe && self.request.kind == Kind::Pi {
            if self
                .pi
                .catalog_started
                .is_some_and(|started| started.elapsed() >= Duration::from_secs(45))
            {
                if self.pi.catalog_models.is_empty() {
                    return Err("Pi model discovery timed out".into());
                }
                self.pi_catalog_finish();
                return Ok(Vec::new());
            }
            if self
                .pi
                .catalog_poll
                .is_some_and(|poll| Instant::now() >= poll)
            {
                self.pi.catalog_poll = None;
                self.pi_send(
                    "native-models",
                    json!({"type":"get_available_models"}),
                    45,
                    stdin,
                )?;
            }
        }
        let expired: Vec<_> = self
            .pi
            .deadlines
            .iter()
            .filter(|(_, deadline)| Instant::now() >= **deadline)
            .map(|(id, _)| *id)
            .collect();
        let mut events = Vec::new();
        for id in expired {
            self.pi.deadlines.remove(id);
            self.pi.pending.retain(|_, pending| *pending != id);
            if self.done {
                break;
            }
            events.extend(self.pi_response_failure(id, "RPC request timed out", stdin)?);
        }
        Ok(events)
    }
    fn pi_finish(&mut self) -> Result<Vec<Event>, String> {
        self.pi.deadlines.clear();
        self.pi.pending.clear();
        if !self.pi.cancelling {
            if let Some(error) = self.pi.error.take() {
                return Err(error);
            }
        }
        self.done = true;
        Ok(vec![Event::Done])
    }
    fn pi_error_text(&self, error: &str) -> String {
        if self.request.kind == Kind::Omp {
            errors::google_account_restriction(error).unwrap_or_else(|| error.into())
        } else {
            error.into()
        }
    }
    fn pi_response_failure(
        &mut self,
        id: &str,
        error: &str,
        stdin: &mut impl Write,
    ) -> Result<Vec<Event>, String> {
        match id {
            "native-goal-check" if native_goal::unsupported(&Value::String(error.into())) => {
                let events = self.goal_fallback()?;
                self.pi_prompt(stdin)?;
                Ok(events)
            }
            "native-commands" if !self.command_probe => Ok(Vec::new()),
            "native-thinking" => Err(format!(
                "Thinking setting was rejected; no prompt was sent: {error}"
            )),
            "native-fast" if self.request.settings.fast => Err(format!(
                "Fast mode was rejected; no prompt was sent: {error}"
            )),
            "native-fast" => {
                self.pi_prompt(stdin)?;
                Ok(if self.request.settings.fast {
                    vec![Event::Status(error.into())]
                } else {
                    Vec::new()
                })
            }
            // Stats improve the context meter, but cannot fail a completed turn.
            "native-stats" | "native-abort" => self.pi_finish(),
            _ => Err(format!(
                "{}: {}",
                self.request.kind.label(),
                self.pi_error_text(error)
            )),
        }
    }
    pub(super) fn pi_start(&mut self, stdin: &mut impl Write) -> Result<(), String> {
        let generation = self.pi.generation + 1;
        let provider_owns_continuation = self.request.kind == Kind::Omp
            && (self.request.settings.plan
                || self.request.settings.operator
                || self.request.settings.orchestrator);
        self.pi = State {
            generation,
            provider_owns_continuation,
            ..State::default()
        };
        if self.command_probe {
            self.pi_send(
                "native-commands", json!({"type":if self.request.kind == Kind::Omp { "get_available_commands" } else { "get_commands" }}), 15, stdin,
            )
        } else if self.probe {
            self.pi.catalog_started = Some(Instant::now());
            self.pi.catalog_changed = self.pi.catalog_started;
            self.pi_send(
                "native-models",
                json!({"type":"get_available_models"}),
                45,
                stdin,
            )
        } else {
            self.pi_send("native-state", json!({"type":"get_state"}), 45, stdin)
        }
    }
    fn pi_catalog_finish(&mut self) {
        self.catalog_result =
            Some(json!({"models":self.pi.catalog_models.values().collect::<Vec<_>>()}));
        self.pi.deadlines.clear();
        self.pi.pending.clear();
        self.done = true;
    }
    fn pi_prompt(&mut self, stdin: &mut impl Write) -> Result<(), String> {
        if self.request.kind == Kind::Omp
            && !self.pi.cache_mode_applied
            && !self.request.settings.text_only
        {
            if let Some(mode) = self.request.settings.cache_warming.as_deref() {
                if !matches!(mode, "off" | "streaming" | "idle") {
                    return Err("Invalid OMP cache warming mode".into());
                }
                return self.pi_send(
                    "native-cache-warming",
                    json!({"type":"set_cache_warming","mode":mode}),
                    15,
                    stdin,
                );
            }
        }
        if self.omp_goal_start(stdin)? {
            return Ok(());
        }
        if self.compact {
            return self.pi_send("native-compact", json!({"type":"compact"}), 30 * 60, stdin);
        }
        self.pi_send(
            "native-prompt", json!({"type":"prompt","message":self.request.prompt,"images":self.request.pi_images()?}),
            if self.request.kind == Kind::Omp {30 * 60} else {15}, stdin,
        )
    }
    fn pi_fast(&mut self, stdin: &mut impl Write) -> Result<(), String> {
        if self.request.kind == Kind::Omp && self.pi.fast_supported {
            self.pi_send(
                "native-fast",
                json!({"type":"set_fast_mode","enabled":self.request.settings.fast}),
                15,
                stdin,
            )
        } else {
            self.pi_prompt(stdin)
        }
    }
    fn pi_model_settings(&mut self, model: &Value) {
        crate::diagnostics::record_cache_model(&self.request, model);
        self.pi.fast_supported = false;
        if let Some(model) =
            crate::catalog::pi_models(self.request.kind, &json!({"models":[model]})).pop()
        {
            self.pi.fast_supported = model.fast;
            model.constrain_settings(&mut self.request.settings);
        }
    }
    fn pi_thinking(&mut self, stdin: &mut impl Write) -> Result<(), String> {
        if let Some(level) = self
            .request
            .settings
            .model_settings
            .get("thinking")
            .or(self.request.settings.effort.as_ref())
            .filter(|level| {
                matches!(
                    level.as_str(),
                    "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
            })
        {
            self.pi_send(
                "native-thinking",
                json!({"type":"set_thinking_level","level":level}),
                15,
                stdin,
            )
        } else {
            self.pi_fast(stdin)
        }
    }
    fn pi_settle(&mut self, stdin: &mut impl Write) -> Result<(), String> {
        self.pi.finishing = true;
        // A provider may finish before its prompt acknowledgement arrives.
        self.pi.deadlines.remove("native-prompt");
        self.pi_send(
            "native-stats",
            json!({"type":"get_session_stats"}),
            4,
            stdin,
        )
    }
    pub(super) fn pi_frame(
        &mut self,
        v: Value,
        stdin: &mut impl Write,
    ) -> Result<Vec<Event>, String> {
        let mut events = Vec::new();
        // The preceding restriction frame already emitted its diagnostics and
        // requested abort. Never let a retry/goal continuation clear that error.
        if self.pi.account_restricted {
            return self.pi_finish();
        }
        if crate::diagnostics::record_cache_frame(&self.request, &v) {
            return Ok(events);
        }
        let kind = v["type"].as_str().unwrap_or("");
        if kind == "response" {
            let wire = v["id"].as_str().unwrap_or("");
            if self.request.kind == Kind::Omp
                && v["command"] == "prompt"
                && wire == self.pi.prompt_id
                && v["success"] == false
            {
                return Err(self.pi_error_text(v["error"].as_str().unwrap_or("OMP command failed")));
            }
            let id = match self.pi.pending.remove(wire) {
                Some(id) => id,
                None if self.pi.generation == 0 => wire,
                None => return Ok(events),
            };
            // A timed-out optional control can answer after the prompt began.
            // Ignore that stale response rather than submit the prompt twice.
            let tracked = self.pi.deadlines.remove(id).is_some();
            if !tracked && matches!(id, "native-thinking" | "native-fast") {
                return Ok(events);
            }
            if v["success"] == false {
                return self.pi_response_failure(
                    id,
                    v["error"].as_str().unwrap_or("RPC request failed"),
                    stdin,
                );
            }
            match id {
                "native-goal-check" | "native-goal-mutate" => {
                    return self.omp_goal_response(id, &v, stdin);
                }
                "native-models" => {
                    if self.request.kind == Kind::Omp {
                        self.catalog_result = Some(v["data"].clone());
                        self.done = true;
                    } else {
                        let data = v["data"].get("models").unwrap_or(&v["data"]);
                        let signature = data.to_string();
                        if signature != self.pi.catalog_signature {
                            self.pi.catalog_signature = signature;
                            self.pi.catalog_changed = Some(Instant::now());
                        }
                        for model in data.as_array().into_iter().flatten() {
                            if let (Some(provider), Some(id)) =
                                (model["provider"].as_str(), model["id"].as_str())
                            {
                                self.pi
                                    .catalog_models
                                    .insert(format!("{provider}/{id}"), model.clone());
                            }
                        }
                        if self
                            .pi
                            .catalog_started
                            .is_some_and(|started| started.elapsed() >= Duration::from_secs(5))
                            && self
                                .pi
                                .catalog_changed
                                .is_some_and(|changed| changed.elapsed() >= Duration::from_secs(1))
                        {
                            self.pi_catalog_finish();
                        } else {
                            self.pi.catalog_poll =
                                Some(Instant::now() + Duration::from_millis(500));
                        }
                    }
                }
                "native-commands" => {
                    if self.command_probe {
                        if !v["data"]["commands"].is_array() {
                            return Err(
                                "Provider command catalog returned no commands array".into()
                            );
                        }
                        self.done = true;
                    }
                    events.push(Event::Commands(super::commands::parse_commands(
                        self.request.kind,
                        &v["data"]["commands"],
                    )));
                }
                "native-compact" => {
                    events.push(Event::Context {
                        used: v["data"]["estimatedTokensAfter"].as_u64(),
                        window: self.pi.window,
                    });
                    events.push(Event::Done);
                    self.done = true;
                }
                "native-state" => {
                    self.goal.existing_active = v["data"]["goal"]["enabled"] == true;
                    if self.request.settings.local_goal_id.is_some()
                        && v["data"]["goal"]["enabled"] == true
                    {
                        return Err("Pause OMP's native goal before starting an app-managed goal; no prompt was sent".into());
                    }
                    if let Some(expected) = self.request.required_session_id() {
                        let actual = v["data"]["sessionId"]
                            .as_str()
                            .or_else(|| v["data"]["session_id"].as_str());
                        if actual != Some(expected) {
                            return Err(
                                "Provider resumed a different session; no prompt was sent".into()
                            );
                        }
                    }
                    if !self.compact && !self.request.settings.text_only {
                        self.pi_send(
                            "native-commands", json!({"type":if self.request.kind == Kind::Omp {"get_available_commands"} else {"get_commands"}}), 15, stdin,
                        )?;
                    }
                    if let Some(id) = v["data"]["sessionId"]
                        .as_str()
                        .or_else(|| v["data"]["session_id"].as_str())
                    {
                        events.push(Event::SessionId(id.into()));
                    }
                    let model = &v["data"]["model"];
                    self.pi.window = model["contextWindow"].as_u64();
                    let context = &v["data"]["contextUsage"];
                    if let Some(used) = context["tokens"].as_u64() {
                        events.push(Event::Context {
                            used: Some(used),
                            window: context["contextWindow"].as_u64().or(self.pi.window),
                        });
                    }
                    if let (Some(provider), Some(id)) =
                        (model["provider"].as_str(), model["id"].as_str())
                    {
                        events.push(Event::Model(format!("{provider}/{id}")));
                    }
                    let selected = self
                        .request
                        .model
                        .as_deref()
                        .and_then(|model| model.split_once('/'));
                    if self.request.kind == Kind::Pi
                        && selected.is_some_and(|(provider, id)| {
                            !provider.is_empty()
                                && !id.is_empty()
                                && (model["provider"].as_str() != Some(provider)
                                    || model["id"].as_str() != Some(id))
                        })
                    {
                        let (provider, id) = selected.unwrap();
                        self.pi_send(
                            "native-model",
                            json!({"type":"set_model","provider":provider,"modelId":id}),
                            15,
                            stdin,
                        )?;
                    } else {
                        self.pi_model_settings(model);
                        self.pi_thinking(stdin)?;
                    }
                }
                "native-model" => {
                    self.pi_model_settings(&v["data"]);
                    self.pi.window = v["data"]["contextWindow"].as_u64().or(self.pi.window);
                    if let Some(model) = &self.request.model {
                        events.push(Event::Model(model.clone()));
                    }
                    self.pi_thinking(stdin)?;
                }
                "native-cache-warming" => {
                    let mode = self
                        .request
                        .settings
                        .cache_warming
                        .as_deref()
                        .unwrap_or("off");
                    if v["data"]["mode"] != mode {
                        return Err(
                            "OMP acknowledged a different warming mode; no prompt was sent".into(),
                        );
                    }
                    crate::diagnostics::record_cache_mode(&self.request, mode);
                    self.pi.cache_mode_applied = true;
                    self.pi_prompt(stdin)?;
                }
                "native-thinking" => self.pi_fast(stdin)?,
                "native-fast" => self.pi_prompt(stdin)?,
                "native-stats" => {
                    let usage = &v["data"]["contextUsage"];
                    events.push(Event::Context {
                        used: usage["tokens"].as_u64(),
                        window: usage["contextWindow"].as_u64().or(self.pi.window),
                    });
                    events.extend(self.pi_finish()?);
                }
                "native-abort" => events.extend(self.pi_finish()?),
                "native-prompt"
                    if self.request.kind == Kind::Omp && v["data"]["agentInvoked"] == false =>
                {
                    events.extend(self.pi_finish()?)
                }
                _ => {}
            }
            return Ok(events);
        }
        if self.probe {
            return Ok(events);
        }
        match kind {
            "message_start"
                if self.request.kind == Kind::Omp
                    && v["message"]["role"] == "custom"
                    && v["message"]["display"] == true =>
            {
                let message = &v["message"];
                let custom_type = message["customType"]
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or("custom");
                let mut text = custom_message_text(&message["content"]);
                let mut severity: Option<String> = None;
                if custom_type == "advisor" {
                    let mut notes = Vec::new();
                    for note in message["details"]["notes"].as_array().into_iter().flatten() {
                        let Some(body) =
                            note["note"].as_str().filter(|body| !body.trim().is_empty())
                        else {
                            continue;
                        };
                        notes.push(body);
                        match note["severity"].as_str() {
                            Some("blocker") => severity = Some("blocker".into()),
                            Some("concern") if severity.as_deref() != Some("blocker") => {
                                severity = Some("concern".into())
                            }
                            Some("nit") if severity.is_none() => severity = Some("nit".into()),
                            _ => {}
                        }
                    }
                    if !notes.is_empty() {
                        text = notes.join("\n\n");
                    }
                }
                self.notice(
                    custom_type,
                    text,
                    severity.as_deref(),
                    message["id"].as_str(),
                    &mut events,
                );
            }
            "message_start" if v["message"]["role"] == "assistant" => self.pi.message += 1,
            "message_update" => {
                let event = &v["assistantMessageEvent"];
                let delta = event["delta"]
                    .as_str()
                    .or_else(|| event["delta"]["text"].as_str())
                    .unwrap_or("");
                match event["type"].as_str() {
                    Some("text_delta") => self.text(
                        &format!("pi-{}", self.pi.message),
                        delta,
                        false,
                        &mut events,
                    ),
                    Some("thinking_delta") => events.push(Event::Reasoning(delta.into())),
                    _ => {}
                }
            }
            "message_end" if v["message"]["role"] == "assistant" => {
                if v["message"]["stopReason"] == "error" {
                    let error = v["message"]["errorMessage"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Provider turn failed");
                    let restriction = if self.request.kind == Kind::Omp {
                        errors::google_account_restriction(error)
                    } else {
                        None
                    };
                    if let Some(summary) = restriction {
                        self.notice("Provider response", error.into(), None, None, &mut events);
                        self.pi.error = Some(summary);
                        self.pi.account_restricted = true;
                        self.pi.retrying = false;
                        self.pi.finishing = true;
                        // Abort the owned OMP turn, including any provider-managed
                        // retry/goal loop. This is not user cancellation: retain
                        // the restriction as the final failure instead of Stopped.
                        self.pi_send("native-abort", json!({"type":"abort"}), 5, stdin)?;
                        return Ok(events);
                    }
                    self.pi.error = Some(error.into());
                }
                let text = v["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["type"] == "text")
                    .filter_map(|c| c["text"].as_str())
                    .collect::<String>();
                self.text(&format!("pi-{}", self.pi.message), &text, true, &mut events);
                let usage = &v["message"]["usage"];
                let input = usage["input"].as_u64().unwrap_or(0);
                let output = usage["output"].as_u64().unwrap_or(0);
                let read = usage["cacheRead"].as_u64().unwrap_or(0);
                let write = usage["cacheWrite"].as_u64().unwrap_or(0);
                // Keep live totals consistent with native history. Some OMP
                // backends report reasoning separately from output, but include
                // it in totalTokens. Keep that residual out of output/speed.
                let classified = input
                    .saturating_add(output)
                    .saturating_add(read)
                    .saturating_add(write);
                let other = if let Some(total) = usage["totalTokens"].as_u64().filter(|n| *n > 0) {
                    total.saturating_sub(classified)
                } else {
                    usage["reasoningTokens"].as_u64().unwrap_or(0)
                };
                self.metrics.input_tokens = self.metrics.input_tokens.saturating_add(input);
                self.metrics.output_tokens = self.metrics.output_tokens.saturating_add(output);
                self.metrics.cache_read_tokens =
                    self.metrics.cache_read_tokens.saturating_add(read);
                self.metrics.cache_write_tokens =
                    self.metrics.cache_write_tokens.saturating_add(write);
                self.metrics.other_tokens = self.metrics.other_tokens.saturating_add(other);
                let total = self
                    .metrics
                    .input_tokens
                    .saturating_add(self.metrics.cache_read_tokens)
                    .saturating_add(self.metrics.cache_write_tokens);
                if total > 0
                    && (usage.get("cacheRead").is_some() || usage.get("cacheWrite").is_some())
                {
                    self.metrics.cache_hit_percent =
                        Some(self.metrics.cache_read_tokens as f64 / total as f64 * 100.);
                }
                if self.metrics.reported() {
                    events.push(Event::Metrics(self.metrics));
                }
                events.push(Event::Context {
                    used: Some(
                        input
                            .saturating_add(output)
                            .saturating_add(read)
                            .saturating_add(write)
                            .saturating_add(other),
                    ),
                    window: self.pi.window,
                });
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
                let Some(id) = v["toolCallId"].as_str() else {
                    return Ok(events);
                };
                let tool = self
                    .tools
                    .entry(id.into())
                    .or_insert_with(|| ToolCall::new(id, v["toolName"].as_str().unwrap_or("Tool")));
                // OMP can emit an update after a terminal tool event.
                if kind == "tool_execution_update" && tool.state != ToolState::Running {
                    return Ok(events);
                }
                if let Some(input) = v.get("args").or_else(|| v.get("arguments")) {
                    let input = input
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .unwrap_or_else(|| input.clone());
                    let mut previous: Value =
                        serde_json::from_str(&tool.input).unwrap_or_else(|_| json!({}));
                    if let (Some(previous), Some(next)) =
                        (previous.as_object_mut(), input.as_object())
                    {
                        previous.extend(next.clone());
                    }
                    tool.input = serde_json::to_string_pretty(&previous).unwrap_or_default();
                }
                let output = acp::content_text(
                    &v[if kind == "tool_execution_end" {
                        "result"
                    } else {
                        "partialResult"
                    }]["content"],
                );
                if !output.is_empty() {
                    tool.output = output;
                }
                tool.bound_output();
                if kind == "tool_execution_end" {
                    tool.state = if v["isCancelled"] == true || v["isCanceled"] == true {
                        ToolState::Cancelled
                    } else if v["isError"] == true {
                        ToolState::Failed
                    } else {
                        ToolState::Completed
                    };
                }
                events.push(Event::Tool(tool.clone()));
            }
            "extension_ui_request" => {
                let id = v["id"].to_string();
                let method = v["method"].as_str().unwrap_or("");
                if self.request.kind == Kind::Omp && method == "cancel" {
                    if self.questions.contains_key(&id) {
                        self.respond(
                            Control {
                                id: id.clone(),
                                decision: Decision::Deny,
                            },
                            stdin,
                        )?;
                        events.push(Event::QuestionResolved(id));
                    }
                } else if method == "confirm" {
                    self.approvals
                        .insert(id.clone(), (v["id"].clone(), "pi".into(), v.clone()));
                    if self.pi.cancelling {
                        self.respond(
                            Control {
                                id,
                                decision: Decision::Deny,
                            },
                            stdin,
                        )?;
                        return Ok(events);
                    }
                    events.push(Event::Approval(Approval {
                        id,
                        title: v["title"]
                            .as_str()
                            .unwrap_or("Provider confirmation")
                            .into(),
                        detail: v["message"].as_str().unwrap_or("").into(),
                        can_remember: false,
                    }));
                } else if matches!(method, "select" | "input" | "editor") {
                    self.question(v["id"].clone(), "pi", v.clone(), &mut events, stdin)?;
                    if self.pi.cancelling {
                        self.respond(
                            Control {
                                id,
                                decision: Decision::Deny,
                            },
                            stdin,
                        )?;
                        events.clear();
                    }
                } else if let Some(text) = v["message"].as_str().or_else(|| v["title"].as_str()) {
                    events.push(Event::Status(text.into()));
                }
            }
            "auto_retry_start" => {
                self.pi.retrying = true;
                self.pi.error = None;
                events.push(Event::Status("Retrying…".into()));
            }
            "auto_retry_end" => self.pi.retrying = false,
            "compaction_start" => {
                self.pi.compacting = true;
                self.compaction(None, ToolState::Running, &mut events);
            }
            "compaction_end" => {
                self.pi.compacting = false;
                let state = if v["aborted"] == true {
                    ToolState::Cancelled
                } else if v["error"].is_string() || v["isError"] == true {
                    ToolState::Failed
                } else {
                    ToolState::Completed
                };
                self.compaction(None, state, &mut events);
            }
            "session_settled" if !self.pi.finishing => self.pi_settle(stdin)?,
            "agent_settled" if !self.pi.finishing => self.pi_settle(stdin)?,
            "agent_end" => {
                if v["willRetry"] == true {
                    self.pi.error = None;
                } else {
                    let is_child = v["subagentId"].is_string()
                        || v["parentId"].is_string()
                        || v["agentId"].as_str().is_some_and(|id| id != "main");
                    if !is_child
                        && !self.pi.finishing
                        && !self.pi.retrying
                        && !self.pi.compacting
                        && v["isTerminal"] != false
                        && !self.pi.provider_owns_continuation
                    {
                        self.pi_settle(stdin)?;
                    }
                }
            }
            "goal_updated" | "goal_state" if self.request.kind == Kind::Omp => {
                self.pi.provider_owns_continuation = true;
                let goal = v
                    .get("goal")
                    .or_else(|| v["state"].get("goal"))
                    .ok_or("Malformed OMP goal notification: missing goal")?;
                events.push(self.goal_update(goal)?);
            }
            "prompt_result"
                if self.request.kind == Kind::Omp
                    && v["agentInvoked"] == false
                    && v["id"].as_str() == Some(self.pi.prompt_id.as_str()) =>
            {
                events.extend(self.pi_finish()?)
            }
            "prompt_result" if v["isError"] == true => {
                return Err(
                    self.pi_error_text(v["error"].as_str().unwrap_or("Provider prompt failed"))
                );
            }
            "extension_error" => events.push(Event::Status(
                v["error"].as_str().unwrap_or("Extension error").into(),
            )),
            "session_info_update" if self.request.kind == Kind::Omp => {
                if let Some(id) = v["sessionId"].as_str().filter(|id| !id.is_empty()) {
                    events.push(Event::SessionId(id.into()));
                }
            }
            "config_update" if self.request.kind == Kind::Omp => {
                let mut model = None;
                if let (Some(provider), Some(id)) =
                    (v["model"]["provider"].as_str(), v["model"]["id"].as_str())
                {
                    model = Some(format!("{provider}/{id}"));
                }
                self.pi.window = v["model"]["contextWindow"].as_u64().or(self.pi.window);
                let mut model_settings = HashMap::new();
                if let Some(thinking) = v["thinkingLevel"].as_str().filter(|level| {
                    matches!(
                        *level,
                        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    )
                }) {
                    model_settings.insert("thinking".into(), thinking.into());
                }
                if let Some(fast) = v["fastModeEnabled"].as_bool() {
                    model_settings.insert("fast".into(), fast.to_string());
                }
                events.push(Event::ConfigChanged {
                    model,
                    model_settings,
                });
            }
            "available_commands_update"
                if self.request.kind == Kind::Omp && v["commands"].is_array() =>
            {
                events.push(Event::Commands(super::commands::parse_commands(
                    self.request.kind,
                    &v["commands"],
                )));
            }
            "command_output" if self.request.kind == Kind::Omp => {
                if let Some(text) = v["text"].as_str().filter(|text| !text.is_empty()) {
                    events.push(Event::Status(text.into()));
                }
            }
            "advisor_yielded" if self.request.kind == Kind::Omp => {
                events.push(Event::Status("Advisor reviewed this turn".into()))
            }
            _ => {}
        }
        Ok(events)
    }
}

fn custom_message_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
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
    #[test]
    fn cache_control_is_acknowledged_before_prompt_and_warm_events_stay_off_transcript() {
        let mut p = protocol(Kind::Omp);
        p.request.settings.cache_warming = Some("idle".into());
        let mut out = Vec::new();
        p.pi_prompt(&mut out).unwrap();
        let sent = String::from_utf8(out.clone()).unwrap();
        assert!(sent.contains("set_cache_warming"));
        assert!(!sent.contains("\"type\":\"prompt\""));
        out.clear();
        p.frame(json!({"type":"response","id":"native-cache-warming","command":"set_cache_warming","success":true,"data":{"mode":"idle"}}),&mut out).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("\"type\":\"prompt\""));
        out.clear();
        assert!(p
            .frame(
                json!({"type":"cache_warming_end","outcome":"hit","usage":{"cacheRead":10}}),
                &mut out
            )
            .unwrap()
            .is_empty());
        assert!(out.is_empty());
        let mut rejected = protocol(Kind::Omp);
        rejected.request.settings.cache_warming = Some("idle".into());
        rejected.pi_prompt(&mut out).unwrap();
        out.clear();
        assert!(rejected.frame(json!({"type":"response","id":"native-cache-warming","command":"set_cache_warming","success":true,"data":{"mode":"off"}}),&mut out).is_err());
        assert!(!String::from_utf8_lossy(&out).contains("\"type\":\"prompt\""));
    }
    #[test]
    fn omp_keeps_reported_thinking_text_and_tool_events_distinct() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();
        p.frame(
            json!({"type":"message_start","message":{"role":"assistant"}}),
            &mut out,
        )
        .unwrap();
        let thinking=p.frame(json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"Compare the reported files."}}),&mut out).unwrap();
        assert_eq!(
            thinking,
            vec![Event::Reasoning("Compare the reported files.".into())]
        );
        let commentary=p.frame(json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Inspecting the files."}}),&mut out).unwrap();
        assert!(commentary.contains(&Event::Text("Inspecting the files.".into())));
        assert!(!commentary
            .iter()
            .any(|event| matches!(event, Event::Reasoning(_))));
        let tools=p.frame(json!({"type":"tool_execution_start","toolCallId":"read","toolName":"Read","args":{"path":"README.md"}}),&mut out).unwrap();
        assert!(tools
            .iter()
            .any(|event| matches!(event,Event::Tool(tool) if tool.id=="read")));
        assert!(!tools
            .iter()
            .any(|event| matches!(event, Event::Reasoning(_) | Event::Text(_))));
    }
    #[test]
    fn omp_passes_the_selected_alias_instead_of_silently_using_the_default_model() {
        for selector in ["gpt-6-astra", "google-antigravity/gemini-3.8-flash"] {
            let mut p = protocol(Kind::Omp);
            p.request.model = Some(selector.into());
            let mut command = Command::new("unused");
            configure(&mut command, &p.request, false);
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert!(args.windows(2).any(|pair| pair == ["--model", selector]));
        }
    }
    #[test]
    fn omp_lead_gets_delegation_instructions_without_secrets() {
        let mut p = protocol(Kind::Omp);
        p.request.settings.environment.insert(
            "MONOCODE_DELEGATE_EXE".into(),
            "/usr/local/bin/monocode-gpui".into(),
        );
        p.request.settings.environment.insert(
            "MONOCODE_DELEGATE_TOKEN".into(),
            "topsecret-token-value".into(),
        );
        let mut command = Command::new("unused");
        configure(&mut command, &p.request, false);
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let appended: Vec<&String> = args
            .iter()
            .filter(|a| a.starts_with("--append-system-prompt="))
            .collect();
        assert_eq!(appended.len(), 1, "{args:?}");
        assert!(appended[0].contains("delegate_task"));
        assert!(appended[0].contains("review_changes"));
        assert!(
            !appended[0].contains("topsecret-token-value"),
            "capability secret must never enter the prompt"
        );
        // Text-only background jobs have no shell to delegate from: no noise.
        let mut p = protocol(Kind::Pi);
        p.request.settings.text_only = true;
        p.request.settings.environment.insert(
            "MONOCODE_DELEGATE_EXE".into(),
            "/usr/local/bin/monocode-gpui".into(),
        );
        let mut command = Command::new("unused");
        configure(&mut command, &p.request, false);
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(!args
            .iter()
            .any(|a| a.starts_with("--append-system-prompt=")));
    }
    #[test]
    fn structured_todo_state_does_not_swallow_the_omp_handshake() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        let events=p.frame(json!({"type":"response","command":"get_state","id":"native-state","success":true,"data":{"sessionId":"saved","todoPhases":[],"goal":null,"model":{"provider":"openai","id":"model"}}}),&mut out).unwrap();
        assert!(events.contains(&Event::SessionId("saved".into())));
        assert!(events.iter().any(|event| matches!(event, Event::Tool(_))));
        assert!(
            String::from_utf8_lossy(&out).contains("\"type\":\"prompt\""),
            "handshake must advance toward the prompt"
        );
    }
    #[test]
    fn text_only_omp_handshake_does_not_emit_a_synthetic_todo_tool() {
        let mut p = protocol(Kind::Omp);
        p.request.settings.text_only = true;
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        let events=p.frame(json!({"type":"response","command":"get_state","id":"native-state","success":true,"data":{"sessionId":"saved","todoPhases":[],"goal":null,"model":{"provider":"openai","id":"model"}}}),&mut out).unwrap();
        assert!(!events.iter().any(|event| matches!(event, Event::Tool(_))));
        assert!(String::from_utf8_lossy(&out).contains("\"type\":\"prompt\""));
    }
    #[test]
    fn unsupported_saved_effort_and_fast_are_not_sent_to_omp() {
        let mut p = protocol(Kind::Omp);
        p.request.settings.effort = Some("max".into());
        p.request.settings.fast = true;
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"model":{"provider":"test","id":"limited","reasoning":true,"thinking":{"efforts":["low","high"],"requiresEffort":true}}}}),&mut out).unwrap();
        let wire = String::from_utf8(out).unwrap();
        assert!(!wire.contains("set_fast_mode") && !wire.contains("set_thinking_level"));
        assert!(wire.contains("\"type\":\"prompt\""));
        assert!(p.request.settings.effort.is_none());
        assert!(!p.request.settings.fast);
    }
    #[test]
    fn advertised_effort_and_fast_are_applied_before_prompting() {
        let mut p = protocol(Kind::Omp);
        p.request.settings.effort = Some("high".into());
        p.request.settings.fast = true;
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"model":{"provider":"test","id":"supported","reasoning":true,"thinking":{"efforts":["low","high"]},"serviceTiers":["priority"]}}}),&mut out).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("set_thinking_level"));
        out.clear();
        p.frame(
            json!({"type":"response","id":"native-thinking","success":true}),
            &mut out,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&out).contains("set_fast_mode"));
        assert!(String::from_utf8_lossy(&out).contains("\"enabled\":true"));
    }
    #[test]
    fn goal_resume_rejects_different_or_missing_pi_session_before_prompting() {
        for kind in [Kind::Pi, Kind::Omp] {
            for id in [Some("replacement"), None] {
                let mut p = protocol(kind);
                p.request.provider_id = Some("saved".into());
                p.request.settings.local_goal_id = Some("goal".into());
                let mut out = Vec::new();
                p.pi_start(&mut out).unwrap();
                out.clear();
                assert!(p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"sessionId":id,"goal":null}}), &mut out).is_err());
                assert!(out.is_empty(), "no prompt or configuration may be sent");
            }
        }
    }
    #[test]
    fn an_existing_native_goal_cannot_compete_with_the_app_goal_driver() {
        let mut p = protocol(Kind::Omp);
        p.request.settings.local_goal_id = Some("app-goal".into());
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        out.clear();
        assert!(p.frame(json!({"type":"response","command":"get_state","id":"native-state","success":true,"data":{"sessionId":"saved","todoPhases":[],"goal":{"enabled":true}}}),&mut out).is_err());
        assert!(!String::from_utf8_lossy(&out).contains("\"type\":\"prompt\""));
    }
    #[test]
    fn resumed_omp_reports_actual_saved_context_before_a_new_response() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();
        p.pi_start(&mut out).unwrap();
        let events = p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"sessionId":"saved","model":{"provider":"openai","id":"model"},"contextUsage":{"tokens":12345,"contextWindow":200000}}}), &mut out).unwrap();
        assert!(events.contains(&Event::Context {
            used: Some(12345),
            window: Some(200000)
        }));
        assert!(!p.done);
    }

    #[test]
    fn prompt_acknowledgements_do_not_finish_a_turn_and_retries_are_kept_alive() {
        for kind in [Kind::Pi, Kind::Omp] {
            let mut p = protocol(kind);
            let mut out = Vec::new();
            p.pi_start(&mut out).unwrap();
            assert!(p.frame(json!({"type":"response","id":"native-state","success":true,"data":{"sessionId":"saved","model":{"provider":"openai","id":"model","contextWindow":200000}}}),&mut out).unwrap().contains(&Event::SessionId("saved".into())));
            p.frame(
                json!({"type":"response","id":"native-prompt","success":true}),
                &mut out,
            )
            .unwrap();
            assert!(!p.done);
            p.frame(json!({"type":"auto_retry_start"}), &mut out)
                .unwrap();
            p.frame(json!({"type":"agent_end","willRetry":true}), &mut out)
                .unwrap();
            assert!(!p.pi.finishing);
            p.frame(json!({"type":"auto_retry_end"}), &mut out).unwrap();
            p.frame(json!({"type":"agent_end"}), &mut out).unwrap();
            assert!(p.pi.finishing);
            assert!(!p.done);
            let events = p.frame(json!({"type":"response","id":"native-stats","success":true,"data":{"contextUsage":{"tokens":50,"contextWindow":200000}}}),&mut out).unwrap();
            assert!(events.contains(&Event::Done));
            assert!(events.contains(&Event::Context {
                used: Some(50),
                window: Some(200000)
            }));
        }
    }
    #[test]
    fn streamed_text_and_completed_snapshots_do_not_duplicate_or_count_usage_twice() {
        let mut p = protocol(Kind::Pi);
        let mut out = Vec::new();
        p.frame(
            json!({"type":"message_start","message":{"role":"assistant"}}),
            &mut out,
        )
        .unwrap();
        p.frame(json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Hello"}}),&mut out).unwrap();
        let events = p.frame(json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Hello!"}],"usage":{"input":100,"output":20,"cacheRead":900}}}),&mut out).unwrap();
        assert!(events.contains(&Event::Text("!".into())));
        assert_eq!(p.metrics.input_tokens, 100);
        p.frame(json!({"type":"turn_end","message":{"usage":{"input":100,"output":20,"cacheRead":900}}}),&mut out).unwrap();
        assert_eq!(p.metrics.input_tokens, 100);
    }

    #[test]
    fn omp_live_usage_prefers_recorded_total_without_double_counting_reasoning() {
        for (total, expected_other) in [(Some(1075), 55), (None, 50)] {
            let mut p = protocol(Kind::Omp);
            let mut usage = json!({"input":100,"output":20,"cacheRead":900,"cacheWrite":0,"reasoningTokens":50});
            if let Some(total) = total {
                usage["totalTokens"] = json!(total);
            }
            p.frame(json!({"type":"message_end","message":{"role":"assistant","content":[],"usage":usage}}),&mut Vec::new()).unwrap();
            assert_eq!(p.metrics.input_tokens, 100);
            assert_eq!(p.metrics.cache_read_tokens, 900);
            assert_eq!(p.metrics.output_tokens, 20);
            assert_eq!(p.metrics.other_tokens, expected_other);
        }
    }
    #[test]
    fn tool_events_merge_input_and_keep_terminal_errors() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();
        p.frame(json!({"type":"tool_execution_start","toolCallId":"t","toolName":"read","args":{"path":"file"}}),&mut out).unwrap();
        p.frame(json!({"type":"tool_execution_update","toolCallId":"t","args":{"offset":2},"partialResult":{"content":[{"text":"partial"}]}}),&mut out).unwrap();
        p.frame(json!({"type":"tool_execution_end","toolCallId":"t","isError":true,"result":{"content":[{"text":"failed"}]}}),&mut out).unwrap();
        let tool = &p.tools["t"];
        assert!(tool.input.contains("file") && tool.input.contains("offset"));
        assert_eq!(tool.output, "failed");
        assert_eq!(tool.state, ToolState::Failed);
        p.frame(json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"Unauthorized"}}),&mut out).unwrap();
        assert!(p
            .frame(
                json!({"type":"response","id":"native-stats","success":true,"data":{}}),
                &mut out
            )
            .unwrap_err()
            .contains("Unauthorized"));
    }
    #[test]
    fn confirmed_google_restriction_preserves_response_and_aborts_without_retrying() {
        let raw = format!(
            "Cloud Code Assist API error (403): {}",
            json!({"error":{
                "code":403,"status":"PERMISSION_DENIED",
                "message":"This service has been disabled in this account for violation of Terms of Service.",
                "details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"TOS_VIOLATION","domain":"cloudcode-pa","metadata":{"appeal_url":"https://forms.gle/hGzM9MEUv2azZsrb9"}}]
            }})
        );
        for next in [
            json!({"type":"auto_retry_start"}),
            json!({"type":"agent_end","willRetry":true}),
            json!({"type":"response","id":"native-abort","success":true}),
        ] {
            let mut p = protocol(Kind::Omp);
            p.request.model = Some("google-antigravity/claude-opus-4-6".into());
            p.set_provider_owns_continuation(true);
            let account = p.request.settings.account.clone();
            let mut out = Vec::new();
            let events = p.frame(json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":raw}}), &mut out).unwrap();
            assert!(
                matches!(&events[..], [Event::Interjection {text,custom_type,..}] if text == &raw && custom_type == "Provider response")
            );
            assert!(!p.done);
            assert!(p.is_finishing());
            let commands: Vec<Value> = String::from_utf8(out.clone())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(commands.len(), 1);
            assert_eq!(commands[0]["type"], "abort");
            let error = p.frame(next, &mut out).unwrap_err();
            assert!(error.contains("Google has disabled this account's Antigravity access"));
            assert!(error.contains("https://forms.gle/hGzM9MEUv2azZsrb9"));
            assert!(!error.contains("@type"));
            assert!(crate::usage::Limit::from_error(&error).is_none());
            assert_eq!(p.request.settings.account, account);
            assert_eq!(commands[0]["type"], "abort");
            assert_eq!(
                String::from_utf8(out).unwrap().lines().count(),
                1,
                "the restriction must not trigger another request"
            );
        }
    }
    #[test]
    fn ordinary_google_permission_errors_retain_their_diagnostics_and_retry_behavior() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();
        let raw = "Cloud Code Assist API error (403): permission denied: missing serviceusage.services.use";
        p.frame(json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":raw}}), &mut out).unwrap();
        assert!(!p.pi.account_restricted);
        assert!(out.is_empty());
        let retry = p
            .frame(json!({"type":"auto_retry_start"}), &mut out)
            .unwrap();
        assert_eq!(retry, vec![Event::Status("Retrying…".into())]);
        assert!(p.pi.error.is_none());
    }
    #[test]
    fn session_settled_vs_agent_end_and_continuation_ownership() {
        let mut p = protocol(Kind::Omp);
        let mut out = Vec::new();

        // 1. Child agent_end must never finish main turn
        p.frame(
            json!({"type":"agent_end","agentId":"child-1","subagentId":"child-1","isTerminal":true}),
            &mut out,
        )
        .unwrap();
        assert!(!p.pi.finishing);

        // 2. Provider owns continuation: agent_end does not cut off turn; session_settled settles it
        p.set_provider_owns_continuation(true);
        p.frame(json!({"type":"agent_end","isTerminal":true}), &mut out)
            .unwrap();
        assert!(!p.pi.finishing);

        p.frame(json!({"type":"session_settled"}), &mut out)
            .unwrap();
        assert!(p.pi.finishing);

        // 3. Legacy Pi supports agent_settled
        let mut legacy = protocol(Kind::Pi);
        let mut out_legacy = Vec::new();
        legacy
            .frame(json!({"type":"agent_settled"}), &mut out_legacy)
            .unwrap();
        assert!(legacy.pi.finishing);
    }
}
