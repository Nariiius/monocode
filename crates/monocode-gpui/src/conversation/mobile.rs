//! A paired phone's view of and commands for this chat, through the same paths
//! the composer and its pickers use.
use super::*;
use crate::notifications::approvals::InputKind;
use monocode_core::agent::{Question, QuestionItem, QuestionOption};
use serde_json::{Value, json};

/// The phone's own "Other" choice, as the desktop's question form names it.
const CUSTOM_OPTION_ID: &str = "__custom__";
/// The longest typed answer a phone may send.
const MAX_CUSTOM_ANSWER: usize = 10_000;

/// What a chat waits on the user for, so the phone can say so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Waiting {
    Approval,
    Question,
}

impl Conversation {
    pub(crate) fn mobile_usage_limit(&self, cx: &gpui::App) -> serde_json::Value {
        let limit = self.settings.usage_limit.clone().or_else(|| {
            self.is_remote()
                .then(|| self.account_recovery_limit(cx))
                .flatten()
        });
        usage_state(
            self.summary.id,
            &self.summary.provider,
            self.model.as_deref(),
            &self.settings,
            limit.as_ref(),
            self.busy || self.stopping || self.account_switching || self.needs_history_restore(),
            self.is_remote(),
        )
    }

    /// Validate against the live desktop state, then use the desktop action.
    pub(crate) fn mobile_resume_usage(
        &mut self,
        token: &serde_json::Value,
        automatic: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.settings.worktree_removed {
            return Err("This session’s working copy was removed. Select a branch or worktree on desktop to continue.".into());
        }
        if self.needs_history_restore() {
            self.load(cx);
            return Err("This session is still opening on desktop. Try again in a moment.".into());
        }
        let kind = Kind::from_id(&self.summary.provider);
        if automatic != Some(false)
            && self.settings.account.id != monocode_core::accounts::DEFAULT
            && crate::accounts::get(cx)
                .is_some_and(|center| !center.read(cx).book.exists(kind, &self.settings.account.id))
        {
            return Err(
                "This provider account was removed. Choose an account on desktop and try again."
                    .into(),
            );
        }
        let state = self.mobile_usage_limit(cx);
        if state.is_null() {
            return Err("This session is no longer paused by a usage limit".into());
        }
        if &state["token"] != token {
            return Err("This session changed. Wait for it to refresh and try again.".into());
        }
        let eligible = if automatic.is_some() {
            "canAutoResume"
        } else {
            "canResume"
        };
        if state[eligible] != true {
            return Err(format!(
                "{}. Check the session on desktop or try again after the allowance resets.",
                state["resetLabel"]
                    .as_str()
                    .unwrap_or("Cannot continue right now")
            ));
        }
        if let Some(enabled) = automatic {
            self.set_usage_resume_at_reset(enabled, cx);
        } else {
            self.resume_usage(cx);
        }
        Ok(())
    }

    pub(super) fn set_usage_resume_at_reset(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(limit) = &mut self.settings.usage_limit {
            limit.resume_at_reset = enabled;
            self.save_settings(cx);
            cx.emit(SessionChanged);
            cx.notify();
        }
    }

    /// A phone's message, as if typed: it starts a turn, or while one runs it
    /// steers or queues. The desktop composer's own draft and files stay put.
    pub(crate) fn mobile_submit(
        &mut self,
        prompt: String,
        attachments: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if !self.history_ready() {
            self.defer_history_action(
                move |this, cx| this.mobile_submit(prompt, attachments, cx),
                cx,
            );
            return;
        }
        let composer_busy = self.attaching
            || !self.input.read(cx).content.is_empty()
            || !self.attachments.is_empty();
        if self.busy
            || self.stopping
            || self.preparing_worktree
            || composer_busy
            || self.editing_last_turn.pending()
            || self.settings.pending_provider_switch.is_some()
            || (!self.follow_ups.state.messages.is_empty() && !self.follow_ups.state.paused)
        {
            let composer = std::mem::replace(&mut self.attachments, attachments);
            self.enqueue_follow_up(prompt, None, cx);
            self.attachments = composer;
            if !self.busy {
                self.pump_follow_ups(cx);
            }
            cx.emit(SessionChanged);
            cx.notify();
            return;
        }
        self.attachments = attachments;
        self.input.update(cx, |i, cx| i.set_text(prompt, cx));
        self.send(cx);
        cx.emit(SessionChanged);
    }

    /// The phone's model and access sheets. A provider switch is armed as the
    /// desktop picker arms it, and hands off on the next send.
    pub(crate) fn mobile_configure(
        &mut self,
        model: Option<(Kind, Option<String>)>,
        model_settings: &std::collections::HashMap<String, String>,
        access: Option<AccessMode>,
        cx: &mut Context<Self>,
    ) {
        if let Some((kind, model)) = model
            && (self.summary.provider != kind.id() || self.model != model)
        {
            let picked = ModelPicked(kind, model);
            if self.apply_model_pick(&picked, cx) {
                remember_model(kind, picked.1, cx);
            }
        }
        for (key, value) in model_settings {
            match key.as_str() {
                "fast" => self.menu_choice(
                    if value == "true" {
                        "fast:on"
                    } else {
                        "fast:off"
                    },
                    cx,
                ),
                "thinking" => {
                    self.settings.thinking = Some(value == "true");
                    self.save_settings(cx);
                }
                key if is_effort_key(key) => self.menu_choice(&format!("effort:{value}"), cx),
                _ => {
                    if let Ok(choice) = serde_json::to_string(&(key, value)) {
                        self.menu_choice(&format!("model-setting:{choice}"), cx);
                    }
                }
            }
        }
        if let Some(access) = access {
            self.menu_choice(&format!("access:{}", access.id()), cx);
        }
        cx.emit(SessionChanged);
        cx.notify();
    }

