//! A room keeps the ordinary conversation/editor/approval path. Only the
//! addressed provider binding changes; side replies have independent lifetimes.
use super::*;
use monocode_core::{
    provider::{self, Event},
    room,
};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    pub(super) saved: Option<room::State>,
    loaded: bool,
    loading: bool,
    preparing: bool,
    /// Room header "+ Agent" provider picker row is open.
    pub(super) add_open: bool,
    finishing: bool,
    generation: u64,
    accepted: bool,
    prepared_exchanges: Option<u64>,
    working: Option<String>,
    working_row: Option<usize>,
    server: Option<room::bridge::Server>,
    sides: HashMap<String, Arc<AtomicBool>>,
    pub(super) delegate_server: Option<monocode_core::delegation::bridge::Server>,
    pub(super) delegates: HashMap<String, Arc<AtomicBool>>,
    pub(super) delegate_controls:
        HashMap<String, std::sync::mpsc::Sender<monocode_core::agent::Control>>,
    /// Recent delegate/verify outcomes for the Needs You queue (capped).
    pub(super) delegate_outcomes:
        std::collections::VecDeque<monocode_core::resilience::AttentionItem>,
    /// Live text per running/finished delegate call id (capped), shown from
    /// the Needs You outcome rows.
    pub(super) delegate_transcripts: HashMap<String, String>,
    pub(super) delegate_titles: HashMap<String, String>,
    /// Delayed-send delivery timer armed + last queue-file check (ms).
    pub(super) scheduled_armed: bool,
    pub(super) scheduled_last_check_ms: i64,
    pub(super) file_claims: monocode_core::delegation::Claims,
}

