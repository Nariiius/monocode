use super::*;
use monocode_core::goal::{self, Binding, Goal, Lease, Status};
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    goal: Option<Goal>,
    lease: Option<Lease>,
    pending: Option<gpui::Task<()>>,
    loaded: bool,
    in_flight: bool,
    expanded: bool,
}
impl State {
    pub(super) fn active(&self) -> bool {
        self.lease.is_some()
    }
}

impl Conversation {
    fn goal_binding(&self) -> Binding {
        Binding {
            provider: self.summary.provider.clone(),
            account: self.settings.account.id.clone(),
            cwd: self.execution_cwd().into(),
            provider_id: self.summary.provider_id.clone(),
        }
    }
    pub(super) fn restore_goal(&mut self) {
        if self.goal.loaded || !self.loaded {
            return;
        }
        self.goal.loaded = true;
        match locked(&self.store).and_then(|store| goal::load(&store, self.summary.id)) {
            Ok(goal) => self.goal.goal = goal,
            Err(error) => self.status = format!("Could not restore goal: {error}"),
        }
        // Restored goals never spend tokens automatically. Resume is explicit.
    }
    fn save_goal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(goal) = self.goal.goal.as_ref() else {
            return false;
        };
        if let Err(error) =
            locked(&self.store).and_then(|store| goal::save(&store, self.summary.id, goal))
        {
            self.status = format!("Goal paused: could not save progress: {error}");
            self.goal.pending = None;
            self.goal.lease = None;
            self.goal.loaded = false;
            cx.notify();
            return false;
        }
        cx.emit(SessionChanged);
        cx.notify();
        true
    }
    pub(super) fn pause_goal(&mut self, reason: &str, cx: &mut Context<Self>) {
        self.goal.pending = None;
        if let Some(goal) = self.goal.goal.as_mut()
            && matches!(goal.status, Status::Running)
        {
            goal.pause(reason);
            self.save_goal(cx);
        }
        if !self.goal.in_flight {
            self.goal.lease = None;
        }
    }
    pub(super) fn goal_command(&mut self, request: &str, cx: &mut Context<Self>) {
        self.restore_goal();
        let command = request.trim();
        if command.is_empty() || command == "status" {
            self.goal.expanded = true;
            self.status = self
                .goal
                .goal
                .as_ref()
                .map(|goal| format!("Goal: {:?} · {} turns", goal.status, goal.total_iterations))
                .unwrap_or_else(|| "Use /goal followed by an objective".into());
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
            cx.notify();
            return;
        }
        if command == "pause" {
            self.pause_goal("Paused by you; the current turn may finish", cx);
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
            return;
        }
        if self.fork_pending
            || self.busy
            || self.stopping
            || self.loading
            || self.needs_history_restore()
            || (self.fork_pending || self.editing_last_turn.pending())
            || self.is_remote()
            || self.settings.mono.is_some()
            || self.settings.worktree_removed
            || !self.attachments.is_empty()
            || !self.follow_ups.state.messages.is_empty()
        {
            self.status="Goal controls require a loaded local conversation without pending work or attachments".into();
            cx.notify();
            return;
        }
        if command == "complete" {
            if let Some(goal) = self.goal.goal.as_mut() {
                goal.status = Status::Completed;
                goal.reason = Some("Marked complete by you".into());
                goal.revision += 1;
                self.save_goal(cx);
            }
            self.goal.lease = None;
            self.goal.pending = None;
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
            return;
        }
        let binding = self.goal_binding();
        if command == "resume" && self.goal.active() {
            self.status = "This goal already has an active driver".into();
            cx.notify();
            return;
        }
        let mut candidate = self.goal.goal.clone();
        if command == "resume" {
            let Some(goal) = candidate.as_mut() else {
                self.status = "No saved goal to resume".into();
                cx.notify();
                return;
            };
            if goal.status == Status::Completed {
                self.status = "This goal is complete. Start a new objective with /goal".into();
                cx.notify();
                return;
            }
            if let Err(error) = goal.resume(&binding) {
                self.status = error;
                cx.notify();
                return;
            }
        } else {
            if self
                .goal
                .goal
                .as_ref()
                .is_some_and(|goal| goal.status == Status::Running)
            {
                self.status = "Pause the current goal before replacing its objective".into();
                cx.notify();
                return;
            }
            match Goal::create(command, binding) {
                Ok(goal) => candidate = Some(goal),
                Err(error) => {
                    self.status = error;
                    cx.notify();
                    return;
                }
            }
        }
        match locked(&self.store).and_then(|store| Lease::acquire(&store, self.summary.id)) {
            Ok(lease) => self.goal.lease = Some(lease),
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
        }
        self.goal.goal = candidate;
        if !self.save_goal(cx) {
            return;
        }
        self.input.update(cx, |input, cx| {
            input.take(cx);
        });
        self.goal.expanded = true;
        self.launch_goal_turn(cx);
    }
    fn launch_goal_turn(&mut self, cx: &mut Context<Self>) {
        if self.fork_pending || self.busy || self.stopping || self.goal.lease.is_none() {
            return;
        }
        if !self.input.read(cx).content.is_empty()
            || self.input.read(cx).is_composing()
            || !self.follow_ups.state.messages.is_empty()
            || !self.attachments.is_empty()
        {
            self.pause_goal("Draft or queued work needs your attention", cx);
            return;
        }
        let Some(goal) = self
            .goal
            .goal
            .as_ref()
            .filter(|goal| goal.status == Status::Running)
        else {
            return;
        };
        let text = if goal.total_iterations == 0 {
            goal.objective.clone()
        } else {
            format!("Continue goal: {}", goal.objective)
        };
        let prompt = goal.prompt();
        let goal_id = goal.id.clone();
        let mut message = self.message(text, Vec::new(), None, cx);
        message.prepared_prompt = Some(prompt);
        self.goal.in_flight = true;
        self.settings.local_goal_id = Some(goal_id);
        self.launch_message(message, cx);
        self.settings.local_goal_id = None;
        if !self.busy {
            self.goal.in_flight = false;
            self.pause_goal("Goal turn could not start", cx);
        }
    }
    pub(super) fn goal_finished(&mut self, success: bool, cx: &mut Context<Self>) {
        if !self.goal.in_flight {
            return;
        }
        self.goal.in_flight = false;
        let rows = self.transcript.read(cx).source_rows();
        let from = rows
            .iter()
            .rposition(|row| row.first && row.role == "user")
            .unwrap_or(0);
        let answer: String = rows[from..]
            .iter()
            .filter(|row| row.role == "assistant")
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join("");
        let Some(goal) = self.goal.goal.as_mut() else {
            return;
        };
        let paused = goal.status != Status::Running;
        let reason = goal.reason.clone();
        if goal.binding.provider_id.is_none() {
            goal.binding.provider_id = self.summary.provider_id.clone();
        }
        goal.settled(&answer, success);
        if paused {
            goal.pause(reason.as_deref().unwrap_or("Paused by you"));
        }
        if !self.save_goal(cx) {
            return;
        }
        let Some(goal) = self.goal.goal.as_ref() else {
            return;
        };
        if goal.status != Status::Running {
            self.goal.lease = None;
            return;
        }
        if !self.follow_ups.state.messages.is_empty() {
            self.pause_goal("Queued user work takes priority", cx);
            return;
        }
        let revision = goal.revision;
        self.goal.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            let _ =
                this.update(cx, |this, cx| {
                    this.goal.pending = None;
                    if this.goal.goal.as_ref().is_some_and(|goal| {
                        goal.revision == revision && goal.status == Status::Running
                    }) {
                        this.launch_goal_turn(cx);
                    }
                });
        }));
    }
    pub(super) fn goal_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let goal = self.goal.goal.as_ref()?;
        let active = goal.status == Status::Running && self.goal.lease.is_some();
        let status = if goal.status == Status::Running && !active {
            "Resume after restart".into()
        } else {
            format!("{:?}", goal.status)
        };
        let mut bar = div()
            .id("local-goal-progress")
            .debug_selector(|| "local-goal-progress".into())
            .max_h(px(180.))
            .overflow_y_scroll()
            .role(Role::Group)
            .aria_label("Local goal progress")
            .px_4()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .border_t_1()
            .border_color(content(0.08))
            .text_size(px(12.))
            .text_color(content(0.7))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(
                        if goal.status == Status::Completed {
                            "check-circle"
                        } else {
                            "queue-list"
                        },
                        14.,
                    ))
                    .child(
                        div()
                            .id("expand-local-goal")
                            .role(Role::Button)
                            .aria_label("Show goal progress")
                            .cursor_pointer()
                            .flex_1()
                            .truncate()
                            .child(goal.objective.clone())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goal.expanded = !this.goal.expanded;
                                cx.notify();
                            })),
                    )
                    .child(format!("{status} · {} turns", goal.total_iterations)),
            );
        if goal.status != Status::Completed {
            bar = bar.child(
                div()
                    .id("toggle-local-goal")
                    .role(Role::Button)
                    .aria_label(if active { "Pause goal" } else { "Resume goal" })
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .child(icon(if active { "queue-pause" } else { "queue-play" }, 12.))
                    .child(if active {
                        "Pause after current turn"
                    } else {
                        "Resume"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            this.pause_goal("Paused by you; the current turn may finish", cx);
                        } else if !this.input.read(cx).content.is_empty() {
                            this.status =
                                "Your draft is preserved; clear it before resuming the goal".into();
                            cx.notify();
                        } else {
                            this.goal_command("resume", cx);
                        }
                    })),
            );
        }
        if self.goal.expanded {
            if let Some(reason) = &goal.reason {
                bar = bar.child(reason.clone());
            }
            for progress in goal.progress.iter().rev().take(5).rev() {
                bar = bar.child(
                    div()
                        .text_color(content(0.55))
                        .child(progress.text.chars().take(400).collect::<String>()),
                );
                for evidence in progress.evidence.iter().take(3) {
                    bar = bar.child(
                        div()
                            .text_color(content(0.45))
                            .child(evidence.chars().take(300).collect::<String>()),
                    );
                }
            }
        }
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::{store::Store, transcript::Transcript};
    use std::sync::Mutex;

    fn fixture(cx: &mut gpui::App) -> Entity<Conversation> {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = store.create("omp", "/isolated-goal-fixture").unwrap();
        let database = Arc::new(Mutex::new(store));
        cx.new(|cx| {
            let mut chat = Conversation::new(session, database, cx);
            chat.loaded = true;
            chat.goal.loaded = true;
            let goal = Goal::create("Verify the goal driver", chat.goal_binding()).unwrap();
            {
                let store = locked(&chat.store).unwrap();
                goal::save(&store, chat.summary.id, &goal).unwrap();
                chat.goal.lease = Some(Lease::acquire(&store, chat.summary.id).unwrap());
            }
            chat.goal.goal = Some(goal);
            chat.goal.in_flight = true;
            chat
        })
    }

    fn report(chat: &mut Conversation, status: &str, cx: &mut Context<Conversation>) {
        let id = chat.goal.goal.as_ref().unwrap().id.clone();
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Verify the goal driver");
        transcript.begin("assistant");
        transcript.append(&format!("MONOCODE_GOAL_RESULT {}", serde_json::json!({"goal_id":id,"status":status,"progress":"Inspected fixture output","evidence":["The isolated fixture assertions passed"]})));
        chat.transcript
            .update(cx, |view, cx| view.replace_history(transcript.rows, cx));
    }

    #[gpui::test]
    fn pause_cancels_scheduled_continuation_and_preserves_draft_and_progress(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                report(chat, "continue", cx);
                chat.input.update(cx, |input, cx| {
                    input.set_text("Keep this unsent draft".into(), cx)
                });
                chat.goal_finished(true, cx);
                assert!(chat.goal.pending.is_some());
                chat.pause_goal("Paused by you", cx);
                assert!(chat.goal.pending.is_none());
                assert!(!chat.goal.active());
                assert_eq!(
                    chat.input.read(cx).content.as_str(),
                    "Keep this unsent draft"
                );
                let stored = goal::load(&locked(&chat.store).unwrap(), chat.summary.id)
                    .unwrap()
                    .unwrap();
                assert_eq!(stored.status, Status::Paused);
                assert_eq!(stored.total_iterations, 1);
                assert_eq!(stored.progress.len(), 1);
                assert!(!chat.busy, "the fixture must never launch inference");
            });
        });
    }

    #[gpui::test]
    fn completed_and_restored_goals_do_not_schedule_or_hold_a_driver(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                report(chat, "complete", cx);
                chat.goal_finished(true, cx);
                assert_eq!(chat.goal.goal.as_ref().unwrap().status, Status::Completed);
                assert!(chat.goal.pending.is_none());
                assert!(!chat.goal.active());
                chat.goal = State::default();
                chat.restore_goal();
                assert_eq!(chat.goal.goal.as_ref().unwrap().status, Status::Completed);
                assert!(chat.goal.pending.is_none());
                assert!(!chat.goal.active());
                assert!(!chat.busy);
            });
        });
    }

    #[gpui::test]
    fn redundant_resume_preserves_active_goal_revision_and_draft(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                let revision = chat.goal.goal.as_ref().unwrap().revision;
                chat.input
                    .update(cx, |input, cx| input.set_text("/goal resume".into(), cx));
                chat.goal_command("resume", cx);
                assert_eq!(chat.goal.goal.as_ref().unwrap().revision, revision);
                assert_eq!(chat.input.read(cx).content.as_str(), "/goal resume");
                assert!(chat.goal.active());
                assert!(!chat.busy);
            });
        });
    }

    #[gpui::test]
    fn expanded_progress_stays_bounded_and_leaves_composer_visible(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let preferences = crate::settings::Preferences::default();
            crate::theme::configure(&preferences, false);
            cx.set_global(preferences);
        });
        for width in [480., 1100.] {
            let window = cx.update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            gpui::point(px(0.), px(0.)),
                            gpui::size(px(width), px(700.)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| fixture(cx),
                )
                .unwrap()
            });
            window
                .update(cx, |chat, _, cx| {
                    report(chat, "continue", cx);
                    chat.summary.has_messages = true;
                    chat.goal.expanded = true;
                    for _ in 0..5 {
                        chat.goal
                            .goal
                            .as_mut()
                            .unwrap()
                            .progress
                            .push(goal::Progress {
                                text: "A long progress update with a useful explanation. "
                                    .repeat(50),
                                evidence: vec!["Observed verification output. ".repeat(50); 3],
                                timestamp: 1,
                            });
                    }
                    cx.notify();
                })
                .unwrap();
            let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            visual.refresh().unwrap();
            visual.run_until_parked();
            let progress = visual.debug_bounds("local-goal-progress").unwrap();
            let composer = visual.debug_bounds("composer-box").unwrap();
            assert!(progress.size.height > px(0.) && progress.size.height <= px(180.));
            assert!(composer.size.height >= px(60.) && composer.bottom() <= px(700.));
            assert!(progress.right() <= px(width));
            window
                .update(visual, |chat, _, _| {
                    chat.goal.lease = None;
                })
                .unwrap();
        }
    }
}
