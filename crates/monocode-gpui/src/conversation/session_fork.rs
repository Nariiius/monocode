use super::*;
use monocode_core::provider;
use monocode_core::store::{ForkBoundary, ForkTarget};

#[derive(Clone)]
pub(crate) struct ForkCreated {
    pub session: Session,
    pub draft: Option<String>,
    pub attachments: Vec<std::path::PathBuf>,
    pub portable: bool,
}
impl EventEmitter<ForkCreated> for Conversation {}
impl Conversation {
    pub(crate) fn can_duplicate(&self, cx: &gpui::App) -> bool {
        self.history_ready()
            && !self.fork_pending
            && !self.busy
            && !self.stopping
            && !self.account_switching
            && !self.attaching
            && !self.preparing_worktree
            && !self.editing_last_turn.pending()
            && !self.goal.active()
            && !self.is_remote()
            && self.settings.mono.is_none()
            && !self.settings.worktree_removed
            && !self.planning_orchestration
            && self.orchestration_progress.is_none()
            && !self.needs_approval()
            && self.questions.is_empty()
            && self.controls.is_none()
            && self.background.tasks.is_empty()
            && self.follow_ups.state.messages.is_empty()
            && self.follow_ups.state.draft.is_none()
            && self.follow_ups.sending.is_none()
            && self.follow_ups.requested.is_none()
            && self.follow_ups.edit.is_none()
            && self.follow_ups.state.revision == self.follow_ups.persisted
            && !self.input.read(cx).is_composing()
    }
    pub(crate) fn duplicate_session(&mut self, boundary: ForkBoundary, cx: &mut Context<Self>) {
        self.duplicate_session_with_mode(boundary, false, cx);
    }
    pub(crate) fn duplicate_session_as_context(&mut self, cx: &mut Context<Self>) {
        self.duplicate_session_with_mode(ForkBoundary::Whole, true, cx);
    }
    fn duplicate_session_with_mode(
        &mut self,
        boundary: ForkBoundary,
        portable: bool,
        cx: &mut Context<Self>,
    ) {
        if self.fork_pending {
            return;
        }
        if !self.history_ready() {
            self.fork_pending = true;
            self.defer_history_action(
                move |this, cx| {
                    this.fork_pending = false;
                    this.duplicate_session_with_mode(boundary, portable, cx);
                },
                cx,
            );
            return;
        }
        if !self.can_duplicate(cx) {
            self.status = "Duplicate requires a settled local session; pause goals and finish pending work first".into();
            cx.notify();
            return;
        }
        self.fork_pending = true;
        self.status = "Duplicating session…".into();
        let id = self.summary.id;
        let store = self.store.clone();
        let environment = self.app_environment.clone();
        let work = cx.background_executor().spawn(async move {
            let snapshot = locked(&store)?.prepare_session_fork(id, boundary)?;
            let kind = Kind::from_id(&snapshot.source.provider);
            let native = !portable
                && boundary == ForkBoundary::Whole
                && snapshot.source.provider_id.is_some()
                && provider::supports_session_fork(kind);
            let target = if native {
                let mut settings = snapshot.settings.clone();
                settings.environment.extend(environment);
                let request = provider::Request {
                    kind,
                    binary: provider::resolve(kind).ok_or("Provider executable is unavailable")?,
                    cwd: settings
                        .worktree_cwd
                        .as_deref()
                        .unwrap_or(&snapshot.source.cwd)
                        .into(),
                    provider_id: snapshot.source.provider_id.clone(),
                    model: settings.model.clone(),
                    prompt: String::new(),
                    settings,
                };
                ForkTarget::Native(provider::fork_session(request)?)
            } else {
                ForkTarget::Portable
            };
            let child = locked(&store)?.finish_session_fork(&snapshot, target)?;
            let source_dir = locked(&store)?.thread_dir(id)?;
            let child_dir = locked(&store)?.thread_dir(child.id)?;
            let attachments = snapshot
                .attachments
                .iter()
                .map(|path| {
                    if let (Some(source), Some(child)) = (&source_dir, &child_dir)
                        && let Ok(relative) = path.strip_prefix(source)
                    {
                        return child.join(relative);
                    }
                    path.clone()
                })
                .collect();
            Ok::<_, String>(ForkCreated {
                session: child,
                draft: snapshot.draft,
                attachments,
                portable: !native,
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.fork_pending = false;
                match result {
                    Ok(event) => {
                        this.status = "Session duplicated; original history preserved".into();
                        cx.emit(event);
                    }
                    Err(error) => this.status = format!("Could not duplicate: {error}"),
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn install_fork_draft(
        &mut self,
        draft: Option<String>,
        attachments: Vec<std::path::PathBuf>,
        portable: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.history_ready() {
            self.defer_history_action(
                move |this, cx| this.install_fork_draft(draft, attachments, portable, cx),
                cx,
            );
            return;
        }
        if let Some(draft) = draft {
            self.input.update(cx, |input, cx| input.set_text(draft, cx));
            self.attachments = attachments;
        }
        self.status = if portable { "Copied context · shared project files · older exchanges may be omitted from provider context" } else { "Independent provider session · shared project files" }.into();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::{store::Store, transcript::Transcript};
    use std::sync::Mutex;
    #[gpui::test]
    fn copying_preserves_the_source_draft_and_repeated_clicks_create_one_child(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("omp", "/project").unwrap();
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("original");
        transcript.begin("assistant");
        transcript.append("answer");
        store.write_rows(summary.id, 0, &transcript.rows).unwrap();
        summary.has_messages = true;
        let source = summary.id;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, _, cx| {
                chat.loaded = true;
                chat.transcript
                    .update(cx, |view, cx| view.patch(0, transcript.rows.clone(), cx));
                chat.input
                    .update(cx, |input, cx| input.set_text("keep this draft".into(), cx));
                assert!(chat.can_duplicate(cx));
                chat.duplicate_session(ForkBoundary::Whole, cx);
                assert!(chat.fork_pending);
                chat.duplicate_session(ForkBoundary::Whole, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert!(!chat.fork_pending);
                assert_eq!(chat.input.read(cx).content.as_str(), "keep this draft");
                let store = locked(&db).unwrap();
                assert_eq!(store.sessions().unwrap().len(), 2);
                assert_eq!(store.load(source).unwrap().rows, transcript.rows);
            })
            .unwrap();
    }
    #[gpui::test]
    fn pending_work_blocks_duplication_without_creating_a_child(cx: &mut gpui::TestAppContext) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("omp", "/project").unwrap();
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, _, cx| {
                chat.loaded = true;
                chat.busy = true;
                chat.duplicate_session(ForkBoundary::Whole, cx);
                assert!(!chat.fork_pending);
                assert_eq!(locked(&db).unwrap().sessions().unwrap().len(), 1);
            })
            .unwrap();
    }
}