impl Drop for State {
    fn drop(&mut self) {
        for cancel in self.sides.values() {
            cancel.store(true, Ordering::Relaxed);
        }
        for cancel in self.delegates.values() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}
use crate::transcript::room::participant_name;

enum SideUpdate {
    Started(Box<room::State>),
    Text(String),
    Done(Result<(), String>),
}
impl Conversation {
    pub(super) fn in_room(&self) -> bool {
        self.room.saved.is_some()
    }
    pub(super) fn load_room(&mut self, cx: &mut Context<Self>) {
        if self.room.loaded || self.room.loading || self.is_remote() {
            return;
        }
        self.room.loading = true;
        let store = self.store.clone();
        let session = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            if store.room(session)?.is_some() {
                store.stop_room(session, true)
            } else {
                Ok(None)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.room.loading = false;
                this.room.loaded = true;
                match result {
                    Ok(Some(state)) => this.install_room(state, cx),
                    Ok(None) => (),
                    Err(error) => this.status = error,
                }
                this.pump_follow_ups(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn install_room(&mut self, state: room::State, cx: &mut Context<Self>) {
        if self
            .room
            .saved
            .as_ref()
            .is_some_and(|old| old.revision > state.revision)
        {
            return;
        }
        self.room.saved = Some(state.clone());
        self.room.loaded = true;
        self.transcript
            .update(cx, |view, cx| view.room_state(&state, cx));
        if self.room.server.is_none() {
            match room::bridge::Server::start() {
                Ok((server, calls)) => {
                    self.room.server = Some(server);
                    cx.spawn(async move |this, cx| {
                        loop {
                            while let Ok(call) = calls.try_recv() {
                                if this
                                    .update(cx, |this, cx| this.room_call(call, cx))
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
                Err(error) => self.status = format!("Could not connect room tools: {error}"),
            }
        }
        cx.notify();
    }
    pub(crate) fn add_room_agent(
        &mut self,
        target: monocode_core::response::Target,
        profile: monocode_core::accounts::Profile,
        cx: &mut Context<Self>,
    ) {
        if self.room.preparing
            || self.fork_pending
            || self.editing_last_turn.pending()
            || self.goal.active()
            || self.settings.worktree_removed
        {
            self.status =
                "Finish pending session changes and pause the goal before adding an agent".into();
            cx.notify();
            return;
        }
        if !self.history_ready() {
            self.defer_history_action(move |this, cx| this.add_room_agent(target, profile, cx), cx);
            return;
        }
        self.room.preparing = true;
        let store = self.store.clone();
        let session = self.summary.clone();
        let current = self.settings.clone();
        let provider = target.provider.clone();
        let name = crate::pickers::model_name(Kind::from_id(&provider), target.model.as_deref())
            .to_string();
        let settings = Settings {
            account: profile,
            model: target.model,
            effort: target.effort,
            model_settings: target.settings,
            access: current.access,
            worktree_cwd: current.worktree_cwd.clone(),
            ..Default::default()
        };
        let work = cx.background_executor().spawn(async move {
            locked(&store)?.add_room_actor(&session, current, &provider, &name, settings)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.room.preparing = false;
                match result {
                    Ok(state) => this.install_room(state, cx),
                    Err(error) => this.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn leave_room_agent(&mut self, actor: String, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let session_id = self.summary.id;
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.leave_room_actor(session_id, &actor) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(state) => this.install_room(state, cx),
                Err(error) => this.status = error,
            });
        })
        .detach();
    }

    fn select_room_agent(&mut self, actor: String, cx: &mut Context<Self>) {
        if self.room.preparing {
            return;
        }
        let store = self.store.clone();
        let session = self.summary.id;
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.select_room_actor(session, &actor) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(state) => this.install_room(state, cx),
                    Err(error) => this.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn room_recipient(&self) -> Option<String> {
        self.room.saved.as_ref().map(|s| s.recipient.clone())
    }
    pub(super) fn room_pending(&self) -> bool {
        self.room.preparing || self.room.finishing || (self.room.loading && self.in_room())
    }
    /// Actor ids mentioned in `text` (@Name, @id, or @everyone), in
    /// mention order. Empty outside rooms or without mentions.
    pub(super) fn room_fanout_actors(&self, text: &str) -> Vec<String> {
        let Some(state) = self.room.saved.as_ref() else {
            return Vec::new();
        };
        let lower = text.to_ascii_lowercase();
        if lower.contains("@everyone") {
            return state
                .actors
                .iter()
                .filter(|actor| actor.joined)
                .map(|actor| actor.id.clone())
                .collect();
        }
        let mut hits: Vec<(usize, String)> = Vec::new();
        for actor in state.actors.iter().filter(|actor| actor.joined) {
            for needle in [
                format!("@{}", actor.name.to_ascii_lowercase()),
                format!("@{}", actor.id.to_ascii_lowercase()),
            ] {
                if let Some(pos) = lower.find(&needle) {
                    hits.push((pos, actor.id.clone()));
                    break;
                }
            }
        }
        hits.sort_by_key(|(pos, _)| *pos);
        hits.into_iter().map(|(_, id)| id).collect()
    }

    pub(super) fn room_message_recipient(
        &self,
        message: &monocode_core::follow_up::Message,
    ) -> Option<String> {
        let actor = self
            .room
            .saved
            .as_ref()?
            .actor(message.room_actor.as_deref()?)
            .ok()?;
        Some(participant_name(actor))
    }
    pub(super) fn room_send(&mut self, _invert: bool, cx: &mut Context<Self>) -> bool {
        if self.room.saved.is_none() {
            return false;
        }
        if self.room.loading {
            return true;
        }
        if self.goal.active() {
            self.status = "Pause the goal before sending a message to an agent".into();
            cx.notify();
            return true;
        }
        // Ordinary sends use the durable queue, including while another agent
        // works. They keep their recipient, attachments and full provider tools.
        false
    }
    pub(super) fn launch_room_message(
        &mut self,
        mut message: monocode_core::follow_up::Message,
        selected: String,
        from: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.room.preparing = true;
        let generation = self.room.generation;
        let current = self.settings.clone();
        let provider_id = self.summary.provider_id.clone();
        let store = self.store.clone();
        let session = self.summary.id;
        let text = message
            .prepared_prompt
            .as_ref()
            .unwrap_or(&message.text)
            .clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let (_, settings, provider_id) =
                store.activate_room_actor(session, &selected, current, provider_id)?;
            let prompt = store.room_prompt(session, &selected, &text, from)?;
            let state = store.room(session)?.ok_or("Room was removed")?;
            Ok::<_, String>((state, settings, provider_id, prompt, selected))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.room.preparing = false;
                match result {
                    Ok((state, settings, provider_id, prompt, selected)) => {
                        let actor = state.actor(&selected).unwrap();
                        this.summary.provider = actor.provider.clone();
                        this.summary.provider_id = provider_id;
                        this.model = settings.model.clone();
                        this.settings = settings;
                        this.catalog.clear();
                        this.resolved_model = None;
                        let working_row = state.turns.last().map(|turn| turn.row);
                        let seen_exchanges = state
                            .exchanges
                            .iter()
                            .take_while(|exchange| exchange.status != "working")
                            .last()
                            .map_or(0, |exchange| exchange.sequence);
                        let mut state = state;
                        if let Some(selected) =
                            this.room.saved.as_ref().map(|s| s.recipient.clone())
                        {
                            state.recipient = selected;
                        }
                        this.install_room(state, cx);
                        // A Stop during preparation must not start another turn.
                        if this.room.generation != generation
                            || this.stopping
                            || this.follow_ups.state.paused
                        {
                            this.follow_ups.sending = None;
                            return;
                        }
                        this.room.working = Some(selected);
                        this.room.accepted = false;
                        this.room.working_row = working_row;
                        this.room.prepared_exchanges = Some(seen_exchanges);
                        let id = message.id.clone();
                        message.prepared_prompt = Some(prompt);
                        this.settings.mono_message_id = Some(id.clone());
                        this.launch_message(message, cx);
                        this.settings.mono_message_id = None;
                        if !this.busy {
                            this.room.working = None;
                            this.room.working_row = None;
                            this.room.prepared_exchanges = None;
                            this.fail_follow_up(&id, this.status.clone(), cx);
                        }
                        this.refresh_catalog(cx);
                        cx.emit(SessionChanged);
                    }
                    Err(error) => this.fail_follow_up(&message.id, error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn room_turn_environment(&self, settings: &mut Settings) {
        let Some(actor) = self.room.working.as_deref() else {
            return;
        };
        if let (Some(server), Ok(executable)) = (&self.room.server, std::env::current_exe()) {
            #[cfg(test)]
            let executable = std::env::var_os("MONOCODE_ROOM_TEST_EXE")
                .map(std::path::PathBuf::from)
                .unwrap_or(executable);
            settings
                .environment
                .extend(server.environment(actor, &executable.to_string_lossy()));
        }
    }
    pub(super) fn room_accepted(&mut self, cx: &mut Context<Self>) {
        if self.room.accepted || self.room.saved.is_none() {
            return;
        }
        self.room.accepted = self.room.working.is_some();
        cx.notify();
    }
    pub(super) fn room_finished(&mut self, success: bool, cx: &mut Context<Self>) {
        let Some(epoch) = self.room.saved.as_ref().map(|state| state.epoch) else {
            return;
        };
        let Some(actor) = self.room.working.take() else {
            return;
        };
        self.room.finishing = true;
        let generation = self.room.generation;
        let read_only = self.app_read_only || Kind::from_id(&self.summary.provider).is_web();
        let start = self.room.working_row.take();
        let session = self.summary.id;
        let store = self.store.clone();
        let provider_id = self.summary.provider_id.clone();
        let transcript = self.transcript.read(cx).source_rows();
        let answer = start
            .and_then(|start| transcript.get(start..))
            .map(monocode_core::response::final_prose)
            .unwrap_or_default();
        // Some adapters settle a turn without a separate Ready event. A
        // completed turn or fresh assistant reply also confirms delivery.
        let accepted = self.room.accepted || success || !answer.is_empty();
        let rows = accepted.then_some(transcript.len());
        let accepted_exchange = self.room.prepared_exchanges.take().filter(|_| accepted);
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            // Commit the delivered cursor before advancing the handoff, so the
            // next turn cannot consume a pending leg ahead of its receipt.
            if let Some(state) = store.room(session)? {
                if state.epoch != epoch {
                    return Ok((Some(state), None, None));
                }
                let a = state.actor(&actor)?;
                store.room_delivered(
                    session,
                    &actor,
                    provider_id,
                    rows.unwrap_or(a.seen_rows),
                    accepted_exchange,
                )?;
            }
            let mut routing_error = None;
            let next = if success {
                if let Some(request) = room::text_handoff(&answer)
                    && let Some(state) = store.room(session)?
                    && !state.handoffs.iter().any(|handoff| !handoff.returning)
                {
                    let id = monocode_core::mono::new_id();
                    if let Err(error) = state.actor(&request.agent).and_then(|target| {
                        store.queue_room_handoff(session, &actor, &target.id, &request.message, &id)
                    }) {
                        routing_error = Some(error);
                    }
                }
                // ETA-style plain @mention handoff when no queued
                // MONOCODE_HANDOFF exists: the earliest mentioned actor
                // is handed the mentioning line automatically.
                let already_queued = store
                    .room(session)?
                    .is_some_and(|state| state.handoffs.iter().any(|h| !h.returning));
                if !already_queued {
                    if let Ok(Some(state)) = store.room(session) {
                        if let Some((target, excerpt)) =
                            room::mentioned_actor(&state, &actor, &answer)
                        {
                            let id = monocode_core::mono::new_id();
                            if let Err(error) =
                                store.queue_room_handoff(session, &actor, &target, &excerpt, &id)
                            {
                                routing_error = Some(error);
                            }
                        }
                    }
                }
                store.take_room_handoff(session, &answer, read_only)?
            } else {
                if rows.is_some() {
                    store.stop_room(session, false)?;
                }
                None
            };
            Ok::<_, String>((store.room(session)?, next, routing_error))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.room.finishing = false;
                match result {
                    Ok((Some(state), next, routing_error)) => {
                        if this.room.generation != generation {
                            return;
                        }
                        this.install_room(state, cx);
                        if let Some(error) = routing_error {
                            this.status = format!("Room handoff failed: {error}");
                        }
                        if let Some(next) = next {
                            // User messages always take priority. Keep their draft.
                            if this.busy
                                || !this.follow_ups.state.messages.is_empty()
                                || !this.input.read(cx).content.trim().is_empty()
                            {
                                this.status =
                                    "A room handoff is waiting; finish your message first".into();
                                this.pump_follow_ups(cx);
                                cx.notify();
                                return;
                            }
                            this.continue_room_handoff(next, cx);
                        }
                    }
                    Ok(_) => (),
                    Err(error) => this.status = error,
                }
                this.pump_follow_ups(cx);
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn stop_room(&mut self, cx: &mut Context<Self>) {
        if self.room.saved.is_none() {
            return;
        }
        self.room.generation += 1;
        if self.room.preparing && self.follow_ups.sending.is_some() {
            self.follow_ups.state.paused = true;
            self.follow_ups.requested = None;
            self.save_follow_ups(cx);
        }
        for cancel in self.room.sides.values() {
            cancel.store(true, Ordering::Relaxed);
        }
        let store = self.store.clone();
        let session = self.summary.id;
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.stop_room(session, false) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(state)) => this.install_room(state, cx),
                    Ok(None) => (),
                    Err(error) => this.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn continue_room_handoff(&mut self, next: room::HandOff, cx: &mut Context<Self>) {
        if self.busy
            || self.stopping
            || self.room_pending()
            || self.account_switching
            || self.settings.usage_limit.is_some()
            || self.settings.worktree_removed
            || self.follow_ups.state.paused
            || !self.follow_ups.state.messages.is_empty()
            || !self.input.read(cx).content.trim().is_empty()
            || !self.attachments.is_empty()
            || self.attaching
        {
            self.status =
                "A room handoff is waiting; finish your message and attachments first".into();
            cx.notify();
            return;
        }
        let Some(state) = &self.room.saved else {
            return;
        };
        if !state
            .pending_handoff
            .as_ref()
            .is_some_and(|pending| pending.id == next.id && pending.returning == next.returning)
        {
            return;
        }
        let mut message = self.message(next.message, vec![], None, cx);
        message.mode = next.read_only.then(|| "plan".into());
        message.room_actor = Some(next.to.clone());
        self.launch_room_message(message, next.to, Some(next.from), cx);
    }
    fn room_call(&mut self, call: room::bridge::Call, cx: &mut Context<Self>) {
        let result = (|| {
            let state = self.room.saved.as_ref().ok_or("Room is unavailable")?;
            state.actor(&call.actor)?;
            if !self.busy
                || self.stopping
                || self.room.working.as_deref() != Some(call.actor.as_str())
            {
                return Err("This capability belongs to an inactive room turn".into());
            }
            if !call.input.is_object() {
                return Err("Room input must be an object".into());
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = call.reply.send(Err(error));
            return;
        }
        match call.action.as_str() {
            "agents" => {
                let state = self.room.saved.as_ref().unwrap();
                let _=call.reply.send(Ok(json!({"agents":state.actors.iter().filter(|a|a.joined).map(|a|json!({"id":a.id,"name":a.name,"provider":a.provider,"model":a.settings.model,"working":Some(a.id.as_str())==self.room.working.as_deref(),"canAnswer":room::can_answer(&a.provider)})).collect::<Vec<_>>()})));
            }
            "history" => {
                let state = self.room.saved.as_ref().unwrap();
                let result=state.history(&call.actor,self.transcript.read(cx).source_rows(),true)
                    .map(|text|json!({"conversation":text,"exchanges":state.exchanges.iter().rev().take(12).collect::<Vec<_>>()}));
                let _ = call.reply.send(result);
            }
            "ask" | "review" => {
                let to = call.input["agent"].as_str().unwrap_or("").to_owned();
                let prompt = call.input[if call.action == "ask" {
                    "question"
                } else {
                    "request"
                }]
                .as_str()
                .unwrap_or("")
                .to_owned();
                let kind = call.action.clone();
                self.start_room_side(Some(call.actor.clone()), &to, prompt, &kind, Some(call), cx);
            }
            "hand_off" => {
                let result = (|| {
                    let to = call.input["agent"].as_str().ok_or("Provide agent")?;
                    let message = call.input["message"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or("Provide message")?;
                    locked(&self.store)?.queue_room_handoff(
                        self.summary.id,
                        &call.actor,
                        to,
                        message,
                        &call.id,
                    )
                })();
                match result {
                    Ok(state) => {
                        self.install_room(state, cx);
                        let _=call.reply.send(Ok(json!({"outcome":"queued","instruction":"End your turn now. The other agent's reply will come back to you."})));
                    }
                    Err(error) => {
                        let _ = call.reply.send(Err(error));
                    }
                }
            }
            _ => {
                let _ = call
                    .reply
                    .send(Err("Unknown room action; run room help".into()));
            }
        }
    }
    fn start_room_side(
        &mut self,
        from: Option<String>,
        to: &str,
        question: String,
        kind: &str,
        call: Option<room::bridge::Call>,
        cx: &mut Context<Self>,
    ) {
        let error = (|| {
            if question.trim().is_empty() || question.len() > 96_000 {
                return Err("Provide a question up to 96 KiB".to_owned());
            }
            if !self.room.sides.is_empty() {
                return Err("An agent reply is already running".into());
            }
            let state = self.room.saved.as_ref().ok_or("Room is unavailable")?;
            let actor = state.resolve(to)?.clone();
            if !room::can_answer(&actor.provider) {
                return Err("This provider needs a working turn to answer. Use room_hand_off to send it your request.".into());
            }
            if self.busy && Some(actor.id.as_str()) == self.room.working.as_deref() {
                return Err("That agent already has the working turn".into());
            }
            Ok(actor)
        })();
        let actor = match error {
            Ok(actor) => actor,
            Err(error) => {
                self.status = error.clone();
                if let Some(call) = call {
                    let _ = call.reply.send(Err(error));
                }
                cx.notify();
                return;
            }
        };
        let id = call
            .as_ref()
            .map_or_else(monocode_core::mono::new_id, |c| c.id.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.room.sides.insert(id.clone(), cancel.clone());
        let store = self.store.clone();
        let session = self.summary.id;
        let cwd = self.execution_cwd().to_owned();
        let kind = kind.to_owned();
        let rows = self.transcript.read(cx).source_rows().to_vec();
        let (send, receive) = async_channel::bounded(16);
        let request_id = id.clone();
        cx.background_executor().spawn(async move{
            let result=(||{
                let (state, exchange) = {
                    let store = locked(&store)?;
                    if cancel.load(Ordering::Relaxed) {
                        return Err("Room reply stopped".into());
                    }
                    store.begin_room_exchange(session, room::ExchangeInput { id: &request_id, from: from.as_deref(), to: &actor.id, question: &question, kind: &kind, anchor: rows.len() })?
                };
                let _=send.send_blocking(SideUpdate::Started(Box::new(state.clone())));
                if exchange.status != "working" {
                    if let Some(call) = &call {
                        let _ = call.reply.send(Ok(json!({"outcome":exchange.status,"agent":actor.id,"answer":exchange.answer})));
                    }
                    return Ok(());
                }
                let context=if kind=="review"{
                    let output=std::process::Command::new("git").args(["-C",&cwd,"--no-pager","diff","--no-ext-diff","--no-textconv","HEAD","--"]).output().map_err(|e|e.to_string())?;
                    if !output.status.success(){return Err("Could not capture tracked Git changes for review".into());}
                    format!("Independent review. You have no conversation history. Inspect the captured tracked changes below against the request; untracked files are not included.\n{}",monocode_core::response::limit(&String::from_utf8_lossy(&output.stdout),48_000))
                }else{state.side_context(&actor.id,&rows)?};
                let sender = from.as_deref().map(|id| {
                    let name = state.actor(id).map_or(id, |a| a.name.as_str());
                    if Kind::from_id(&actor.provider).is_web() { format!("independent reviewer ({name})") }
                    else { name.to_owned() }
                }).unwrap_or_else(|| "me".into());
                let request=room::side_request(&actor,std::path::Path::new(&cwd),format!("{context}\n\nCurrent question from {sender}:\n{question}\nAnswer this question directly; do not call tools or edit files."))?;
                let mut answer=String::new();
                let result=provider::run(request,cancel.clone(),|events|{
                    for event in events{match event {
                        Event::Text(text)=>{if answer.len()+text.len()>128*1024{return Err("Agent reply exceeded its size limit".into());}answer.push_str(&text);let _=send.try_send(SideUpdate::Text(answer.clone()));},
                        Event::Tool(tool) if tool.is_compaction()=>{},
                        Event::Tool(_) | Event::Approval(_) | Event::Question(_)=>return Err("This consultation cannot use tools or request input; hand off a working turn for that".into()),
                        _=>{},
                    }}
                    Ok(())
                });
                let status=if cancel.load(Ordering::Relaxed){"stopped"}else if result.is_ok(){"completed"}else{"failed"};
                if let Err(error)=&result{answer.push_str(&format!("\n\n{error}"));}
                locked(&store)?.room_answer(session,&request_id,exchange.epoch,&answer,status)?;
                if let Some(call)=&call{let _=call.reply.send(Ok(json!({"outcome":status,"agent":actor.id,"answer":answer})));}
                result
            })();
            if let Err(error)=&result{
                if let Ok(store)=locked(&store) && let Ok(Some(state))=store.room(session){let _=store.room_answer(session,&request_id,state.epoch,error,"failed");}
                if let Some(call)=call{let _=call.reply.send(Err(error.clone()));}
            }
            let _=send.send_blocking(SideUpdate::Done(result));
        }).detach();
        cx.spawn(async move |this, cx| {
            while let Ok(update) = receive.recv().await {
                let done = matches!(update, SideUpdate::Done(_));
                let _ = this.update(cx, |this, cx| {
                    match update {
                        SideUpdate::Started(state) => this.install_room(*state, cx),
                        SideUpdate::Text(text) => {
                            if let Some(state) = this.room.saved.as_mut() {
                                if let Some(exchange) = state
                                    .exchanges
                                    .iter_mut()
                                    .find(|e| e.id == id && e.status == "working")
                                {
                                    exchange.answer = text;
                                }
                                this.transcript.update(cx, |v, cx| v.room_state(state, cx));
                            }
                        }
                        SideUpdate::Done(result) => {
                            this.room.sides.remove(&id);
                            if let Err(error) = result {
                                this.status = error;
                            }
                            this.refresh_room(cx);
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
        self.refresh_room(cx);
        cx.notify();
    }
    fn refresh_room(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let session = self.summary.id;
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.room(session) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(state)) => this.install_room(state, cx),
                    Ok(None) => (),
                    Err(error) => this.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn room_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.room.saved.as_ref()?;
        let mut bar = div()
            .id("room-participants")
            .debug_selector(|| "room-participants".into())
            .role(Role::Group)
            .aria_label("Conversation participants")
            .flex()
            .flex_wrap()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child("Send to"),
            )
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(6.));
        for actor in state.actors.iter().filter(|a| a.joined) {
            let id = actor.id.clone();
            let selected = id == state.recipient;
            let debug_id = id.clone();
            let name = participant_name(actor);
            let name = if id == state.recipient {
                format!("{name} · steward")
            } else {
                name
            };
            let label = if self.busy && self.room.working.as_deref() == Some(id.as_str()) {
                format!("{name} · working")
            } else if state
                .exchanges
                .iter()
                .any(|e| e.to == id && e.status == "working")
            {
                format!("{name} · replying")
            } else {
                let steps = state.turns.iter().filter(|turn| turn.actor == id).count();
                if steps > 0 {
                    format!("{name} · {steps} steps")
                } else {
                    name.clone()
                }
            };
            bar = bar.child(
                div()
                    .id(format!("room-actor-{id}"))
                    .debug_selector(move || format!("room-actor-{debug_id}"))
                    .role(Role::Button)
                    .min_h(px(28.))
                    .px(px(8.))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(content(if selected { 0.95 } else { 0.55 }))
                    .hover(|s| s.bg(content(0.08)))
                    .child(provider_icon(&actor.provider, 14.))
                    .child(div().max_w(px(220.)).truncate().child(label))
                    .when_some(actor.settings.effort.clone(), |d, effort| {
                        d.child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child(effort),
                        )
                    })
                    .when(id != "primary", |d| {
                        let leave_id = id.clone();
                        d.child(
                            div()
                                .id(format!("room-leave-{leave_id}"))
                                .role(Role::Button)
                                .aria_label("Remove agent from room")
                                .text_size(px(13.))
                                .text_color(content(0.55))
                                .child("×")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.leave_room_agent(leave_id.clone(), cx);
                                })),
                        )
                    })
                    .aria_label(format!("Send to {name} using {}", actor.provider))
                    .when(selected, |d| d.bg(content(0.08)).child(icon("check", 12.)))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_room_agent(id.clone(), cx)),
                    ),
            );
        }
        bar = bar.child(
            div()
                .id("room-add-agent")
                .role(Role::Button)
                .aria_label("Add an agent to this room")
                .min_h(px(28.))
                .px(px(8.))
                .rounded_md()
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(content(0.6))
                .hover(|s| s.bg(content(0.08)))
                .child("+ Agent")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.room.add_open = !this.room.add_open;
                    cx.notify();
                })),
        );
        if let Some(next) = state.pending_handoff.clone() {
            bar = bar.child(
                workspace_button(
                    "room-continue-handoff",
                    "play",
                    "Continue handoff".into(),
                    !self.busy,
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| this.continue_room_handoff(next.clone(), cx)),
                ),
            );
        }
        if !self.room.sides.is_empty() {
            bar = bar.child(
                div()
                    .id("room-stop-side")
                    .role(Role::Button)
                    .text_size(px(12.))
                    .text_color(content(0.6))
                    .child("Stop reply")
                    .on_click(cx.listener(|this, _, _, cx| this.stop_room(cx))),
            );
        }
        if self.room.add_open {
            let mut picker = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(4.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child("Add agent:"),
                );
            for kind in Kind::ALL.into_iter().filter(|kind| !kind.is_web()) {
                let provider = kind.id().to_string();
                picker = picker.child(
                    div()
                        .id(format!("room-add-provider-{provider}"))
                        .role(Role::Button)
                        .aria_label(format!("Add {} agent", kind.label()))
                        .min_h(px(26.))
                        .px(px(8.))
                        .rounded_md()
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(content(0.7))
                        .hover(|s| s.bg(content(0.08)))
                        .child(kind.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.room.add_open = false;
                            let target = monocode_core::response::Target {
                                provider: provider.clone(),
                                model: None,
                                effort: None,
                                settings: Default::default(),
                            };
                            let profile = this.settings.account.clone();
                            this.add_room_agent(target, profile, cx);
                        })),
                );
            }
            Some(
                div()
                    .flex()
                    .flex_col()
                    .child(bar)
                    .child(picker)
                    .into_any_element(),
            )
        } else {
            Some(bar.into_any_element())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::{response::Target, store::Store};
    use std::sync::Mutex;

    #[gpui::test]
    fn waiting_handoff_preserves_draft_attachments_and_modes(cx: &mut TestAppContext) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/repo").unwrap();
        let state = store
            .add_room_actor(
                &session,
                Settings::default(),
                "omp",
                "Free Models Router",
                Settings {
                    model: Some("openrouter/free".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .queue_room_handoff(
                session.id,
                "primary",
                &state.recipient,
                "Review the patch",
                "handoff",
            )
            .unwrap();
        let next = store
            .take_room_handoff(session.id, "lead answer", false)
            .unwrap()
            .unwrap();
        let db = Arc::new(Mutex::new(store));
        let chat = cx.update(|cx| cx.new(|cx| Conversation::new(session, db.clone(), cx)));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.input
                .update(cx, |i, cx| i.set_text("Keep my draft".into(), cx));
            chat.attachments.push("draft-image.png".into());
            chat.settings.plan = true;
            chat.continue_room_handoff(next, cx);
            assert_eq!(chat.input.read(cx).content.as_ref(), "Keep my draft");
            assert_eq!(
                chat.attachments,
                vec![std::path::PathBuf::from("draft-image.png")]
            );
            assert!(chat.settings.plan);
            assert!(!chat.busy);
        });
    }

    #[gpui::test]
    fn room_mentions_fan_out_to_each_mentioned_actor(cx: &mut TestAppContext) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/repo").unwrap();
        let state = store
            .add_room_actor(
                &session,
                Settings::default(),
                "opencode",
                "Reviewer",
                Settings {
                    model: Some("test-model".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let reviewer = state.recipient.clone();
        let db = Arc::new(Mutex::new(store));
        let chat = cx.update(|cx| cx.new(|cx| Conversation::new(session, db.clone(), cx)));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.room.loaded = true;
            chat.room.saved = Some(state);
            chat.busy = true;
            chat.room.working = Some("primary".into());
            chat.input
                .update(cx, |i, cx| i.set_text("@everyone ship it".into(), cx));
            chat.send(cx);
            let actors: Vec<Option<String>> = chat
                .follow_ups
                .state
                .messages
                .iter()
                .map(|message| message.room_actor.clone())
                .collect();
            assert_eq!(actors.len(), 2, "fan-out queues one message per actor");
            assert!(actors.contains(&Some("primary".to_string())), "{actors:?}");
            assert!(actors.contains(&Some(reviewer.clone())), "{actors:?}");
            chat.follow_ups.state.messages.clear();
            chat.input
                .update(cx, |i, cx| i.set_text("@Reviewer ship it".into(), cx));
            chat.send(cx);
            assert_eq!(chat.follow_ups.state.messages.len(), 1);
            assert_eq!(
                chat.follow_ups.state.messages[0].room_actor.as_deref(),
                Some(reviewer.as_str()),
                "single mention overrides the selected recipient"
            );
        });
    }

    #[gpui::test]
    fn addressed_send_queues_full_turn_and_keeps_recipient_and_attachments(
        cx: &mut TestAppContext,
    ) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/repo").unwrap();
        // An adapter without a text-only background runtime still receives an
        // ordinary message. Sending must not invoke the consultation runtime.
        let state = store
            .add_room_actor(
                &session,
                Settings::default(),
                "opencode",
                "Reviewer",
                Settings {
                    model: Some("test-model".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let recipient = state.recipient.clone();
        let db = Arc::new(Mutex::new(store));
        let chat = cx.update(|cx| cx.new(|cx| Conversation::new(session, db.clone(), cx)));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.room.loaded = true;
            chat.room.saved = Some(state);
            chat.busy = true;
            chat.room.working = Some("primary".into());
            chat.input
                .update(cx, |i, cx| i.set_text("Implement the fix".into(), cx));
            chat.attachments.push("spec.png".into());
            chat.settings.plan = true;
            chat.send(cx);
            assert!(chat.room.sides.is_empty());
            let queued = &chat.follow_ups.state.messages[0];
            assert_eq!(queued.room_actor.as_deref(), Some(recipient.as_str()));
            assert_eq!(queued.text, "Implement the fix");
            assert_eq!(
                queued.attachments,
                vec![std::path::PathBuf::from("spec.png")]
            );
            assert_eq!(queued.mode.as_deref(), Some("plan"));
            assert!(!queued.can_steer());
            assert!(!queued.steer);
            assert!(chat.input.read(cx).content.is_empty());
            assert!(chat.attachments.is_empty());
            chat.room.saved.as_mut().unwrap().recipient = "primary".into();
        });
        cx.run_until_parked();
        let restored = locked(&db)
            .unwrap()
            .follow_ups(chat.read_with(cx, |chat, _| chat.summary.id))
            .unwrap();
        assert_eq!(
            restored.messages[0].room_actor.as_deref(),
            Some(recipient.as_str())
        );
        assert!(
            locked(&db)
                .unwrap()
                .room(chat.read_with(cx, |chat, _| chat.summary.id))
                .unwrap()
                .unwrap()
                .exchanges
                .is_empty()
        );
    }

    #[gpui::test]
    fn stopping_during_recipient_preparation_keeps_message_paused(cx: &mut TestAppContext) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/repo").unwrap();
        let state = store
            .add_room_actor(
                &session,
                Settings::default(),
                "omp",
                "Reviewer",
                Settings::default(),
            )
            .unwrap();
        let db = Arc::new(Mutex::new(store));
        let chat = cx.update(|cx| cx.new(|cx| Conversation::new(session, db.clone(), cx)));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.room.loaded = true;
            chat.room.saved = Some(state.clone());
            let message = chat.message("Keep queued".into(), vec![], None, cx);
            chat.follow_ups.sending = Some(message.id.clone());
            chat.follow_ups.state.messages.push(message.clone());
            chat.launch_room_message(message, state.recipient, None, cx);
            chat.stop(cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            assert!(!chat.busy);
            assert!(chat.follow_ups.state.paused);
            assert!(chat.follow_ups.sending.is_none());
            assert_eq!(chat.follow_ups.state.messages[0].text, "Keep queued");
            assert!(chat.transcript.read(cx).source_rows().is_empty());
        });
    }

    #[gpui::test]
    fn participant_controls_change_recipient_without_borrowing_the_draft(cx: &mut TestAppContext) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/repo").unwrap();
        let state = store
            .add_room_actor(
                &session,
                Settings {
                    model: Some("gpt-6-luna".into()),
                    ..Default::default()
                },
                "omp",
                "Free Models Router",
                Settings {
                    model: Some("openrouter/free".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            input::bind(cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut chat = Conversation::new(session, db, cx);
                    chat.loaded = true;
                    chat.room.loaded = true;
                    chat.install_room(state, cx);
                    chat.input
                        .update(cx, |i, cx| i.set_text("My next message".into(), cx));
                    chat.attachments.push("unsent.png".into());
                    chat.settings.plan = true;
                    chat
                })
            })
            .unwrap()
        });
        cx.run_until_parked();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let strip = visual.debug_bounds("room-participants").unwrap();
        let primary = visual.debug_bounds("room-actor-primary").unwrap();
        assert!(primary.size.height >= px(24.));
        assert!(primary.right() <= strip.right());
        visual.simulate_click(primary.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |chat, _, cx| {
                assert_eq!(chat.room.saved.as_ref().unwrap().recipient, "primary");
                assert_eq!(chat.input.read(cx).content.as_ref(), "My next message");
                assert_eq!(chat.attachments.len(), 1);
                assert!(chat.settings.plan);
                assert!(!chat.busy);
            })
            .unwrap();
    }

    #[gpui::test]
    #[ignore = "Opt-in: scripts/test-native-room.py (fixture), or MONOCODE_ROOM_LIVE=1 (real requested models)"]
    fn shared_room_round_trip(cx: &mut TestAppContext) {
        let live = std::env::var("MONOCODE_ROOM_LIVE").as_deref() == Ok("1");
        if !live {
            assert!(
                std::env::var("MONOCODE_CODEX_BINARY")
                    .unwrap()
                    .ends_with("room-smoke-provider")
            );
            assert!(
                std::env::var("MONOCODE_OMP_BINARY")
                    .unwrap()
                    .ends_with("room-smoke-provider")
            );
        }
        let project =
            std::env::temp_dir().join(format!("monocode-room-{}", monocode_core::mono::new_id()));
        std::fs::create_dir_all(&project).unwrap();
        let store = Store::open_monocode(std::path::Path::new(":memory:")).unwrap();
        let mut session = store.create("codex", project.to_str().unwrap()).unwrap();
        session.title = "Room test".into();
        let id = session.id;
        let db = Arc::new(Mutex::new(store));
        let chat = cx.update(|cx| cx.new(|cx| Conversation::new(session, db.clone(), cx)));
        chat.update(cx, |chat, cx| {
            chat.folder_selected = true;
            chat.install_transfer(
                Settings {
                    model: Some("gpt-6-luna".into()),
                    effort: Some("low".into()),
                    access: AccessMode::ReadOnly,
                    ..Default::default()
                },
                None,
                cx,
            );
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            chat.input.update(cx, |i, cx| {
                i.set_text(
                    "Remember the test word plum. Reply exactly ROOM_BASELINE. Do not use tools."
                        .into(),
                    cx,
                )
            });
            chat.send(cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            assert!(!chat.busy, "{}", chat.status);
            assert!(
                monocode_core::response::final_prose(chat.transcript.read(cx).source_rows())
                    .contains("ROOM_BASELINE"),
                "{}",
                chat.status
            );
            chat.add_room_agent(
                Target {
                    provider: "omp".into(),
                    model: Some("openrouter/free".into()),
                    effort: Some("low".into()),
                    settings: Default::default(),
                },
                Default::default(),
                cx,
            );
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            let other = chat
                .room
                .saved
                .as_ref()
                .expect("room should be installed")
                .recipient
                .clone();
            chat.input
                .update(cx, |i, cx| i.set_text("Preserve my draft".into(), cx));
            chat.attachments.push("unsent.png".into());
            chat.start_room_side(
                Some("primary".into()),
                &other,
                "What test word did the user ask to remember? Reply with that word only.".into(),
                "ask",
                None,
                cx,
            );
        });
        cx.run_until_parked();
        chat.update(cx,|chat,cx|{
            assert!(chat.room.sides.is_empty(),"{}",chat.status);
            let state=locked(&db).unwrap().room(id).unwrap().unwrap();
            let exchange=&state.exchanges[0];
            assert_eq!(exchange.status,"completed","{}",exchange.answer);
            assert!(exchange.answer.to_lowercase().contains("plum"),"{}",exchange.answer);
            assert_eq!(chat.input.read(cx).content.as_ref(),"Preserve my draft");
            assert_eq!(chat.attachments.len(),1);
            chat.attachments.clear();
            chat.room.saved.as_mut().unwrap().recipient="primary".into();
            chat.input.update(cx,|i,cx|i.set_text("Read the other agent's side answer. Reply exactly ROOM_INTEGRATED followed by the test word. Do not use tools.".into(),cx));
            chat.send(cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            assert!(!chat.busy, "{}", chat.status);
            let answer =
                monocode_core::response::final_prose(chat.transcript.read(cx).source_rows());
            assert!(
                answer.contains("ROOM_INTEGRATED") && answer.to_lowercase().contains("plum"),
                "{answer}; {}",
                chat.status
            );
            assert_eq!(chat.settings.model.as_deref(), Some("gpt-6-luna"));
            assert_eq!(chat.settings.effort.as_deref(), Some("low"));
            assert_eq!(chat.room.saved.as_ref().unwrap().actors.len(), 2);
            let other = chat.room.saved.as_ref().unwrap().actors[1].id.clone();
            chat.room.saved.as_mut().unwrap().recipient = other;
            chat.input.update(cx, |i, cx| {
                i.set_text(
                    "Reply exactly ROOM_ADDRESSED followed by the test word. Do not use tools."
                        .into(),
                    cx,
                )
            });
            chat.send(cx);
            // Selecting someone else after Send must not redirect that message.
            chat.room.saved.as_mut().unwrap().recipient = "primary".into();
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            assert!(!chat.busy, "{}", chat.status);
            let answer =
                monocode_core::response::final_prose(chat.transcript.read(cx).source_rows());
            assert!(
                answer.contains("ROOM_ADDRESSED") && answer.to_lowercase().contains("plum"),
                "{answer}; {}",
                chat.status
            );
            assert_eq!(chat.settings.model.as_deref(), Some("openrouter/free"));
            assert!(
                chat.room.saved.as_ref().unwrap().actors[1]
                    .provider_id
                    .is_some()
            );
            assert_eq!(
                chat.room.saved.as_ref().unwrap().exchanges.len(),
                1,
                "User messages must not become consultations"
            );
            assert!(chat.follow_ups.state.messages.is_empty());
            chat.room.saved.as_mut().unwrap().recipient = "primary".into();
            chat.input.update(cx, |i, cx| {
                i.set_text(
                    "Reply exactly ROOM_RETURNED followed by the test word. Do not use tools."
                        .into(),
                    cx,
                )
            });
            chat.send(cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            let answer =
                monocode_core::response::final_prose(chat.transcript.read(cx).source_rows());
            assert!(
                answer.contains("ROOM_RETURNED") && answer.to_lowercase().contains("plum"),
                "{answer}; {}",
                chat.status
            );
            assert_eq!(chat.settings.model.as_deref(), Some("gpt-6-luna"));
            assert_eq!(chat.settings.effort.as_deref(), Some("low"));
            assert!(chat.follow_ups.state.messages.is_empty());
        });
        if !live {
            chat.update(cx, |chat, cx| {
                let other = chat.room.saved.as_ref().unwrap().actors[1].id.clone();
                chat.room.saved.as_mut().unwrap().recipient = "primary".into();
                chat.input.update(cx, |input, cx| {
                    input.set_text(format!("ROOM_DELEGATE {other}"), cx);
                });
                chat.send(cx);
            });
            cx.run_until_parked();
            chat.update(cx, |chat, cx| {
                let transcript = chat.transcript.read(cx).source_rows();
                let answer = monocode_core::response::final_prose(transcript);
                assert_eq!(answer, "ROOM_DELEGATION_COMPLETE plum", "{}", chat.status);
                assert!(
                    transcript
                        .iter()
                        .any(|row| row.text.contains("ROOM_DELEGATED_REPLY plum"))
                );
                assert_eq!(chat.summary.provider, "codex");
                let state = locked(&db).unwrap().room(id).unwrap().unwrap();
                assert!(state.pending_handoff.is_none());
                assert!(state.handoffs.is_empty());
                assert_eq!(state.requests, 1);
                assert_eq!(
                    state
                        .turns
                        .iter()
                        .rev()
                        .take(3)
                        .map(|turn| turn.actor.as_str())
                        .collect::<Vec<_>>(),
                    ["primary", state.actors[1].id.as_str(), "primary"]
                );
            });
        }
    }
}
