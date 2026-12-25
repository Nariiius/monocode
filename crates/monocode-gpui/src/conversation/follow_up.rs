//! Composer.tsx / MessageQueue.tsx's durable follow-ups and saved user draft.
use super::*;
use monocode_core::follow_up::{Message, State};

#[derive(Default)]
pub(super) struct FollowUps {
    pub state: State,
    pub motion: super::composer_shelf::Motion,
    pub persisted: u64,
    pub sending: Option<String>,
    pub requested: Option<String>,
    pub continuations: std::collections::VecDeque<String>,
    pub resuming: bool,
    pub ready: bool,
    pub draft_selected: bool,
    pub edit: Option<QueueEdit>,
}
pub(super) struct QueueEdit {
    pub(super) id: String,
    input: Entity<input::Input>,
    _submit: Subscription,
}

impl Conversation {
    pub(super) fn draft_active(&self, cx: &gpui::App) -> bool {
        self.follow_ups.draft_selected
            || monocode_core::composer::consume_command(&self.input.read(cx).content, "draft")
                .is_some()
    }
    pub(super) fn message(
        &mut self,
        text: String,
        attachments: Vec<std::path::PathBuf>,
        mode: Option<String>,
        cx: &gpui::App,
    ) -> Message {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let prepared = self.completion.read(cx).prepare_prompt(&text);
        Message {
            prepared_prompt: (prepared != text).then_some(prepared),
            room_actor: self.room_recipient(),
            id: format!(
                "composer-{}-{}-{}",
                self.summary.id,
                monocode_core::time::now_ms(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ),
            text,
            attachments,
            mode,
            ..Default::default()
        }
    }
    pub(super) fn save_follow_ups(&mut self, cx: &mut Context<Self>) {
        if self.follow_ups.state.messages.is_empty() && self.settings.usage_limit.is_none() {
            self.follow_ups.state.paused = false;
            self.follow_ups.state.user_paused = false;
        }
        self.follow_ups.state.revision += 1;
        let mut snapshot = self.follow_ups.state.clone();
        let revision = snapshot.revision;
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let directory = locked(&store)?.data_dir().map(Path::to_path_buf);
            snapshot.retain_attachments(id, directory.as_deref())?;
            locked(&store)?.save_follow_ups(id, &snapshot)?;
            Ok::<_, String>(snapshot)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(snapshot) => {
                        if this.follow_ups.state.revision == revision {
                            this.follow_ups.state = snapshot;
                            let draft = this.follow_ups.state.draft.clone();
                            this.transcript
                                .update(cx, |view, cx| view.set_saved_draft(draft, cx));
                        }
                        this.follow_ups.persisted = this.follow_ups.persisted.max(revision);
                        this.pump_follow_ups(cx);
                    }
                    Err(error) if this.follow_ups.state.revision == revision => {
                        this.follow_ups.state.paused = true;
                        this.status = format!("Could not save messages: {error}");
                        if let Some(head) = this.follow_ups.state.messages.first_mut() {
                            head.error = Some(this.status.clone());
                        }
                    }
                    Err(_) => {}
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn enqueue_follow_up(
        &mut self,
        prompt: String,
        mode: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_follow_up_inverted(prompt, mode, false, cx);
    }
    /// Shell entry point (e.g. browser lend): queue a prompt into this
    /// conversation as a normal follow-up turn.
    pub(crate) fn enqueue_prompt_from_shell(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.enqueue_follow_up(prompt, None, cx);
    }

    /// Floating Capture send: queue a prompt with image attachments.
    pub(crate) fn enqueue_prompt_with_images(
        &mut self,
        prompt: String,
        images: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.attachments.extend(images);
        self.enqueue_follow_up(prompt, None, cx);
    }
    /// Whether a plain follow-up sent now steers the turn rather than queuing;
    /// `invert` flips the preference, as Cmd+Enter does.
    pub(super) fn steers_follow_up(&self, invert: bool, cx: &gpui::App) -> bool {
        if self.in_room() {
            return false;
        }
        let prefers_steer = cx
            .try_global::<crate::settings::Preferences>()
            .is_none_or(|prefs| prefs.follow_up == "steer");
        // Once the agent has answered and only background work is left, which
        // may never end (a dev server), queuing would park the message behind
        // it, so hand it to the agent now.
        (prefers_steer != invert || !self.background.tasks.is_empty())
            && Kind::from_id(&self.summary.provider).can_steer()
    }
    /// `invert` flips the follow-up preference for this message (Cmd+Enter).
    pub(super) fn enqueue_follow_up_inverted(
        &mut self,
        prompt: String,
        mode: Option<String>,
        invert: bool,
        cx: &mut Context<Self>,
    ) {
        let attachments = std::mem::take(&mut self.attachments);
        let mut message = self.message(prompt, attachments, mode, cx);
        // An empty outbox has nothing left to pause. Do not let a previous
        // stop, recovery or deleted last message block this new batch.
        if self.follow_ups.state.messages.is_empty()
            && !self.stopping
            && self.settings.usage_limit.is_none()
        {
            self.follow_ups.state.paused = false;
            self.follow_ups.state.user_paused = false;
        }
        message.steer = message.can_steer() && self.steers_follow_up(invert, cx);
        if invert && self.busy && message.steer {
            self.follow_ups.requested = Some(message.id.clone());
        }
        // ETA-style fan-out: @mentions of room actors queue one durable
        // message per mentioned actor (the queue serializes their turns,
        // each seeing prior answers through room context).
        let fanout = self.room_fanout_actors(&message.text);
        if fanout.is_empty() {
            self.follow_ups.motion.insert(
                &message.id,
                self.follow_ups.state.messages.is_empty(),
                !cx.reduce_motion(),
            );
            self.follow_ups.state.messages.push(message);
        } else {
            for (ix, actor) in fanout.into_iter().enumerate() {
                let mut copy = message.clone();
                if ix > 0 {
                    copy.id = format!("{}-fanout-{ix}", message.id);
                    copy.steer = false;
                }
                copy.room_actor = Some(actor);
                self.follow_ups.motion.insert(
                    &copy.id,
                    self.follow_ups.state.messages.is_empty(),
                    !cx.reduce_motion(),
                );
                self.follow_ups.state.messages.push(copy);
            }
        }
        self.save_follow_ups(cx);
    }
    pub(super) fn save_message_draft(&mut self, cx: &mut Context<Self>) {
        if self.is_remote() {
            self.remote_save_draft(cx);
            return;
        }
        if self.needs_history_restore() {
            self.defer_history_action(|this, cx| this.save_message_draft(cx), cx);
            return;
        }
        if self.busy
            || self.follow_ups.state.draft.is_some()
            || !self.loaded
            || self.attaching
            || self.input.read(cx).is_composing()
        {
            return;
        }
        let raw = self.input.read(cx).content.to_string();
        let text = monocode_core::composer::consume_command(&raw, "draft")
            .unwrap_or(&raw)
            .to_owned();
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_text(String::new(), cx));
        let attachments = std::mem::take(&mut self.attachments);
        let mut message = self.message(text, attachments, None, cx);
        message.at = self.transcript.read(cx).source_rows().len();
        if self.summary.title.starts_with("New ") {
            self.summary.title = message
                .label()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(42)
                .collect();
            let (store, id, title) = (
                self.store.clone(),
                self.summary.id,
                self.summary.title.clone(),
            );
            cx.background_executor()
                .spawn(async move {
                    let _ = locked(&store).and_then(|s| s.title(id, &title));
                })
                .detach();
        }
        if !self.summary.has_messages {
            self.composer_motion.capture(self.composer_anchor.get());
        }
        self.summary.has_messages = true;
        self.follow_ups.draft_selected = false;
        self.settings.plan = false;
        self.settings.operator = false;
        self.settings.orchestrator = false;
        self.save_settings(cx);
        self.follow_ups.state.draft = Some(message.clone());
        self.transcript
            .update(cx, |view, cx| view.introduce_saved_draft(message, cx));
        self.completion
            .update(cx, |completion, cx| completion.dismiss(cx));
        self.save_follow_ups(cx);
        cx.emit(SessionChanged);
    }
    pub(super) fn draft_action(&mut self, send: bool, cx: &mut Context<Self>) {
        if self.is_remote() {
            self.remote_draft_action(send, cx);
            return;
        }
        if self.needs_history_restore() {
            self.defer_history_action(move |this, cx| this.draft_action(send, cx), cx);
            return;
        }
        if send && (!self.loaded || self.preparing_worktree) {
            return;
        }
        let Some(mut message) = self.follow_ups.state.draft.take() else {
            return;
        };
        if send {
            message.steer = cx
                .try_global::<crate::settings::Preferences>()
                .is_none_or(|prefs| prefs.follow_up == "steer")
                && Kind::from_id(&self.summary.provider).can_steer();
            if !self.busy {
                self.follow_ups.requested = Some(message.id.clone());
            }
            self.follow_ups.motion.insert(
                &message.id,
                self.follow_ups.state.messages.is_empty(),
                !cx.reduce_motion(),
            );
            self.follow_ups.state.messages.push(message);
        }
        self.summary.has_messages = !self.transcript.read(cx).source_rows().is_empty() || send;
        self.transcript
            .update(cx, |view, cx| view.set_saved_draft(None, cx));
        self.save_follow_ups(cx);
        cx.emit(SessionChanged);
    }
    pub(super) fn follow_up_delivered(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.follow_ups.sending.as_deref() == Some(id) {
            self.follow_ups.sending = None;
        }
        if self.follow_ups.requested.as_deref() == Some(id) {
            self.follow_ups.requested = None;
        }
        self.follow_ups
            .continuations
            .retain(|message| message != id);
        if self.follow_ups.requested.is_none() {
            self.follow_ups.requested = self.follow_ups.continuations.front().cloned();
        }
        let before = self.follow_ups.state.messages.len();
        self.follow_ups
            .state
            .messages
            .retain(|message| message.id != id);
        if before != self.follow_ups.state.messages.len() {
            if self.follow_ups.state.messages.is_empty() {
                self.follow_ups.state.paused = false;
            }
            self.save_follow_ups(cx);
        }
    }
    pub(super) fn fail_follow_up(&mut self, id: &str, error: String, cx: &mut Context<Self>) {
        // The provider may finish between painting Steer and receiving it.
        // Preserve that exact message as the next turn, not a paused failure.
        if Kind::from_id(&self.summary.provider) == Kind::Codex
            && error.to_ascii_lowercase().contains("no active turn")
            && let Some(message) = self
                .follow_ups
                .state
                .messages
                .iter_mut()
                .find(|m| m.id == id)
        {
            message.steer = false;
            message.error = None;
            message.sent_at = None;
            self.follow_ups.state.paused = false;
            if self.follow_ups.sending.as_deref() == Some(id) {
                self.follow_ups.sending = None;
            }
            if self.follow_ups.requested.as_deref() == Some(id) {
                self.follow_ups.requested = None;
            }
            self.follow_ups.continuations.retain(|queued| queued != id);
            self.save_follow_ups(cx);
            return;
        }
        if let Some(message) = self
            .follow_ups
            .state
            .messages
            .iter_mut()
            .find(|m| m.id == id)
        {
            message.error = Some(error);
            message.sent_at = None;
            self.follow_ups.state.paused = true;
            if self
                .follow_ups
                .continuations
                .iter()
                .any(|message| message == id)
            {
                self.follow_ups.continuations.clear();
            }
            if self.follow_ups.sending.as_deref() == Some(id) {
                self.follow_ups.sending = None;
            }
            if self.follow_ups.requested.as_deref() == Some(id) {
                self.follow_ups.requested = None;
            }
            self.save_follow_ups(cx);
        }
    }
    pub(super) fn pump_follow_ups(&mut self, cx: &mut Context<Self>) {
        if (self.fork_pending || self.editing_last_turn.pending())
            || self.stopping
            || self.room_pending()
        {
            return;
        }
        if !self.history_ready() {
            // Persistence callbacks can arrive while a hidden history reloads.
            // The load completion pumps the durable queue after restoring rows.
            return;
        }
        if self.settings.usage_limit.is_some()
            || self.settings.worktree_removed
            || self.account_switching
            || self.settings.mono.is_some()
            || !self.loaded
            || self.preparing_worktree
            || (self.follow_ups.state.paused && self.follow_ups.requested.is_none())
            || self.follow_ups.sending.is_some()
            || self.follow_ups.resuming
            || self.follow_ups.persisted < self.follow_ups.state.revision
        {
            return;
        }
        let message = self
            .follow_ups
            .requested
            .as_ref()
            .and_then(|id| self.follow_ups.state.messages.iter().find(|m| &m.id == id))
            .or_else(|| {
                self.busy
                    .then(|| self.follow_ups.state.messages.iter().find(|m| m.steer))
                    .flatten()
            })
            .or_else(|| self.follow_ups.state.messages.first());
        let Some(message) = message.cloned() else {
            return;
        };
        if self
            .follow_ups
            .edit
            .as_ref()
            .is_some_and(|edit| edit.id == message.id)
        {
            return;
        }
        if self.busy {
            let requested = self.follow_ups.requested.as_deref() == Some(message.id.as_str());
            if self.settings.pending_provider_switch.is_some() {
                if requested {
                    self.stop(cx);
                    self.follow_ups.requested = Some(message.id.clone());
                    self.follow_ups.continuations.push_back(message.id);
                }
                return;
            }
            if !message.steer
                || !Kind::from_id(&self.summary.provider).can_steer()
                || !message.can_steer()
                || !self.follow_ups.ready
                || (!requested
                    && self
                        .questions
                        .iter()
                        .any(|(card, _)| card.read(cx).blocks_steering()))
            {
                return;
            }
            if let Some(controls) = &self.controls {
                let mut steered = message.clone();
                steered.skill_catalog = Some(crate::settings::skill_catalog(cx, &self.summary.cwd));
                if controls
                    .send(Control {
                        id: message.id.clone(),
                        decision: Decision::Steer(steered),
                    })
                    .is_ok()
                {
                    self.follow_ups.sending = Some(message.id);
                } else {
                    // Sending failed before reaching the worker. Retain this
                    // exact message for the next turn; the final worker receipt
                    // decides whether to continue or pause on a real error.
                    self.follow_ups.ready = false;
                    if let Some(queued) = self
                        .follow_ups
                        .state
                        .messages
                        .iter_mut()
                        .find(|m| m.id == message.id)
                    {
                        queued.steer = false;
                        queued.error = None;
                        queued.sent_at = None;
                    }
                    self.follow_ups.requested = None;
                    self.save_follow_ups(cx);
                }
            }
        } else {
            if self.settings.new_worktree && self.settings.worktree_cwd.is_none() {
                self.prepare_worktree(cx);
                return;
            }
            self.follow_ups.sending = Some(message.id.clone());
            let message_id = message.id.clone();
            if let Some(actor) = message.room_actor.clone() {
                self.launch_room_message(message, actor, None, cx);
                return;
            }
            self.settings.mono_message_id = Some(message.id.clone());
            self.launch_message(message, cx);
            self.settings.mono_message_id = None;
            if !self.busy {
                self.fail_follow_up(&message_id, self.status.clone(), cx);
            }
        }
        cx.notify();
    }
    /// Starts `message` with its own one-shot mode, attachments and prompt.
    /// The user's next composer selection must not change a message already
    /// queued, and the message must not take the composer's.
    pub(super) fn launch_message(&mut self, message: Message, cx: &mut Context<Self>) {
        let previous = (
            self.settings.plan,
            self.settings.operator,
            self.settings.orchestrator,
        );
        self.settings.plan = message.mode.as_deref() == Some("plan");
        self.settings.operator = message.mode.as_deref() == Some("operator");
        self.settings.orchestrator = message.mode.as_deref() == Some("orchestrator");
        self.planning_orchestration = self.settings.orchestrator;
        self.orchestration_plan = None;
        self.orchestration_error = None;
        let composer_attachments = std::mem::take(&mut self.attachments);
        self.settings.attachments = message.attachments;
        let previous_prepared = self.settings.prepared_prompt.take();
        self.settings.prepared_prompt = message.prepared_prompt;
        self.launch_prompt(message.text, cx);
        self.settings.prepared_prompt = previous_prepared;
        self.attachments = composer_attachments;
        self.settings.attachments.clear();
        (
            self.settings.plan,
            self.settings.operator,
            self.settings.orchestrator,
        ) = previous;
    }
    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        if self.stopping {
            self.defer_history_action(|this, cx| this.resume_queue(cx), cx);
            return;
        }
        if (self.busy && !self.follow_ups.state.user_paused)
            || !self.follow_ups.state.paused
            || self.follow_ups.state.messages.is_empty()
        {
            return;
        }
        if self.follow_ups.state.user_paused || self.in_room() {
            self.follow_ups.state.user_paused = false;
            // A queued room message already names its next participant. Retry
            // that message rather than sending an unsolicited Continue to the
            // last active provider first.
            self.settings.usage_limit = None;
            self.follow_ups.state.paused = false;
            for message in &mut self.follow_ups.state.messages {
                message.error = None;
            }
            self.save_follow_ups(cx);
            return;
        }
        // Resume the interrupted provider turn before releasing its outbox,
        // matching App.tsx's queueStatus = "resuming" continuation.
        self.follow_ups.resuming = true;
        self.launch_continuation(monocode_core::agent::TurnIntent::Resume, cx);
        if !self.busy {
            self.follow_ups.resuming = false;
        }
        cx.notify();
    }
    /// `/add-tasks`: turn the (possibly multi-line) draft into project
    /// beads in one atomic batch — the intake side of "type it all out,
    /// spawn agents for these".
    pub(super) fn add_tasks_command(&mut self, text: &str, cx: &mut Context<Self>) {
        let titles = monocode_core::beads::parse_task_lines(text);
        if titles.is_empty() {
            self.status =
                "Usage: /add-tasks — one task per line; they become project beads instantly".into();
            cx.notify();
            return;
        }
        let root = std::path::PathBuf::from(self.execution_cwd());
        match monocode_core::beads::add_many(&root, &titles) {
            Ok(beads) => {
                self.status = format!(
                    "Added {} project tasks{} — open the Project window to delegate them.",
                    beads.len(),
                    if beads.len() == 1 { "" } else { "" }
                );
            }
            Err(error) => self.status = error,
        }
        cx.notify();
    }