    /// The current model id, as a picker would select it.
    pub(crate) fn mobile_model(&self) -> Option<&str> {
        self.model.as_deref().or(self.resolved_model.as_deref())
    }

    /// The model sheet's settings as the phone names them.
    pub(crate) fn mobile_model_settings(&self) -> std::collections::HashMap<String, String> {
        let mut values = self.settings.model_settings.clone();
        if let Some(effort) = &self.settings.effort {
            values.insert("effort".into(), effort.clone());
        }
        values.insert("fast".into(), self.settings.fast.to_string());
        if let Some(thinking) = self.settings.thinking {
            values.insert("thinking".into(), thinking.to_string());
        }
        values
    }

    /// The approvals waiting on the desktop, for the phone's transcript;
    /// saved rows never record them. Questions are left out: the phone shows
    /// the waiting one as a card of its own (see `mobile_question`).
    pub(crate) fn mobile_pending(&self, cx: &gpui::App) -> Vec<crate::mobile::transcript::Pending> {
        self.pending_notification_inputs(cx)
            .into_iter()
            .filter(|input| input.kind != InputKind::Question)
            .map(|input| crate::mobile::transcript::Pending {
                id: input.request_id,
                question: input.kind == InputKind::Question,
                label: input.label,
            })
            .collect()
    }

    /// The question the agent waits on, as the phone's `QuestionPrompt`; null
    /// for none. Only the first: the desktop answers its questions in order.
    pub(crate) fn mobile_question(&self, cx: &gpui::App) -> Value {
        self.questions.front().map_or(Value::Null, |(card, _)| {
            question_prompt(card.read(cx).request())
        })
    }

    /// A phone's reply to the question it was shown, or with no reply its ask
    /// to keep a timed question open while it is answered. Goes through the
    /// card, so it is sent and cleared just as one given on the desktop.
    pub(crate) fn mobile_answer_question(
        &mut self,
        request_id: u64,
        reply: Option<&Value>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let card = self
            .questions
            .front()
            .map(|(card, _)| card.clone())
            .filter(|card| question_request_id(card.read(cx).id()) == request_id)
            .ok_or("This question was already answered")?;
        match reply {
            None => card.update(cx, |card, cx| card.keep_open(cx)),
            Some(reply) => {
                let answers = question_answers(card.read(cx).request(), reply)?;
                card.update(cx, |card, cx| card.reply(answers, cx));
            }
        }
        Ok(())
    }

    /// Remote control: answer the front question with the user's words from
    /// chat — typed text where the item allows it, else the option whose
    /// label matches the words.
    pub(crate) fn remote_answer_question(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let card = self
            .questions
            .front()
            .map(|(card, _)| card.clone())
            .ok_or("no open question")?;
        let request_id = question_request_id(card.read(cx).id());
        let items = card.read(cx).request().items.clone();
        let mut answers = json!({});
        let mut custom = json!({});
        let mut described = Vec::new();
        for (ix, item) in items.iter().enumerate() {
            let id = item_id(item, ix);
            if item.allow_custom {
                custom[&id] = json!(text);
                described.push(format!("{}: your words", item.prompt));
            } else if let Some((oi, option)) =
                item.options.iter().enumerate().find(|(_, option)| {
                    let label = option.label.to_lowercase();
                    let words = text.to_lowercase();
                    label.contains(&words) || words.contains(&label)
                })
            {
                answers[&id] = json!([option_id(option, oi)]);
                described.push(format!("{}: {}", item.prompt, option.label));
            } else {
                return Err(format!(
                    "no option of \"{}\" matches \"{}\"",
                    item.prompt, text
                ));
            }
        }
        let reply = json!({"kind": "answered", "answers": answers, "custom": custom});
        self.mobile_answer_question(request_id, Some(&reply), cx)?;
        Ok(described.join("; "))
    }

    /// Remote control + hooks: the text of the latest turn by `role`.
    pub(crate) fn remote_last_text(&self, cx: &gpui::App, role: &str) -> String {
        let transcript = self.transcript.read(cx);
        let rows = transcript.source_rows();
        let mut start = None;
        for (ix, row) in rows.iter().enumerate().rev() {
            if row.role == role && row.first {
                start = Some(ix);
                break;
            }
        }
        let Some(start) = start else {
            return String::new();
        };
        let mut text = String::new();
        for row in &rows[start..] {
            if row.role != role {
                break;
            }
            text.push_str(&row.text);
        }
        monocode_core::response::limit(text.trim(), 1000).to_string()
    }

    /// Remote control: the latest `limit` chat turns as plain text.
    pub(crate) fn remote_transcript(&self, cx: &gpui::App, limit: usize) -> String {
        let transcript = self.transcript.read(cx);
        let mut picked: Vec<String> = Vec::new();
        for row in transcript.source_rows().iter().rev() {
            if !row.first {
                continue;
            }
            let text = row.text.trim();
            if text.is_empty() {
                continue;
            }
            picked.push(format!(
                "{}: {}",
                row.role,
                monocode_core::response::limit(text, 600)
            ));
            if picked.len() >= limit.max(1) {
                break;
            }
        }
        picked.reverse();
        picked.join("\n")
    }

