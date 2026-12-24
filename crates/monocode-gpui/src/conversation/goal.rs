use super::*;
use monocode_core::goal::{self, Binding, Goal, Lease, Status};
use monocode_core::provider::{NativeGoalAction, NativeGoalUpdate, supports_native_goal};
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    goal: Option<Goal>,
    lease: Option<Lease>,
    pending: Option<gpui::Task<()>>,
    loaded: bool,
    in_flight: bool,
    expanded: bool,
    action: Option<NativeGoalAction>,
    after_stop: Option<NativeGoalAction>,
}
impl State {
    pub(super) fn native(&self) -> bool {
        self.goal.as_ref().is_some_and(|goal| goal.native)
    }
    pub(super) fn active(&self) -> bool {
        self.lease.is_some()
    }
}

impl Conversation {
    pub(super) fn queue_native_goal_pause(&mut self) {
        if self.goal.native() && self.goal.in_flight && self.goal.after_stop.is_none() {
            self.goal.after_stop = Some(NativeGoalAction::Pause);
        }
    }
    pub(super) fn native_goal_needs_control(&self) -> bool {
        self.goal.goal.as_ref().is_some_and(|goal| {
            goal.native
                && !matches!(goal.status, Status::Completed | Status::Cancelled)
                && !matches!(
                    goal.native_status.as_deref(),
                    Some("paused" | "blocked" | "usageLimited" | "budgetLimited")
                )
        })
    }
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
        if let Err(error) = locked(&self.store).and_then(|store| {
            if goal.native {
                goal::save_native_snapshot(&store, self.summary.id, goal)
            } else {
                goal::save(&store, self.summary.id, goal)
            }
        }) {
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
    pub(super) fn receive_native_goal(&mut self, update: NativeGoalUpdate, cx: &mut Context<Self>) {
        let Some(goal) = self.goal.goal.as_mut() else {
            return;
        };
        if goal.binding.provider_id.is_none() {
            goal.binding.provider_id = self.summary.provider_id.clone();
        }
        goal.native = update.native;
        goal.native_status = Some(update.status.clone());
        if let Some(objective) = update.objective {
            goal.objective = objective;
        }
        goal.tokens_used = update.tokens_used.or(goal.tokens_used);
        if update.native {
            goal.status = match update.status.as_str() {
                "active" => Status::Running,
                "complete" | "completed" => Status::Completed,
                "cleared" | "dropped" => Status::Cancelled,
                "blocked" => Status::Blocked,
                _ => Status::Paused,
            };
        }
        goal.revision += 1;
        self.save_goal(cx);
    }
    fn launch_native_goal(&mut self, action: NativeGoalAction, cx: &mut Context<Self>) {
        let text = match &action {
            NativeGoalAction::Create { objective, .. } | NativeGoalAction::Resume { objective } => {
                format!("/goal {objective}")
            }
            NativeGoalAction::Get => "/goal status".into(),
            NativeGoalAction::Pause => "/goal pause".into(),
            NativeGoalAction::Clear => "/goal clear".into(),
            NativeGoalAction::Complete => "/goal complete".into(),
        };
        let mut message = self.message(text.clone(), Vec::new(), None, cx);
        message.mode = if self.settings.plan {
            Some("plan".into())
        } else if self.settings.orchestrator {
            Some("orchestrator".into())
        } else if self.settings.operator {
            Some("operator".into())
        } else {
            None
        };
        message.prepared_prompt = Some(text);
        self.goal.action = Some(action.clone());
        self.goal.in_flight = true;
        self.settings.native_goal = Some(action);
        self.launch_message(message, cx);
        self.settings.native_goal = None;
        if !self.busy {
            self.goal.in_flight = false;
            self.goal.action = None;
            self.pause_goal("Native goal operation could not start", cx);
        }
    }
    fn cancel_goal(&mut self, cx: &mut Context<Self>) {
        if self.goal.native() {
            // Control requests must not consume a user's unsent work.
            let draft = self.input.read(cx).content.to_string();
            let attachments = std::mem::take(&mut self.attachments);
            self.goal_command("clear", cx);
            self.input.update(cx, |input, cx| input.set_text(draft, cx));
            self.attachments = attachments;
            return;
        }
        self.pause_goal("Cancelling goal", cx);
        if self.goal.in_flight && self.busy {
            self.stop(cx);
        }
        if let Some(goal) = self.goal.goal.as_mut() {
            goal.cancel();
        }
        self.goal.pending = None;
        if !self.goal.in_flight {
            self.goal.lease = None;
        }
        self.save_goal(cx);
    }

    /// The goal belongs to the session. When the session now runs on another
    /// provider or account, move the goal along instead of refusing to resume.
    fn reconcile_goal_binding(&mut self, cx: &mut Context<Self>) {
        if self.goal.in_flight || self.busy {
            return;
        }
        let binding = self.goal_binding();
        let Some(goal) = self.goal.goal.as_mut() else {
            return;
        };
        if matches!(goal.status, Status::Completed | Status::Cancelled) {
            return;
        }
        if let Ok(Some(note)) = goal.rebind(&binding) {
            self.status = note;
            self.save_goal(cx);
        }
    }

    pub(super) fn goal_command(&mut self, request: &str, cx: &mut Context<Self>) {
        self.restore_goal();
        let command = match request.trim() {
            "stop" | "off" | "reset" | "none" | "cancel" | "drop" => "clear",
            command => command,
        };
        self.reconcile_goal_binding(cx);
        let mut native = self.goal.goal.as_ref().is_some_and(|goal| goal.native);
        if command == "clear" && !native {
            self.cancel_goal(cx);
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
            return;
        }
        if self.goal.goal.is_none()
            && matches!(command, "" | "status")
            && supports_native_goal(Kind::from_id(&self.summary.provider))
            && self.summary.provider_id.is_some()
            && !self.busy
            && !self.stopping
            && !self.loading
            && !self.is_remote()
            && !self.fork_pending
            && !self.editing_last_turn.pending()
            && !self.needs_history_restore()
            && let Ok(mut goal) = Goal::create("Native provider goal status", self.goal_binding())
        {
            goal.native = true;
            goal.status = Status::Paused;
            self.goal.goal = Some(goal);
            if !self.save_goal(cx) {
                return;
            }
            native = true;
        }
        if native && matches!(command, "pause" | "clear") && self.goal.in_flight {
            self.goal.after_stop = Some(if command == "clear" {
                NativeGoalAction::Clear
            } else {
                NativeGoalAction::Pause
            });
            self.stop(cx);
            self.status =
                "Interrupting native goal; its stop control will finish when the stream closes"
                    .into();
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
            cx.notify();
            return;
        }
        if native
            && !self.busy
            && !self.stopping
            && matches!(command, "" | "status" | "pause" | "clear" | "complete")
        {
            if self.is_remote()
                || self.loading
                || self.fork_pending
                || self.editing_last_turn.pending()
                || self.needs_history_restore()
            {
                self.status =
                    "Load this local conversation before controlling its native goal".into();
                cx.notify();
                return;
            }
            let binding = self.goal_binding();
            let mut candidate = self.goal.goal.clone().unwrap();
            if let Err(error) = candidate.resume(&binding) {
                self.status = error;
                cx.notify();
                return;
            }
            if command == "complete" && self.summary.provider != "codex" {
                self.status =
                    "This provider has no host mark-complete operation; use /goal clear".into();
                cx.notify();
                return;
            }
            let action = match command {
                "pause" => NativeGoalAction::Pause,
                "clear" => NativeGoalAction::Clear,
                "complete" => NativeGoalAction::Complete,
                _ => NativeGoalAction::Get,
            };
            match locked(&self.store).and_then(|store| Lease::acquire(&store, self.summary.id)) {
                Ok(lease) => self.goal.lease = Some(lease),
                Err(error) => {
                    self.status = error;
                    cx.notify();
                    return;
                }
            }
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
            self.goal.expanded = true;
            self.launch_native_goal(action, cx);
            return;
        }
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
            || self.editing_last_turn.pending()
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
        if command == "clear" {
            if let Some(goal) = self.goal.goal.as_mut() {
                goal.cancel();
                self.save_goal(cx);
            }
            self.goal.lease = None;
            self.goal.pending = None;
            self.input.update(cx, |input, cx| {
                input.take(cx);
            });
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
        let mut handed_over = false;
        let mut seed_board: Option<(String, Vec<String>)> = None;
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
            match goal.rebind(&binding) {
                Ok(Some(note)) => {
                    handed_over = true;
                    self.status = note;
                }
                Ok(None) => {}
                Err(error) => {
                    self.status = error;
                    cx.notify();
                    return;
                }
            }
            if let Err(error) = goal.resume(&binding) {
                self.status = error;
                cx.notify();
                return;
            }
            // The goal follows the session: send it natively where the
            // provider supports that, and drive it locally otherwise.
            goal.native = supports_native_goal(Kind::from_id(&self.summary.provider))
                && goal.binding.provider_id.is_some()
                && !handed_over;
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
            let (objective, checks) = goal::parse_objective(command);
            match Goal::create(&objective, binding) {
                Ok(mut goal) => {
                    seed_board = Some((goal.objective.clone(), checks.clone()));
                    goal.checks = checks;
                    // Done checks are run by Monocode, so a goal with checks is
                    // always driven locally and the checks decide completion.
                    goal.native = goal.checks.is_empty()
                        && supports_native_goal(Kind::from_id(&self.summary.provider));
                    candidate = Some(goal);
                }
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
        if let Some((objective, checks)) = seed_board {
            let seeded = locked(&self.store).and_then(|store| {
                monocode_core::task_board::seed_goal(
                    &store.discovery_data_dir(),
                    self.summary.id,
                    &objective,
                    &checks,
                )
            });
            if seeded.is_ok() {
                self.sync_tasks_from_history(cx);
            }
        }
        self.input.update(cx, |input, cx| {
            input.take(cx);
        });
        self.goal.expanded = false;
        if let Some(goal) = self.goal.goal.as_ref().filter(|goal| goal.native) {
            let action = if command == "resume" && !handed_over {
                NativeGoalAction::Resume {
                    objective: goal.objective.clone(),
                }
            } else {
                NativeGoalAction::Create {
                    objective: goal.objective.clone(),
                    fallback_id: goal.id.clone(),
                    fallback_prompt: goal.prompt(),
                }
            };
            self.launch_native_goal(action, cx);
        } else {
            self.launch_goal_turn(cx);
        }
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
        let action = self.goal.action.take();
        if self.goal.goal.as_ref().is_some_and(|goal| goal.native) {
            if let Some(goal) = self.goal.goal.as_mut() {
                if goal.binding.provider_id.is_none() {
                    goal.binding.provider_id = self.summary.provider_id.clone();
                }
                if action.as_ref().is_some_and(NativeGoalAction::runs) {
                    goal.total_iterations += 1;
                }
                if success && self.summary.provider == "claude" {
                    match action {
                        Some(NativeGoalAction::Clear) => {
                            goal.cancel();
                            goal.native_status = Some("cleared".into());
                        }
                        Some(NativeGoalAction::Pause) => {
                            goal.status = Status::Paused;
                            goal.native_status = Some("paused".into());
                        }
                        _ => {
                            goal.status = Status::Paused;
                            goal.reason = Some("Read Claude's native status in the transcript; resume requires an explicit /goal resume".into());
                        }
                    }
                }
                if goal.status != Status::Cancelled && (!success || goal.status == Status::Running)
                {
                    goal.pause(if success { "Provider yielded; explicit resume required. Use /goal status to inspect native state" } else { "Native goal stopped or failed; inspect status before retrying" });
                }
                goal.revision += 1;
            }
            let saved = self.save_goal(cx);
            self.goal.pending = None;
            self.goal.lease = None;
            if let Some(action) = self.goal.after_stop.take()
                && saved
            {
                let lease =
                    locked(&self.store).and_then(|store| Lease::acquire(&store, self.summary.id));
                match lease {
                    Ok(lease) => {
                        self.goal.lease = Some(lease);
                        self.launch_native_goal(action, cx);
                    }
                    Err(error) => {
                        self.status = format!("Native goal stopped; final control failed: {error}");
                        cx.notify();
                    }
                }
            }
            return;
        }
        let rows = self.transcript.read(cx).source_rows();
        let from = rows
            .iter()
            .rposition(|row| row.first && row.role == "user")
            .unwrap_or(0);
        let mut answer = String::new();
        for row in rows[from..].iter().filter(|row| row.role == "assistant") {
            if row.first && !answer.is_empty() {
                answer.push('\n');
            }
            answer.push_str(&row.text);
        }
        let Some(goal) = self.goal.goal.as_mut() else {
            return;
        };
        let cancelled = goal.status == Status::Cancelled;
        let paused = goal.status != Status::Running;
        let reason = goal.reason.clone();
        if goal.binding.provider_id.is_none() {
            goal.binding.provider_id = self.summary.provider_id.clone();
        }
        goal.settled(&answer, success);
        if cancelled {
            goal.cancel();
        } else if paused {
            goal.pause(reason.as_deref().unwrap_or("Paused by you"));
        }
        if !self.save_goal(cx) {
            return;
        }
        let checks = self
            .goal
            .goal
            .as_ref()
            .filter(|goal| matches!(goal.status, Status::Running | Status::Completed))
            .map(|goal| goal.checks.clone())
            .unwrap_or_default();
        if !checks.is_empty() {
            let cwd = std::path::PathBuf::from(self.execution_cwd().to_string());
            self.status = format!("Running {} done check(s)…", checks.len());
            cx.notify();
            self.goal.pending = Some(cx.spawn(async move |this, cx| {
                let outcomes = cx
                    .background_executor()
                    .spawn(async move {
                        goal::run_checks(&checks, &cwd, Duration::from_secs(300))
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.goal.pending = None;
                    if let Some(goal) = this.goal.goal.as_mut() {
                        goal.apply_checks(&outcomes);
                    }
                    this.status.clear();
                    if this.save_goal(cx) {
                        this.continue_goal(cx);
                    }
                });
            }));
            return;
        }
        self.continue_goal(cx);
    }
    /// Decide what follows a settled turn: stop, wait for the user, or start the next.
    fn continue_goal(&mut self, cx: &mut Context<Self>) {
        let ended = self.goal.goal.as_ref().and_then(|goal| match goal.status {
            Status::Completed => Some((true, monocode_core::tool::tasks::TaskStatus::Completed)),
            Status::Blocked => Some((false, monocode_core::tool::tasks::TaskStatus::Blocked)),
            _ => None,
        });
        if let Some((completed, fallback)) = ended {
            let _ = locked(&self.store).and_then(|store| {
                monocode_core::task_board::settle_goal(
                    &store.discovery_data_dir(),
                    self.summary.id,
                    completed,
                    fallback,
                )
            });
            self.sync_tasks_from_history(cx);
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
        if goal.status == Status::Cancelled {
            return None;
        }
        let active = goal.status == Status::Running && self.goal.lease.is_some();
        let status = match goal.status {
            Status::Running if active => "Working",
            Status::Running => "Ready to resume",
            Status::Paused => "Paused",
            Status::Completed => "Complete",
            Status::Cancelled => "Cancelled",
            Status::Blocked => "Needs attention",
        };
        let expanded = self.goal.expanded;
        let tint = if active {
            accent_color().opacity(0.8)
        } else {
            content(0.5)
        };
        let mut header = div()
            .id("goal-card-header")
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .size(px(24.))
                    .rounded_md()
                    .bg(content(0.04))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if active {
                        crate::session_mark::spinner("goal-activity", crate::pulse::Rate::Half)
                            .into_any_element()
                    } else {
                        icon(
                            if goal.status == Status::Completed {
                                "check-circle"
                            } else if goal.status == Status::Blocked {
                                "alert-circle"
                            } else {
                                "queue-pause"
                            },
                            13.,
                        )
                        .into_any_element()
                    }),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.8))
                    .child("Goal"),
            )
            .child(div().text_size(px(10.)).text_color(tint).child(status))
            .child(div().flex_1());
        if !matches!(goal.status, Status::Completed | Status::Cancelled) {
            header = header.child(
                div()
                    .id("cancel-local-goal")
                    .debug_selector(|| "cancel-local-goal".into())
                    .role(Role::Button)
                    .aria_label("Cancel goal")
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_size(px(10.))
                    .text_color(content(0.5))
                    .hover(|style| style.bg(content(0.07)).text_color(content(0.85)))
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_goal(cx))),
            );
            header = header.child(
                div()
                    .id("toggle-local-goal")
                    .role(Role::Button)
                    .aria_label(if active { "Pause goal" } else { "Resume goal" })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(content(0.04))
                    .hover(|style| style.bg(content(0.09)))
                    .text_size(px(10.))
                    .text_color(content(0.65))
                    .child(icon(if active { "queue-pause" } else { "queue-play" }, 11.))
                    .child(if active { "Pause" } else { "Resume" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            if this.goal.native() {
                                this.goal_command("pause", cx);
                            } else {
                                this.pause_goal("Paused by you; the current turn may finish", cx);
                            }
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
        header = header.child(
            div()
                .id("expand-local-goal")
                .role(Role::Button)
                .aria_label(if expanded {
                    "Hide goal progress"
                } else {
                    "Show goal progress"
                })
                .aria_expanded(expanded)
                .cursor_pointer()
                .p_1()
                .rounded_md()
                .hover(|style| style.bg(content(0.07)))
                .child(icon(
                    if expanded {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    12.,
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.goal.expanded = !this.goal.expanded;
                    cx.notify();
                })),
        );
        let summary = goal
            .progress
            .last()
            .map(|progress| progress.text.clone())
            .or_else(|| goal.reason.clone())
            .unwrap_or_else(|| {
                if active {
                    "Working toward your goal"
                } else {
                    "Progress is saved. Resume when you’re ready."
                }
                .into()
            });
        let mut bar = div()
            .id("local-goal-progress")
            .debug_selector(|| "local-goal-progress".into())
            .role(Role::Group)
            .aria_label("Goal progress")
            .mx_2()
            .mb(px(6.))
            .p_3()
            .min_w_0()
            .max_h(px(180.))
            .overflow_y_scroll()
            .rounded_lg()
            .border_1()
            .border_color(content(0.08))
            .bg(content(0.025))
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(12.))
            .text_color(content(0.7))
            .child(header)
            .child(
                div()
                    .id("goal-objective")
                    .role(Role::Label)
                    .aria_label(goal.objective.clone())
                    .min_w_0()
                    .when(!expanded, |row| row.truncate())
                    .text_color(content(0.9))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(goal.objective.clone()),
            )
            .when(!expanded, |bar| {
                bar.child(
                    div()
                        .id("goal-summary")
                        .truncate()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child(summary),
                )
            });
        if expanded {
            if let Some(reason) = &goal.reason {
                bar = bar.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.55))
                        .child(reason.clone()),
                );
            }
            if goal.progress.is_empty() {
                bar = bar.child(div().text_size(px(11.)).text_color(content(0.45)).child(
                    if active {
                        "Updates will appear here as work progresses."
                    } else {
                        "No progress updates yet."
                    },
                ));
            }
            for progress in goal.progress.iter().rev().take(3).rev() {
                bar = bar.child(
                    div()
                        .pl_3()
                        .border_l_1()
                        .border_color(content(0.12))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.65))
                                .child(progress.text.chars().take(400).collect::<String>()),
                        )
                        .children(progress.evidence.iter().take(2).map(|evidence| {
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child(evidence.chars().take(300).collect::<String>())
                        })),
                );
            }
        }
        let driver = if goal.native {
            Kind::from_id(&goal.binding.provider).label().to_owned()
        } else {
            format!("Monocode · turn {}/{}", goal.iterations, goal.limit)
        };
        if expanded {
            bar = bar.child(
                div()
                    .id("goal-card-footer")
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(10.))
                    .text_color(content(0.35))
                    .child(driver)
                    .when_some(goal.tokens_used, |bar, tokens| {
                        bar.child(format!(
                            "· {} tokens",
                            monocode_core::context::format_tokens(tokens)
                        ))
                    }),
            );
        }
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::{store::Store, transcript::Transcript};
    use std::sync::Mutex;

    #[cfg(target_os = "macos")]
    struct GoalPreview(Entity<Conversation>);
    #[cfg(target_os = "macos")]
    impl Render for GoalPreview {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w_full()
                .h_full()
                .bg(background_base())
                .font_family(crate::fonts::UI)
                .children(self.0.update(cx, |chat, cx| chat.goal_bar(cx)))
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opt-in offscreen Metal snapshots"]
    fn capture_goal_layouts() {
        for (width, expanded, name) in [
            (1100., false, "goal-wide"),
            (480., false, "goal-narrow"),
            (480., true, "goal-expanded"),
        ] {
            let mut cx = crate::ui_test::context();
            let window = cx
                .open_window(gpui::size(px(width), px(240.)), |_, cx| {
                    let chat = fixture(cx);
                    chat.update(cx, |chat, cx| {
                        chat.summary.has_messages = true;
                        chat.goal.expanded = expanded;
                        let goal = chat.goal.goal.as_mut().unwrap();
                        goal.objective =
                            "Improve goal mode and the provider limits experience".into();
                        goal.progress.push(goal::Progress {
                            text: "Refining the layout and checking narrow windows".into(),
                            evidence: vec!["Layout checks passed at 480px and 1100px".into()],
                            timestamp: 1,
                        });
                        cx.notify();
                    });
                    cx.new(|_| GoalPreview(chat))
                })
                .unwrap();
            crate::ui_test::capture(&mut cx, window.into(), name);
            if width == 480. && !expanded {
                cx.update(|cx| cx.set_reduce_motion(false));
                crate::ui_test::capture(&mut cx, window.into(), "goal-animation-start");
                let before = cx.capture_screenshot(window.into()).unwrap();
                cx.advance_clock(Duration::from_millis(400));
                crate::ui_test::capture(&mut cx, window.into(), "goal-animation-next");
                let after = cx.capture_screenshot(window.into()).unwrap();
                assert_ne!(
                    before.as_raw(),
                    after.as_raw(),
                    "The active goal should animate"
                );
                cx.update(|cx| cx.set_reduce_motion(true));
                crate::ui_test::capture(&mut cx, window.into(), "goal-reduced-motion");
                let resting = cx.capture_screenshot(window.into()).unwrap();
                cx.advance_clock(Duration::from_millis(400));
                crate::ui_test::capture(&mut cx, window.into(), "goal-reduced-motion-next");
                assert_eq!(
                    resting.as_raw(),
                    cx.capture_screenshot(window.into()).unwrap().as_raw(),
                    "Reduced motion should keep the goal indicator still"
                );
            }
        }
    }

    #[gpui::test]
    fn cancelled_goals_stay_hidden_after_native_settlement_and_reopening(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                chat.receive_native_goal(
                    NativeGoalUpdate {
                        status: "cleared".into(),
                        native: true,
                        objective: None,
                        tokens_used: None,
                    },
                    cx,
                );
                assert!(chat.goal_bar(cx).is_none());
                // Transport closure after a confirmed clear must not turn it into a paused card.
                chat.goal_finished(false, cx);
                assert_eq!(chat.goal.goal.as_ref().unwrap().status, Status::Cancelled);
                assert!(chat.goal_bar(cx).is_none());
                chat.goal = State::default();
                chat.restore_goal();
                assert_eq!(chat.goal.goal.as_ref().unwrap().status, Status::Cancelled);
                assert!(chat.goal_bar(cx).is_none());
            });
        });
    }

    #[gpui::test]
    fn cancelling_a_host_goal_preserves_draft_and_never_schedules_again(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                chat.goal.in_flight = false;
                chat.input
                    .update(cx, |input, cx| input.set_text("Keep my draft".into(), cx));
                chat.attachments = vec!["/fixture/image.png".into()];
                chat.cancel_goal(cx);
                assert_eq!(chat.input.read(cx).content, "Keep my draft");
                assert_eq!(chat.attachments.len(), 1);
                assert_eq!(chat.goal.goal.as_ref().unwrap().status, Status::Cancelled);
                assert!(!chat.goal.active());
                assert!(chat.goal.pending.is_none());
                assert!(chat.goal_bar(cx).is_none());
                assert_eq!(
                    goal::load(&locked(&chat.store).unwrap(), chat.summary.id)
                        .unwrap()
                        .unwrap()
                        .status,
                    Status::Cancelled
                );
            });
        });
    }

    #[gpui::test]
    #[ignore = "requires hermetic goal-smoke-provider"]
    fn provider_without_native_goal_is_driven_until_complete(cx: &mut gpui::TestAppContext) {
        let binary = std::env::var_os("MONOCODE_PI_BINARY")
            .map(std::path::PathBuf::from)
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == "goal-smoke-provider")
            })
            .expect("Requires hermetic goal provider, never a real CLI");
        let root = binary.parent().unwrap();
        let store = Store::open_monocode(&root.join("app.db")).unwrap();
        let summary = store.create("pi", root.to_str().unwrap()).unwrap();
        let id = summary.id;
        let database = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, database.clone(), cx))
            })
            .unwrap()
        });
        window.update(cx, |chat, _, cx| chat.load(cx)).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                chat.input.update(cx, |input, cx| {
                    input.set_text("/goal Finish the hermetic objective".into(), cx)
                });
                assert!(chat.handle_local_command(cx));
                assert!(!chat.goal.native());
            })
            .unwrap();
        // Background UI timers are virtual in GPUI tests; no additional user Send.
        for _ in 0..5 {
            cx.run_until_parked();
            if window
                .update(cx, |chat, _, _| {
                    chat.goal
                        .goal
                        .as_ref()
                        .is_some_and(|goal| goal.status == Status::Completed)
                })
                .unwrap()
            {
                break;
            }
            cx.executor().advance_clock(Duration::from_millis(800));
        }
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                let goal = goal::load(&locked(&database).unwrap(), id)
                    .unwrap()
                    .unwrap();
                assert_eq!(goal.status, Status::Completed, "{}", chat.status);
                assert!(!goal.native);
                assert_eq!(goal.total_iterations, 3);
                assert_eq!(goal.progress.len(), 3);
                assert_eq!(
                    goal.binding.provider_id.as_deref(),
                    Some("host-goal-session")
                );
                assert!(!chat.goal.active());
                assert!(chat.goal.pending.is_none());
                assert!(!chat.busy);
                assert_eq!(
                    std::fs::read_to_string(root.join("turn-count")).unwrap(),
                    "3"
                );
                assert!(chat.input.read(cx).content.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn native_goal_snapshots_persist_and_finish_without_a_monocode_continuation(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                chat.summary.provider_id = Some("bound".into());
                chat.receive_native_goal(
                    NativeGoalUpdate {
                        status: "active".into(),
                        objective: None,
                        tokens_used: Some(123),
                        native: true,
                    },
                    cx,
                );
                chat.receive_native_goal(
                    NativeGoalUpdate {
                        status: "active".into(),
                        objective: Some("Provider-authoritative objective".into()),
                        tokens_used: Some(456),
                        native: true,
                    },
                    cx,
                );
                chat.goal.action = Some(NativeGoalAction::Resume {
                    objective: "Provider-authoritative objective".into(),
                });
                chat.goal_finished(true, cx);
                assert!(!chat.goal.active());
                assert!(chat.goal.pending.is_none());
                assert!(!chat.busy);
                let goal = goal::load(&locked(&chat.store).unwrap(), chat.summary.id)
                    .unwrap()
                    .unwrap();
                assert!(goal.native);
                assert_eq!(goal.objective, "Provider-authoritative objective");
                assert_eq!(goal.tokens_used, Some(456));
                assert_eq!(goal.status, Status::Paused);
                assert!(
                    goal.progress.is_empty(),
                    "native runs never parse the fallback report contract"
                );
                chat.goal = State::default();
                chat.restore_goal();
                assert!(!chat.goal.active());
                assert!(chat.goal.pending.is_none());
                assert!(chat.native_goal_needs_control());
                assert!(!chat.busy);
            });
        });
    }

    #[gpui::test]
    fn native_goal_fallback_is_labelled_and_keeps_the_existing_bounded_driver(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = fixture(cx);
            chat.update(cx, |chat, cx| {
                chat.receive_native_goal(
                    NativeGoalUpdate {
                        status: "Monocode fallback: unsupported".into(),
                        objective: None,
                        tokens_used: None,
                        native: false,
                    },
                    cx,
                );
                report(chat, "continue", cx);
                chat.goal_finished(true, cx);
                assert!(!chat.goal.goal.as_ref().unwrap().native);
                assert!(chat.goal.pending.is_some());
                assert!(chat.goal.active());
                chat.pause_goal("Test fixture finished", cx);
                assert!(chat.goal.pending.is_none());
                assert!(!chat.goal.active());
                assert!(!chat.busy);
            });
        });
    }

    fn fixture(cx: &mut gpui::App) -> Entity<Conversation> {
        // Lease ownership uses the database path, so parallel fixtures need
        // distinct paths even though each creates its own first session.
        static NEXT_FIXTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "monocode-goal-fixture-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let store = Store::open(&directory.join("goal.db")).unwrap();
        let session = store.create("omp", "/isolated-goal-fixture").unwrap();
        let database = Arc::new(Mutex::new(store));
        cx.new(|cx| {
            cx.on_release(move |_, _| {
                let _ = std::fs::remove_dir_all(directory);
            })
            .detach();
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