    /// Turn every queued follow-up into a project bead (clearing the
    /// queue), and optionally spawn a worker per task — the atomic
    /// "type it all, do it all" path instead of serial queued turns.
    pub(super) fn promote_queue_command(&mut self, delegate: bool, cx: &mut Context<Self>) {
        let sending = self.follow_ups.sending.clone();
        let queued: Vec<String> = self
            .follow_ups
            .state
            .messages
            .iter()
            .filter(|message| Some(&message.id) != sending.as_ref())
            .map(|message| message.text.clone())
            .collect();
        if queued.is_empty() {
            self.status = "Queue is empty — nothing to promote.".into();
            cx.notify();
            return;
        }
        let root = std::path::PathBuf::from(self.execution_cwd());
        let mut created: Vec<monocode_core::beads::Bead> = Vec::new();
        for text in &queued {
            let title: String =
                monocode_core::response::limit(text.lines().next().unwrap_or("").trim(), 200)
                    .to_string();
            if title.is_empty() {
                continue;
            }
            if let Ok(bead) = monocode_core::beads::add(&root, &title, 2, &[]) {
                let body = text.trim();
                if body != title {
                    let _ = monocode_core::beads::update(
                        &root,
                        &bead.id,
                        &monocode_core::beads::BeadEdit {
                            title: None,
                            body: Some(body.to_string()),
                            status: None,
                            priority: None,
                            labels: None,
                            assignee: None,
                        },
                    );
                }
                created.push(bead);
            }
        }
        self.follow_ups
            .state
            .messages
            .retain(|message| Some(&message.id) == sending.as_ref());
        self.save_follow_ups(cx);
        if delegate {
            for bead in &created {
                self.float_delegate_task(bead.title.clone(), cx);
                let _ = monocode_core::beads::set_status(
                    &root,
                    &bead.id,
                    monocode_core::beads::BeadStatus::InProgress,
                );
            }
        }
        self.status = format!(
            "Promoted {} queued message{} to project tasks{}.",
            created.len(),
            if created.len() == 1 { "" } else { "s" },
            if delegate {
                " and spawned a worker for each"
            } else {
                ""
            }
        );
        cx.notify();
    }

