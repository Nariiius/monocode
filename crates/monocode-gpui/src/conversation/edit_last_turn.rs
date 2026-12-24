//! Message editing prepares a draft; provider history changes only on submission.
use super::*;
use monocode_core::{
    provider,
    store::{EditSnapshot, ForkBoundary, ForkTarget, SessionForkSnapshot},
};
use std::path::PathBuf;

pub(crate) type MobileEditResult = Result<(i64, bool), String>;
pub(crate) type MobileEditReceiver = async_channel::Receiver<MobileEditResult>;

enum Submission {
    Rewound(Box<EditSnapshot>, String),
    Copied(Box<SessionForkSnapshot>),
}
#[derive(Clone)]
enum Prepared {
    Native(Box<EditSnapshot>),
    Copied(Box<SessionForkSnapshot>),
}
impl Prepared {
    fn prompt(&self) -> &str {
        match self {
            Self::Native(edit) => &edit.prompt,
            Self::Copied(edit) => edit.draft.as_deref().unwrap_or_default(),
        }
    }
    fn attachments(&self) -> &[PathBuf] {
        match self {
            Self::Native(edit) => &edit.attachments,
            Self::Copied(edit) => &edit.attachments,
        }
    }
    fn matches(&self, view: &crate::transcript::TranscriptView) -> bool {
        match self {
            Self::Native(edit) => edit.matches(view.source_rows()),
            Self::Copied(edit) => {
                view.history_complete() && edit.matches_source(view.history_rows())
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    active: bool,
    retry: bool,
    prepared: Option<Prepared>,
    original_draft: Option<(String, Vec<PathBuf>)>,
    /// A confirmed provider mutation followed by a storage conflict requires a
    /// history reload, rather than silently appending to inconsistent context.
    blocked: bool,
    mobile_reply: Option<async_channel::Sender<MobileEditResult>>,
}
impl State {
    pub(super) fn pending(&self) -> bool {
        self.active || self.prepared.is_some() || self.blocked
    }
}

impl Conversation {
    /// Retry uses the same transactional provider rewind as message replacement.
    /// It resubmits the original prompt and attachments, never an inferred continuation.
    pub(super) fn retry_failed_submission(&mut self, cx: &mut Context<Self>) {
        let rows = self.transcript.read(cx).source_rows().to_vec();
        let Some(start) = rows.iter().rposition(|row| row.first && row.role == "user") else {
            return;
        };
        if !self.has_native_rewind() {
            let history = self.transcript.read(cx).history_rows();
            if !self.transcript.read(cx).history_complete() {
                self.status = "Load older history before retrying with copied context.".into();
                cx.notify();
                return;
            }
            let user_index = history
                .iter()
                .filter(|r| r.first && r.role == "user")
                .count()
                .saturating_sub(1);
            let result = locked(&self.store).and_then(|store| {
                store.prepare_session_fork(self.summary.id, ForkBoundary::BeforeUser { user_index })
            });
            match result {
                Ok(snapshot) => {
                    let prepared = Prepared::Copied(Box::new(snapshot));
                    let prompt = prepared.prompt().to_owned();
                    self.editing_last_turn.retry = true;
                    self.editing_last_turn.original_draft = Some((
                        self.input.read(cx).content.to_string(),
                        std::mem::take(&mut self.attachments),
                    ));
                    self.attachments = prepared.attachments().to_vec();
                    self.editing_last_turn.prepared = Some(prepared);
                    self.input
                        .update(cx, |input, cx| input.set_text(prompt, cx));
                    self.submit_edited(cx);
                }
                Err(error) => self.status = format!("Could not prepare retry: {error}"),
            }
            cx.notify();
            return;
        }
        let turn_id = self
            .settings
            .turns
            .iter()
            .filter(|(row, _)| **row >= start)
            .min_by_key(|(row, _)| **row)
            .and_then(|(_, info)| info.provider_turn_id.as_deref());
        let result = locked(&self.store)
            .and_then(|store| store.prepare_edit_turn(self.summary.id, &rows, start, turn_id));
        match result {
            Ok(edit) if edit.start == start => {
                let prompt = edit.prompt.clone();
                let attachments = edit.attachments.clone();
                self.editing_last_turn.retry = true;
                self.editing_last_turn.original_draft = Some((
                    self.input.read(cx).content.to_string(),
                    std::mem::take(&mut self.attachments),
                ));
                self.editing_last_turn.prepared = Some(Prepared::Native(Box::new(edit)));
                self.input
                    .update(cx, |input, cx| input.set_text(prompt, cx));
                self.attachments = attachments;
                self.submit_edited(cx);
            }
            Ok(_) => {
                self.status =
                    "Retry cannot isolate this message from its shared provider turn.".into()
            }
            Err(error) => self.status = format!("Could not prepare backend retry: {error}"),
        }
        cx.notify();
    }

    pub(super) fn cancel_edit_last_turn(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editing_last_turn.active || self.editing_last_turn.blocked {
            return false;
        }
        if self.editing_last_turn.prepared.take().is_none() {
            return false;
        }
        self.editing_last_turn.retry = false;
        self.restore_edit_draft(cx);
        self.status = "Ready".into();
        self.run_history_actions(cx);
        cx.notify();
        true
    }
    fn restore_edit_draft(&mut self, cx: &mut Context<Self>) {
        if let Some((text, attachments)) = self.editing_last_turn.original_draft.take() {
            self.input.update(cx, |input, cx| input.set_text(text, cx));
            self.attachments = attachments;
        }
    }
    fn restore_displaced_edit_draft(&mut self, cx: &mut Context<Self>) {
        let Some((text, attachments)) = self.editing_last_turn.original_draft.take() else {
            return;
        };
        if self.input.read(cx).content.is_empty() && self.attachments.is_empty() {
            self.input.update(cx, |input, cx| input.set_text(text, cx));
            self.attachments = attachments;
        } else if !text.is_empty() || !attachments.is_empty() {
            let at = self.transcript.read(cx).source_rows().len();
            self.preserve_interrupted_edit(text, attachments, at, cx);
        }
    }
    fn finish_rewound_submission(
        &mut self,
        prompt: String,
        attachments: Vec<PathBuf>,
        at: usize,
        cx: &mut Context<Self>,
    ) {
        let retry = std::mem::take(&mut self.editing_last_turn.retry);
        if self.input.read(cx).content.as_str() == prompt && self.attachments == attachments {
            let previous = self.settings.turn_intent;
            if retry {
                self.settings.turn_intent = monocode_core::agent::TurnIntent::Retry;
            }
            self.send(cx);
            self.settings.turn_intent = previous;
            // A late account/worktree change can reject Send after it takes
            // the composer. Retain that replacement instead of losing it when
            // restoring the draft displaced by Edit.
            if !self.busy
                && !self.sends_as_follow_up()
                && self.input.read(cx).content.is_empty()
                && (self.attachments.is_empty() || self.attachments == attachments)
            {
                self.attachments.clear();
                self.preserve_interrupted_edit(prompt, attachments, at, cx);
            }
        } else {
            self.preserve_interrupted_edit(prompt, attachments, at, cx);
        }
        self.restore_displaced_edit_draft(cx);
    }
    pub(super) fn defer_edit_transfer(
        &mut self,
        settings: Settings,
        prompt: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.history_actions.push_back(Box::new(move |this, cx| {
            if let Some(prompt) = prompt {
                if this.preserve_new_composer(cx) {
                    this.install_transfer(settings, None, cx);
                    this.enqueue_restored_prompt(prompt, cx);
                } else {
                    this.install_transfer(settings, Some(prompt), cx);
                }
            } else {
                this.install_transfer(settings, None, cx);
            }
        }));
        self.status = "Finish or cancel the current message edit to continue".into();
        cx.notify();
    }
    pub(super) fn can_prepare_edit(&self, cx: &gpui::App) -> bool {
        self.history_ready()
            && !self.busy
            && !self.stopping
            && !self.fork_pending
            && !self.editing_last_turn.pending()
            && self.settings.mono.is_none()
            && !self.settings.worktree_removed
            && !self.is_remote()
            && !self.goal.active()
            && self.background.tasks.is_empty()
            && self.settings.pending_provider_switch.is_none()
            && !self.account_switching
            && !self.preparing_worktree
            && !self.attaching
            && !self.planning_orchestration
            && self.orchestration_progress.is_none()
            && !self.needs_approval()
            && self.questions.is_empty()
            && self.controls.is_none()
            && self.follow_ups.state.messages.is_empty()
            && self.follow_ups.state.draft.is_none()
            && self.follow_ups.edit.is_none()
            && self.follow_ups.sending.is_none()
            && self.follow_ups.requested.is_none()
            && self.follow_ups.state.revision == self.follow_ups.persisted
            && !self.input.read(cx).is_composing()
    }
    fn prepare_edit_work(
        &self,
        turn: usize,
        cx: &Context<Self>,
    ) -> Result<gpui::Task<Result<Prepared, String>>, String> {
        let rows = self.transcript.read(cx).source_rows().to_vec();
        let history = self.transcript.read(cx).history_rows().to_vec();
        if !history
            .get(turn)
            .is_some_and(|row| row.first && row.role == "user")
        {
            return Err("conflict: That message is no longer available".into());
        }
        // Actions use displayed row indices, including loaded older pages.
        // Store snapshots and saved turn receipts use window-relative indices.
        let window_turn = turn.checked_sub(history.len() - rows.len());
        let exact = window_turn.and_then(|selected| {
            let next_user = (selected + 1..rows.len())
                .find(|&i| rows[i].first && rows[i].role == "user")
                .unwrap_or(rows.len());
            self.settings
                .turns
                .iter()
                .filter(|(row, _)| **row >= selected && **row < next_user)
                .min_by_key(|(row, _)| **row)
                .and_then(|(_, info)| info.provider_turn_id.clone())
        });
        let native = self.has_native_rewind() && window_turn.is_some();
        if !native && !self.transcript.read(cx).history_complete() {
            return Err(
                "unavailable: Load all older history before editing with copied context".into(),
            );
        }
        let user_index = history[..turn]
            .iter()
            .filter(|row| row.first && row.role == "user")
            .count();
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            if let Some(selected) = window_turn.filter(|_| native) {
                let edit = store.prepare_edit_turn(id, &rows, selected, exact.as_deref())?;
                // A steered message can share a provider turn with an earlier
                // prompt. Copy at the selected message instead of losing it.
                if edit.start == selected {
                    return Ok(Prepared::Native(Box::new(edit)));
                }
            }
            let snapshot =
                store.prepare_session_fork(id, ForkBoundary::BeforeUser { user_index })?;
            if !snapshot.matches_source(&history) {
                return Err("Conversation changed; reopen it before editing".into());
            }
            Ok::<_, String>(Prepared::Copied(Box::new(snapshot)))
        });
        Ok(work)
    }

    pub(super) fn begin_edit_last_turn(
        &mut self,
        turn: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.in_room() {
            self.status = "Earlier messages are shared by the room's agents; send a follow-up to correct them.".into();
            cx.notify();
            return;
        }
        if self.is_remote() {
            self.status = "Message editing is not supported by this remote host.".into();
            cx.notify();
            return;
        }
        // The action is tied to a painted source row. A history restoration may
        // replace that row, so never replay this intent against an empty cache.
        if !self.can_prepare_edit(cx) {
            self.status = "Edit requires an idle conversation with no pending work".into();
            cx.notify();
            return;
        }
        self.editing_last_turn.retry = false;
        let work = match self.prepare_edit_work(turn, cx) {
            Ok(work) => work,
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
        };
        let original_text = self.input.read(cx).content.to_string();
        let original_attachments = self.attachments.clone();
        let binding = self.summary.provider_id.clone();
        self.editing_last_turn.active = true;
        self.status = "Preparing edit…".into();
        self.response_menu = None;
        window.focus(&self.input.focus_handle(cx), cx);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.editing_last_turn.active = false;
                match result {
                    Ok(edit)
                        if this.summary.provider_id == binding
                            && edit.matches(this.transcript.read(cx))
                            && this.input.read(cx).content.as_str() == original_text
                            && this.attachments == original_attachments
                            && !this.busy
                            && !this.input.read(cx).is_composing() =>
                    {
                        this.input
                            .update(cx, |input, cx| input.set_text(edit.prompt().to_owned(), cx));
                        this.attachments = edit.attachments().to_vec();
                        this.editing_last_turn.original_draft = Some((original_text, original_attachments));
                        this.status = match &edit {
                            Prepared::Native(_) => "Editing message — sending replaces this message and later turns",
                            Prepared::Copied(_) => "Editing message — sending continues in a new branch with copied context",
                        }.into();
                        this.editing_last_turn.prepared = Some(edit);
                    }
                    Ok(_) => {
                        this.status = "Composer or conversation changed; edit cancelled".into()
                    }
                    Err(error) => this.status = format!("Could not edit message: {error}"),
                }
                if !this.editing_last_turn.pending() {
                    this.run_history_actions(cx);
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn mobile_edit_turn(
        &mut self,
        turn: usize,
        text: String,
        cx: &mut Context<Self>,
    ) -> Result<MobileEditReceiver, String> {
        if !self.can_prepare_edit(cx) || self.in_room() {
            return Err("busy: Edit requires an idle conversation with no pending work".into());
        }
        if !self.input.read(cx).content.is_empty() || !self.attachments.is_empty() {
            return Err(
                "busy: Your desktop composer has an unsent message. Finish or clear it first."
                    .into(),
            );
        }
        if text.trim().is_empty() {
            return Err("invalid: Enter a replacement message".into());
        }
        let work = self.prepare_edit_work(turn, cx)?;
        let binding = self.summary.provider_id.clone();
        let (sender, receiver) = async_channel::bounded(1);
        self.editing_last_turn.mobile_reply = Some(sender);
        self.editing_last_turn.active = true;
        cx.spawn(async move |this, cx| {
            let prepared = work.await;
            let _ = this.update(cx, |this, cx| {
                this.editing_last_turn.active = false;
                match prepared {
                    Ok(edit)
                        if this.summary.provider_id == binding
                            && edit.matches(this.transcript.read(cx))
                            && this.input.read(cx).content.is_empty()
                            && this.attachments.is_empty()
                            && this.can_prepare_edit(cx) =>
                    {
                        this.editing_last_turn.original_draft = Some((String::new(), Vec::new()));
                        this.attachments = edit.attachments().to_vec();
                        this.editing_last_turn.prepared = Some(edit);
                        this.input.update(cx, |input, cx| input.set_text(text, cx));
                        this.submit_edited(cx);
                        if !this.editing_last_turn.active {
                            let error = this.status.clone();
                            this.finish_mobile_edit(Err(error));
                            this.cancel_edit_last_turn(cx);
                        }
                    }
                    Ok(_) => this.finish_mobile_edit(Err(
                        "conflict: Composer or conversation changed; edit cancelled".into(),
                    )),
                    Err(error) => this.finish_mobile_edit(Err(error)),
                }
                cx.notify();
            });
        })
        .detach();
        Ok(receiver)
    }

    fn finish_mobile_edit(&mut self, result: Result<(i64, bool), String>) {
        if let Some(reply) = self.editing_last_turn.mobile_reply.take() {
            let _ = reply.try_send(result);
        }
    }

    /// Called before ordinary send consumes composer text or attachments.
    /// Returns true while this edit owns the submission (including rejection).
    pub(super) fn submit_edited(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editing_last_turn.active || self.editing_last_turn.blocked {
            return true;
        }
        let recovery =
            locked(&self.store).and_then(|store| store.edit_recovery_reason(self.summary.id));
        match recovery {
            Ok(Some(reason)) => {
                self.editing_last_turn.blocked = true;
                self.status = reason;
                cx.notify();
                return true;
            }
            Err(error) => {
                self.status = format!(
                    "Could not verify conversation history: {error}. Your draft is preserved."
                );
                cx.notify();
                return true;
            }
            Ok(None) => {}
        }
        let Some(edit) = self.editing_last_turn.prepared.clone() else {
            return false;
        };
        if self.input.read(cx).content.is_empty() && self.attachments.is_empty() {
            // Clearing the recalled prompt cancels the edit without touching
            // either provider or history. The next new prompt sends normally.
            self.cancel_edit_last_turn(cx);
            return true;
        }
        let text = self.input.read(cx).content.trim();
        if self.attachments.is_empty()
            && ["plan", "operator", "orchestrator"].iter().any(|mode| {
                monocode_core::composer::consume_command(text, mode)
                    .is_some_and(|prompt| prompt.trim().is_empty())
            })
        {
            self.status = "Enter a replacement message before sending the edit".into();
            cx.notify();
            return true;
        }
        if self.local_command(text, cx).is_some()
            || ["draft", "add-to-folder"]
                .iter()
                .any(|command| monocode_core::composer::consume_command(text, command).is_some())
            || self.draft_active(cx)
        {
            self.status = "Cancel message editing before running a local command".into();
            cx.notify();
            return true;
        }
        if !self.input.read(cx).has_message_text() && self.attachments.is_empty() {
            return true;
        }
        if self.busy
            || self.stopping
            || self.attaching
            || self.account_switching
            || self.preparing_worktree
            || self.settings.worktree_removed
            || self.input.read(cx).is_composing()
            || !self.follow_ups.state.messages.is_empty()
            || self.follow_ups.state.draft.is_some()
            || self.follow_ups.edit.is_some()
            || self.follow_ups.sending.is_some()
            || self.follow_ups.state.revision != self.follow_ups.persisted
            || self.follow_ups.requested.is_some()
            || self.settings.pending_provider_switch.is_some()
            || !edit.matches(self.transcript.read(cx))
        {
            self.status = "Conversation changed; cancel the edit before sending".into();
            cx.notify();
            return true;
        }
        let (provider, binding, account, cwd) = match &edit {
            Prepared::Native(edit) => (
                edit.provider(),
                Some(edit.provider_id.as_str()),
                edit.account_id.as_str(),
                edit.cwd.as_str(),
            ),
            Prepared::Copied(edit) => (
                edit.source.provider.as_str(),
                edit.source.provider_id.as_deref(),
                edit.settings.account.id.as_str(),
                edit.settings
                    .worktree_cwd
                    .as_deref()
                    .unwrap_or(&edit.source.cwd),
            ),
        };
        if self.summary.provider != provider
            || self.summary.provider_id.as_deref() != binding
            || self.settings.account.id != account
            || self.execution_cwd() != cwd
        {
            self.status = "Conversation changed; cancel the edit before sending".into();
            cx.notify();
            return true;
        }
        let edit = match edit {
            Prepared::Copied(snapshot) => {
                self.submit_copied_edit(*snapshot, cx);
                return true;
            }
            Prepared::Native(edit) => *edit,
        };
        let kind = Kind::from_id(&self.summary.provider);
        let Some(binary) = provider::resolve(kind) else {
            self.status = format!(
                "{} executable was not found; edited prompt preserved",
                kind.label()
            );
            cx.notify();
            return true;
        };
        self.attach_account(cx);
        let mut settings = self.settings.clone();
        if self.editing_last_turn.retry {
            settings.turn_intent = monocode_core::agent::TurnIntent::Retry;
        }
        settings.rewind_target = Some(provider::RewindTarget {
            user_index: edit.rows[..edit.start]
                .iter()
                .filter(|row| row.first && row.role == "user")
                .count(),
            user_count: edit
                .rows
                .iter()
                .filter(|row| row.first && row.role == "user")
                .count(),
            prompt: edit.prompt.clone(),
        });
        settings.environment.extend(self.app_environment.clone());
        let request = provider::Request {
            kind,
            binary,
            cwd: PathBuf::from(self.execution_cwd()),
            prompt: String::new(),
            provider_id: Some(edit.provider_id.clone()),
            model: self.model.clone(),
            settings,
        };
        let prompt = self.input.read(cx).content.to_string();
        let attachments = self.attachments.clone();
        let checked_attachments = attachments.clone();
        self.editing_last_turn.active = true;
        // Keep the visible draft in place until confirmation, including on a
        // rejected RPC. IME composition was checked before making it read-only.
        self.input.update(cx, |input, _| input.set_read_only(true));
        self.status = "Replacing message…".into();
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            monocode_core::composer::validate_attachments(&checked_attachments)?;
            locked(&store)?.validate_edit_last_turn(id, &edit)?;
            let mut request = request;
            if edit.provider_turn_id.is_none() {
                request.settings.rewind_target = Some(locked(&store)?.edit_rewind_target(id, &edit)?);
            }
            let binding = match provider::rewind_last_turn(request, edit.provider_turn_id.as_deref()) {
                Ok(binding)=>binding,
                Err(error)=> {
                    if error.provider_may_have_changed {
                        locked(&store)?.mark_edit_recovery_required(id)?;
                        return Err(format!("Provider recovery required: {error}"));
                    }
                    if error.allows_copied_edit() {
                        let user_index=edit.rows[..edit.start].iter().filter(|row|row.first && row.role=="user").count();
                        let store=locked(&store)?;
                        let snapshot=store.prepare_session_fork(id,ForkBoundary::BeforeUser{user_index})?;
                        if !snapshot.matches_source(&edit.rows) || snapshot.draft.as_deref()!=Some(edit.prompt.as_str()) {
                            return Err("Conversation changed; reopen the message before editing".into());
                        }
                        return Ok(Submission::Copied(Box::new(snapshot)));
                    }
                    return Err(error.to_string());
                }
            };
            // Provider confirmation is the only path to the destructive write.
            match locked(&store)?.finish_edit_last_turn(id, &edit, &binding) {
                Ok(()) => Ok(Submission::Rewound(Box::new(edit), binding)),
                Err(error) => Err(format!(
                    "Provider recovery required: Provider rewound, but local history changed: {error}"
                )),
            }
        });
        cx.spawn(async move |this,cx| {
            let result: Result<Submission,String> = work.await;
            let _ = this.update(cx,|this,cx| {
                this.editing_last_turn.active = false;
                this.input.update(cx,|input,_| input.set_read_only(false));
                match result {
                    Ok(Submission::Copied(snapshot)) => {
                        if this.input.read(cx).content.as_str()==prompt && this.attachments==attachments {
                            this.submit_copied_edit(*snapshot,cx);
                        } else {
                            this.editing_last_turn.prepared=Some(Prepared::Copied(snapshot));
                            this.finish_mobile_edit(Err("conflict: Desktop composer changed while replacing the message".into()));
                            this.status="Original provider history preserved. Send continues the edit in a new copied-context branch.".into();
                        }
                    }
                    Ok(Submission::Rewound(edit,binding)) => {
                        this.editing_last_turn.prepared = None;
                        this.summary.provider_id = Some(binding.clone());
                        if let Some(external) = this.settings.external_session.as_mut() {
                            external.session_id = binding.clone();
                            external.resume_id = binding;
                        }
                        this.settings.turns.retain(|&row,_| row < edit.start);
                        this.transcript.update(cx,|view,cx| view.replace_history(edit.rows[..edit.start].to_vec(),cx));
                        this.summary.has_messages = edit.start > 0;
                        this.context = None;
                        this.finish_rewound_submission(prompt, attachments, edit.start, cx);
                        this.finish_mobile_edit(Ok((this.summary.id, false)));
                        this.run_history_actions(cx);
                    }
                    Err(error) => {
                        this.finish_mobile_edit(Err(error.clone()));
                        if error.starts_with("Provider recovery required:") {
                            this.editing_last_turn.blocked = true;
                            this.editing_last_turn.prepared = None;
                            this.status = format!("{error}. Start a new conversation; your edited draft is preserved here.");
                        } else {
                            this.status = format!("Could not replace message: {error}. Your edited prompt is preserved.");
                        }
                    }
                }
                cx.emit(SessionChanged); cx.notify();
            });
        }).detach();
        cx.notify();
        true
    }
    fn submit_copied_edit(&mut self, snapshot: SessionForkSnapshot, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content.to_string();
        let attachments = self.attachments.clone();
        let mut message = self.message(text.clone(), attachments.clone(), None, cx);
        for mode in ["plan", "operator", "orchestrator"] {
            if let Some(prompt) = monocode_core::composer::consume_command(&text, mode) {
                message.text = prompt.to_owned();
                message.mode = Some(mode.into());
                message.prepared_prompt = None;
                break;
            }
        }
        self.editing_last_turn.active = true;
        self.input.update(cx, |input, _| input.set_read_only(true));
        self.status = "Submitting edit with copied context…".into();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            monocode_core::composer::validate_attachments(&message.attachments)?;
            let store = locked(&store)?;
            let child = store.finish_session_fork(&snapshot, ForkTarget::Portable)?;
            let message_id = message.id.clone();
            let mut queue = monocode_core::follow_up::State {
                revision: 1,
                messages: vec![message],
                ..Default::default()
            };
            queue.retain_attachments(child.id, store.data_dir())?;
            // Loading the child pumps this durable submission through ordinary
            // send. It has no binding to the source provider's old history.
            store.save_follow_ups(child.id, &queue)?;
            store.save_setting(&format!("submitted-edit:{}", child.id), &message_id)?;
            Ok::<_, String>(super::session_fork::ForkCreated {
                source: snapshot.source.id,
                groups: store.groups(&child.cwd)?,
                session: child,
                draft: None,
                attachments: Vec::new(),
                portable: true,
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.editing_last_turn.active = false;
                this.input.update(cx, |input, _| input.set_read_only(false));
                match result {
                    Ok(event) => {
                        this.editing_last_turn.prepared = None;
                        if this.input.read(cx).content.as_str() == text && this.attachments == attachments {
                            this.input.update(cx, |input, cx| input.set_text(String::new(), cx));
                            this.attachments.clear();
                        }
                        this.restore_displaced_edit_draft(cx);
                        this.status = "Edit submitted in a new branch with copied context; original history preserved".into();
                        this.finish_mobile_edit(Ok((event.session.id, true)));
                        cx.emit(event);
                        this.run_history_actions(cx);
                    }
                    Err(error) => {
                        this.finish_mobile_edit(Err(error.clone()));
                        this.status = format!("Could not submit edit: {error}. Your edited draft is preserved.");
                    }
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }
    /// Restored queues are paused by default. This one-shot intent belongs to
    /// the Send that just created this branch, not a recalled composer draft.
    pub(super) fn resume_submitted_edit(&mut self, cx: &mut Context<Self>) {
        let result = locked(&self.store).and_then(|store| {
            let key = format!("submitted-edit:{}", self.summary.id);
            let id = store.setting(&key)?.filter(|id| !id.is_empty());
            if id.is_some() {
                store.save_setting(&key, "")?;
            }
            Ok(id)
        });
        match result {
            Ok(Some(id))
                if self
                    .follow_ups
                    .state
                    .messages
                    .iter()
                    .any(|message| message.id == id) =>
            {
                self.follow_ups.requested = Some(id);
            }
            Err(error) => {
                self.status = format!("Could not resume submitted edit: {error}");
                cx.notify();
            }
            _ => {}
        }
    }
    fn preserve_interrupted_edit(
        &mut self,
        text: String,
        attachments: Vec<PathBuf>,
        at: usize,
        cx: &mut Context<Self>,
    ) {
        let mut message = self.message(text, attachments, None, cx);
        message.at = at;
        if self.follow_ups.state.draft.is_none() {
            self.follow_ups.state.draft = Some(message);
        } else {
            self.follow_ups.state.paused = true;
            self.follow_ups.state.messages.push(message);
        }
        self.save_follow_ups(cx);
        self.status = "Unsent message saved; your current draft is preserved".into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::{store::Store, transcript::Transcript};
    use std::sync::Mutex;

    fn mobile_fixture(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Conversation>,
        Arc<Mutex<Store>>,
        Vec<monocode_core::transcript::Row>,
    ) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = store.create("claude", "/project").unwrap();
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Original 👋");
        transcript.begin("assistant");
        transcript.append("Answer");
        store.write_rows(session.id, 0, &transcript.rows).unwrap();
        session.has_messages = true;
        let db = Arc::new(Mutex::new(store));
        let chat = cx.new(|cx| Conversation::new(session, db.clone(), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.transcript
                .update(cx, |view, cx| view.patch(0, transcript.rows.clone(), cx));
        });
        (chat, db, transcript.rows)
    }

    #[gpui::test]
    fn mobile_edit_submits_a_portable_branch_without_changing_source(cx: &mut TestAppContext) {
        let (chat, db, rows) = mobile_fixture(cx);
        let (id, reply) = chat.update(cx, |chat, cx| {
            (
                chat.summary.id,
                chat.mobile_edit_turn(0, "Replacement".into(), cx).unwrap(),
            )
        });
        cx.run_until_parked();
        let (child, branched) = reply.try_recv().unwrap().unwrap();
        assert!(branched);
        assert_ne!(id, child);
        let store = locked(&db).unwrap();
        assert_eq!(store.load(id).unwrap().rows, rows);
        assert_eq!(
            store.follow_ups(child).unwrap().messages[0].text,
            "Replacement"
        );
        chat.read_with(cx, |chat, cx| {
            assert!(chat.input.read(cx).content.is_empty());
            assert!(!chat.editing_last_turn.pending());
        });
    }

    #[gpui::test]
    fn mobile_edit_refuses_and_preserves_desktop_typing(cx: &mut TestAppContext) {
        let (chat, db, rows) = mobile_fixture(cx);
        let (id, reply) = chat.update(cx, |chat, cx| {
            chat.input
                .update(cx, |input, cx| input.set_text("Unsent draft".into(), cx));
            assert!(
                chat.mobile_edit_turn(0, "Replacement".into(), cx)
                    .err()
                    .unwrap()
                    .contains("unsent")
            );
            chat.input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            let reply = chat.mobile_edit_turn(0, "Replacement".into(), cx).unwrap();
            chat.input.update(cx, |input, cx| {
                input.set_text("New desktop typing".into(), cx)
            });
            (chat.summary.id, reply)
        });
        cx.run_until_parked();
        assert!(reply.try_recv().unwrap().unwrap_err().contains("conflict"));
        assert_eq!(locked(&db).unwrap().load(id).unwrap().rows, rows);
        assert_eq!(locked(&db).unwrap().sessions().unwrap().len(), 1);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.input.read(cx).content, "New desktop typing")
        });
    }

    #[gpui::test]
    fn mobile_action_identity_rejects_a_reused_row_after_rewind(cx: &mut TestAppContext) {
        let (chat, _, mut rows) = mobile_fixture(cx);
        chat.update(cx, |chat, cx| {
            let actions = chat.mobile_actions(cx);
            let mut params = actions["messages"][0].clone();
            params["userCount"] = actions["userCount"].clone();
            assert_eq!(chat.mobile_action_row(&params, cx).unwrap(), 0);
            rows[0].text = "Different prompt at the same row".into();
            chat.transcript
                .update(cx, |view, cx| view.replace_history(rows, cx));
            assert!(
                chat.mobile_action_row(&params, cx)
                    .unwrap_err()
                    .contains("conflict")
            );
            assert_ne!(chat.mobile_actions(cx)["revision"], actions["revision"]);
        });
    }

    #[gpui::test]
    #[ignore = "requires hermetic codex-workflow-provider"]
    fn mobile_edit_rewinds_and_resubmits_through_the_native_provider(cx: &mut TestAppContext) {
        let binary = std::env::var_os("MONOCODE_CODEX_BINARY")
            .map(PathBuf::from)
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "codex-workflow-provider")
            })
            .expect("Requires hermetic provider, never a real CLI");
        let root = binary.parent().unwrap();
        let store = Store::open_monocode(&root.join("app.db")).unwrap();
        let session = store.create("codex", root.to_str().unwrap()).unwrap();
        let id = session.id;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(session, db.clone(), cx))
            })
            .unwrap()
        });
        window.update(cx, |chat, _, cx| chat.load(cx)).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                chat.input.update(cx, |input, cx| {
                    input.set_text("ORIGINAL_REQUEST".into(), cx)
                });
                chat.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let reply = window
            .update(cx, |chat, _, cx| {
                assert!(!chat.busy, "{}", chat.status);
                chat.mobile_edit_turn(0, "PHONE_REPLACEMENT".into(), cx)
                    .unwrap()
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(reply.try_recv().unwrap().unwrap(), (id, false));
        window
            .update(cx, |chat, _, cx| {
                assert!(!chat.busy, "{}", chat.status);
                assert!(root.join("reverted").is_file());
                let rows = chat.transcript.read(cx).source_rows();
                assert_eq!(
                    rows.iter()
                        .filter(|r| r.first && r.role == "user")
                        .map(|r| r.text.as_str())
                        .collect::<Vec<_>>(),
                    ["PHONE_REPLACEMENT"]
                );
                assert_eq!(locked(&db).unwrap().load(id).unwrap().rows, rows);
                assert!(chat.input.read(cx).content.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    #[ignore = "requires hermetic codex-workflow-provider"]
    fn retry_rewinds_the_backend_and_resubmits_the_original_request(cx: &mut TestAppContext) {
        let binary = std::env::var_os("MONOCODE_CODEX_BINARY")
            .map(PathBuf::from)
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "codex-workflow-provider")
            })
            .expect("Requires hermetic provider, never a real CLI");
        let root = binary.parent().unwrap();
        let store = Store::open_monocode(&root.join("app.db")).unwrap();
        let summary = store.create("codex", root.to_str().unwrap()).unwrap();
        let id = summary.id;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        window.update(cx, |chat, _, cx| chat.load(cx)).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                chat.input.update(cx, |input, cx| {
                    input.set_text("ORIGINAL_REQUEST".into(), cx)
                });
                chat.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert!(!chat.busy, "{}", chat.status);
                // A transport error after partial output leaves the original provider turn.
                let mut rows = chat.transcript.read(cx).source_rows().to_vec();
                rows.push(monocode_core::transcript::Row {
                    role: "error".into(),
                    text: "Connection lost".into(),
                    first: true,
                    sent_at: None,
                });
                locked(&db).unwrap().write_rows(id, 0, &rows).unwrap();
                chat.transcript
                    .update(cx, |view, cx| view.replace_history(rows, cx));
                chat.input
                    .update(cx, |input, cx| input.set_text("/retry".into(), cx));
                assert!(chat.handle_local_command(cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert!(!chat.busy, "{}", chat.status);
                assert_eq!(chat.status, "Ready");
                assert!(
                    root.join("reverted").is_file(),
                    "backend rewind was required"
                );
                let rows = chat.transcript.read(cx).source_rows();
                let prompts: Vec<_> = rows
                    .iter()
                    .filter(|row| row.first && row.role == "user")
                    .map(|row| row.text.as_str())
                    .collect();
                assert_eq!(prompts, ["ORIGINAL_REQUEST"]);
                assert!(!rows.iter().any(|row| row.role == "error"));
                assert_eq!(locked(&db).unwrap().load(id).unwrap().rows, rows);
            })
            .unwrap();
    }

    #[gpui::test]
    #[ignore = "Run with scripts/test-native-codex-workflows.py and its hermetic codex-workflow-provider"]
    fn completed_codex_chat_edits_resends_and_forks_using_the_shared_store(
        cx: &mut TestAppContext,
    ) {
        let binary = std::env::var_os("MONOCODE_CODEX_BINARY")
            .map(PathBuf::from)
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "codex-workflow-provider")
            })
            .expect("This test requires the hermetic codex-workflow-provider, never a real CLI");
        let root = binary.parent().unwrap();
        let store = Store::open_monocode(&root.join("app.db")).unwrap();
        let summary = store.create("codex", root.to_str().unwrap()).unwrap();
        let id = summary.id;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        window.update(cx, |chat, _, cx| chat.load(cx)).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                chat.input.update(cx, |input, cx| {
                    input.set_text("ORIGINAL_REQUEST".into(), cx)
                });
                chat.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, window, cx| {
                assert!(!chat.busy, "{}", chat.status);
                assert_eq!(chat.status, "Ready");
                assert_eq!(
                    chat.transcript.read(cx).source_rows(),
                    locked(&db).unwrap().load(id).unwrap().rows
                );
                assert!(chat.can_prepare_edit(cx));
                chat.begin_edit_last_turn(0, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert!(chat.editing_last_turn.prepared.is_some(), "{}", chat.status);
                assert_eq!(chat.input.read(cx).content, "ORIGINAL_REQUEST");
                for command in [
                    "/goal status",
                    "/fork",
                    "/fork-context",
                    "/duplicate",
                    "/duplicate-context",
                    "/commit",
                    "/stage",
                    "/visualize chart",
                    "/btw question",
                    "/compact",
                    "/mcp",
                    "/draft saved",
                    "/add-to-folder work",
                ] {
                    chat.input
                        .update(cx, |input, cx| input.set_text(command.into(), cx));
                    chat.send(cx);
                    assert!(
                        chat.status.contains("Cancel message editing"),
                        "{command}: {}",
                        chat.status
                    );
                    assert!(!chat.editing_last_turn.active, "{command} started a rewind");
                    assert!(
                        !root.join("reverted").exists(),
                        "{command} rewound provider history"
                    );
                    assert_eq!(
                        locked(&db).unwrap().load(id).unwrap().rows,
                        chat.transcript.read(cx).source_rows()
                    );
                    assert_eq!(chat.input.read(cx).content, command);
                }
                chat.input
                    .update(cx, |input, cx| input.set_text("EDITED_REQUEST".into(), cx));
                chat.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert!(!chat.busy, "{}", chat.status);
                assert_eq!(chat.status, "Ready");
                assert_eq!(
                    chat.transcript.read(cx).source_rows(),
                    locked(&db).unwrap().load(id).unwrap().rows
                );
                assert!(chat.can_duplicate(cx));
                chat.duplicate_session(monocode_core::store::ForkBoundary::Whole, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, _| {
                assert!(!chat.fork_pending);
                assert_eq!(chat.status, "Session forked; original history preserved");
                let store = locked(&db).unwrap();
                let sessions = store.sessions().unwrap();
                assert_eq!(sessions.len(), 2);
                let child = sessions.iter().find(|session| session.id != id).unwrap();
                assert_eq!(child.provider_id.as_deref(), Some("workflow-child"));
                let source = store.load(id).unwrap().rows;
                assert_eq!(store.load(child.id).unwrap().rows, source);
                let prompts: Vec<_> = source
                    .iter()
                    .filter(|row| row.first && row.role == "user")
                    .map(|row| row.text.as_str())
                    .collect();
                assert_eq!(prompts, ["EDITED_REQUEST"]);
            })
            .unwrap();
    }

    #[gpui::test]
    fn editing_after_loading_older_pages_uses_the_selected_window_prompt(cx: &mut TestAppContext) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = store.create("codex", "/project").unwrap();
        store.provider_id(session.id, "thread").unwrap();
        session.provider_id = Some("thread".into());
        let mut current = Transcript::default();
        current.begin("user");
        current.append("Selected current prompt");
        current.begin("assistant");
        current.append("Current answer");
        store.write_rows(session.id, 0, &current.rows).unwrap();
        let settings = Settings {
            turns: std::collections::HashMap::from([(
                1,
                monocode_core::agent::TurnInfo {
                    provider_turn_id: Some("current-turn".into()),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        store.save_agent_settings(session.id, &settings).unwrap();
        let mut older = Transcript::default();
        older.begin("user");
        older.append("Older prompt");
        older.begin("assistant");
        older.append("Older answer");
        let pager: crate::transcript::HistoryPager = Arc::new(move |_, _| {
            Ok(monocode_core::store::HistoryPage {
                rows: older.rows.clone(),
                turns: Default::default(),
                before: None,
            })
        });
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut chat = Conversation::new(session, Arc::new(Mutex::new(store)), cx);
                    chat.loaded = true;
                    chat.settings = settings;
                    chat.transcript.update(cx, |view, cx| {
                        view.patch(0, current.rows, cx);
                        view.set_history_pager(Some(2), Some(pager));
                        view.reveal_saved_search(0, "Older", cx);
                    });
                    chat
                })
            })
            .unwrap()
        });
        cx.run_until_parked();
        window
            .update(cx, |chat, window, cx| {
                assert_eq!(chat.transcript.read(cx).history_rows().len(), 4);
                assert_eq!(chat.transcript.read(cx).source_rows().len(), 2);
                chat.begin_edit_last_turn(2, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert_eq!(
                    chat.input.read(cx).content,
                    "Selected current prompt",
                    "{}",
                    chat.status
                );
                let Some(Prepared::Native(edit)) = &chat.editing_last_turn.prepared else {
                    panic!("Expected the selected native edit: {}", chat.status);
                };
                assert_eq!(edit.start, 0);
                assert_eq!(edit.provider_turn_id.as_deref(), Some("current-turn"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn cancelled_recall_preserves_history_and_native_provider_binding(cx: &mut TestAppContext) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = store.create("codex", "/project").unwrap();
        store.provider_id(session.id, "thread").unwrap();
        session.provider_id = Some("thread".into());
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Original");
        transcript.begin("assistant");
        transcript.append("Answer");
        store.write_rows(session.id, 0, &transcript.rows).unwrap();
        let edit = store
            .prepare_edit_last_turn(session.id, &transcript.rows, Some("turn"))
            .unwrap();
        let chat = cx.new(|cx| Conversation::new(session, Arc::new(Mutex::new(store)), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.transcript
                .update(cx, |view, cx| view.patch(0, transcript.rows.clone(), cx));
            chat.editing_last_turn.prepared = Some(Prepared::Native(Box::new(edit)));
            assert!(chat.submit_edited(cx));
            assert!(!chat.editing_last_turn.pending());
            assert_eq!(chat.transcript.read(cx).source_rows(), transcript.rows);
            assert_eq!(chat.summary.provider_id.as_deref(), Some("thread"));
            assert_eq!(
                locked(&chat.store)
                    .unwrap()
                    .load(chat.summary.id)
                    .unwrap()
                    .rows,
                transcript.rows
            );
        });
    }
    #[gpui::test]
    fn newer_composer_and_saved_draft_survive_interrupted_edit_recovery(cx: &mut TestAppContext) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/project").unwrap();
        let chat = cx.new(|cx| Conversation::new(session, Arc::new(Mutex::new(store)), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.input
                .update(cx, |input, cx| input.set_text("New draft".into(), cx));
            chat.attachments.push("/tmp/new.png".into());
            chat.follow_ups.state.draft = Some(monocode_core::follow_up::Message {
                id: "saved".into(),
                text: "Existing draft".into(),
                ..Default::default()
            });
            chat.preserve_interrupted_edit("Edited prompt".into(), Vec::new(), 0, cx);
            assert_eq!(chat.input.read(cx).content, "New draft");
            assert_eq!(chat.attachments, vec![PathBuf::from("/tmp/new.png")]);
            assert_eq!(
                chat.follow_ups.state.draft.as_ref().unwrap().text,
                "Existing draft"
            );
            assert_eq!(chat.follow_ups.state.messages[0].text, "Edited prompt");
            assert!(chat.follow_ups.state.paused);
        });
    }
    #[gpui::test]
    fn confirmed_rewind_keeps_new_composer_original_draft_and_edited_prompt(
        cx: &mut TestAppContext,
    ) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/project").unwrap();
        let id = session.id;
        let db = Arc::new(Mutex::new(store));
        let chat = cx.new(|cx| Conversation::new(session, db.clone(), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.editing_last_turn.original_draft = Some(("Original draft".into(), vec![]));
            chat.input
                .update(cx, |input, cx| input.set_text("New composer".into(), cx));
            chat.attachments = vec!["/tmp/current-only.png".into()];
            chat.finish_rewound_submission("Replacement".into(), vec![], 0, cx);
            assert_eq!(chat.input.read(cx).content, "New composer");
            assert_eq!(
                chat.attachments,
                vec![PathBuf::from("/tmp/current-only.png")]
            );
            assert_eq!(
                chat.follow_ups.state.draft.as_ref().unwrap().text,
                "Replacement"
            );
            assert_eq!(chat.follow_ups.state.messages[0].text, "Original draft");
            assert_ne!(
                chat.follow_ups.state.draft.as_ref().unwrap().id,
                chat.follow_ups.state.messages[0].id
            );
            assert!(chat.follow_ups.state.paused);
        });
        cx.run_until_parked();
        let saved = locked(&db).unwrap().follow_ups(id).unwrap();
        assert_eq!(saved.draft.unwrap().text, "Replacement");
        assert_eq!(saved.messages[0].text, "Original draft");
        assert!(saved.paused);
    }

    #[gpui::test]
    fn rejected_send_after_rewind_keeps_replacement_and_restores_original_draft(
        cx: &mut TestAppContext,
    ) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/project").unwrap();
        let chat = cx.new(|cx| Conversation::new(session, Arc::new(Mutex::new(store)), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.account_switching = true;
            chat.editing_last_turn.original_draft = Some(("Original draft".into(), vec![]));
            chat.input
                .update(cx, |input, cx| input.set_text("Replacement".into(), cx));
            let attachments = vec![PathBuf::from("/tmp/replacement.txt")];
            chat.attachments = attachments.clone();
            chat.finish_rewound_submission("Replacement".into(), attachments.clone(), 0, cx);
            assert!(!chat.busy);
            assert_eq!(chat.input.read(cx).content, "Original draft");
            assert_eq!(
                chat.follow_ups.state.draft.as_ref().unwrap().text,
                "Replacement"
            );
            assert_eq!(
                chat.follow_ups.state.draft.as_ref().unwrap().attachments,
                attachments
            );
            assert!(chat.attachments.is_empty());
        });
    }

    #[gpui::test]
    fn copied_edit_completion_preserves_a_newer_composer_and_displaced_draft(
        cx: &mut TestAppContext,
    ) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = store.create("claude", "/project").unwrap();
        let id = session.id;
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Original prompt");
        store.write_rows(id, 0, &transcript.rows).unwrap();
        session.has_messages = true;
        let snapshot = store
            .prepare_session_fork(id, ForkBoundary::BeforeUser { user_index: 0 })
            .unwrap();
        let db = Arc::new(Mutex::new(store));
        let chat = cx.new(|cx| Conversation::new(session, db.clone(), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.transcript
                .update(cx, |view, cx| view.patch(0, transcript.rows.clone(), cx));
            chat.editing_last_turn.prepared = Some(Prepared::Copied(Box::new(snapshot)));
            chat.editing_last_turn.original_draft = Some(("Original draft".into(), vec![]));
            chat.input
                .update(cx, |input, cx| input.set_text("Replacement".into(), cx));
            assert!(chat.submit_edited(cx));
            // Programmatic updates can arrive while the input is read-only.
            chat.input
                .update(cx, |input, cx| input.set_text("New composer".into(), cx));
            chat.attachments = vec!["/tmp/current-only.png".into()];
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, cx| {
            assert!(!chat.editing_last_turn.pending(), "{}", chat.status);
            assert_eq!(chat.input.read(cx).content, "New composer");
            assert_eq!(
                chat.attachments,
                vec![PathBuf::from("/tmp/current-only.png")]
            );
        });
        let store = locked(&db).unwrap();
        assert_eq!(
            store.follow_ups(id).unwrap().draft.unwrap().text,
            "Original draft"
        );
        let child = store
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id != id)
            .unwrap();
        assert_eq!(
            store.follow_ups(child.id).unwrap().messages[0].text,
            "Replacement"
        );
    }

    #[gpui::test]
    fn local_commands_and_cancel_never_remove_recalled_history(cx: &mut TestAppContext) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = store.create("codex", "/project").unwrap();
        store.provider_id(session.id, "thread").unwrap();
        session.provider_id = Some("thread".into());
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Original");
        transcript.begin("assistant");
        transcript.append("Answer");
        store.write_rows(session.id, 0, &transcript.rows).unwrap();
        let edit = store
            .prepare_edit_last_turn(session.id, &transcript.rows, Some("turn"))
            .unwrap();
        let chat = cx.new(|cx| Conversation::new(session, Arc::new(Mutex::new(store)), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.transcript
                .update(cx, |view, cx| view.patch(0, transcript.rows.clone(), cx));
            chat.editing_last_turn.prepared = Some(Prepared::Native(Box::new(edit)));
            for command in [
                "/goal status",
                "/fork",
                "/fork-context",
                "/duplicate",
                "/duplicate-context",
                "/commit",
                "/stage",
                "/Visualize chart",
                "/btw question",
                "/MCP",
                "/compact",
            ] {
                chat.input
                    .update(cx, |input, cx| input.set_text(command.into(), cx));
                assert!(chat.submit_edited(cx));
                assert!(chat.editing_last_turn.pending());
                assert!(!chat.editing_last_turn.active);
                assert!(
                    chat.status.contains("Cancel message editing"),
                    "{command}: {}",
                    chat.status
                );
                assert_eq!(chat.input.read(cx).content, command);
            }
            for command in ["/plan", "/operator ", "/Orchestrator\n"] {
                chat.input
                    .update(cx, |input, cx| input.set_text(command.into(), cx));
                assert!(chat.submit_edited(cx));
                assert!(!chat.editing_last_turn.active);
                assert!(chat.status.contains("Enter a replacement message"));
                assert_eq!(chat.input.read(cx).content, command);
            }
            chat.input
                .update(cx, |input, cx| input.set_text("/compact".into(), cx));
            assert!(chat.cancel_edit_last_turn(cx));
            assert!(!chat.editing_last_turn.pending());
            assert_eq!(chat.input.read(cx).content, "/compact");
            assert_eq!(
                locked(&chat.store)
                    .unwrap()
                    .load(chat.summary.id)
                    .unwrap()
                    .rows,
                transcript.rows
            );
        });
    }
    #[gpui::test]
    fn persisted_recovery_guard_preserves_a_new_composer_before_normal_send(
        cx: &mut TestAppContext,
    ) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = store.create("pi", "/project").unwrap();
        store.provider_id(session.id, "original").unwrap();
        session.provider_id = Some("original".into());
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Original");
        store.write_rows(session.id, 0, &transcript.rows).unwrap();
        let edit = store
            .prepare_edit_last_turn(session.id, &transcript.rows, None)
            .unwrap();
        store.provider_id(session.id, "changed").unwrap();
        assert!(
            store
                .finish_edit_last_turn(session.id, &edit, "fork")
                .is_err()
        );
        let chat = cx.new(|cx| Conversation::new(session, Arc::new(Mutex::new(store)), cx));
        chat.update(cx, |chat, cx| {
            chat.loaded = true;
            chat.input.update(cx, |input, cx| {
                input.set_text("Unsent edited prompt".into(), cx)
            });
            assert!(chat.submit_edited(cx));
            assert!(chat.editing_last_turn.blocked);
            assert_eq!(chat.input.read(cx).content, "Unsent edited prompt");
            assert!(!chat.cancel_edit_last_turn(cx));
        });
    }
}
