//! Composer commands are handled before taking a draft or entering the turn queue.
use super::*;
use monocode_core::provider::{self, Event, Request};
use monocode_core::tool::{ToolCall, ToolState};
use monocode_core::transcript::Row;

pub(super) enum LocalCommand<'a> {
    Fork { copied: bool },
    Goal(&'a str),
    Mcp,
    Git,
    Visualize(&'a str),
    Btw(&'a str),
    Compact,
    Retry,
    Export,
    Delegate(&'a str),
    Review(&'a str),
    Captain(&'a str),
    AddTasks(&'a str),
    PromoteQueue { delegate: bool },
    AddAgent(&'a str),
    SendAt(&'a str),
    SendList,
    SendCancel(&'a str),
}

impl Conversation {
    /// Shared by normal send and edit preflight: commands must be recognized
    /// before an edit can change either provider or stored history.
    pub(super) fn local_command<'a>(
        &self,
        text: &'a str,
        cx: &gpui::App,
    ) -> Option<LocalCommand<'a>> {
        let text = text.trim();
        if matches!(
            text,
            "/fork" | "/fork-context" | "/duplicate" | "/duplicate-context"
        ) {
            return Some(LocalCommand::Fork {
                copied: matches!(text, "/fork-context" | "/duplicate-context"),
            });
        }
        if let Some(request) = monocode_core::composer::consume_command(text, "goal") {
            return Some(LocalCommand::Goal(request));
        }
        if text.eq_ignore_ascii_case("/retry") {
            return Some(LocalCommand::Retry);
        }
        if text.eq_ignore_ascii_case("/mcp") {
            return Some(LocalCommand::Mcp);
        }
        if self.git_command_action(text, cx).is_some() {
            return Some(LocalCommand::Git);
        }
        if let Some(request) = monocode_core::composer::consume_command(text, "visualize") {
            return Some(LocalCommand::Visualize(request));
        }
        if let Some(question) = monocode_core::composer::consume_command(text, "btw") {
            return Some(LocalCommand::Btw(question));
        }
        if text.eq_ignore_ascii_case("/export") {
            return Some(LocalCommand::Export);
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "delegate") {
            return Some(LocalCommand::Delegate(args));
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "review") {
            return Some(LocalCommand::Review(args));
        }
        if let Some(goal) = monocode_core::composer::consume_command(text, "captain")
            .or_else(|| monocode_core::composer::consume_command(text, "orchestrate"))
        {
            return Some(LocalCommand::Captain(goal));
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "add-tasks") {
            return Some(LocalCommand::AddTasks(args));
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "promote-queue") {
            return Some(LocalCommand::PromoteQueue {
                delegate: args.split_whitespace().any(|arg| arg == "--delegate"),
            });
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "add-agent") {
            return Some(LocalCommand::AddAgent(args));
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "send-at") {
            return Some(LocalCommand::SendAt(args));
        }
        if let Some(args) = monocode_core::composer::consume_command(text, "send-cancel") {
            return Some(LocalCommand::SendCancel(args));
        }
        if text.eq_ignore_ascii_case("/send-list") {
            return Some(LocalCommand::SendList);
        }
        text.eq_ignore_ascii_case("/compact")
            .then_some(LocalCommand::Compact)
    }

    /// Returns true when this input belongs to a local command, including failures.
    /// A rejected command keeps its draft and attachments intact.
    pub(super) fn handle_local_command(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.input.read(cx).content.trim().to_owned();
        let Some(command) = self.local_command(&text, cx) else {
            return false;
        };
        match command {
            LocalCommand::Fork { copied } => {
                if !self.input.read(cx).is_composing() {
                    if copied {
                        self.duplicate_session_as_context(cx);
                    } else {
                        self.duplicate_session(monocode_core::store::ForkBoundary::Whole, cx);
                    }
                    if self.fork_pending {
                        self.input.update(cx, |input, cx| {
                            input.take(cx);
                        });
                    }
                }
            }
            LocalCommand::Goal(request) => {
                if !self.input.read(cx).is_composing() {
                    self.goal_command(request, cx);
                }
            }
            LocalCommand::Mcp => {
                if self.input.read(cx).is_composing() {
                    return true;
                }
                self.completion
                    .update(cx, |completion, cx| completion.open_mcp(cx));
            }
            LocalCommand::Git => {
                self.git_action_command(&text, cx);
            }
            LocalCommand::Visualize(request) => {
                self.visualize_command(&text, request, cx);
            }
            LocalCommand::Btw(question) => {
                let question = question.trim().to_owned();
                self.open_btw(question, false, cx);
            }
            LocalCommand::Retry => self.retry_last_turn(cx),
            LocalCommand::Compact => self.compact_context(cx),
            LocalCommand::Export => self.export_conversation(cx),
            LocalCommand::Delegate(args) => {
                let args = args.to_owned();
                if !self.input.read(cx).is_composing() {
                    self.delegate_command(args, false, cx);
                }
            }
            LocalCommand::Review(args) => {
                let args = args.to_owned();
                if !self.input.read(cx).is_composing() {
                    self.delegate_command(args, true, cx);
                }
            }
            LocalCommand::Captain(goal) => {
                let goal = goal.trim().to_owned();
                if goal.is_empty() {
                    self.status = "Usage: /captain <goal> — starts a coordinator session that plans and dispatches specialist agents".into();
                    cx.notify();
                } else {
                    cx.emit(CaptainRequested {
                        goal,
                        provider: self.summary.provider.clone(),
                        model: self.settings.model.clone(),
                        cwd: self.execution_cwd().to_string(),
                    });
                }
            }
            LocalCommand::AddTasks(text) => {
                let text = text.to_owned();
                if !self.input.read(cx).is_composing() {
                    self.add_tasks_command(&text, cx);
                }
            }
            LocalCommand::PromoteQueue { delegate } => {
                self.promote_queue_command(delegate, cx);
            }
            LocalCommand::AddAgent(args) => {
                let args = args.trim().to_owned();
                let mut parts = args.splitn(2, char::is_whitespace);
                let provider = parts.next().unwrap_or("").to_string();
                let model = parts
                    .next()
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                    .map(str::to_string);
                match monocode_core::provider::Kind::parse(&provider) {
                    Some(kind) if !kind.is_web() => {
                        let target = monocode_core::response::Target {
                            provider: kind.id().into(),
                            model,
                            effort: None,
                            settings: Default::default(),
                        };
                        let profile = self.settings.account.clone();
                        self.add_room_agent(target, profile, cx);
                    }
                    _ => {
                        self.status = "Usage: /add-agent <provider> [model] — e.g. /add-agent kiro claude-sonnet-4.5".into();
                        cx.notify();
                    }
                }
            }
            LocalCommand::SendAt(args) => {
                let args = args.to_owned();
                if !self.input.read(cx).is_composing() {
                    self.schedule_command(&args, cx);
                }
            }
            LocalCommand::SendList => self.send_list_command(cx),
            LocalCommand::SendCancel(args) => {
                let args = args.to_owned();
                self.send_cancel_command(&args, cx);
            }
        }
        true
    }

    pub(super) fn has_interrupted_turn(&self, cx: &gpui::App) -> bool {
        let rows = self.transcript.read(cx).source_rows();
        if !rows.iter().any(|row| row.role == "user" && row.first) {
            return false;
        }
        let start = rows
            .iter()
            .rposition(|row| row.first && row.is_prompt())
            .unwrap_or(0);
        rows[start..].iter().any(|row| row.role == "error")
            || self
                .settings
                .turns
                .iter()
                .filter(|(at, _)| **at > start)
                .max_by_key(|(at, _)| *at)
                .is_some_and(|(_, info)| info.stopped)
    }

    pub(super) fn retry_last_turn(&mut self, cx: &mut Context<Self>) {
        if !self.can_prepare_edit(cx) || self.in_room() {
            self.status = "Retry requires an idle conversation with no pending work.".into();
            cx.notify();
            return;
        }
        let failed = self.has_interrupted_turn(cx);
        if !failed {
            self.status = "There is no failed turn to retry.".into();
            cx.notify();
            return;
        }
        self.retry_failed_submission(cx);
    }

    fn visualize_command(&mut self, text: &str, request: &str, cx: &mut Context<Self>) {
        if self.input.read(cx).is_composing() {
            return;
        }
        if self.busy || self.stopping || !self.follow_ups.state.messages.is_empty() {
            self.status = "Wait for the current turn and queued messages before /visualize.".into();
            cx.notify();
            return;
        }
        if !self.history_ready()
            || self.attaching
            || self.account_switching
            || self.preparing_worktree
            || self.is_remote()
            || self.settings.mono.is_some()
            || self.settings.worktree_removed
        {
            self.status = "/visualize is not available in this session.".into();
            cx.notify();
            return;
        }
        let request = self.completion.read(cx).prepare_prompt(request);
        let attachments = std::mem::take(&mut self.attachments);
        let mut message = self.message(text.to_owned(), attachments, None, cx);
        message.prepared_prompt = Some(monocode_core::visual_bridge::requested_prompt(&request));
        self.input.update(cx, |input, cx| {
            input.take(cx);
        });
        self.completion
            .update(cx, |completion, cx| completion.dismiss(cx));
        self.launch_message(message, cx);
    }

    pub(super) fn compact_context(&mut self, cx: &mut Context<Self>) {
        if !self.history_ready() {
            self.defer_history_action(|this, cx| this.compact_context(cx), cx);
            return;
        }
        if (self.fork_pending || self.editing_last_turn.pending())
            || self.stopping
            || self.attaching
            || self.input.read(cx).is_composing()
            || self.account_switching
            || self.controls.is_some()
            || self.needs_approval()
            || !self.questions.is_empty()
        {
            return;
        }
        if self.busy || !self.follow_ups.state.messages.is_empty() {
            self.status =
                "Wait for the current turn and queued messages before compacting context.".into();
            cx.notify();
            return;
        }
        let kind = Kind::from_id(&self.summary.provider);
        if !provider::supports_compact(kind) {
            self.status = format!(
                "Context compaction is not supported by the native {} transport.",
                kind.label()
            );
            cx.notify();
            return;
        }
        if self.summary.provider_id.is_none() {
            self.status = "Send a message before compacting this chat.".into();
            cx.notify();
            return;
        }
        if self.settings.worktree_removed || self.preparing_worktree || !self.loaded {
            return;
        }
        match locked(&self.store).and_then(|store| store.edit_recovery_reason(self.summary.id)) {
            Ok(Some(reason)) => {
                self.status = reason;
                cx.notify();
                return;
            }
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
            Ok(None) => {}
        }
        self.attach_account(cx);
        let mut settings = self.settings.clone();
        settings.diagnostics = self.diagnostic_context("compaction");
        settings.environment.extend(self.app_environment.clone());
        settings.disable_claude_hooks = cx
            .try_global::<crate::settings::Preferences>()
            .is_some_and(|preferences| !preferences.claude_hooks);
        let cwd = self.execution_cwd().to_owned();
        let provider_id = self.summary.provider_id.clone();
        let model = self.model.clone();
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let mut context = self.context.unwrap_or_default();
        self.busy = true;
        self.submission_generation = self.submission_generation.wrapping_add(1);
        let generation = self.submission_generation;
        self.status = "Compacting context…".into();
        let compact_start = self.transcript.read(cx).source_rows().len();
        let mut compact_tool = ToolCall::new(
            &format!(
                "manual-compaction-{}-{generation}",
                monocode_core::time::now_ms()
            ),
            "contextCompaction",
        );
        let mut compact_row = Row {
            role: "tool".into(),
            text: serde_json::to_string(&compact_tool).unwrap(),
            first: true,
            sent_at: Some(monocode_core::time::now_ms()),
        };
        self.transcript.update(cx, |view, cx| {
            view.patch(compact_start, vec![compact_row.clone()], cx);
        });
        let compact_draft = self.input.read(cx).content.clone();
        let clear_command = compact_draft.trim().eq_ignore_ascii_case("/compact");
        let store = self.store.clone();
        let session = self.summary.id;
        let source_provider = self.summary.provider.clone();
        let source_account = self.settings.account.id.clone();
        let persist_provider = source_provider.clone();
        let persist_account = source_account.clone();
        self.completion
            .update(cx, |completion, cx| completion.dismiss(cx));
        let work = cx.background_executor().spawn(async move {
            let mut commands = None;
            let cancelled = cancel.clone();
            let result = (|| {
                locked(&store)?.write_rows(session, compact_start, &[compact_row.clone()])?;
                let binary = provider::resolve(kind).ok_or_else(|| kind.unavailable_hint())?;
                let request = Request {
                    kind,
                    binary,
                    cwd: cwd.into(),
                    prompt: String::new(),
                    provider_id,
                    model,
                    settings,
                };
                provider::compact(request, cancel, |events| {
                    for event in events {
                        match event {
                            Event::Context { used, window } => context.merge(used, window),
                            Event::Commands(discovered) => commands = Some(discovered),
                            _ => {}
                        }
                    }
                    Ok(())
                })?;
                let store = locked(&store)?;
                if store
                    .agent_settings(session)?
                    .is_some_and(|settings| settings.account.id == persist_account)
                    && store.sessions()?.iter().any(|current| {
                        current.id == session && current.provider == persist_provider
                    })
                {
                    store.save_context_usage(session, &context)?;
                }
                Ok(())
            })();
            compact_tool.state = if cancelled.load(Ordering::Relaxed) {
                ToolState::Cancelled
            } else if result.is_ok() {
                ToolState::Completed
            } else {
                ToolState::Failed
            };
            compact_tool.output = result.as_ref().err().cloned().unwrap_or_default();
            compact_row.text = serde_json::to_string(&compact_tool).unwrap();
            let saved = locked(&store).and_then(|mut store| {
                store.write_rows(session, compact_start, &[compact_row.clone()])
            });
            (result.and(saved), context, commands, compact_row)
        });
        cx.spawn(async move |this, cx| {
            let (result, context, commands, compact_row) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.submission_generation != generation {
                    return;
                }
                this.busy = false;
                this.stopping = false;
                this.transcript.update(cx, |view, cx| {
                    view.patch(compact_start, vec![compact_row], cx);
                });
                let source_selected = this.summary.provider == source_provider
                    && this.settings.account.id == source_account;
                if let Some(commands) = commands.filter(|_| source_selected) {
                    this.completion.update(cx, |completion, cx| {
                        completion.set_native_commands(commands, cx)
                    });
                }
                if source_selected {
                    this.context = Some(context);
                }
                this.status = match result {
                    Ok(()) => {
                        if clear_command && this.input.read(cx).content == compact_draft {
                            this.input.update(cx, |input, cx| {
                                input.take(cx);
                            });
                        }
                        "Ready".into()
                    }
                    Err(error) if error == "Stopped" => "Ready".into(),
                    Err(error) => error,
                };
                if this.status == "Ready" {
                    this.run_history_actions(cx);
                    this.pump_follow_ups(cx);
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::store::Store;
    use std::{path::PathBuf, sync::Mutex};

    #[gpui::test]
    fn retry_keeps_rejected_drafts_and_resumes_a_failed_turn(cx: &mut TestAppContext) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("codex", "/missing/retry-command").unwrap();
        summary.provider = "fixture".into();
        let window = cx.update(|cx| {
            input::bind(cx);
            crate::popover::bind(cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                    view.loaded = true;
                    view
                })
            })
            .unwrap()
        });
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/retry".into(), cx));
                assert!(view.handle_local_command(cx));
                assert_eq!(view.input.read(cx).content, "/retry");
                assert!(!view.busy);
                view.transcript.update(cx, |transcript, cx| {
                    transcript.patch(
                        0,
                        vec![
                            Row {
                                role: "user".into(),
                                text: "Finish the task".into(),
                                first: true,
                                sent_at: None,
                            },
                            Row {
                                role: "error".into(),
                                text: "Connection lost".into(),
                                first: true,
                                sent_at: None,
                            },
                        ],
                        cx,
                    );
                });
                view.busy = true;
                assert!(view.handle_local_command(cx));
                assert_eq!(view.input.read(cx).content, "/retry");
                view.busy = false;
                view.handle_local_command(cx);
                assert!(!view.busy);
                assert_eq!(view.input.read(cx).content, "/retry");
                assert!(
                    !view
                        .transcript
                        .read(cx)
                        .source_rows()
                        .iter()
                        .any(|row| row.text.starts_with("Continue the last user request"))
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn visualize_command_preserves_rejected_drafts_and_starts_an_explicit_turn(
        cx: &mut TestAppContext,
    ) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("codex", "/missing/visual-command").unwrap();
        summary.provider = "fixture".into();
        let window = cx.update(|cx| {
            input::bind(cx);
            crate::popover::bind(cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                    view.loaded = true;
                    view.summary.has_messages = true;
                    view
                })
            })
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |view, _, cx| {
                for text in ["/visualizer", "Explain /visualize", "> /visualize"] {
                    view.input
                        .update(cx, |input, cx| input.set_text(text.into(), cx));
                    assert!(!view.handle_local_command(cx));
                }
                view.busy = true;
                view.attachments = vec![PathBuf::from("/tmp/visual-context.txt")];
                view.input
                    .update(cx, |input, cx| input.set_text("/visualize".into(), cx));
                view.send(cx);
                assert!(view.follow_ups.state.messages.is_empty());
                assert_eq!(view.input.read(cx).content, "/visualize");
                assert_eq!(view.attachments.len(), 1);
                assert!(view.status.contains("Wait for the current turn"));

                view.busy = false;
                view.attachments.clear();
                view.input.update(cx, |input, cx| {
                    input.set_text("/Visualize Compare the two approaches".into(), cx)
                });
                view.send(cx);
                assert!(view.busy);
                assert!(view.input.read(cx).content.is_empty());
                let rows = view.transcript.read(cx).source_rows();
                assert_eq!(
                    rows.iter()
                        .filter(|row| row.is_prompt())
                        .map(|row| row.text.as_str())
                        .collect::<String>(),
                    "/Visualize Compare the two approaches"
                );
            })
            .unwrap();
    }
}