    pub(crate) fn mobile_waiting(&self, cx: &gpui::App) -> Option<Waiting> {
        let inputs = self.pending_notification_inputs(cx);
        if inputs.iter().any(|input| input.kind == InputKind::Approval) {
            Some(Waiting::Approval)
        } else if inputs.iter().any(|input| input.kind == InputKind::Question) {
            Some(Waiting::Question)
        } else {
            None
        }
    }
}

/// A question's number for the phone, which names questions by number: the
/// provider's ID hashed (FNV-1a) into the integers a JavaScript number holds
/// exactly, so it needs no table and stays the same across frames.
fn question_request_id(id: &str) -> u64 {
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash & ((1 << 53) - 1)
}

/// IDs the phone keys answers by, made up from position where a provider
/// sent none.
fn item_id(item: &QuestionItem, ix: usize) -> String {
    if item.id.is_empty() {
        format!("q{ix}")
    } else {
        item.id.clone()
    }
}
fn option_id(option: &QuestionOption, ix: usize) -> String {
    if option.id.is_empty() {
        format!("o{ix}")
    } else {
        option.id.clone()
    }
}
/// An option that stands for a typed answer, as the phone and the desktop's
/// question form treat one labelled "Other".
fn is_other(option: &QuestionOption) -> bool {
    option.label.trim().eq_ignore_ascii_case("other")
}

/// The question as the phone's `QuestionPrompt`.
fn question_prompt(request: &Question) -> Value {
    let questions: Vec<Value> = request
        .items
        .iter()
        .enumerate()
        .map(|(ix, item)| {
            let options: Vec<Value> = item
                .options
                .iter()
                .enumerate()
                .map(|(oi, option)| {
                    let mut value = json!({"id": option_id(option, oi), "label": option.label});
                    if !option.description.is_empty() {
                        value["description"] = json!(option.description);
                    }
                    value
                })
                .collect();
            json!({
                "id": item_id(item, ix),
                "prompt": item.prompt,
                "multiSelect": item.multiple,
                "allowCustom": item.allow_custom,
                "options": options,
            })
        })
        .collect();
    let mut prompt = json!({
        "requestId": question_request_id(&request.id),
        "questions": questions,
    });
    if !request.title.is_empty() {
        prompt["title"] = json!(request.title);
    }
    if let Some(at) = request.auto_resolve_at {
        prompt["autoResolveAt"] = json!(at);
    }
    prompt
}

/// The phone's `QuestionReply` as the card's answers: each question's chosen
/// option labels, with its typed text as the card adds it. None skips.
fn question_answers(request: &Question, reply: &Value) -> Result<Option<Vec<Vec<String>>>, String> {
    match reply["kind"].as_str() {
        Some("skipped") => return Ok(None),
        Some("answered") => {}
        _ => return Err("Choose an answer or skip the question".into()),
    }
    let answers: Vec<Vec<String>> = request
        .items
        .iter()
        .enumerate()
        .map(|(ix, item)| {
            let id = item_id(item, ix);
            let chosen: Vec<&str> = reply["answers"][&id]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let typed = reply["custom"][&id]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty() && text.len() <= MAX_CUSTOM_ANSWER)
                .filter(|_| item.allow_custom);
            let mut answers: Vec<String> = Vec::new();
            for choice in chosen {
                if choice == CUSTOM_OPTION_ID {
                    continue;
                }
                let Some(option) = item
                    .options
                    .iter()
                    .enumerate()
                    .find(|(oi, option)| option_id(option, *oi) == choice)
                    .map(|(_, option)| option)
                else {
                    continue;
                };
                // "Other" stands for the typed answer added below.
                if (is_other(option) && item.allow_custom) || answers.contains(&option.label) {
                    continue;
                }
                answers.push(option.label.clone());
            }
            // As the card: a typed answer replaces a single choice.
            if let Some(text) = typed {
                if !item.multiple {
                    answers.clear();
                }
                answers.push(text.to_owned());
            }
            if !item.multiple {
                answers.truncate(1);
            }
            answers
        })
        .collect();
    if answers.iter().all(Vec::is_empty) {
        return Err("Choose an answer or skip the question".into());
    }
    Ok(Some(answers))
}

/// The permission modes a phone offers, with the desktop picker's hints.
pub(crate) fn mobile_access_modes()
-> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    ACCESS_MODES
        .iter()
        .map(|(id, label, hint, _)| (*id, *label, *hint))
}

/// Saved and live watches use the same desktop-owned state and reset wording.
pub(crate) fn usage_state(
    session_id: i64,
    provider: &str,
    model: Option<&str>,
    settings: &Settings,
    limit: Option<&monocode_core::usage::Limit>,
    busy: bool,
    remote: bool,
) -> serde_json::Value {
    let Some(limit) = limit else {
        return serde_json::Value::Null;
    };
    let now = monocode_core::usage::now_ms();
    let waiting = limit.waiting(now);
    let supported = !remote && !settings.worktree_removed;
    // Match the desktop notice: automatic controls while waiting, manual
    // continuation after a known reset or when its time is unknown.
    // Use persisted turn metadata, not the paged transcript's row count, so
    // opening or paging an unchanged saved conversation cannot invalidate it.
    serde_json::json!({
        "token": serde_json::json!([
            session_id, provider, model, settings.account.id,
            settings.turns.len(), settings.turns.keys().max(), limit
        ]).to_string(),
        "resetsAt": limit.resets_at,
        "resumeAtReset": limit.resume_at_reset,
        "canResume": supported && !busy && !waiting,
        "canAutoResume": supported && !busy && waiting,
        "resetLabel": super::accounts::usage_reset_label(limit, now).unwrap_or_else(|| "Reset time unknown".into()),
        "limitation": if settings.worktree_removed {
            "This session’s working copy was removed. Select a branch or worktree on desktop to continue."
        } else if remote {
            "Continue this session on its remote desktop. Mobile usage-limit recovery is unavailable for this session."
        } else {
            "Automatic continuation requires Monocode running with this session loaded. Your preference is saved, but scheduling resumes only when the session loads again."
        },
    })
}