    fn pause_queue(&mut self, cx: &mut Context<Self>) {
        self.follow_ups.state.paused = true;
        self.follow_ups.state.user_paused = true;
        self.follow_ups.requested = None;
        self.follow_ups.continuations.clear();
        self.save_follow_ups(cx);
    }

    pub(super) fn reorder_queued(
        &mut self,
        id: &str,
        before: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self
            .follow_ups
            .state
            .move_before(id, before, self.follow_ups.sending.as_deref())
        {
            self.save_follow_ups(cx);
        }
    }

    pub(super) fn send_queued_next(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.follow_ups.sending.is_some()
            || !self
                .follow_ups
                .state
                .messages
                .iter()
                .any(|message| message.id == id)
        {
            return;
        }
        // Providers such as Kiro accept sequential ACP prompts, rather than
        // steering. Explicit Send next interrupts the current turn and dispatches
        // this exact saved message after cancellation has settled.
        if self.busy && !self.stopping {
            self.stop(cx);
        }
        self.follow_ups.state.user_paused = false;
        self.follow_ups.requested = Some(id.to_owned());
        self.follow_ups.continuations.retain(|queued| queued != id);
        self.follow_ups.continuations.push_front(id.to_owned());
        if let Some(message) = self
            .follow_ups
            .state
            .messages
            .iter_mut()
            .find(|message| message.id == id)
        {
            message.error = None;
            message.steer = false;
        }
        self.save_follow_ups(cx);
    }