/// The phone's own commands, kept beside the rest of its chat surface.
impl Conversation {
    /// Sends the phone's message as a turn, a steer or a queue entry, as the
    /// desktop composer does with its follow-up preference.
    pub(crate) fn mobile_deliver(
        &mut self,
        prompt: String,
        attachments: Vec<std::path::PathBuf>,
        delivery: &str,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if !matches!(delivery, "auto" | "steer" | "queue") {
            return Err("invalid: Unknown delivery".into());
        }
        if !self.history_ready() {
            return Err("unavailable: This session is still opening on desktop; try again".into());
        }
        let composer_busy = self.attaching
            || !self.input.read(cx).content.is_empty()
            || !self.attachments.is_empty();
        let occupied = self.busy
            || self.stopping
            || self.preparing_worktree
            || composer_busy
            || self.editing_last_turn.pending()
            || self.settings.pending_provider_switch.is_some()
            || (!self.follow_ups.state.messages.is_empty() && !self.follow_ups.state.paused);
        if !occupied {
            self.attachments = attachments;
            self.input
                .update(cx, |input, cx| input.set_text(prompt, cx));
            self.send(cx);
            cx.emit(SessionChanged);
            cx.notify();
            return Ok(
                json!({"outcome": "started", "queueId": Value::Null, "queueRevision": self.follow_ups.state.revision}),
            );
        }
        let can_steer = Kind::from_id(&self.summary.provider).can_steer() && !self.in_room();
        let want_steer = match delivery {
            "steer" => {
                if !can_steer {
                    return Err(format!(
                        "unavailable: {} can't steer a running turn. Queue it instead.",
                        Kind::from_id(&self.summary.provider).label()
                    ));
                }
                true
            }
            "queue" => false,
            _ => self.steers_follow_up(false, cx),
        };
        // `invert` is the composer's Cmd+Enter: it flips the stored preference.
        let invert = if want_steer {
            !self.steers_follow_up(false, cx)
        } else {
            self.steers_follow_up(false, cx)
        };
        let composer = std::mem::replace(&mut self.attachments, attachments);
        self.enqueue_follow_up_inverted(prompt, None, invert, cx);
        self.attachments = composer;
        let id = self
            .follow_ups
            .state
            .messages
            .last()
            .map(|message| message.id.clone());
        let steered = id
            .as_ref()
            .is_some_and(|id| self.follow_ups.requested.as_deref() == Some(id.as_str()));
        if !self.busy {
            self.pump_follow_ups(cx);
        }
        cx.emit(SessionChanged);
        cx.notify();
        Ok(json!({
            "outcome": if steered { "steered" } else { "queued" },
            "queueId": id,
            "queueRevision": self.follow_ups.state.revision,
        }))
    }

    /// Whether the chat has finished loading, so a phone poll can say so.
    pub(crate) fn mobile_ready(&self) -> bool {
        self.loaded
    }

    /// Plan, background work and the outgoing queue in one read, with a stable
    /// revision so an unchanged poll is a few bytes.
    pub(crate) fn mobile_activity(&mut self, cx: &mut Context<Self>) -> Value {
        use monocode_core::tool::tasks::TaskStatus;
        let plan = match self.transcript.read(cx).latest_tasks() {
            Some(list) => {
                let (done, total) = (
                    list.items
                        .iter()
                        .filter(|task| matches!(task.status, TaskStatus::Completed))
                        .count(),
                    list.items.len(),
                );
                json!({
                    "available": true,
                    "editable": false,
                    "explanation": list.explanation,
                    "currentPhase": list.current_phase,
                    "currentTask": list.current_task,
                    "items": list.items,
                    "phases": list.phases,
                    "counts": { "done": done, "total": total },
                })
            }
            None => json!({
                "available": false,
                "reason": "This session has no task list yet",
            }),
        };
        let background = json!({
            "available": true,
            "tasks": self
                .background
                .tasks
                .iter()
                .map(|task| json!({
                    "id": task.id,
                    "description": task.description,
                    "agent": task.agent,
                    "command": task.command,
                    "startedAt": task.started_at,
                }))
                .collect::<Vec<_>>(),
            "cancelNote": "Stopping the session stops all background work.",
        });
        let kind = Kind::from_id(&self.summary.provider);
        let can_steer = kind.can_steer() && !self.in_room();
        let steers = self.steers_follow_up(false, cx);
        let sending = self.follow_ups.sending.clone();
        let editing = self.follow_ups.edit.as_ref().map(|edit| edit.id.clone());
        let items: Vec<Value> = self
            .follow_ups
            .state
            .messages
            .iter()
            .map(|message| {
                let settled = message.sent_at.is_some() || sending.as_deref() == Some(&message.id);
                json!({
                    "id": message.id,
                    "text": message.text,
                    "attachments": message.attachments.len(),
                    "mode": message.mode,
                    "steer": message.steer,
                    "sentAt": message.sent_at,
                    "error": message.error,
                    "canEdit": !settled && editing.as_deref() != Some(message.id.as_str()),
                    "canRemove": !settled,
                    "canReorder": !settled && self.follow_ups.state.messages.len() > 1,
                })
            })
            .collect();
        let queue = json!({
            "available": true,
            "revision": self.follow_ups.state.revision,
            "paused": self.follow_ups.state.paused,
            "userPaused": self.follow_ups.state.user_paused,
            "sendingId": sending,
            "next": {
                "label": if steers { "Steer" } else { "Queue" },
                "canSteer": can_steer,
                "alternate": if steers { "Queue" } else { "Steer" },
            },
            "preference": if steers { "steer" } else { "queue" },
            "items": items,
        });
        let busy = self.busy || self.stopping;
        let revision = activity_revision(busy, &plan, &background, &queue);
        json!({
            "revision": revision,
            "busy": busy,
            "plan": plan,
            "background": background,
            "queue": queue,
        })
    }

    /// Queue housekeeping from the phone, against the revision it last saw.
    pub(crate) fn mobile_queue(
        &mut self,
        action: &str,
        params: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let expected = params["expectedRevision"]
            .as_u64()
            .ok_or("invalid: Queue changes require a revision")?;
        if expected != self.follow_ups.state.revision || expected > self.follow_ups.persisted {
            return Err("conflict: The queue changed on your desktop".into());
        }
        let id = params["id"].as_str().unwrap_or_default().to_owned();
        match action {
            "remove" => {
                if self.follow_ups.sending.as_deref() == Some(id.as_str()) {
                    return Err("busy: That message is already sending".into());
                }
                let before = self.follow_ups.state.messages.len();
                self.follow_ups
                    .state
                    .messages
                    .retain(|message| message.id != id || message.sent_at.is_some());
                if self.follow_ups.state.messages.len() == before {
                    return Err("invalid: That message is no longer queued".into());
                }
                self.follow_ups.requested = None;
                self.save_follow_ups(cx);
            }
            "pause" => {
                self.follow_ups.state.paused = true;
                self.follow_ups.state.user_paused = true;
                self.follow_ups.requested = None;
                self.follow_ups.continuations.clear();
                self.save_follow_ups(cx);
            }
            "resume" => {
                self.follow_ups.state.paused = false;
                self.follow_ups.state.user_paused = false;
                for message in &mut self.follow_ups.state.messages {
                    message.error = None;
                }
                self.save_follow_ups(cx);
            }
            "edit" => {
                let text = params["text"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                if self.follow_ups.edit.is_some() {
                    return Err("busy: That message is being edited on your desktop".into());
                }
                let Some(index) = self
                    .follow_ups
                    .state
                    .messages
                    .iter()
                    .position(|message| message.id == id)
                else {
                    return Err("invalid: That message is no longer queued".into());
                };
                if self.follow_ups.state.messages[index].sent_at.is_some() {
                    return Err("invalid: That message has already been sent".into());
                }
                if text.is_empty() && self.follow_ups.state.messages[index].attachments.is_empty() {
                    return Err("invalid: A queued message needs text".into());
                }
                let prepared = self.completion.read(cx).prepare_prompt(&text);
                let message = &mut self.follow_ups.state.messages[index];
                message.text = text;
                message.prepared_prompt = (prepared != message.text).then_some(prepared);
                message.error = None;
                self.save_follow_ups(cx);
            }
            "reorder" => {
                let before = params["beforeId"].as_str().map(str::to_owned);
                self.reorder_queued(&id, before.as_deref(), cx);
            }
            "sendNext" => {
                if self.follow_ups.sending.is_some() {
                    return Err("busy: A message is already sending".into());
                }
                if !self
                    .follow_ups
                    .state
                    .messages
                    .iter()
                    .any(|message| message.id == id)
                {
                    return Err("invalid: That message is no longer queued".into());
                }
                self.send_queued_next(&id, cx);
            }
            other => return Err(format!("invalid: Unknown queue action {other}")),
        }
        Ok(json!({
            "queueRevision": self.follow_ups.state.revision,
            "paused": self.follow_ups.state.paused,
        }))
    }
    /// What the phone may do to this chat's messages, from the live view.
    pub(crate) fn mobile_actions(&mut self, cx: &mut Context<Self>) -> Value {
        let fork = self.can_duplicate(cx);
        let retryable = self.mobile_can_retry(cx);
        let history = self.transcript.read(cx).history_rows();
        let rows = self.transcript.read(cx).source_rows();
        let complete = self.transcript.read(cx).history_complete();
        let offset = history.len().saturating_sub(rows.len());
        let editable = self.can_prepare_edit(cx)
            && !self.in_room()
            && complete
            && self.input.read(cx).content.is_empty()
            && self.attachments.is_empty();
        let total_users = history
            .iter()
            .filter(|r| r.first && r.role == "user")
            .count();
        let mut user_index = history[..offset]
            .iter()
            .filter(|r| r.first && r.role == "user")
            .count();
        let mut messages = Vec::new();
        for (at, row) in rows.iter().enumerate() {
            let is_user = row.role == "user";
            if !row.first || (!is_user && row.role != "assistant") {
                continue;
            }
            let index = user_index;
            if is_user {
                user_index += 1;
            }
            let can_fork_here = !is_user && complete && fork;
            messages.push(json!({
                "messageId": format!("r{at}"),
                "role": if is_user { "user" } else { "agent" },
                "userIndex": index,
                "hash": message_hash(rows, at),
                "text": message_text(rows, at),
                "edit": {
                    "allowed": is_user && editable,
                    "laterTurns": total_users.saturating_sub(index + 1),
                    "mode": if self.has_native_rewind() { "rewind" } else { "copy" },
                    "reason": if is_user && editable { Value::Null } else { Value::from("Edit requires complete history, an idle session and an empty desktop composer") },
                },
                "fork": {
                    "allowed": can_fork_here,
                    "reason": if can_fork_here { Value::Null } else { Value::from("Fork requires complete history and an idle conversation") },
                },
            }));
        }
        let trimmed = messages.len().saturating_sub(50);
        messages.drain(..trimmed);
        json!({
            "revision": format!("{:016x}", activity_revision(self.busy, &json!([self.summary.provider_id, user_index, fork, retryable, editable]), &Value::Null, &json!(messages))),
            "userCount": user_index,
            "fork": {
                "allowed": fork,
                "native": self.has_native_rewind(),
                "reason": if fork { Value::Null } else { Value::from("This conversation can't be copied right now") },
            },
            "retry": {
                "allowed": retryable,
                "reason": if retryable {
                    Value::Null
                } else {
                    Value::from("Retry needs a settled session on a provider with history rewind")
                },
            },
            "edit": {
                "allowed": editable,
                "mode": if self.has_native_rewind() { "rewind" } else { "copy" },
                "reason": if editable { Value::Null } else { Value::from("Wait for an idle conversation and clear the desktop composer") },
            },
            "messages": messages,
            "messagesTruncated": trimmed > 0,
        })
    }

    /// Resolve a phone message against the same loaded window the transcript uses.
    /// A row ID alone is never sufficient after rewind or history restoration.
    pub(crate) fn mobile_action_row(
        &self,
        params: &Value,
        cx: &gpui::App,
    ) -> Result<usize, String> {
        let rows = self.transcript.read(cx).source_rows();
        let history = self.transcript.read(cx).history_rows();
        if !self.transcript.read(cx).history_complete() {
            return Err("unavailable: Older history is still loading on your desktop".into());
        }
        let row = params["messageId"]
            .as_str()
            .and_then(|id| id.strip_prefix('r'))
            .and_then(|at| at.parse::<usize>().ok())
            .filter(|&at| at < rows.len())
            .ok_or("conflict: That message is no longer available")?;
        let displayed = history.len() - rows.len() + row;
        let user_count = history
            .iter()
            .filter(|r| r.first && r.role == "user")
            .count();
        let user_index = history[..displayed]
            .iter()
            .filter(|r| r.first && r.role == "user")
            .count();
        if !rows[row].first
            || params["userCount"].as_u64() != Some(user_count as u64)
            || params["userIndex"].as_u64() != Some(user_index as u64)
            || params["hash"].as_str() != Some(message_hash(rows, row).as_str())
        {
            return Err(
                "conflict: Conversation changed. Refresh the message before trying again.".into(),
            );
        }
        Ok(displayed)
    }

    fn mobile_can_retry(&self, cx: &gpui::App) -> bool {
        let rows = self.transcript.read(cx).source_rows();
        self.has_native_rewind()
            && self.can_prepare_edit(cx)
            && !self.in_room()
            && self.input.read(cx).content.is_empty()
            && self.attachments.is_empty()
            && rows
                .iter()
                .rposition(|r| r.first && r.role == "user")
                .is_some_and(|at| rows[at..].iter().any(|r| r.role == "error"))
    }

    pub(crate) fn mobile_fork_pending(&self) -> bool {
        self.fork_pending
    }

    /// Starts the desktop's own fork: the whole conversation, or history
    /// through one reply. The child arrives as `ForkCreated`.
    pub(crate) fn mobile_fork_request(
        &mut self,
        from: Option<usize>,
        copied: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.can_duplicate(cx) {
            return Err("busy: This conversation can't be copied while it is working".into());
        }
        match from {
            Some(row) => {
                let rows = self.transcript.read(cx).history_rows();
                match rows.get(row).map(|row| row.role.as_str()) {
                    Some("assistant") => {}
                    Some(_) => {
                        return Err("invalid: Fork from an answer, not a message".into());
                    }
                    None => return Err("invalid: That reply is no longer available".into()),
                }
                if !self.transcript.read(cx).history_complete() {
                    return Err(
                        "unavailable: Older history is still loading on your desktop".into(),
                    );
                }
                self.fork_after_response(row, cx);
            }
            None if copied => self.duplicate_session_as_context(cx),
            None => self.duplicate_session(monocode_core::store::ForkBoundary::Whole, cx),
        }
        if self.fork_pending {
            Ok(())
        } else {
            Err(format!("Could not fork: {}", self.status))
        }
    }

    /// Retry a failed turn through the same prepared edit and rewind transaction.
    pub(crate) fn mobile_retry(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<super::edit_last_turn::MobileEditReceiver, String> {
        if !self.mobile_can_retry(cx) {
            return Err("unavailable: Retry requires a failed turn, an idle session, rewind support and an empty desktop composer".into());
        }
        let history = self.transcript.read(cx).history_rows();
        let row = history
            .iter()
            .rposition(|r| r.first && r.role == "user")
            .ok_or("invalid: There is no failed turn to retry")?;
        let prompt = message_text(history, row);
        self.mobile_edit_turn(row, prompt, cx)
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use monocode_core::usage::{self, Limit};

    #[test]
    fn usage_capabilities_use_actual_reset_and_desktop_wording() {
        let reset = usage::now_ms() + 7 * 24 * 3_600_000;
        let limit = Limit {
            resets_at: Some(reset),
            resume_at_reset: false,
        };
        let state = usage_state(
            1,
            "codex",
            None,
            &Settings::default(),
            Some(&limit),
            false,
            false,
        );
        assert_eq!(state["resetsAt"], reset);
        assert_eq!(state["canResume"], false);
        assert_eq!(state["canAutoResume"], true);
        assert!(state["resetLabel"].as_str().unwrap().starts_with("Resets "));
        let unknown = usage_state(
            1,
            "codex",
            None,
            &Settings::default(),
            Some(&Limit::default()),
            false,
            false,
        );
        assert_eq!(unknown["resetLabel"], "Reset time unknown");
        assert_eq!(unknown["canResume"], true);
        assert_eq!(unknown["canAutoResume"], false);
        for (busy, remote) in [(true, false), (false, true)] {
            let blocked = usage_state(
                1,
                "codex",
                None,
                &Settings::default(),
                Some(&limit),
                busy,
                remote,
            );
            assert_eq!(blocked["canResume"], false);
            assert_eq!(blocked["canAutoResume"], false);
        }
        assert_ne!(
            state["token"],
            usage_state(
                2,
                "codex",
                None,
                &Settings::default(),
                Some(&limit),
                false,
                false
            )["token"]
        );
        assert!(usage_state(1, "codex", None, &Settings::default(), None, false, false).is_null());
    }

    #[test]
    fn automatic_controls_exist_only_while_waiting_even_if_already_armed() {
        let now = usage::now_ms();
        for reset in [None, Some(now - 60_000), Some(now + 60_000)] {
            for armed in [false, true] {
                let limit = Limit {
                    resets_at: reset,
                    resume_at_reset: armed,
                };
                let state = usage_state(
                    1,
                    "codex",
                    None,
                    &Settings::default(),
                    Some(&limit),
                    false,
                    false,
                );
                assert_eq!(state["canAutoResume"], limit.waiting(now));
                assert_eq!(state["canResume"], !limit.waiting(now));
            }
        }
    }

    #[gpui::test]
    fn mobile_usage_rejects_removed_worktrees_and_changed_model_account_or_desktop_resume(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap(),
        ));
        let summary = locked(&store).unwrap().create("codex", "/fixture").unwrap();
        let view = cx.new(|cx| Conversation::new(summary, store, cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.loaded = true;
            v.settings.usage_limit = Some(Limit::default());
            let token = v.mobile_usage_limit(cx)["token"].clone();
            v.model = Some("different-model".into());
            assert!(
                v.mobile_resume_usage(&token, None, cx)
                    .unwrap_err()
                    .contains("changed")
            );
            v.model = None;
            v.settings.account.id = "different-account".into();
            assert!(v.mobile_resume_usage(&token, None, cx).is_err());
            v.settings.account = Default::default();
            v.settings.worktree_removed = true;
            assert_eq!(v.mobile_usage_limit(cx)["canResume"], false);
            assert_eq!(v.mobile_usage_limit(cx)["canAutoResume"], false);
            assert!(
                v.mobile_resume_usage(&token, None, cx)
                    .unwrap_err()
                    .contains("working copy was removed")
            );
            assert!(v.settings.usage_limit.is_some());
            v.settings.worktree_removed = false;
            // A desktop dismissal/resume invalidates every phone's old action.
            v.settings.usage_limit = None;
            assert!(
                v.mobile_resume_usage(&token, None, cx)
                    .unwrap_err()
                    .contains("no longer paused")
            );
        });
    }

    #[gpui::test]
    fn mobile_controls_persist_the_desktop_preference_and_use_its_mono_resume_and_scheduler(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap(),
        ));
        let summary = locked(&store).unwrap().create("codex", "/fixture").unwrap();
        let id = summary.id;
        let view = cx.new(|cx| Conversation::new(summary, store.clone(), cx));
        cx.run_until_parked();
        let resumed = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            let count = resumed.clone();
            cx.subscribe(&view, move |_, _: &crate::conversation::UsageResumed, _| {
                count.set(count.get() + 1)
            })
            .detach();
        });
        view.update(cx, |v, cx| {
            v.loaded = true;
            v.settings.mono = Some(monocode_core::agent::MonoContext {
                mono: Default::default(),
                root: "/fixture".into(),
                executable: "/fixture/binary".into(),
            });
            v.settings.usage_limit = Some(Limit {
                resets_at: Some(usage::now_ms() + 60_000),
                resume_at_reset: false,
            });
            let token = v.mobile_usage_limit(cx)["token"].clone();
            assert!(v.mobile_resume_usage(&token, None, cx).is_err());
            assert!(v.mobile_resume_usage(&token, Some(true), cx).is_ok());
            assert!(v.mobile_resume_usage(&token, Some(false), cx).is_err()); // stale preference
            assert!(v.settings.usage_limit.as_ref().unwrap().resume_at_reset);
        });
        cx.run_until_parked();
        assert!(
            locked(&store)
                .unwrap()
                .agent_settings(id)
                .unwrap()
                .unwrap()
                .usage_limit
                .unwrap()
                .resume_at_reset
        );
        // A new desktop conversation restores the same persisted preference;
        // the phone does not own a timer or a second preference store.
        let summary = locked(&store)
            .unwrap()
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        let reopened = cx.new(|cx| Conversation::new(summary, store.clone(), cx));
        reopened.update(cx, |v, cx| v.load(cx));
        cx.run_until_parked();
        reopened.update(cx, |v, cx| {
            assert_eq!(v.mobile_usage_limit(cx)["resumeAtReset"], true)
        });

        view.update(cx, |v, cx| {
            let token = v.mobile_usage_limit(cx)["token"].clone();
            v.mobile_resume_usage(&token, Some(false), cx).unwrap();
            v.settings.usage_limit.as_mut().unwrap().resets_at = Some(usage::now_ms() - 120_000);
            v.tick_usage(cx);
            assert!(v.settings.usage_limit.is_some()); // disabling cancels the real scheduler
            let token = v.mobile_usage_limit(cx)["token"].clone();
            v.mobile_resume_usage(&token, None, cx).unwrap();
            assert!(v.mobile_resume_usage(&token, None, cx).is_err()); // duplicate/another device
            assert!(v.settings.usage_limit.is_none());
        });
        cx.run_until_parked();
        assert_eq!(resumed.get(), 1);
        view.update(cx, |v, cx| {
            v.settings.usage_limit = Some(Limit {
                resets_at: Some(usage::now_ms() + 60_000),
                resume_at_reset: false,
            });
            let token = v.mobile_usage_limit(cx)["token"].clone();
            v.mobile_resume_usage(&token, Some(true), cx).unwrap();
            v.settings.usage_limit.as_mut().unwrap().resets_at = Some(usage::now_ms() - 120_000);
            v.tick_usage(cx); // the existing desktop clock, without a phone
            assert!(v.settings.usage_limit.is_none());
            v.tick_usage(cx);
        });
        cx.run_until_parked();
        assert_eq!(resumed.get(), 2);
    }
}