    fn edit_queued(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow_ups.sending.as_ref() == Some(&id) {
            return;
        }
        let Some(message) = self
            .follow_ups
            .state
            .messages
            .iter()
            .find(|message| message.id == id)
        else {
            return;
        };
        let text = message.text.clone();
        let input = cx.new(|cx| {
            let mut input = input::Input::queued_message(cx);
            input.set_text(text, cx);
            input
        });
        let submit = cx.subscribe_in(
            &input,
            window,
            |this, _, _: &input::Submitted, window, cx| this.finish_queue_edit(true, window, cx),
        );
        window.focus(&input.focus_handle(cx), cx);
        self.follow_ups.edit = Some(QueueEdit {
            id,
            input,
            _submit: submit,
        });
        cx.notify();
    }
    fn finish_queue_edit(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.follow_ups.edit else {
            return;
        };
        if edit.input.read(cx).is_composing() {
            return;
        }
        if save {
            let text = edit.input.read(cx).content.to_string();
            let prepared = self.completion.read(cx).prepare_prompt(&text);
            if let Some(message) = self
                .follow_ups
                .state
                .messages
                .iter_mut()
                .find(|m| m.id == edit.id)
            {
                if text.trim().is_empty() && message.attachments.is_empty() {
                    return;
                }
                message.replace_text(text, prepared);
                message.error = None;
            }
        }
        self.follow_ups.edit = None;
        window.focus(&self.input.focus_handle(cx), cx);
        if save {
            self.save_follow_ups(cx);
        } else {
            self.pump_follow_ups(cx);
        }
        cx.notify();
    }
    pub(super) fn message_queue(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let width = self.composer_anchor.get().map(|bounds| bounds.size.width);
        self.follow_ups.motion.retain(
            self.follow_ups
                .state
                .messages
                .iter()
                .map(|message| message.id.as_str()),
            !cx.reduce_motion() && width.is_some(),
        );
        if self.follow_ups.state.messages.is_empty() {
            return div().into_any_element();
        }
        let card_width = (width.unwrap_or_default() - px(16.)).max(px(0.));
        let row_width = (card_width - px(22.)).max(px(0.));
        let failed = self
            .follow_ups
            .state
            .messages
            .iter()
            .any(|m| m.error.is_some());
        let card = composer_shelf::card("message-queue-card", self.classic_layout)
            .child(div().h(px(28.)).flex().items_center().gap_2()
                .child(div().flex_1().child(format!("{} queued · {}", self.follow_ups.state.messages.len(),
                    if self.follow_ups.sending.is_some() { "Sending" } else if self.follow_ups.state.paused { "Paused" } else { "Runs after the current turn" })))
                .child(queue_button("queue-promote", "Turn queued messages into project tasks and spawn a worker for each", "queue-steer").w_auto().px_2().gap_1().child("To tasks + spawn").on_click(cx.listener(|this, _, _, cx| this.promote_queue_command(true, cx))))
                .when(!self.follow_ups.state.paused, |d| d.child(queue_button("queue-pause", "Pause pending messages", "queue-pause").w_auto().px_2().gap_1().child("Pause").on_click(cx.listener(|this, _, _, cx| this.pause_queue(cx))))))
            .when(self.follow_ups.state.paused && !self.follow_ups.resuming, |d| d.child(
                div().h(px(28.)).flex().items_center().gap_2().border_b_1().border_color(content(0.1))
                    .child(icon("queue-pause", 14.))
                    .child(div().flex_1().min_w_0().truncate().child(if failed { "A message couldn't be sent" } else { "Queue paused · resume to send pending messages" }))
                    .child(queue_button("queue-resume", if failed { "Retry queue" } else { "Resume queue" }, "queue-play").w_auto().px(px(6.)).gap(px(6.)).child(if failed { "Retry" } else { "Resume" }).on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))))
            ))
            .children(self.follow_ups.state.messages.iter().enumerate().map(|(index, message)| {
                let id = message.id.clone();
                let drag_id = id.clone();
                let drop_id = id.clone();
                let up_id = id.clone();
                let down_id = id.clone();
                let up_target = index.checked_sub(1).map(|index| self.follow_ups.state.messages[index].id.clone());
                let down_target = self.follow_ups.state.messages.get(index + 2).map(|message| message.id.clone());
                let can_up = index > 0 && self.follow_ups.sending.as_ref() != Some(&self.follow_ups.state.messages[index - 1].id);
                let can_down = index + 1 < self.follow_ups.state.messages.len() && self.follow_ups.sending.as_ref() != Some(&self.follow_ups.state.messages[index + 1].id);
                let editing = self.follow_ups.edit.as_ref().filter(|edit| edit.id == id);
                let sending = self.follow_ups.sending.as_ref() == Some(&id);
                div().id(SharedString::from(format!("queued-{id}"))).role(Role::Group).aria_label(format!("Queued message: {}", message.label())).min_h(px(32.)).flex().items_center().gap(px(10.)).when(index > 0, |d| d.border_t_1().border_color(content(0.05)))
                    .on_drop(cx.listener(move |this, dragged: &DraggedQueuedMessage, _, cx| {
                        if dragged.session == this.summary.id { this.reorder_queued(&dragged.id, Some(&drop_id), cx); }
                    }))
                    .child(div().id("queue-drag-handle").cursor_pointer().child(icon("queue-list", 14.).text_color(content(0.35)))
                        .when(!sending, |d| d.on_drag(DraggedQueuedMessage { session: self.summary.id, id: drag_id, label: message.label() }, |drag, _, _, cx| cx.new(|_| drag.clone()))))
                    .when(sending, |d| d.child(div().text_color(content(0.45)).child("Sending…")))
                    .when(!sending && editing.is_none(), |d| d
                        .child(queue_button("queue-move-up", "Move queued message up", "arrow-up").opacity(if can_up { 1. } else { 0.3 }).on_click(cx.listener(move |this, _, _, cx| {
                            if can_up { this.reorder_queued(&up_id, up_target.as_deref(), cx); }
                        })))
                        .child(queue_button("queue-move-down", "Move queued message down", "arrow-down").opacity(if can_down { 1. } else { 0.3 }).on_click(cx.listener(move |this, _, _, cx| {
                            if can_down { this.reorder_queued(&down_id, down_target.as_deref(), cx); }
                        }))))
                    .when_some(self.room_message_recipient(message), |d, name| d.child(div().text_color(content(0.5)).child(format!("To {name}"))))
                    .map(|row| if let Some(edit) = editing {
                        row.child(div().flex_1().min_w_0().px(px(6.)).py(px(2.)).rounded_md().border_1().border_color(content(0.3)).bg(content(0.05)).on_action(cx.listener(|this, _: &crate::shell::DismissMenu, window, cx| { this.finish_queue_edit(false, window, cx); cx.stop_propagation(); })).child(edit.input.clone()))
                            .child(queue_button("queue-save", "Save queued message", "check").on_click(cx.listener(|this, _, window, cx| this.finish_queue_edit(true, window, cx))))
                            .child(queue_button("queue-cancel", "Cancel queued message edit", "close").on_click(cx.listener(|this, _, window, cx| this.finish_queue_edit(false, window, cx))))
                    } else {
                        let next = id.clone();
                        let (steer, edit, remove) = (id.clone(), id.clone(), id);
                        row.child(div().flex_1().min_w_0().py_1().child(div().id("queued-message-text").role(Role::Label).aria_label(message.label()).truncate().text_color(content(0.75)).child(message.label())).when_some(message.error.clone(), |d, error| d.child(div().id("queue-error").role(Role::Alert).text_color(gpui::rgb(0xf87171)).child(error))))
                            .when(message.room_actor.is_none() && Kind::from_id(&self.summary.provider).can_steer(), |d| d.child(queue_button("queue-steer", "Steer queued message", "queue-steer").w_auto().px_2().gap(px(6.)).opacity(if sending { 0.4 } else { 1. }).child("Steer").on_click(cx.listener(move |this, _, _, cx| {
                                if !sending && let Some(message) = this.follow_ups.state.messages.iter_mut().find(|m| m.id == steer) {
                                    if !message.can_steer() && this.busy { return; }
                                    message.steer = true;
                                    message.error = None;
                                    this.follow_ups.requested = Some(steer.clone());
                                    this.save_follow_ups(cx);
                                }
                            }))))
                            .when(!Kind::from_id(&self.summary.provider).can_steer(), |d| d.child(
                                queue_button("queue-send-next", "Send this queued message next", "queue-play").w_auto().px_2().gap_1().child("Send next").opacity(if sending { 0.4 } else { 1. })
                                    .on_click(cx.listener(move |this, _, _, cx| { if !sending { this.send_queued_next(&next, cx); } }))
                            ))
                            .child(queue_button("queue-edit", "Edit queued message", "pencil-edit").opacity(if sending { 0.4 } else { 1. }).on_click(cx.listener(move |this, _, window, cx| { if !sending { this.edit_queued(edit.clone(), window, cx); } })))
                            .child(queue_button("queue-remove", "Remove queued message", "trash").opacity(if sending { 0.4 } else { 1. }).on_click(cx.listener(move |this, _, _, cx| {
                                if !sending {
                                    this.follow_ups.state.messages.retain(|m| m.id != remove);
                                    this.dismiss_team_return(&remove, cx);
                                    this.follow_ups.continuations.retain(|id| id != &remove);
                                    if this.follow_ups.requested.as_ref() == Some(&remove) { this.follow_ups.requested = this.follow_ups.continuations.front().cloned(); }
                                    this.save_follow_ups(cx);
                                }
                            })))
                    })
                    .map(|row| self.follow_ups.motion.row(&message.id, row, row_width, window))
            }));
        composer_shelf::shelf("message-queue")
            .child(self.follow_ups.motion.card(card, card_width, window))
            .into_any_element()
    }
}