#[cfg(test)]
mod question_tests {
    use super::*;

    fn question() -> Question {
        Question {
            id: "toolu_1".into(),
            title: String::new(),
            items: vec![
                QuestionItem {
                    id: "fruit".into(),
                    prompt: "Which fruit?".into(),
                    multiple: false,
                    allow_custom: true,
                    options: vec![
                        QuestionOption {
                            id: "a".into(),
                            label: "Apple".into(),
                            description: "Crisp".into(),
                        },
                        QuestionOption {
                            id: "p".into(),
                            label: "Pear".into(),
                            description: String::new(),
                        },
                    ],
                },
                QuestionItem {
                    id: String::new(),
                    prompt: "Toppings?".into(),
                    multiple: true,
                    allow_custom: false,
                    options: vec![QuestionOption {
                        id: String::new(),
                        label: "Honey".into(),
                        description: String::new(),
                    }],
                },
            ],
            auto_resolve_at: Some(1_000),
        }
    }

    #[test]
    fn prompts_match_the_phone_and_name_questions_by_a_stable_safe_number() {
        let prompt = question_prompt(&question());
        let id = prompt["requestId"].as_u64().unwrap();
        assert_eq!(id, question_request_id("toolu_1"));
        assert!(id < 1 << 53);
        assert_ne!(id, question_request_id("toolu_2"));
        assert_eq!(prompt["autoResolveAt"], 1_000);
        assert!(prompt.get("title").is_none());
        let fruit = &prompt["questions"][0];
        assert_eq!(fruit["multiSelect"], false);
        assert_eq!(fruit["allowCustom"], true);
        assert_eq!(
            fruit["options"][0],
            json!({"id":"a","label":"Apple","description":"Crisp"})
        );
        assert!(fruit["options"][1].get("description").is_none());
        // A provider's missing IDs are made from position.
        assert_eq!(prompt["questions"][1]["id"], "q1");
        assert_eq!(prompt["questions"][1]["options"][0]["id"], "o0");
    }

    #[test]
    fn replies_become_the_cards_answers() {
        let request = question();
        let picked = json!({"kind":"answered","answers":{"fruit":["p"],"q1":["o0"]}});
        assert_eq!(
            question_answers(&request, &picked).unwrap(),
            Some(vec![vec!["Pear".to_owned()], vec!["Honey".to_owned()]])
        );
        // A typed answer replaces a single choice; unknown IDs carry nothing.
        let typed = json!({"kind":"answered","answers":{"fruit":["a","__custom__"],"q1":["gone"]},
            "custom":{"fruit":"  Plum "}});
        assert_eq!(
            question_answers(&request, &typed).unwrap(),
            Some(vec![vec!["Plum".to_owned()], Vec::new()])
        );
        assert_eq!(
            question_answers(&request, &json!({"kind":"skipped"})).unwrap(),
            None
        );
        assert!(question_answers(&request, &json!({"kind":"answered","answers":{}})).is_err());
        assert!(question_answers(&request, &json!({"kind":"maybe"})).is_err());
    }
}

/// FNV-1a over the activity's parts, kept below 2^53 so JavaScript reads it as
/// one number. Elapsed-time fields are left out so only real changes bump it.
fn activity_revision(busy: bool, plan: &Value, background: &Value, queue: &Value) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let parts = serde_json::to_string(&json!([busy, plan, background, queue])).unwrap_or_default();
    for byte in parts.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash % (1u64 << 53)
}

fn message_text(rows: &[monocode_core::transcript::Row], at: usize) -> String {
    let end = (at + 1..rows.len())
        .find(|&i| rows[i].first)
        .unwrap_or(rows.len());
    rows[at..end].iter().map(|r| r.text.as_str()).collect()
}

fn message_hash(rows: &[monocode_core::transcript::Row], at: usize) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in message_text(rows, at).bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}