#[derive(Clone)]
struct DraggedQueuedMessage {
    session: i64,
    id: String,
    label: String,
}
impl Render for DraggedQueuedMessage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(pane_fill())
            .border_1()
            .border_color(content(0.2))
            .text_size(px(12.))
            .max_w(px(320.))
            .truncate()
            .child(self.label.clone())
    }
}

fn queue_button(
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .size(px(24.))
        .flex_shrink_0()
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .text_color(content(0.5))
        .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(glyph, 14.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, WindowHandle};
    use monocode_core::store::Store;
    use std::sync::Mutex;

    fn conversation(cx: &mut TestAppContext) -> WindowHandle<Conversation> {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("codex", "/tmp").unwrap();
        cx.update(|cx| {
            input::bind(cx);
            cx.set_global(crate::settings::Preferences {
                follow_up: "queue".into(),
                ..Default::default()
            });
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                    view.loaded = true;
                    view
                })
            })
            .unwrap()
        })
    }

    #[gpui::test]
    fn kiro_send_next_waits_for_cancellation_and_preserves_other_messages(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.summary.provider = "kiro".into();
                view.busy = true;
                view.enqueue_follow_up("later".into(), None, cx);
                view.enqueue_follow_up("urgent".into(), None, cx);
                let id = view.follow_ups.state.messages[1].id.clone();
                view.send_queued_next(&id, cx);
                assert!(view.stopping);
                assert_eq!(view.follow_ups.requested.as_deref(), Some(id.as_str()));
                assert_eq!(view.follow_ups.state.messages.len(), 2);
                assert!(view.follow_ups.sending.is_none());
                assert!(
                    view.follow_ups
                        .state
                        .messages
                        .iter()
                        .all(|message| !message.steer)
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(
                    view.follow_ups.sending.is_none(),
                    "Cancellation must settle before dispatch"
                );
                assert_eq!(view.follow_ups.state.messages.len(), 2);
            })
            .unwrap();
    }

    #[gpui::test]
    fn explicit_pause_resume_and_reordering_preserve_the_outbox(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.summary.provider = "kiro".into();
                view.busy = true;
                view.enqueue_follow_up("one".into(), None, cx);
                view.enqueue_follow_up("two".into(), Some("plan".into()), cx);
                view.enqueue_follow_up("three".into(), None, cx);
                let id = view.follow_ups.state.messages[2].id.clone();
                let before = view.follow_ups.state.messages[0].id.clone();
                view.pause_queue(cx);
                view.reorder_queued(&id, Some(&before), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.follow_ups.state.user_paused);
                let saved = locked(&view.store)
                    .unwrap()
                    .follow_ups(view.summary.id)
                    .unwrap();
                assert_eq!(
                    saved
                        .messages
                        .iter()
                        .map(|m| m.text.as_str())
                        .collect::<Vec<_>>(),
                    ["three", "one", "two"]
                );
                assert_eq!(saved.messages[2].mode.as_deref(), Some("plan"));
                assert!(saved.user_paused);
                let transcript = view.transcript.read(cx).source_rows().to_vec();
                view.resume_queue(cx);
                assert!(!view.follow_ups.state.user_paused);
                assert!(!view.follow_ups.state.paused);
                assert!(!view.follow_ups.resuming);
                assert_eq!(view.transcript.read(cx).source_rows(), transcript);
                assert!(
                    view.follow_ups.sending.is_none(),
                    "Kiro waits for the current turn"
                );
                view.pause_queue(cx);
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    #[ignore = "requires hermetic kiro-queue-provider"]
    fn kiro_runs_reordered_queue_in_the_same_session(cx: &mut TestAppContext) {
        let binary = std::env::var_os("MONOCODE_KIRO_BINARY")
            .map(std::path::PathBuf::from)
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "kiro-queue-provider")
            })
            .expect("Requires hermetic Kiro provider, never a real CLI");
        let root = binary.parent().unwrap();
        let store = Store::open_monocode(&root.join("app.db")).unwrap();
        let summary = store.create("kiro", root.to_str().unwrap()).unwrap();
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            input::bind(cx);
            cx.set_global(crate::settings::Preferences {
                follow_up: "steer".into(),
                ..Default::default()
            });
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db, cx))
            })
            .unwrap()
        });
        window.update(cx, |view, _, cx| view.load(cx)).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("first".into(), cx));
                view.send(cx);
                assert!(view.busy);
                for text in ["second", "third", "fourth"] {
                    view.input
                        .update(cx, |input, cx| input.set_text(text.into(), cx));
                    view.send(cx);
                }
                assert_eq!(view.follow_ups.state.messages.len(), 3);
                assert!(
                    view.follow_ups
                        .state
                        .messages
                        .iter()
                        .all(|message| !message.steer)
                );
                let id = view.follow_ups.state.messages[2].id.clone();
                let before = view.follow_ups.state.messages[0].id.clone();
                view.reorder_queued(&id, Some(&before), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(!view.busy, "{}", view.status);
                assert_eq!(view.status, "Ready");
                assert!(view.follow_ups.state.messages.is_empty());
                assert!(!view.follow_ups.state.paused);
                assert_eq!(
                    view.summary.provider_id.as_deref(),
                    Some("kiro-queue-session")
                );
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("accepted-prompts"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["first", "fourth", "second", "third"]
        );
        assert_eq!(
            std::fs::read_to_string(root.join("session-routes"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "session/new",
                "session/load",
                "session/load",
                "session/load"
            ],
            "Kiro must load the original session for every subsequent queued turn"
        );
    }

    #[gpui::test]
    fn a_new_outbox_batch_does_not_inherit_an_old_pause(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            });
        });
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.follow_ups.ready = true;
                view.controls = Some(controls);
                // An earlier stopped/recovered batch was removed or fully sent.
                view.follow_ups.state.paused = true;
                view.input
                    .update(cx, |input, cx| input.set_text("new follow-up".into(), cx));
                view.send(cx);
                assert!(!view.follow_ups.state.paused);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received
            .try_recv()
            .expect("new batch dispatches without Resume or Stop");
        assert!(
            matches!(control.decision, Decision::Steer(ref message) if message.text == "new follow-up")
        );
        window
            .update(cx, |view, _, cx| view.follow_up_delivered(&control.id, cx))
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(view.follow_ups.state.messages.is_empty());
                assert!(!view.follow_ups.state.paused);
            })
            .unwrap();
        assert!(
            received.try_recv().is_err(),
            "a delivery receipt must not resend"
        );
    }

    #[gpui::test]
    fn removing_last_paused_message_clears_pause_but_pending_old_messages_stay_paused(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.follow_ups.state.messages.push(Message {
                    id: "old".into(),
                    text: "old queued prompt".into(),
                    ..Default::default()
                });
                view.follow_ups.state.paused = true;
                view.enqueue_follow_up("another queued prompt".into(), None, cx);
                assert!(
                    view.follow_ups.state.paused,
                    "do not override a real paused batch"
                );
                view.follow_ups.state.messages.clear();
                view.save_follow_ups(cx);
                assert!(!view.follow_ups.state.paused);
                view.enqueue_follow_up("fresh batch".into(), None, cx);
                assert!(!view.follow_ups.state.paused);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(!view.follow_ups.state.paused);
                assert_eq!(view.follow_ups.state.messages[0].text, "fresh batch");
            })
            .unwrap();
    }

    #[gpui::test]
    #[ignore = "Run in an isolated process with MONOCODE_CODEX_BINARY set to a queue-smoke-provider fixture"]
    fn queued_prompt_runs_after_normal_completion_without_resume(cx: &mut TestAppContext) {
        let binary = std::env::var_os("MONOCODE_CODEX_BINARY")
            .map(std::path::PathBuf::from)
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "queue-smoke-provider")
            })
            .expect("This test requires the hermetic queue-smoke-provider, never a real CLI");
        assert!(binary.is_file());
        let root = binary.parent().unwrap();
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.summary.cwd = root.to_string_lossy().into_owned();
                view.summary.has_messages = true;
                view.settings.text_only = true;
                view.follow_ups.state.paused = true;
                view.input
                    .update(cx, |input, cx| input.set_text("first prompt".into(), cx));
                view.send(cx);
                assert!(view.busy);
                view.input
                    .update(cx, |input, cx| input.set_text("billion?".into(), cx));
                view.send(cx);
                assert_eq!(view.follow_ups.state.messages.len(), 1);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(!view.busy, "both turns must settle");
                assert!(view.follow_ups.state.messages.is_empty());
                assert!(!view.follow_ups.state.paused);
                assert_eq!(view.status, "Ready");
            })
            .unwrap();
        let prompts = std::fs::read_to_string(root.join("accepted-prompts")).unwrap();
        assert_eq!(
            prompts.lines().collect::<Vec<_>>(),
            ["first prompt", "billion?"]
        );
    }

    #[gpui::test]
    fn queue_entrances_slide_above_a_stationary_composer_for_the_first_and_later_messages(
        cx: &mut TestAppContext,
    ) {
        use std::time::Duration;
        let window = conversation(cx);
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.summary.has_messages = true;
                view.busy = true;
                view.follow_ups.state.paused = true;
                cx.notify();
            })
            .unwrap();
        cx.refresh().unwrap();
        let bounds = |window: WindowHandle<Conversation>, cx: &mut TestAppContext| {
            window
                .update(cx, |view, window, _| {
                    let composer = window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| {
                            (quad.corner_radii.top_left.0 / window.scale_factor() - 12.).abs() < 0.1
                                && quad.bounds.size.width.0 / window.scale_factor() > 300.
                        })
                        .expect("the composer surface must be painted");
                    (
                        f32::from(view.composer_anchor.get().unwrap().top()),
                        composer.bounds.top().0 / window.scale_factor(),
                    )
                })
                .unwrap()
        };
        let (mut queue_top, input_top) = bounds(window, cx);
        for (index, text) in ["First queued message", "A second queued message"]
            .into_iter()
            .enumerate()
        {
            window
                .update(cx, |view, _, cx| {
                    view.enqueue_follow_up(text.into(), None, cx);
                    if index == 0 {
                        // Exercise the extra paused-header height with an
                        // actual pending message, rather than a stale empty pause.
                        view.follow_ups.state.paused = true;
                        view.save_follow_ups(cx);
                    }
                    view.follow_ups.motion.elapsed(Duration::ZERO);
                    cx.notify();
                })
                .unwrap();
            cx.refresh().unwrap();
            let (starting, composer) = bounds(window, cx);
            assert!(
                (composer - input_top).abs() < 1.,
                "the input must stay still"
            );
            assert!(
                (starting - queue_top).abs() < 8.,
                "the entrance starts behind the input"
            );

            window
                .update(cx, |view, _, cx| {
                    view.follow_ups.motion.elapsed(Duration::from_millis(40));
                    cx.notify();
                })
                .unwrap();
            cx.refresh().unwrap();
            let (middle, composer) = bounds(window, cx);
            assert!((composer - input_top).abs() < 1.);
            assert!(middle < starting - 5., "the queue must slide upward");

            window
                .update(cx, |view, _, cx| {
                    view.follow_ups.motion.elapsed(Duration::from_secs(1));
                    cx.notify();
                })
                .unwrap();
            cx.refresh().unwrap();
            let (settled, composer) = bounds(window, cx);
            assert!((composer - input_top).abs() < 1.);
            assert!(
                settled < middle - 5.,
                "the spring must settle into the full row height"
            );
            assert!(queue_top - settled >= if index == 0 { 60. } else { 30. });
            queue_top = settled;
        }
        cx.update(|cx| cx.set_reduce_motion(true));
        window
            .update(cx, |view, _, cx| {
                view.enqueue_follow_up("Reduced motion".into(), None, cx);
                cx.notify();
            })
            .unwrap();
        cx.refresh().unwrap();
        let (settled, composer) = bounds(window, cx);
        assert!((composer - input_top).abs() < 1.);
        assert!(
            queue_top - settled >= 30.,
            "Reduce Motion must reveal the full row immediately"
        );
    }

    #[gpui::test]
    fn submitted_modes_clear_after_queueing_and_do_not_leak_into_the_next_message(
        cx: &mut TestAppContext,
    ) {
        for mode in ["operator", "orchestrator", "plan"] {
            let window = conversation(cx);
            cx.run_until_parked();
            window
                .update(cx, |view, _, cx| {
                    view.busy = true;
                    view.follow_ups.state.paused = true;
                    view.toggle_mode(mode, cx);
                    let selected = view.input.read(cx).content.clone();
                    view.send(cx);
                    assert_eq!(
                        view.input.read(cx).content,
                        selected,
                        "an empty submission keeps its mode"
                    );
                    view.input
                        .update(cx, |i, cx| i.set_text(format!("/{mode} first message"), cx));
                    view.send(cx);
                    assert!(view.input.read(cx).content.is_empty());
                    assert!(
                        !view.settings.plan
                            && !view.settings.operator
                            && !view.settings.orchestrator
                    );
                    view.input
                        .update(cx, |i, cx| i.set_text("ordinary follow-up".into(), cx));
                    view.send(cx);
                    let messages = &view.follow_ups.state.messages;
                    assert_eq!(messages[0].mode.as_deref(), Some(mode));
                    assert_eq!(messages[0].text, "first message");
                    assert_eq!(messages[1].mode, None);
                    assert_eq!(messages[1].text, "ordinary follow-up");
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |view, _, _| {
                    let store = locked(&view.store).unwrap();
                    let saved = store.agent_settings(view.summary.id).unwrap().unwrap();
                    assert!(!saved.plan && !saved.operator && !saved.orchestrator);
                    let queue = store.follow_ups(view.summary.id).unwrap();
                    assert_eq!(queue.messages[0].mode.as_deref(), Some(mode));
                    assert_eq!(queue.messages[1].mode, None);
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn busy_sends_keep_their_order_attachments_and_edits_until_accepted(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.input
                    .update(cx, |i, cx| i.set_text("first".into(), cx));
                view.attachments.push("/tmp/image.png".into());
                view.send(cx);
                view.input
                    .update(cx, |i, cx| i.set_text("second".into(), cx));
                view.send(cx);
                assert!(view.input.read(cx).content.is_empty());
                assert_eq!(
                    view.follow_ups
                        .state
                        .messages
                        .iter()
                        .map(|m| m.text.as_str())
                        .collect::<Vec<_>>(),
                    ["first", "second"]
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert!(received.try_recv().is_err());
        window
            .update(cx, |view, w, cx| {
                let id = view.follow_ups.state.messages[0].id.clone();
                view.edit_queued(id, w, cx);
                view.follow_ups
                    .edit
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |i, cx| i.set_text("edited 🙂\nwith detail".into(), cx));
                view.follow_ups.ready = true;
                view.follow_ups.state.messages[0].steer = true;
                view.pump_follow_ups(cx);
                assert!(
                    received.try_recv().is_err(),
                    "editing the head must block delivery"
                );
                view.finish_queue_edit(true, w, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received.try_recv().unwrap();
        let Decision::Steer(message) = control.decision else {
            panic!("expected steering");
        };
        assert_eq!(message.text, "edited 🙂\nwith detail");
        assert_eq!(
            message.attachments,
            [std::path::PathBuf::from("/tmp/image.png")]
        );
        window
            .update(cx, |view, _, cx| {
                assert_eq!(
                    view.follow_ups.state.messages.len(),
                    2,
                    "a write to the control channel is not an acceptance"
                );
                view.follow_up_delivered(&message.id, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "second");
                assert!(view.follow_ups.sending.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn closed_control_channel_keeps_unsent_message_for_next_turn(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        drop(received);
        window
            .update(cx, |view, _, cx| {
                view.summary.provider = "omp".into();
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.follow_ups.state.messages.push(Message {
                    id: "not-accepted".into(),
                    text: "next message".into(),
                    attachments: vec!["/tmp/image.png".into()],
                    steer: true,
                    ..Default::default()
                });
                view.pump_follow_ups(cx);
                assert!(!view.follow_ups.ready);
                assert!(!view.follow_ups.state.paused);
                assert!(view.follow_ups.sending.is_none());
                let message = &view.follow_ups.state.messages[0];
                assert_eq!(message.id, "not-accepted");
                assert_eq!(message.text, "next message");
                assert_eq!(
                    message.attachments,
                    vec![std::path::PathBuf::from("/tmp/image.png")]
                );
                assert!(!message.steer);
                assert!(message.error.is_none());
                // The final receipt has not arrived: do not start a duplicate run.
                assert!(view.busy);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                let saved = locked(&view.store)
                    .unwrap()
                    .follow_ups(view.summary.id)
                    .unwrap();
                assert_eq!(saved.messages.len(), 1);
                // Reloading a queue deliberately pauses recovery. The current
                // conversation continues after the final receipt arrives.
                assert!(!view.follow_ups.state.paused);
                assert!(saved.messages[0].error.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn stop_pauses_the_queue_and_retires_its_controls(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.input
                    .update(cx, |input, cx| input.set_text("keep this".into(), cx));
                view.send(cx);
                view.stop(cx);
                assert!(view.stopping);
                assert!(view.follow_ups.state.paused);
                assert!(!view.follow_ups.ready);
                assert!(view.controls.is_none());
                assert_eq!(view.follow_ups.state.messages[0].text, "keep this");
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(
            received.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[gpui::test]
    fn a_rejected_steer_keeps_its_text_for_retry(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            });
        });
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.input
                    .update(cx, |input, cx| input.set_text("keep this".into(), cx));
                view.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let id = received.try_recv().unwrap().id;
        window
            .update(cx, |view, _, cx| {
                view.fail_follow_up(&id, "Rejected by provider".into(), cx);
                assert!(view.follow_ups.state.paused);
                assert_eq!(view.follow_ups.state.messages[0].text, "keep this");
                assert_eq!(
                    view.follow_ups.state.messages[0].error.as_deref(),
                    Some("Rejected by provider")
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn codex_no_active_turn_falls_back_to_queued_turn_preserving_attachments_and_unpausing(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            });
        });
        let (controls, received) = std::sync::mpsc::channel();
        let attachment = std::path::PathBuf::from("/tmp/attachment.txt");
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.attachments.push(attachment.clone());
                view.input.update(cx, |input, cx| {
                    input.set_text("steer then queue".into(), cx)
                });
                view.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received.try_recv().unwrap();
        let id = control.id;
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.follow_ups.sending.as_deref(), Some(id.as_str()));
                assert!(view.follow_ups.state.messages[0].steer);
                assert_eq!(
                    view.follow_ups.state.messages[0].attachments,
                    vec![attachment.clone()]
                );
                view.fail_follow_up(
                    &id,
                    "No active turn to steer; keep this message as the next turn".into(),
                    cx,
                );
                assert!(!view.follow_ups.state.paused);
                assert!(view.follow_ups.sending.is_none());
                assert!(view.follow_ups.requested.is_none());
                assert_eq!(view.follow_ups.state.messages.len(), 1);
                let message = &view.follow_ups.state.messages[0];
                assert_eq!(message.id, id);
                assert_eq!(message.text, "steer then queue");
                assert_eq!(message.attachments, vec![attachment.clone()]);
                assert!(!message.steer);
                assert_eq!(message.error, None);
                assert_eq!(message.sent_at, None);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.follow_up_delivered(&id, cx);
                assert!(view.follow_ups.state.messages.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn unrelated_error_or_non_codex_provider_keeps_queue_paused_for_retry(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            });
        });
        let (controls, received) = std::sync::mpsc::channel();
        let attachment = std::path::PathBuf::from("/tmp/doc.txt");
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.attachments.push(attachment.clone());
                view.input.update(cx, |input, cx| {
                    input.set_text("steer with error".into(), cx)
                });
                view.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received.try_recv().unwrap();
        let id = control.id;

        window
            .update(cx, |view, _, cx| {
                view.fail_follow_up(&id, "Rate limit exceeded".into(), cx);
                assert!(view.follow_ups.state.paused);
                assert!(view.follow_ups.sending.is_none());
                assert_eq!(
                    view.follow_ups.state.messages[0].error.as_deref(),
                    Some("Rate limit exceeded")
                );
                assert_eq!(
                    view.follow_ups.state.messages[0].attachments,
                    vec![attachment.clone()]
                );
            })
            .unwrap();
        cx.run_until_parked();

        window
            .update(cx, |view, _, cx| {
                view.summary.provider = "claude".into();
                view.fail_follow_up(&id, "No active turn to steer".into(), cx);
                assert!(view.follow_ups.state.paused);
                assert_eq!(
                    view.follow_ups.state.messages[0].error.as_deref(),
                    Some("No active turn to steer")
                );
                assert_eq!(
                    view.follow_ups.state.messages[0].attachments,
                    vec![attachment]
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn stale_attempt_id_does_not_double_deliver_or_drop_queued_message(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.follow_ups.state.messages.push(Message {
                    id: "attempt-1".into(),
                    text: "queued message".into(),
                    steer: false,
                    ..Default::default()
                });
                view.follow_up_delivered("stale-attempt-99", cx);
                assert_eq!(view.follow_ups.state.messages.len(), 1);
                assert_eq!(view.follow_ups.state.messages[0].id, "attempt-1");

                view.fail_follow_up("stale-attempt-99", "Failed late".into(), cx);
                assert_eq!(view.follow_ups.state.messages.len(), 1);
                assert_eq!(view.follow_ups.state.messages[0].error, None);
            })
            .unwrap();
    }

    fn alternate_send(cx: &mut TestAppContext, follow_up: &str, text: &str) -> bool {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = follow_up.into()
            })
        });
        window
            .update(cx, |view, window, cx| {
                view.busy = true;
                view.input
                    .update(cx, |input, cx| input.set_text(text.into(), cx));
                window.focus(&view.input.focus_handle(cx), cx);
            })
            .unwrap();
        cx.run_until_parked();
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(window.into(), &format!("{modifier}-enter"));
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.input.read(cx).content.is_empty());
                let messages = &view.follow_ups.state.messages;
                assert_eq!(messages.len(), 1);
                assert!(text.ends_with(messages[0].text.as_str()));
                messages[0].steer
            })
            .unwrap()
    }

    #[gpui::test]
    fn the_submit_icon_shows_whether_enter_steers_or_queues(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let action = |cx: &mut TestAppContext, follow_up: &str, alternate: bool| {
            cx.update(|cx| {
                cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                    prefs.follow_up = follow_up.into()
                })
            });
            window
                .update(cx, |view, _, cx| view.follow_up_action(alternate, cx))
                .unwrap()
                .map(|(label, _)| label)
        };
        assert_eq!(action(cx, "steer", false), None, "idle sends start a turn");
        window.update(cx, |view, _, _| view.busy = true).unwrap();
        assert_eq!(action(cx, "steer", false), Some("Steer"));
        assert_eq!(action(cx, "steer", true), Some("Queue"));
        assert_eq!(action(cx, "queue", false), Some("Queue"));
        assert_eq!(action(cx, "queue", true), Some("Steer"));
        window
            .update(cx, |view, _, _| view.settings.plan = true)
            .unwrap();
        assert_eq!(
            action(cx, "queue", true),
            Some("Queue"),
            "modes always queue"
        );
    }

    #[gpui::test]
    fn alternate_steer_delivers_past_queued_message(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.input
                    .update(cx, |input, cx| input.set_text("queued".into(), cx));
                view.send(cx);
                view.input
                    .update(cx, |input, cx| input.set_text("steering".into(), cx));
                view.send_follow_up(true, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received
            .try_recv()
            .expect("steering message must be delivered");
        let Decision::Steer(message) = control.decision else {
            panic!("expected steering")
        };
        assert_eq!(message.text, "steering");
        window
            .update(cx, |view, _, cx| {
                view.follow_up_delivered(&message.id, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "queued");
            })
            .unwrap();
    }

    #[gpui::test]
    fn plain_steer_delivers_past_queued_message(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            })
        });
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.input
                    .update(cx, |input, cx| input.set_text("queued".into(), cx));
                view.send_follow_up(true, cx);
                view.input
                    .update(cx, |input, cx| input.set_text("steering".into(), cx));
                view.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received
            .try_recv()
            .expect("steering message must be delivered");
        let Decision::Steer(message) = control.decision else {
            panic!("expected steering")
        };
        assert_eq!(message.text, "steering");
        window
            .update(cx, |view, _, cx| {
                view.follow_up_delivered(&message.id, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "queued");
            })
            .unwrap();
    }

    #[gpui::test]
    fn modifier_click_inverts_both_follow_up_preferences(cx: &mut TestAppContext) {
        for (preference, expected) in [("steer", false), ("queue", true)] {
            let window = conversation(cx);
            cx.update(|cx| {
                cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                    prefs.follow_up = preference.into()
                })
            });
            window
                .update(cx, |view, _, cx| {
                    view.summary.has_messages = true;
                    view.busy = true;
                    view.input
                        .update(cx, |input, cx| input.set_text("message".into(), cx));
                    cx.notify();
                })
                .unwrap();
            let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            visual.refresh().unwrap();
            let bounds = visual.debug_bounds("send-or-stop").unwrap();
            let modifiers = gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                ..Default::default()
            };
            visual.simulate_click(bounds.center(), modifiers);
            visual.run_until_parked();
            window
                .update(visual, |view, _, _| {
                    assert_eq!(view.follow_ups.state.messages[0].steer, expected)
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn cmd_enter_queues_when_follow_ups_steer(cx: &mut TestAppContext) {
        assert!(!alternate_send(cx, "steer", "after this turn"));
    }

    #[gpui::test]
    fn cmd_enter_steers_when_follow_ups_queue(cx: &mut TestAppContext) {
        assert!(alternate_send(cx, "queue", "change course"));
    }

    #[gpui::test]
    fn cmd_enter_cannot_steer_a_mode_turn(cx: &mut TestAppContext) {
        assert!(!alternate_send(cx, "queue", "/plan sketch it first"));
    }

    #[gpui::test]
    fn draft_commands_save_without_starting_an_agent_and_remove_restores_a_blank(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.input.update(cx, |i, cx| {
                    i.set_text(" /DRAFT Explore this later".into(), cx)
                });
                view.attachments.push("/tmp/note.txt".into());
                view.send(cx);
                assert!(!view.busy);
                assert!(view.summary.has_messages);
                assert!(
                    view.transcript.read(cx).source_rows().is_empty(),
                    "saved drafts must never enter provider history"
                );
                assert_eq!(
                    view.follow_ups.state.draft.as_ref().unwrap().text,
                    "Explore this later"
                );
                assert!(view.input.read(cx).content.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let saved = locked(&view.store)
                    .unwrap()
                    .follow_ups(view.summary.id)
                    .unwrap();
                assert_eq!(
                    saved.draft.unwrap().attachments,
                    [std::path::PathBuf::from("/tmp/note.txt")]
                );
                view.input
                    .update(cx, |i, cx| i.set_text("my next message".into(), cx));
                view.draft_action(false, cx);
                assert!(!view.summary.has_messages);
                assert_eq!(view.input.read(cx).content, "my next message");
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(!locked(&view.store).unwrap().sessions().unwrap()[0].has_messages);
            })
            .unwrap();
    }

    #[gpui::test]
    fn drafting_alias_stores_the_prompt_without_starting_provider_work(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/drafting".into(), cx));
                assert!(!view.input.read(cx).has_message_text());
                view.send(cx);
                assert!(!view.busy);
                assert!(view.follow_ups.state.draft.is_none());
                view.input.update(cx, |input, cx| {
                    input.set_text("/drafting Save this for later".into(), cx)
                });
                assert!(view.draft_active(cx));
                view.send(cx);
                assert!(!view.busy);
                assert!(view.transcript.read(cx).source_rows().is_empty());
                assert_eq!(
                    view.follow_ups.state.draft.as_ref().unwrap().text,
                    "Save this for later"
                );
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn sending_a_saved_draft_preserves_the_new_composer(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            })
        });
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |i, cx| i.set_text("/draft send later".into(), cx));
                view.send(cx);
                view.busy = true;
                view.follow_ups.ready = true;
                view.controls = Some(controls);
                view.input
                    .update(cx, |i, cx| i.set_text("keep typing".into(), cx));
                view.attachments.push("/tmp/new-file.txt".into());
                view.draft_action(true, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received.try_recv().unwrap();
        let Decision::Steer(message) = control.decision else {
            panic!("expected saved draft");
        };
        assert_eq!(message.text, "send later");
        assert!(message.attachments.is_empty());
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.input.read(cx).content, "keep typing");
                assert_eq!(
                    view.attachments,
                    [std::path::PathBuf::from("/tmp/new-file.txt")]
                );
                assert!(view.follow_ups.state.draft.is_none());
            })
            .unwrap();
    }
}
