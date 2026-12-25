//! Application destinations share one navigation and focus boundary.
use super::*;
use crate::{automations, inbox, notes};
use std::time::Duration;

pub(super) use crate::workspace::AppView;

impl Shell {
    pub(super) fn open_computer_use(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_tool_pane(window, cx);
        if self.computer_use.is_none() {
            let root = locked(&self.store)
                .map(|store| store.discovery_data_dir())
                .unwrap_or_else(|_| crate::data_dir());
            let view = cx.new(|cx| crate::computer_use::ComputerUse::new(root, cx));
            self.computer_use = Some(view);
        }
        self.show_app_view(AppView::ComputerUse, window, cx);
    }
    pub(super) fn open_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.minimized_tools.contains_key(&AppView::Browser) {
            self.restore_minimized_tool(AppView::Browser, window, cx);
            return;
        }
        let cwd = self
            .workspace
            .active
            .and_then(|id| self.sessions.get(&id))
            .filter(|chat| chat.read(cx).summary.cwd == self.workspace.project)
            .map(|chat| chat.read(cx).execution_cwd().to_owned())
            .unwrap_or_else(|| self.workspace.project.clone());
        self.open_browser_project(cwd, window, cx);
    }
    fn open_browser_project(&mut self, cwd: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.workspace.view_pane(&TitleTab::App(AppView::Browser))
            && self.browser.is_some()
        {
            self.open_view_pane(pane, window, cx);
            return;
        }
        self.prepare_tool_pane(window, cx);
        if self.browser.is_none() {
            let root = locked(&self.store)
                .map(|store| store.discovery_data_dir())
                .unwrap_or_else(|_| crate::data_dir());
            let view = cx.new(|cx| crate::browser::Browser::new(cwd.clone(), root, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, browser, event: &crate::browser::Event, window, cx| match event {
                    crate::browser::Event::Annotation { payload, paths } => {
                        this.browser_context(browser.clone(), payload.clone(), paths.clone(), cx)
                    }
                    crate::browser::Event::LendRequested { position } => {
                        this.open_menu(
                            MenuTarget::BrowserLend,
                            Anchor::Point(*position),
                            window,
                            cx,
                        );
                    }
                },
            ));
            self.browser = Some(view);
        }
        if let Some(browser) = &self.browser {
            browser.update(cx, |view, cx| view.set_project(cwd, cx));
        }
        self.show_app_view(AppView::Browser, window, cx);
    }
    pub(super) fn mesh_root(&self) -> std::path::PathBuf {
        let root = locked(&self.store)
            .map(|store| store.discovery_data_dir())
            .unwrap_or_default();
        monocode_core::mesh::resolve_root(&root)
    }

    fn mesh_directory(&self) -> Vec<monocode_core::mesh::DirectoryEntry> {
        self.session_summaries
            .values()
            .map(|summary| monocode_core::mesh::DirectoryEntry {
                session_id: summary.id,
                label: summary.title.clone(),
                provider_id: summary.provider.clone(),
                cwd: summary.cwd.clone(),
            })
            .collect()
    }

    /// Route a sender's @mentions into the durable mailbox, then deliver
    /// everything pending (including messages queued by agents).
    pub(super) fn route_mesh_mentions(
        &mut self,
        from_session: i64,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let directory = self.mesh_directory();
        let targets = monocode_core::mesh::route_mentions(&text, from_session, &directory);
        if targets.is_empty() {
            return;
        }
        let root = self.mesh_root();
        let from_label = self
            .session_summaries
            .get(&from_session)
            .map(|summary| summary.title.clone())
            .unwrap_or_else(|| format!("session {from_session}"));
        let now = monocode_core::time::now_ms() as i64;
        for target in targets {
            let msg = monocode_core::mesh::Message {
                id: monocode_core::mesh::new_message_id(now),
                from_session,
                from_label: from_label.clone(),
                to_query: target.to_string(),
                text: text.clone(),
                created_at: now,
            };
            let _ = monocode_core::mesh::send(&root, &msg);
        }
        self.deliver_pending_mesh(cx);
    }

    /// Arm the mesh delivery ticker lazily from render (throttled check).
    pub(super) fn arm_mesh_delivery(&mut self, cx: &mut Context<Self>) {
        if self.mesh_armed {
            return;
        }
        let now = monocode_core::time::now_ms() as i64;
        if now - self.mesh_last_check_ms < 10_000 {
            return;
        }
        self.mesh_last_check_ms = now;
        self.mesh_armed = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        this.deliver_pending_mesh(cx);
                        // Remote control rides this always-on loop: an idle
                        // window may not render for minutes, but the loop
                        // ticks regardless of how it was switched on.
                        this.scan_remote(cx);
                        this.scan_pr_watch(cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// PR watch: poll GitHub for repos of open sessions (60s throttle,
    /// background thread); transitions become Needs You items (when a
    /// related session exists), chat notifications, and panel alerts.
    fn scan_pr_watch(&mut self, cx: &mut Context<Self>) {
        use monocode_core::pr_watch as pw;
        let now = monocode_core::time::now_ms() as i64;
        if now - self.pr_last_poll_ms < 60_000 {
            return;
        }
        self.pr_last_poll_ms = now;
        let mut repos: Vec<(std::path::PathBuf, String)> = Vec::new();
        let mut seen_slugs: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut cwds: Vec<String> = self
            .session_summaries
            .values()
            .map(|session| session.cwd.clone())
            .collect();
        cwds.push(self.workspace.project.clone());
        for cwd in cwds {
            if cwd.starts_with("remote://") {
                continue;
            }
            if let Some((dir, slug)) = pw::resolve_repo(std::path::Path::new(&cwd)) {
                if seen_slugs.insert(slug.clone()) {
                    repos.push((dir, slug));
                }
            }
        }
        if repos.is_empty() {
            return;
        }
        let root = self.mesh_root();
        let work = cx.background_executor().spawn(async move {
            let mut state = pw::load_state(&root);
            let mut fresh: Vec<pw::PrAlert> = Vec::new();
            for (dir, slug) in &repos {
                if let Some(snapshots) = pw::poll_repo(dir, slug) {
                    fresh.extend(pw::observe(&mut state, slug, &snapshots, now));
                }
            }
            if !fresh.is_empty() {
                let _ = pw::save_state(&root, &state);
            }
            fresh
        });
        cx.spawn(async move |this, cx| {
            let fresh = work.await;
            if fresh.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, _window, cx| {
                let root = this.mesh_root();
                for alert in &fresh {
                    // Related session = one whose checkout is on the PR branch.
                    let related = this
                        .session_summaries
                        .values()
                        .find(|session| {
                            monocode_core::session_groups::branch_of(std::path::Path::new(
                                &session.cwd,
                            ))
                            .is_some_and(|branch| branch == alert.branch)
                        })
                        .map(|session| (session.id, session.provider.clone()));
                    if let (Some((session_id, provider)), Some(view)) =
                        (related.clone(), this.attention.clone())
                    {
                        use monocode_core::pr_watch::AlertKind;
                        let kind = match alert.kind {
                            AlertKind::ChangesRequested | AlertKind::ChecksFailed => {
                                monocode_core::resilience::AttentionKind::Blocked
                            }
                            AlertKind::Closed => monocode_core::resilience::AttentionKind::Failed,
                            _ => monocode_core::resilience::AttentionKind::Finished,
                        };
                        view.update(cx, |view, cx| {
                            view.push_item(
                                monocode_core::resilience::AttentionItem {
                                    id: alert.id.clone(),
                                    kind,
                                    session_id,
                                    provider,
                                    title: format!(
                                        "PR {}#{}: {}",
                                        alert.repo, alert.number, alert.title
                                    ),
                                    detail: format!("{} — {}", alert.kind.label(), alert.branch),
                                    created_ms: alert.at_ms,
                                    read: false,
                                },
                                cx,
                            )
                        });
                    }
                    let notify_kind = match alert.kind {
                        pw::AlertKind::Merged
                        | pw::AlertKind::Approved
                        | pw::AlertKind::ChecksPassed => {
                            monocode_core::remote_control::NoteKind::Done
                        }
                        _ => monocode_core::remote_control::NoteKind::Blocked,
                    };
                    let _ = monocode_core::remote_control::queue_note(
                        &root,
                        notify_kind,
                        &format!(
                            "PR {}#{} {}: {}",
                            alert.repo,
                            alert.number,
                            alert.kind.label(),
                            alert.title
                        ),
                        related.as_ref().map(|(id, _)| *id),
                        false,
                    );
                }
                if let Some(view) = &this.project {
                    view.update(cx, |view, cx| view.pr_changed(cx));
                }
            });
        })
        .detach();
    }

    fn pr_cleanup(&mut self, slug: &str, branch: &str, alert_id: &str, cx: &mut Context<Self>) {
        let root = self.mesh_root();
        let dir = self
            .session_summaries
            .values()
            .filter_map(|session| {
                if session.cwd.starts_with("remote://") {
                    None
                } else {
                    monocode_core::pr_watch::resolve_repo(std::path::Path::new(&session.cwd))
                }
            })
            .find(|(_, found_slug)| found_slug == slug)
            .map(|(dir, _)| dir)
            .unwrap_or_else(|| std::path::PathBuf::from(self.workspace.project.clone()));
        let result = monocode_core::pr_watch::cleanup_branch(&dir, branch);
        let mut state = monocode_core::pr_watch::load_state(&root);
        monocode_core::pr_watch::dismiss(&mut state, alert_id);
        let _ = monocode_core::pr_watch::save_state(&root, &state);
        if let Some(view) = &self.project {
            view.update(cx, |view, cx| view.pr_changed(cx));
        }
        let message = match result {
            Ok(message) => format!("[PR cleanup] {message}"),
            Err(error) => format!("[PR cleanup] {error}"),
        };
        if let Some(id) = self.workspace.active {
            if let Some(view) = self.sessions.get(&id).cloned() {
                view.update(cx, |view, cx| view.enqueue_prompt_from_shell(message, cx));
            }
        }
    }

    /// Deliver queued mesh messages to live sessions (ack on success).
    /// Unresolved/offline targets stay pending for the next tick.
    pub(super) fn deliver_pending_mesh(&mut self, cx: &mut Context<Self>) {
        let root = self.mesh_root();
        let pending = monocode_core::mesh::pending(&root);
        if pending.is_empty() {
            return;
        }
        let directory = self.mesh_directory();
        let mut acked = Vec::new();
        for msg in pending {
            let targets =
                monocode_core::mesh::resolve_query(&msg.to_query, msg.from_session, &directory);
            let mut delivered = false;
            for target in targets {
                if let Some(view) = self.sessions.get(&target) {
                    let view = view.clone();
                    let text = format!(
                        "[Mesh message from {} (session {})] {}",
                        msg.from_label, msg.from_session, msg.text
                    );
                    view.update(cx, |view, cx| view.enqueue_prompt_from_shell(text, cx));
                    delivered = true;
                }
            }
            if delivered {
                acked.push(msg.id);
            }
        }
        if !acked.is_empty() {
            let _ = monocode_core::mesh::ack(&root, &acked);
        }
    }

    /// Arm the autopilot ticker lazily from render (throttled check);
    /// the loop itself re-reads settings each scan and idles while off.
    pub(super) fn arm_autopilot(&mut self, cx: &mut Context<Self>) {
        if self.autopilot_armed {
            return;
        }
        let now = monocode_core::time::now_ms() as i64;
        if now - self.autopilot_last_check_ms < 10_000 {
            return;
        }
        self.autopilot_last_check_ms = now;
        if !monocode_core::autopilot::load_settings(&self.mesh_root()).enabled {
            return;
        }
        self.autopilot_armed = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                let alive = this.update(cx, |this, cx| this.scan_autopilot(cx)).is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn scan_autopilot(&mut self, cx: &mut Context<Self>) {
        use monocode_core::autopilot::{self, Action};
        let root = self.mesh_root();
        let settings = autopilot::load_settings(&root);
        if !settings.enabled {
            return;
        }
        let now = monocode_core::time::now_ms() as i64;
        if now - self.autopilot_last_scan_ms < autopilot::SCAN_INTERVAL_MS {
            return;
        }
        self.autopilot_last_scan_ms = now;
        let health: Vec<autopilot::SessionHealth> = self
            .sessions
            .values()
            .map(|view| view.read(cx).autopilot_health(cx))
            .collect();
        for plan in autopilot::evaluate(&settings, &health, now) {
            let outcome = self.execute_autopilot_plan(&plan, cx);
            let action = match &plan.action {
                Action::CarryOn => "CarryOn",
                Action::InterruptCarryOn => "InterruptCarryOn",
                Action::SwitchAccount => "SwitchAccount",
                Action::ResumeAfterReset => "ResumeAfterReset",
                Action::RestartTerminal => "RestartTerminal",
                Action::AnswerRecommended(_) => "AnswerRecommended",
                Action::Escalate => "Escalate",
            };
            let _ = autopilot::log_decision(
                &root,
                &autopilot::Decision {
                    at_ms: now,
                    session_id: plan.session_id,
                    action: action.to_string(),
                    reason: plan.reason.clone(),
                    outcome,
                },
            );
        }
        // Hard-limit approvals: decline prompts crossing an ON switch.
        let ids: Vec<i64> = self.sessions.keys().cloned().collect();
        for id in ids {
            let Some(view) = self.sessions.get(&id).cloned() else {
                continue;
            };
            let Some((approval_id, text)) = view.read(cx).autopilot_pending_approval() else {
                continue;
            };
            if let Some(limit) = autopilot::crossed_hard_limit(&text, &settings.hard_limits) {
                view.update(cx, |view, cx| {
                    view.autopilot_decline_approval(&approval_id, cx)
                });
                let _ = autopilot::log_decision(
                    &root,
                    &autopilot::Decision {
                        at_ms: now,
                        session_id: id,
                        action: format!("DeclineHardLimit:{}", limit.id()),
                        reason: text.chars().take(160).collect(),
                        outcome: "denied".into(),
                    },
                );
            }
        }
        self.auto_assign_project_task(&settings, &health, now, cx);
    }

    fn scan_remote(&mut self, cx: &mut Context<Self>) {
        use monocode_core::remote_control::{self as rc, NoteKind};
        let root = self.mesh_root();
        if !rc::load_settings(&root).enabled {
            self.remote_waiting_prev.clear();
            return;
        }
        // An agent that starts waiting on the user pings their chat once.
        let ids: Vec<i64> = self.sessions.keys().cloned().collect();
        for id in ids {
            let Some(view) = self.sessions.get(&id).cloned() else {
                continue;
            };
            let health = view.read(cx).autopilot_health(cx);
            let waiting = if health.pending_question {
                "question"
            } else if view.read(cx).autopilot_pending_approval().is_some() {
                "approval"
            } else {
                ""
            };
            let prev = self
                .remote_waiting_prev
                .get(&id)
                .cloned()
                .unwrap_or_default();
            if waiting == prev {
                continue;
            }
            let title = self
                .session_summaries
                .get(&id)
                .map(|session| session.title.clone())
                .unwrap_or_else(|| format!("session #{id}"));
            if waiting == "question" {
                let prompt = view.read(cx).mobile_question(cx);
                let asks: Vec<String> = prompt["questions"]
                    .as_array()
                    .map(|questions| {
                        questions
                            .iter()
                            .filter_map(|question| question["prompt"].as_str())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let text = if asks.is_empty() {
                    format!("{title} is waiting for your answer in MonoCode")
                } else {
                    format!("{title} asks: {}", asks.join(" / "))
                };
                let _ = rc::queue_note(&root, NoteKind::Ask, &text, Some(id), false);
            } else if waiting == "approval" {
                let _ = rc::queue_note(
                    &root,
                    NoteKind::Blocked,
                    &format!(
                        "{title} is waiting for your approval in MonoCode (approvals stay in the app)"
                    ),
                    Some(id),
                    false,
                );
            }
            if waiting.is_empty() {
                self.remote_waiting_prev.remove(&id);
            } else {
                self.remote_waiting_prev.insert(id, waiting.to_string());
            }
        }
        self.remote_waiting_prev
            .retain(|id, _| self.sessions.contains_key(id));
        // Inbound commands from the user's chat bot.
        for cmd in rc::drain_inbox(&root).into_iter().take(10) {
            self.apply_remote_command(cmd, cx);
        }
        // Outbound notes: one delivery thread at a time (rate-limited inside).
        if !self.remote_delivering && !rc::pending_notes(&root).is_empty() {
            self.remote_delivering = true;
            let delivery_root = root.clone();
            let work = cx.background_executor().spawn(async move {
                let _ = rc::deliver_pending(&delivery_root);
            });
            cx.spawn(async move |this, cx| {
                let _ = work.await;
                let _ = this.update(cx, |this, _cx| {
                    this.remote_delivering = false;
                });
            })
            .detach();
        }
    }

    fn remote_summary_pairs(&self) -> Vec<(i64, String)> {
        self.session_summaries
            .values()
            .map(|session| (session.id, session.title.clone()))
            .collect()
    }

    fn remote_view(
        &mut self,
        id: i64,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Entity<crate::conversation::Conversation>> {
        if let Some(view) = self.sessions.get(&id) {
            return Some(view.clone());
        }
        let summary = self.session_summaries.get(&id)?.clone();
        self.add(summary, cx);
        self.sessions.get(&id).cloned()
    }

    fn apply_remote_command(
        &mut self,
        cmd: monocode_core::remote_control::Command,
        cx: &mut Context<Self>,
    ) {
        use monocode_core::remote_control as rc;
        let root = self.mesh_root();
        let kind = cmd.kind.clone();
        let target = cmd.target.clone().unwrap_or_default();
        let text_in = cmd.text.clone().unwrap_or_default();
        let (ok, text): (bool, String) = match kind.as_str() {
            "check" => {
                let mut ids: Vec<i64> = self.sessions.keys().cloned().collect();
                ids.sort_unstable();
                let mut lines: Vec<String> = Vec::new();
                for id in &ids {
                    let view = self.sessions[id].clone();
                    let health = view.read(cx).autopilot_health(cx);
                    let state = if health.pending_question {
                        "waiting: question"
                    } else if view.read(cx).autopilot_pending_approval().is_some() {
                        "waiting: your approval"
                    } else if health.busy {
                        "working"
                    } else {
                        "idle"
                    };
                    let title = self
                        .session_summaries
                        .get(id)
                        .map(|session| session.title.clone())
                        .unwrap_or_default();
                    lines.push(format!("#{id} {title} — {state}"));
                }
                let not_open = self.session_summaries.len().saturating_sub(ids.len());
                if not_open > 0 {
                    lines.push(format!(
                        "...{not_open} more sessions not open here (send <ref> still reaches them)"
                    ));
                }
                if lines.is_empty() {
                    lines.push("No sessions open in MonoCode right now.".to_string());
                }
                (true, monocode_core::response::limit(&lines.join("\n"), 4000).to_string())
            }
            "sessions" => {
                let mut pairs = self.remote_summary_pairs();
                pairs.sort_by_key(|(id, _)| *id);
                let mut lines: Vec<String> = pairs
                    .iter()
                    .take(60)
                    .map(|(id, title)| {
                        let open = if self.sessions.contains_key(id) {
                            " (open)"
                        } else {
                            ""
                        };
                        format!("#{id} {title}{open}")
                    })
                    .collect();
                if pairs.len() > 60 {
                    lines.push(format!("...{} more", pairs.len() - 60));
                }
                (true, lines.join("\n"))
            }
            "send" => match rc::match_session(&target, &self.remote_summary_pairs()) {
                Some(id) => match self.remote_view(id, cx) {
                    Some(view) => {
                        view.update(cx, |view, cx| {
                            view.enqueue_prompt_from_shell(
                                format!("[via your chat bot] {text_in}"),
                                cx,
                            )
                        });
                        (true, format!("sent to session #{id}"))
                    }
                    None => (false, format!("session #{id} could not be opened")),
                },
                None => (
                    false,
                    format!("no session matches '{target}' — try `sessions` for the list"),
                ),
            },
            "answer" => match rc::match_session(&target, &self.remote_summary_pairs()) {
                Some(id) => match self.remote_view(id, cx) {
                    Some(view) => {
                        match view.update(cx, |view, cx| view.remote_answer_question(&text_in, cx)) {
                            Ok(description) => {
                                (true, format!("answered session #{id}: {description}"))
                            }
                            Err(error) => {
                                view.update(cx, |view, cx| {
                                    view.enqueue_prompt_from_shell(
                                        format!("[via your chat bot] {text_in}"),
                                        cx,
                                    )
                                });
                                (
                                    true,
                                    format!(
                                        "session #{id} has no matching open question ({error}) — your words were sent as a message instead"
                                    ),
                                )
                            }
                        }
                    }
                    None => (false, format!("session #{id} could not be opened")),
                },
                None => (
                    false,
                    format!("no session matches '{target}' — try `sessions` for the list"),
                ),
            },
            "approve" => (
                false,
                "Permission approvals stay in MonoCode — nothing was approved. Open the app to approve.".to_string(),
            ),
            "read" => match rc::match_session(&target, &self.remote_summary_pairs()) {
                Some(id) => match self.remote_view(id, cx) {
                    Some(view) => {
                        let limit = cmd.limit.unwrap_or(10);
                        let mut out = view.read(cx).remote_transcript(cx, limit);
                        let prompt = view.read(cx).mobile_question(cx);
                        if !prompt.is_null() {
                            out.push_str("\n\nOpen question:");
                            if let Some(questions) = prompt["questions"].as_array() {
                                for question in questions {
                                    let ask = question["prompt"].as_str().unwrap_or_default();
                                    let options: Vec<&str> = question["options"]
                                        .as_array()
                                        .map(|options| {
                                            options
                                                .iter()
                                                .filter_map(|option| option["label"].as_str())
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    out.push_str(&format!("\n- {ask}"));
                                    if !options.is_empty() {
                                        out.push_str(&format!(" (options: {})", options.join(" | ")));
                                    }
                                }
                            }
                        }
                        if out.trim().is_empty() {
                            out = format!("session #{id} has no messages yet");
                        }
                        (true, monocode_core::response::limit(&out, 6000).to_string())
                    }
                    None => (false, format!("session #{id} could not be opened")),
                },
                None => (
                    false,
                    format!("no session matches '{target}' — try `sessions` for the list"),
                ),
            },
            "create" => {
                let provider = cmd
                    .provider
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| {
                        self.session_summaries
                            .values()
                            .max_by_key(|session| session.id)
                            .map(|session| session.provider.clone())
                    });
                let cwd = cmd.cwd.clone().unwrap_or_else(|| {
                    self.session_summaries
                        .values()
                        .max_by_key(|session| session.id)
                        .map(|session| session.cwd.clone())
                        .unwrap_or_default()
                });
                let kind_id = monocode_core::provider::Kind::from_id(
                    provider.as_deref().unwrap_or_default(),
                )
                .id()
                .to_string();
                let task = text_in.clone();
                let cmd_id = cmd.id.clone();
                let root2 = root.clone();
                let store = self.store.clone();
                let title = format!(
                    "Remote · {}",
                    task.chars().take(48).collect::<String>()
                );
                let work = cx.background_executor().spawn(async move {
                    let store = locked(&store)?;
                    let mut summary = store.create(&kind_id, &cwd)?;
                    summary.title = title.clone();
                    store.title(summary.id, &summary.title)?;
                    store.save_agent_settings(summary.id, &monocode_core::agent::Settings::default())?;
                    Ok::<_, String>(summary)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update_in(cx, |this, _window, cx| match result {
                        Ok(summary) => {
                            let id = summary.id;
                            this.add(summary, cx);
                            if let Some(view) = this.sessions.get(&id) {
                                let view = view.clone();
                                view.update(cx, |view, cx| {
                                    view.enqueue_prompt_from_shell(task.clone(), cx)
                                });
                            }
                            rc::append_reply(
                                &root2,
                                &cmd_id,
                                Some("create"),
                                true,
                                &format!("created session #{id} and sent the task"),
                            );
                        }
                        Err(error) => {
                            rc::append_reply(&root2, &cmd_id, Some("create"), false, &error);
                        }
                    });
                })
                .detach();
                (
                    true,
                    format!(
                        "creating a session for: {}",
                        monocode_core::response::limit(&text_in, 160)
                    ),
                )
            }
            other => (false, format!("unknown remote command kind '{other}'")),
        };
        rc::append_reply(&root, &cmd.id, Some(&kind), ok, &text);
    }

    fn execute_autopilot_plan(
        &mut self,
        plan: &monocode_core::autopilot::Planned,
        cx: &mut Context<Self>,
    ) -> String {
        use monocode_core::autopilot::Action;
        let Some(view) = self.sessions.get(&plan.session_id).cloned() else {
            return "session-gone".into();
        };
        match &plan.action {
            Action::CarryOn | Action::RestartTerminal => {
                view.update(cx, |view, cx| {
                    view.enqueue_prompt_from_shell(
                        "Continue the task you were working on — autopilot carry-on after your last turn stopped early.".into(),
                        cx,
                    )
                });
                "enqueued".into()
            }
            Action::ResumeAfterReset => {
                view.update(cx, |view, cx| {
                    view.enqueue_prompt_from_shell(
                        "Your usage limit has reset — continue the task you were working on."
                            .into(),
                        cx,
                    )
                });
                "enqueued".into()
            }
            Action::InterruptCarryOn => {
                view.update(cx, |view, cx| {
                    view.autopilot_interrupt_carry_on(
                        "Continue the task you were working on — autopilot interrupted a hung turn (no output for 8 minutes).".into(),
                        cx,
                    )
                });
                "interrupted+enqueued".into()
            }
            Action::SwitchAccount => {
                let switched = view.update(cx, |view, cx| view.autopilot_switch_account(cx));
                if switched {
                    view.update(cx, |view, cx| {
                        view.enqueue_prompt_from_shell(
                            "Switched to an account with usage room — continue the task you were working on.".into(),
                            cx,
                        )
                    });
                    "switched+enqueued".into()
                } else {
                    "no-account-available".into()
                }
            }
            Action::AnswerRecommended(answer) => {
                let answer = answer.clone();
                view.update(cx, |view, cx| view.enqueue_prompt_from_shell(answer, cx));
                "answered".into()
            }
            Action::Escalate => {
                let reason = plan.reason.clone();
                view.update(cx, |view, cx| view.autopilot_escalate(&reason, cx));
                "escalated".into()
            }
        }
    }

    /// Lend the browser tab to a session picked in the BrowserLend menu:
    /// the browser records the lease + security-log line, and the target
    /// conversation gets a message naming the tab and its claim owner.
    pub(super) fn lend_browser_to(
        &mut self,
        action: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(id) = action.parse::<i64>() else {
            return;
        };
        let Some(browser) = self.browser.clone() else {
            return;
        };
        let label = self.session_metadata(id, cx).display_title();
        let owner = format!("session:{id}");
        let (tab_title, tab_url) = browser.read(cx).lent_tab_info();
        browser.update(cx, |browser, cx| {
            browser.lend_to(owner.clone(), label.clone(), cx)
        });
        if let Some(view) = self.sessions.get(&id) {
            let view = view.clone();
            let message = format!(
                "Browser tab lent to this session: \"{tab_title}\" ({tab_url}). \
                 Drive it with Embedded Browser Use — claim the page with owner \
                 \"{owner}\" (your actions renew the lease). The user can take \
                 it back anytime."
            );
            view.update(cx, |view, cx| view.enqueue_prompt_from_shell(message, cx));
        }
        cx.notify();
    }

    pub(super) fn route_web_link(
        &mut self,
        action: &crate::web_links::Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lower = action.url.to_ascii_lowercase();
        if lower.starts_with("mailto:") {
            cx.open_url(&action.url);
            return;
        }
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return;
        }
        let Ok(url) = monocode_core::browser::address(&action.url) else {
            return;
        };
        if action.external {
            cx.open_url(&url);
            return;
        }
        self.open_browser(window, cx);
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.open_url(&url, true, cx));
        }
    }
    fn browser_context_target(
        &self,
        project: &str,
        cx: &App,
    ) -> Result<Entity<Conversation>, String> {
        let matches = |id: i64| {
            self.sessions
                .get(&id)
                .filter(|chat| chat.read(cx).execution_cwd() == project)
                .cloned()
        };
        if let Some(chat) = self
            .workspace
            .active
            .map(|id| self.workspace.session_for_pane(id))
            .and_then(matches)
        {
            return Ok(chat);
        }
        let browser_tab = self
            .workspace
            .view_pane(&TitleTab::App(AppView::Browser))
            .and_then(|pane| self.workspace.tab_of(pane))
            .or_else(|| self.workspace.active_tab());
        let mut sibling_cwd = None;
        if let Some(tab) = browser_tab {
            let leaves: Vec<i64> = self
                .workspace
                .layout(tab)
                .leaf_ids()
                .into_iter()
                .map(|id| self.workspace.session_for_pane(id))
                .collect();
            let preferred = [
                self.workspace.project_focus.get(project).copied(),
                self.workspace
                    .project_focus
                    .get(&self.workspace.project)
                    .copied(),
                Some(self.workspace.tab_focus(tab)),
            ];
            for id in preferred.into_iter().flatten() {
                if leaves.contains(&id)
                    && let Some(chat) = matches(id)
                {
                    return Ok(chat);
                }
            }
            for id in leaves {
                if let Some(chat) = matches(id) {
                    return Ok(chat);
                }
                if sibling_cwd.is_none()
                    && let Some(chat) = self.sessions.get(&id)
                {
                    sibling_cwd = Some(chat.read(cx).execution_cwd().to_owned());
                }
            }
        }
        for key in [project, self.workspace.project.as_str()] {
            if let Some(chat) = self
                .workspace
                .project_focus
                .get(key)
                .copied()
                .and_then(matches)
            {
                return Ok(chat);
            }
        }
        let name = |path: &str| {
            std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| path.to_owned())
        };
        if let Some(chat_cwd) = sibling_cwd {
            return Err(format!(
                "This browser is on \"{}\", while the chat beside it is in \"{}\".",
                name(project),
                name(&chat_cwd),
            ));
        }
        Err("Open a conversation in this browser project before sending its context.".into())
    }
    fn browser_context(
        &mut self,
        browser: Entity<crate::browser::Browser>,
        payload: String,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let project = browser.read(cx).project().to_owned();
        let session = match self.browser_context_target(&project, cx) {
            Ok(session) => session,
            Err(message) => {
                browser.update(cx, |view, cx| {
                    view.acknowledge_annotation(false, Some(message), cx)
                });
                return;
            }
        };
        let expected = match session.read(cx).external_context_attachments(cx) {
            Ok(paths) => paths,
            Err(e) => {
                browser.update(cx, |view, cx| {
                    view.acknowledge_annotation(false, Some(e), cx)
                });
                return;
            }
        };
        let mut all = expected.clone();
        for path in &paths {
            if !all.contains(path) {
                all.push(path.clone());
            }
        }
        let work = cx
            .background_executor()
            .spawn(async move { monocode_core::composer::validate_attachments(&all) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if browser.read(cx).project() != project {
                    return;
                }
                let result = result.and_then(|_| {
                    session.update(cx, |chat, cx| {
                        chat.accept_external_context(&project, &expected, &payload, paths, cx)
                    })
                });
                let success = result.is_ok();
                browser.update(cx, |view, cx| {
                    view.acknowledge_annotation(success, result.err(), cx)
                });
                if success {
                    let id = session.read(cx).summary.id;
                    this.open(id, window, cx);
                }
            });
        })
        .detach();
    }
    pub(super) fn app_view_open(&self) -> bool {
        self.active_app_view.is_some()
    }

    pub(super) fn app_view_label(&self) -> Option<&'static str> {
        self.active_app_view.map(|view| view.label())
    }

    pub(super) fn app_title_tab(
        &self,
        view: AppView,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let active = self.active_app_view == Some(view);
        let close = active || width >= TAB_CLOSE_MIN_WIDTH;
        div()
            .id(SharedString::from(format!(
                "app-title-tab-{}",
                view.label()
            )))
            .debug_selector(move || format!("app-title-tab-{}", view.label()))
            .group("app-title-tab")
            .role(Role::Tab)
            .aria_label(view.label())
            .aria_selected(active)
            .cursor_pointer()
            .w(px(width))
            .h(px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .relative()
            .child(
                title_tab_plate(active, false)
                    .text_color(content(if active { 1. } else { 0.5 }))
                    .w_full()
                    .min_w_0()
                    .when(close && width >= TAB_CLOSE_MIN_WIDTH, |d| d.pr_7())
                    .when(width < NARROW_TAB, |d| {
                        d.px(px(((width - TAB_TILE.w) / 2.).max(0.)))
                    })
                    .gap(px(TAB_TILE_GAP))
                    .group_hover("app-title-tab", |s| {
                        s.text_color(content(1.)).bg(title_tab_fill(active, true))
                    })
                    .child(mark_tile(
                        &TAB_TILE,
                        Face::Neutral,
                        icon(view.icon(), 14.).text_color(crate::tab_tile::tile_ink()),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(TITLE_TAB_TEXT_SIZE))
                            .child(view.label()),
                    ),
            )
            .when(close, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!(
                            "close-app-tab-{}",
                            view.label()
                        )))
                        .debug_selector(move || format!("close-app-tab-{}", view.label()))
                        .role(Role::Button)
                        .aria_label(format!("Close {}", view.label()))
                        .absolute()
                        .right_1()
                        .top(px(10.))
                        .size(px(20.))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.)
                        .group_hover("app-title-tab", |s| s.opacity(1.))
                        .hover(|s| s.bg(content(0.1)))
                        .child(icon("close", 12.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_title_tabs(&[TitleTab::App(view)], None, window, cx);
                        })),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, _, cx| {
                    this.start_tab_drag(TitleTab::App(view), event, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(
                        MenuTarget::AppTab(view),
                        Anchor::Point(event.position),
                        window,
                        cx,
                    )
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_title_tabs(&[TitleTab::App(view)], None, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if std::mem::take(&mut this.skip_tab_click) {
                    return;
                }
                this.open_title_tab(&TitleTab::App(view), window, cx);
            }))
    }
    /// Reads how many notes the store holds for the sidebar's Notes row.
    pub(super) fn load_note_count(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.list_notes().map(|notes| notes.len()) });
        cx.spawn(async move |this, cx| {
            let Ok(count) = work.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.note_count != Some(count) {
                    this.note_count = Some(count);
                    this.notify_sidebar(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn leave_app_views(&mut self, cx: &mut Context<Self>) {
        if self.active_app_view == Some(AppView::Browser)
            && let Some(browser) = &self.browser
        {
            browser.update(cx, |view, cx| view.set_visible(false, cx));
        }
        if self.active_app_view == Some(AppView::ComputerUse)
            && let Some(view) = &self.computer_use
        {
            view.update(cx, |view, cx| view.set_visible(false, cx));
        }
        if self.active_app_view == Some(AppView::Notes)
            && let Some(notes) = &self.notes
        {
            notes.update(cx, |notes, cx| notes.flush(cx));
        }
        self.active_app_view = None;
        self.invalidate_chrome(cx);
    }

    pub(super) fn close_app_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_app_view.is_none()
            && let Some(pane) = self
                .workspace
                .active
                .filter(|p| matches!(self.workspace.mono_panes.get(p), Some(TitleTab::App(_))))
        {
            self.close_pane(pane, window, cx);
            return;
        }
        self.leave_app_views(cx);
        if self.workspace.active.is_none() {
            let previous = self
                .workspace
                .project_focus
                .get(&self.workspace.project)
                .copied()
                .filter(|id| self.workspace.tab_of(*id).is_some());
            if let Some(id) = previous {
                self.activate_session(id, window, cx);
            }
        }
        self.ensure_project_session(window, cx);
        self.update_chat_visibility(cx);
        self.sync_right_panel(cx);
        self.focus_active(window, cx);
        if let Some(tab) = self.active_title_tab(cx) {
            self.remember_title_tab(tab);
        }
        self.persist(cx);
        cx.notify();
    }

    /// Watches for agents asking to use the browser or Computer Use, and asks
    /// the user. Nothing is granted until the user answers Allow.
    pub(crate) fn watch_access_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(700))
                    .await;
                let Ok(root) = this.update(cx, |this, _| {
                    locked(&this.store).map(|store| store.discovery_data_dir())
                }) else {
                    break;
                };
                let Ok(root) = root else { continue };
                let scan = root.clone();
                let open = cx
                    .background_executor()
                    .spawn(async move { monocode_core::access_request::pending(&scan) })
                    .await;
                if open.is_empty() {
                    continue;
                }
                if this
                    .update_in(cx, |this, window, cx| {
                        this.present_access_request(root, open, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Keeps public model facts and prices current. Usage costs and the model
    /// pickers read these rates, so a stale cache would misprice new usage.
    /// The refresh is a no-op while the cache is under six hours old, and a
    /// failed fetch keeps the last good copy.
    pub(crate) fn watch_model_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let path = crate::data_dir().join("model-metadata.json");
            let warm = path.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = monocode_core::catalog::online::load_cached(&warm);
                })
                .await;
            cx.background_executor()
                .timer(std::time::Duration::from_secs(30))
                .await;
            loop {
                let target = path.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = monocode_core::catalog::online::refresh(&target, false);
                    })
                    .await;
                if this.update(cx, |_, _| ()).is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2 * 60 * 60))
                    .await;
            }
        })
        .detach();
    }

    /// Keeps the stored usage current in the background. Scans resume from saved
    /// file offsets, so each pass reads only what changed since the last one and
    /// the Usage page can open on stored data without scanning first.
    pub(crate) fn watch_usage_ledger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            // Leave start-up alone: the first pass can read a lot of history.
            cx.background_executor()
                .timer(std::time::Duration::from_secs(20))
                .await;
            loop {
                let Ok(setup) = this.update(cx, |this, _| {
                    locked(&this.store).ok().map(|store| {
                        (
                            store.discovery_data_dir().join("usage-history.sqlite"),
                            monocode_core::session_discovery::default_sources(&store)
                                .unwrap_or_default(),
                        )
                    })
                }) else {
                    break;
                };
                if let Some((path, sources)) = setup
                    && !sources.is_empty()
                {
                    cx.background_executor()
                        .spawn(async move {
                            let cancel = std::sync::atomic::AtomicBool::new(false);
                            monocode_core::usage_import::refresh(&path, &sources, &cancel);
                        })
                        .await;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(300))
                    .await;
            }
        })
        .detach();
    }

    fn present_access_request(
        &mut self,
        root: std::path::PathBuf,
        open: Vec<monocode_core::access_request::Request>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use monocode_core::access_request::BROWSER;
        if self.access_prompt_open {
            return;
        }
        let Some(request) = open
            .into_iter()
            .find(|request| !self.access_seen.contains(&request.id))
        else {
            return;
        };
        if self.access_seen.len() > 256 {
            self.access_seen.clear();
        }
        self.access_seen.insert(request.id.clone());
        self.access_prompt_open = true;
        let folder = std::path::Path::new(&request.cwd)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| request.cwd.clone());
        let (title, scope) = if request.kind == BROWSER {
            (
                "Let an agent use the browser?",
                "It can read and operate pages in this worktree’s embedded Browser pane, including its open tabs and sign-ins. You can take control or stop it at any time."
                    .to_owned(),
            )
        } else if matches!(
            request.target.trim().to_lowercase().as_str(),
            "" | "full" | "desktop" | "all"
        ) {
            (
                "Let an agent control your whole computer?",
                "It can see and operate every desktop app, not one chosen app. Stop revokes it at once."
                    .to_owned(),
            )
        } else {
            (
                "Let an agent control an app?",
                format!(
                    "It asks for control of \"{}\" only. Stop revokes it at once.",
                    request.target
                ),
            )
        };
        let reason = if request.reason.is_empty() {
            "No reason given.".to_owned()
        } else {
            format!("Reason: {}", request.reason)
        };
        let detail =
            format!("An agent working in \"{folder}\" asks for access.\n\n{reason}\n\n{scope}");
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            title,
            Some(&detail),
            &["Allow", "Deny"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.access_prompt_open = false;
                // Anything but an explicit Allow, including dismissal, denies.
                let allowed = matches!(answer, Ok(0));
                this.answer_access_request(&root, &request, allowed, window, cx);
            });
        })
        .detach();
    }

    fn answer_access_request(
        &mut self,
        root: &std::path::Path,
        request: &monocode_core::access_request::Request,
        allowed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use monocode_core::access_request::{BROWSER, respond};
        if !allowed {
            let _ = respond(root, &request.id, false, "The user rejected the request");
            return;
        }
        if request.kind == BROWSER {
            let result = (|| {
                let profile = std::path::Path::new(&request.profile);
                let cwd = self
                    .sessions
                    .values()
                    .map(|chat| chat.read(cx).execution_cwd().to_owned())
                    .chain(std::iter::once(self.workspace.project.clone()))
                    .find(|cwd| monocode_core::browser::project_directory(root, cwd) == profile)
                    .ok_or("Start a new turn to get this worktree’s browser profile")?;
                self.open_browser_project(cwd.clone(), window, cx);
                let browser = self.browser.clone().ok_or("Browser pane could not open")?;
                browser.update(cx, |browser, cx| {
                    browser.set_project(cwd, cx);
                    browser.allow_agent_access(cx)
                })
            })();
            let _ = match result {
                Ok(()) => respond(
                    root,
                    &request.id,
                    true,
                    "Browser access is on for this worktree. Run browser tabs with the supplied profile path.",
                ),
                Err(error) => respond(root, &request.id, false, &error),
            };
        } else {
            self.open_computer_use(window, cx);
            if let Some(manager) = self.computer_use.clone() {
                let (id, target) = (request.id.clone(), request.target.clone());
                manager.update(cx, |view, cx| view.approve_agent_request(id, target, cx));
            } else {
                let _ = respond(root, &request.id, false, "Computer Use could not open");
            }
        }
    }

    fn prepare_app_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view_inner(true, window, cx);
    }

    /// Tool panes (Browser, Computer Use) open beside the current surface:
    /// they must not close the Monos manager, whose active Mono is remembered
    /// state (a Mono PR card opening its browser used to forget it).
    fn prepare_tool_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view_inner(false, window, cx);
    }

    fn prepare_app_view_inner(
        &mut self,
        close_monos: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_app_search(cx);
        self.close_preview(cx);
        self.close_menu(cx);
        if self.settings.is_some() {
            self.close_settings(window, cx);
        }
        if close_monos {
            if let Some(monos) = self.monos.clone() {
                monos.update(cx, |monos, cx| monos.close(cx));
            }
        }
        self.navigation_revision += 1;
        self.review_focused = false;
        self.pending_composer_focus = None;
    }

    fn show_app_view(&mut self, view: AppView, window: &mut Window, cx: &mut Context<Self>) {
        if Self::is_background_tool(view) {
            self.show_tool_pane(view, window, cx);
            return;
        }
        if let Some(pane) = self.workspace.view_pane(&TitleTab::App(view)) {
            self.open_view_pane(pane, window, cx);
            return;
        }
        if self.active_app_view != Some(view) {
            self.leave_app_views(cx);
        }
        self.active_app_view = Some(view);
        if view == AppView::Browser
            && let Some(browser) = &self.browser
        {
            browser.update(cx, |view, cx| view.set_visible(true, cx));
        }
        if view == AppView::ComputerUse
            && let Some(view) = &self.computer_use
        {
            view.update(cx, |view, cx| view.set_visible(true, cx));
        }
        self.remember_title_tab(TitleTab::App(view));
        self.reveal_active_tab(cx);
        self.update_chat_visibility(cx);
        self.sync_right_panel(cx);
        self.invalidate_chrome(cx);
        self.focus_app_view(window, cx);
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn app_view_body(&self) -> Option<AnyElement> {
        self.body_for_app_view(self.active_app_view?)
    }
    pub(super) fn body_for_app_view(&self, view: AppView) -> Option<AnyElement> {
        match view {
            AppView::Notes => self.notes.clone().map(IntoElement::into_any_element),
            AppView::Project => self.project.clone().map(IntoElement::into_any_element),
            AppView::Graphify => self.graphify.clone().map(IntoElement::into_any_element),
            AppView::Attention => self.attention.clone().map(IntoElement::into_any_element),
            AppView::Inbox => self.inbox.clone().map(IntoElement::into_any_element),
            AppView::Automations => self.automations.clone().map(IntoElement::into_any_element),
            AppView::Usage => self
                .usage_dashboard
                .clone()
                .map(IntoElement::into_any_element),
            AppView::Limits => self
                .limits_dashboard
                .clone()
                .map(IntoElement::into_any_element),
            AppView::ProviderLimits => self
                .limits_dashboard
                .clone()
                .map(IntoElement::into_any_element),
            AppView::ComputerUse => self.computer_use.clone().map(IntoElement::into_any_element),
            AppView::Browser => self.browser.clone().map(IntoElement::into_any_element),
            AppView::Kanban => self.kanban.clone().map(IntoElement::into_any_element),
            AppView::Monitor => self.monitor.clone().map(IntoElement::into_any_element),
            AppView::TaskBoard => self.task_board.clone().map(IntoElement::into_any_element),
            AppView::Annotate => self.annotate.clone().map(IntoElement::into_any_element),
        }
    }

    pub(super) fn focus_app_view(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.active_app_view else {
            return false;
        };
        self.focus_named_app_view(view, window, cx)
    }
    pub(super) fn focus_named_app_view(
        &self,
        view: AppView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let focus = match Some(view) {
            Some(AppView::Notes) => self.notes.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Project) => self.project.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Graphify) => self.graphify.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Attention) => self.attention.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Inbox) => self.inbox.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Automations) => {
                self.automations.as_ref().map(|view| view.focus_handle(cx))
            }
            Some(AppView::Usage) => self
                .usage_dashboard
                .as_ref()
                .map(|view| view.focus_handle(cx)),
            Some(AppView::Limits) => self
                .limits_dashboard
                .as_ref()
                .map(|view| view.focus_handle(cx)),
            Some(AppView::ProviderLimits) => self
                .limits_dashboard
                .as_ref()
                .map(|view| view.focus_handle(cx)),
            Some(AppView::ComputerUse) => {
                self.computer_use.as_ref().map(|view| view.focus_handle(cx))
            }
            Some(AppView::Browser) => self.browser.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Kanban) => self.kanban.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Monitor) => self.monitor.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::TaskBoard) => self.task_board.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Annotate) => self.annotate.as_ref().map(|view| view.focus_handle(cx)),
            None => return false,
        };
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        true
    }

    pub(super) fn open_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        if self.notes.is_none() {
            let view = cx.new(|cx| notes::Notes::new(self.store.clone(), cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &notes::Event, window, cx| match event {
                    notes::Event::Close => this.close_app_view(window, cx),
                    notes::Event::OpenSource(id) => this.open(*id, window, cx),
                    notes::Event::AddToChat(note) => this.note_to_chat(note.clone(), window, cx),
                },
            ));
            self.app_view_events
                .push(cx.observe(&view, |this, notes, cx| {
                    if let Some(count) = notes.read(cx).count()
                        && this.note_count != Some(count)
                    {
                        this.note_count = Some(count);
                        this.notify_sidebar(cx);
                    }
                }));
            self.notes = Some(view);
        }
        if let Some(notes) = &self.notes {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            notes.update(cx, |notes, cx| {
                notes.set_appearances(self.workspace.project_appearance.clone(), cx);
                notes.set_context(cwd, projects, cx);
                notes.refresh(cx);
            });
        }
        self.show_app_view(AppView::Notes, window, cx);
    }

    /// `/captain <goal>`: spawn a coordinator session on the sender's
    /// provider/model, seed it with the orchestration prompt + roster,
    /// and activate it. The coordinator dispatches via plan_create /
    /// delegate_task / message_agent from its own turn.
    pub(super) fn start_captain_session(
        &mut self,
        request: crate::conversation::CaptainRequested,
        cx: &mut Context<Self>,
    ) {
        let cwd = request.cwd.clone();
        let kind = monocode_core::provider::Kind::from_id(&request.provider);
        let settings = monocode_core::agent::Settings {
            model: request.model.clone(),
            ..Default::default()
        };
        let store = self.store.clone();
        let goal = request.goal.clone();
        let goal_for_prompt = goal.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let mut summary = store.create(kind.id(), &cwd)?;
            summary.title = format!("Captain · {}", goal.chars().take(48).collect::<String>());
            store.title(summary.id, &summary.title)?;
            store.save_agent_settings(summary.id, &settings)?;
            Ok::<_, String>(summary)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(summary) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    let roster: Vec<(i64, String, String)> = this
                        .session_summaries
                        .values()
                        .filter(|s| s.id != id)
                        .map(|s| (s.id, s.title.clone(), s.provider.clone()))
                        .collect();
                    let prompt = monocode_core::orchestrate::coordinator_prompt(
                        &goal_for_prompt,
                        id,
                        &roster,
                    );
                    if let Some(view) = this.sessions.get(&id) {
                        let view = view.clone();
                        view.update(cx, |view, cx| view.enqueue_prompt_from_shell(prompt, cx));
                    }
                    this.activate_session(id, window, cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_background_inbox(window, cx);
        if let Some(inbox) = &self.inbox {
            inbox.update(cx, |inbox, cx| inbox.refresh(cx));
        }
        self.show_app_view(AppView::Inbox, window, cx);
    }

    pub(super) fn open_kanban(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_kanban(window, cx);
        if let Some(view) = &self.kanban {
            let projects = self.workspace.projects.clone();
            view.update(cx, |view, cx| view.set_projects(projects, cx));
        }
        self.show_app_view(AppView::Kanban, window, cx);
    }

    pub(super) fn ensure_kanban(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.kanban.is_none() {
            let view = cx.new(|cx| kanban::Kanban::new(cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &kanban::Event, window, cx| match event {
                    kanban::Event::Close => this.close_app_view(window, cx),
                    kanban::Event::OpenBead { project, id } => {
                        this.open_inbox(window, cx);
                        if let Some(inbox) = &this.inbox {
                            let project = project.clone();
                            let id = id.clone();
                            inbox.update(cx, |inbox, cx| inbox.open_bead(&project, &id, cx));
                        }
                    }
                },
            ));
            self.kanban = Some(view);
        }
    }

    pub(super) fn open_annotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_annotate(window, cx);
        self.show_app_view(AppView::Annotate, window, cx);
    }

    pub(super) fn ensure_annotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotate.is_none() {
            let view = cx.new(|cx| annotate::AnnotateView::new(cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &annotate::Event, window, cx| match event {
                    annotate::Event::Close => this.close_app_view(window, cx),
                    annotate::Event::SendToAgent(payload) => {
                        if let Some(id) = this.workspace.active {
                            if let Some(view) = this.sessions.get(&id) {
                                let view = view.clone();
                                let payload = payload.clone();
                                view.update(cx, |view, cx| {
                                    view.enqueue_prompt_from_shell(payload, cx)
                                });
                            }
                        }
                    }
                },
            ));
            self.annotate = Some(view);
        }
        let project = std::path::PathBuf::from(self.workspace.project.clone());
        if let Some(view) = &self.annotate {
            view.update(cx, |view, cx| view.set_project(project, cx));
        }
    }

    pub(super) fn open_task_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_task_board(window, cx);
        if let Some(view) = &self.task_board {
            view.update(cx, |view, cx| view.reload(cx));
        }
        self.show_app_view(AppView::TaskBoard, window, cx);
    }

    pub(super) fn ensure_task_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.task_board.is_none() {
            let root = self.mesh_root();
            let view = cx.new(|cx| task_board::TaskBoard::new(root, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &task_board::Event, window, cx| match event {
                    task_board::Event::Close => this.close_app_view(window, cx),
                    task_board::Event::Mark {
                        plan_id,
                        task_id,
                        success,
                    } => {
                        let plan_id = plan_id.clone();
                        let task_id = task_id.clone();
                        let success = *success;
                        this.board_mark_plan_task(&plan_id, &task_id, success, cx);
                        if let Some(view) = &this.task_board {
                            view.update(cx, |view, cx| view.reload(cx));
                        }
                    }
                    task_board::Event::Run { plan_id } => {
                        let plan_id = plan_id.clone();
                        this.board_dispatch_plan(&plan_id, cx);
                        if let Some(view) = &this.task_board {
                            view.update(cx, |view, cx| view.reload(cx));
                        }
                    }
                },
            ));
            self.task_board = Some(view);
        }
    }

    fn save_workspace_snapshot(&mut self, name: &str, cx: &mut Context<Self>) {
        let root = self.mesh_root();
        let project = self.workspace.project.clone();
        let mut sessions: Vec<monocode_core::workspaces::WorkspaceSession> = self
            .session_summaries
            .values()
            .filter(|session| session.cwd == project)
            .map(|session| monocode_core::workspaces::WorkspaceSession {
                provider: session.provider.clone(),
                title: session.title.clone(),
                cwd: session.cwd.clone(),
                provider_id: session.provider_id.clone(),
            })
            .collect();
        sessions.sort_by(|a, b| a.title.cmp(&b.title));
        let workspace = monocode_core::workspaces::Workspace {
            name: name.to_string(),
            project,
            sessions,
            created_at: monocode_core::time::now_ms() as i64,
        };
        let _ = monocode_core::workspaces::save_workspace(&root, workspace);
        if let Some(view) = &self.project {
            view.update(cx, |view, cx| view.ws_changed(cx));
        }
    }

    fn load_workspace_saved(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.mesh_root();
        let state = monocode_core::workspaces::load(&root);
        let Some(workspace) = monocode_core::workspaces::find(&state, name).cloned() else {
            return;
        };
        let mut first: Option<i64> = None;
        let mut missing: Vec<monocode_core::workspaces::WorkspaceSession> = Vec::new();
        for saved in &workspace.sessions {
            let existing = self.session_summaries.values().find(|session| {
                session.provider == saved.provider
                    && saved.provider_id.is_some()
                    && session.provider_id.as_deref() == saved.provider_id.as_deref()
            });
            match existing {
                Some(session) => {
                    let id = session.id;
                    if !self.sessions.contains_key(&id) {
                        let summary = session.clone();
                        self.add(summary, cx);
                    }
                    if first.is_none() {
                        first = Some(id);
                    }
                }
                None => missing.push(saved.clone()),
            }
        }
        if let Some(id) = first {
            self.open(id, window, cx);
        }
        if missing.is_empty() {
            return;
        }
        let store = self.store.clone();
        let opened_first = first;
        cx.spawn(async move |this, cx| {
            let mut created_first = opened_first;
            for saved in missing {
                let kind = monocode_core::provider::Kind::from_id(&saved.provider);
                let cwd = saved.cwd.clone();
                let title = saved.title.clone();
                let provider_id = saved.provider_id.clone();
                let task_store = store.clone();
                let work = cx.background_executor().spawn(async move {
                    let store = locked(&task_store)?;
                    let mut summary = store.create(kind.id(), &cwd)?;
                    if !title.is_empty() {
                        summary.title = title.clone();
                        store.title(summary.id, &title)?;
                    }
                    if let Some(provider_id) = &provider_id {
                        store.provider_id(summary.id, provider_id)?;
                    }
                    Ok::<_, String>(summary)
                });
                let result = work.await;
                let _ = this.update_in(cx, |this, _window, cx| {
                    if let Ok(summary) = result {
                        let id = summary.id;
                        this.add(summary, cx);
                        if created_first.is_none() {
                            created_first = Some(id);
                        }
                    }
                });
            }
            if opened_first.is_none() {
                if let Some(id) = created_first {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.open(id, window, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Task Board execution: route through the plan's coordinator session
    /// when it has one (so the Captain sees progress); standalone plans
    /// (coordinator 0) only support manual marks.
    fn board_plan_coordinator(&mut self, plan_id: &str, cx: &mut Context<Self>) -> Option<i64> {
        let root = self.mesh_root();
        let plans = monocode_core::orchestrate::load_plans(&root);
        let plan = plans.iter().find(|plan| plan.id == plan_id)?;
        let coordinator = plan.coordinator_session;
        if coordinator == 0 {
            return None;
        }
        if !self.sessions.contains_key(&coordinator) {
            if let Some(summary) = self.session_summaries.get(&coordinator).cloned() {
                self.add(summary, cx);
            }
        }
        self.sessions
            .contains_key(&coordinator)
            .then_some(coordinator)
    }

    fn board_mark_plan_task(
        &mut self,
        plan_id: &str,
        task_id: &str,
        success: bool,
        cx: &mut Context<Self>,
    ) {
        match self.board_plan_coordinator(plan_id, cx) {
            Some(coordinator) => {
                if let Some(view) = self.sessions.get(&coordinator).cloned() {
                    view.update(cx, |view, cx| {
                        view.board_mark_plan_task(plan_id, task_id, success, cx)
                    });
                }
            }
            None => {
                // No coordinator to dispatch through: mark directly.
                let root = self.mesh_root();
                let mut plans = monocode_core::orchestrate::load_plans(&root);
                if let Some(plan) = plans.iter_mut().find(|plan| plan.id == plan_id) {
                    plan.complete(
                        task_id,
                        success,
                        Some(if success {
                            "done from Task Board".to_string()
                        } else {
                            "failed from Task Board".to_string()
                        }),
                    );
                    let plan = plan.clone();
                    let _ = monocode_core::orchestrate::update_plan(&root, &plan);
                }
            }
        }
    }

    fn board_dispatch_plan(&mut self, plan_id: &str, cx: &mut Context<Self>) {
        if let Some(coordinator) = self.board_plan_coordinator(plan_id, cx) {
            if let Some(view) = self.sessions.get(&coordinator).cloned() {
                view.update(cx, |view, cx| view.board_dispatch_plan(plan_id, cx));
            }
        }
    }

    /// Project floating window: per-project tasks; select a task to
    /// delegate it to a worker or assign it to a session. Toggles.
    pub(super) fn open_project_float(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.project_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return;
        }
        // Ghostex placement pattern: restore per-screen saved frame/dock,
        // else float near the right edge a little below middle.
        let root = self.mesh_root();
        let state = monocode_core::float_state::load(&root);
        let (disp_w, disp_h, disp_key) = match cx.primary_display() {
            Some(display) => {
                let size = display.bounds().size;
                let key = display
                    .uuid()
                    .map(|uuid| uuid.to_string())
                    .unwrap_or_else(|_| format!("{:?}", display.id()));
                (f32::from(size.width), f32::from(size.height), key)
            }
            None => (1920., 1080., "primary".to_string()),
        };
        use monocode_core::float_state::{DockEdge, TAB_HEIGHT, TAB_WIDTH};
        let placement = state.placements.get(&disp_key).copied();
        let (layout, mut frame) = match placement.and_then(|placement| placement.dock) {
            Some(edge) => {
                let x = match edge {
                    DockEdge::Left => 0.,
                    DockEdge::Right => disp_w - TAB_WIDTH,
                };
                let y = placement
                    .map(|placement| placement.y)
                    .unwrap_or(disp_h * 0.5);
                (
                    project_float::FloatLayout::Docked(edge),
                    (x, y, TAB_WIDTH, TAB_HEIGHT),
                )
            }
            None => {
                let saved = state
                    .frame
                    .as_ref()
                    .filter(|frame| frame.display == disp_key);
                let frame = match saved {
                    Some(frame) => (
                        frame.x,
                        frame.y,
                        frame.width.max(340.),
                        frame.height.max(280.),
                    ),
                    None => (disp_w - 680. - 72., (disp_h - 600.) * 0.62, 680., 600.),
                };
                (project_float::FloatLayout::Floating, frame)
            }
        };
        let (x, y) = monocode_core::float_state::clamp_origin(
            (frame.0, frame.1),
            (frame.2, frame.3),
            (0., 0., disp_w, disp_h),
        );
        frame.0 = x;
        frame.1 = y;
        let bounds = gpui::Bounds::new(
            gpui::point(px(frame.0), px(frame.1)),
            gpui::size(px(frame.2), px(frame.3)),
        );
        let opened = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                kind: gpui::WindowKind::PopUp,
                titlebar: None,
                is_resizable: false,
                is_minimizable: false,
                focus: true,
                app_id: Some("dev.usemono.project-float".into()),
                ..Default::default()
            },
            move |window, cx| {
                #[cfg(all(target_os = "macos", not(test)))]
                crate::traffic_lights::floating_panel(window, false);
                cx.new(|cx| project_float::ProjectFloat::new(cx))
            },
        );
        let Ok(handle) = opened else { return };
        self.project_window = Some(handle);
        if let Ok(view) = handle.update(cx, |_, _, cx| cx.entity()) {
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &project_float::Event, window, cx| match event {
                    project_float::Event::StartCloud => {
                        this.open_remote_project(window, cx);
                    }
                    project_float::Event::Close => {
                        if let Some(handle) = this.project_window.take() {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        }
                    }
                    project_float::Event::AddTask(title) => {
                        let title = title.clone();
                        let root = std::path::PathBuf::from(this.workspace.project.clone());
                        let _ = monocode_core::beads::add(&root, &title, 2, &[]);
                        this.float_seed(cx);
                    }
                    project_float::Event::DelegateAll => {
                        this.float_delegate_all(cx);
                        this.float_seed(cx);
                    }
                    project_float::Event::Delegate(task) => {
                        let task = task.clone();
                        this.float_delegate(task, cx);
                        this.float_seed(cx);
                    }
                    project_float::Event::Assign { session_id, task } => {
                        let session_id = *session_id;
                        let task = task.clone();
                        this.float_assign(session_id, task, cx);
                        this.float_seed(cx);
                    }
                    project_float::Event::MarkDone(task) => {
                        let task = task.clone();
                        this.float_mark_done(task, cx);
                        this.float_seed(cx);
                    }
                },
            ));
        }
        self.float_open_seed(layout, cx);
    }

    fn float_sessions_snapshot(&self) -> Vec<(i64, String)> {
        let project_str = self.workspace.project.clone();
        let mut ranked: Vec<(i64, String, bool)> = self
            .session_summaries
            .values()
            .map(|session| {
                (
                    session.id,
                    session.title.clone(),
                    session.cwd == project_str,
                )
            })
            .collect();
        ranked.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));
        ranked
            .into_iter()
            .take(12)
            .map(|(id, title, _)| (id, title))
            .collect()
    }

    fn float_open_seed(&mut self, layout: project_float::FloatLayout, cx: &mut Context<Self>) {
        let project = std::path::PathBuf::from(self.workspace.project.clone());
        let root = self.mesh_root();
        let sessions = self.float_sessions_snapshot();
        if let Some(handle) = &self.project_window {
            let _ = handle.update(cx, |view, _, cx| {
                view.set_project(project.clone(), root.clone(), sessions.clone(), layout, cx)
            });
        }
    }

    fn float_seed(&mut self, cx: &mut Context<Self>) {
        let sessions = self.float_sessions_snapshot();
        if let Some(handle) = &self.project_window {
            let _ = handle.update(cx, |view, _, cx| {
                view.refresh_sessions(sessions.clone(), cx)
            });
        }
    }

    fn float_target_session(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Entity<crate::conversation::Conversation>> {
        let active = self
            .workspace
            .active
            .filter(|id| self.sessions.contains_key(id));
        let loaded = self
            .sessions
            .keys()
            .find(|id| {
                self.session_summaries
                    .get(*id)
                    .is_some_and(|session| session.cwd == self.workspace.project)
            })
            .cloned();
        let target = active.or(loaded).or_else(|| {
            let summary = self
                .session_summaries
                .values()
                .filter(|session| session.cwd == self.workspace.project)
                .max_by_key(|session| session.id)
                .cloned()?;
            let id = summary.id;
            self.add(summary, cx);
            Some(id)
        });
        target.and_then(|id| self.sessions.get(&id).cloned())
    }

    fn float_move_todo(&self, lane_ix: usize, line: usize, done: bool) {
        let root = std::path::PathBuf::from(self.workspace.project.clone());
        let todo_path = root.join("TODO.md");
        let Ok(text) = std::fs::read_to_string(&todo_path) else {
            return;
        };
        let board = monocode_core::todo_board::parse(&text);
        let target = if done {
            board.done_lane()
        } else {
            board.lanes.iter().position(|lane| {
                let title = lane.title.to_lowercase();
                title.contains("progress")
                    || title.contains("doing")
                    || title.contains("active")
                    || title.contains("wip")
            })
        };
        let Some(target) = target else { return };
        if !done && target == lane_ix {
            return;
        }
        if let Some(lane) = board.lanes.get(target).cloned() {
            if let Ok(updated) = monocode_core::todo_board::move_card(&text, line, &lane, &board) {
                let _ = std::fs::write(&todo_path, updated);
            }
        }
    }

    fn float_mark_started(&self, task: &project_float::FloatTask) {
        let root = std::path::PathBuf::from(self.workspace.project.clone());
        match &task.task_ref {
            project_float::TaskRef::Bead { id } => {
                let _ = monocode_core::beads::set_status(
                    &root,
                    id,
                    monocode_core::beads::BeadStatus::InProgress,
                );
            }
            project_float::TaskRef::Todo { lane, line } => {
                self.float_move_todo(*lane, *line, false)
            }
            project_float::TaskRef::Plan { .. } => {}
        }
    }

    /// Delegate every open task in this project at once: beads/TODO go
    /// to fresh workers from the active session; plan tasks dispatch
    /// through their coordinator.
    fn float_delegate_all(&mut self, cx: &mut Context<Self>) {
        let root = std::path::PathBuf::from(self.workspace.project.clone());
        let plans_root = self.mesh_root();
        let tasks = project_float::load_tasks(&root, &plans_root);
        for task in tasks {
            if task.group == 1 {
                self.float_delegate(task, cx);
            }
        }
    }

    fn float_delegate(&mut self, task: project_float::FloatTask, cx: &mut Context<Self>) {
        if let project_float::TaskRef::Plan { plan_id, .. } = &task.task_ref {
            // Plan tasks run through their coordinator (step dispatch).
            self.board_dispatch_plan(&plan_id.clone(), cx);
            return;
        }
        if let Some(view) = self.float_target_session(cx) {
            let brief = task.brief.clone();
            view.update(cx, |view, cx| view.float_delegate_task(brief, cx));
            self.float_mark_started(&task);
        }
    }

    fn float_assign(
        &mut self,
        session_id: i64,
        task: project_float::FloatTask,
        cx: &mut Context<Self>,
    ) {
        if !self.sessions.contains_key(&session_id) {
            if let Some(summary) = self.session_summaries.get(&session_id).cloned() {
                self.add(summary, cx);
            }
        }
        if let Some(view) = self.sessions.get(&session_id).cloned() {
            let project = self.workspace.project.clone();
            let brief = format!(
                "[Project task] {}\n\nAssigned from the Project window for {project}. Work on it now; when finished, mark it done in the Project window or Task Board.",
                task.brief
            );
            view.update(cx, |view, cx| view.enqueue_prompt_from_shell(brief, cx));
            self.float_mark_started(&task);
        }
    }

    fn float_mark_done(&mut self, task: project_float::FloatTask, cx: &mut Context<Self>) {
        let root = std::path::PathBuf::from(self.workspace.project.clone());
        match &task.task_ref {
            project_float::TaskRef::Bead { id } => {
                let _ = monocode_core::beads::set_status(
                    &root,
                    id,
                    monocode_core::beads::BeadStatus::Done,
                );
            }
            project_float::TaskRef::Todo { lane, line } => self.float_move_todo(*lane, *line, true),
            project_float::TaskRef::Plan { plan_id, task_id } => {
                let plan_id = plan_id.clone();
                let task_id = task_id.clone();
                self.board_mark_plan_task(&plan_id, &task_id, true, cx);
            }
        }
    }

    /// Autopilot project-task auto-assign: an idle, in-scope session
    /// picks up the project's next open task (one per scan, 10-minute
    /// per-session cooldown). Only ever runs with Autopilot enabled.
    fn auto_assign_project_task(
        &mut self,
        settings: &monocode_core::autopilot::Settings,
        health: &[monocode_core::autopilot::SessionHealth],
        now_ms: i64,
        cx: &mut Context<Self>,
    ) {
        for session_health in health {
            if session_health.busy
                || session_health.pending_question
                || session_health.usage_limited
            {
                continue;
            }
            if session_health.quiet_ms.is_none_or(|quiet| quiet < 60_000) {
                continue;
            }
            if !monocode_core::autopilot::in_scope(settings, session_health) {
                continue;
            }
            if self
                .autopilot_assign
                .get(&session_health.session_id)
                .is_some_and(|last| now_ms - *last < 600_000)
            {
                continue;
            }
            let root = std::path::PathBuf::from(&session_health.cwd);
            let tasks = monocode_core::orchestrate::project_tasks(&root);
            let Some((brief, bead_id)) = Self::next_project_task(&root, &tasks) else {
                continue;
            };
            let Some(view) = self.sessions.get(&session_health.session_id).cloned() else {
                continue;
            };
            view.update(cx, |view, cx| view.enqueue_prompt_from_shell(brief, cx));
            if let Some(id) = bead_id {
                let _ = monocode_core::beads::set_status(
                    &root,
                    &id,
                    monocode_core::beads::BeadStatus::InProgress,
                );
            }
            self.autopilot_assign
                .insert(session_health.session_id, now_ms);
            return;
        }
    }

    fn next_project_task(
        root: &std::path::Path,
        tasks: &serde_json::Value,
    ) -> Option<(String, Option<String>)> {
        let beads = tasks["beads"].as_array()?;
        let empty = |value: &serde_json::Value| {
            value
                .get("assignee")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|assignee| assignee.is_empty())
        };
        let pick = beads
            .iter()
            .find(|bead| bead["status"] == "open" && empty(bead))
            .or_else(|| beads.iter().find(|bead| bead["status"] == "open"));
        let todo = tasks["todo"].as_array().cloned().unwrap_or_default();
        let (title, bead_id) = match pick {
            Some(bead) => (
                bead["title"].as_str()?.to_string(),
                bead["id"].as_str().map(str::to_string),
            ),
            None => {
                let first = todo.first()?;
                (first["text"].as_str()?.to_string(), None)
            }
        };
        let mut remaining: Vec<String> = beads
            .iter()
            .filter_map(|bead| bead["title"].as_str().map(str::to_string))
            .collect();
        remaining.extend(
            todo.iter()
                .filter_map(|card| card["text"].as_str().map(str::to_string)),
        );
        let remaining_text = if remaining.len() > 1 {
            format!(
                "{} open tasks ({}…)",
                remaining.len(),
                remaining
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        } else {
            "1 open task".to_string()
        };
        let done_hint = match &bead_id {
            Some(id) => format!("When finished, mark it done: monocode-gpui beads --close {id}"),
            None => "When finished, update TODO.md or the Task Board.".to_string(),
        };
        Some((
            format!(
                "[Autopilot · project tasks] Remaining in {}: {remaining_text}.\n\nYour task: {title}\n\nWork on it now. {done_hint} Then check what's left with `monocode-gpui delegate project_tasks`.",
                root.display()
            ),
            bead_id,
        ))
    }

    pub(super) fn open_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_monitor(window, cx);
        self.show_app_view(AppView::Monitor, window, cx);
    }

    pub(super) fn ensure_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.monitor.is_none() {
            let view = cx.new(|cx| monitor::Monitor::new(cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &monitor::Event, window, cx| match event {
                    monitor::Event::Close => this.close_app_view(window, cx),
                },
            ));
            self.monitor = Some(view);
        }
    }

    pub(super) fn open_attention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_attention(window, cx);
        self.show_app_view(AppView::Attention, window, cx);
    }

    pub(super) fn open_project_ops(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_project_ops(window, cx);
        self.show_app_view(AppView::Project, window, cx);
    }

    pub(super) fn ensure_project_ops(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            let store = self.store.clone();
            let view = cx.new(|cx| project::ProjectView::new(store, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &project::Event, window, cx| match event {
                    project::Event::Close => this.close_app_view(window, cx),
                    project::Event::OpenLazygit => {
                        this.new_title_terminal(window, cx);
                        if let Some((_, view)) =
                            this.terminal_pane_views.iter().max_by_key(|(id, _)| **id)
                        {
                            let view = view.clone();
                            view.update(cx, |terminal, cx| terminal.type_text("lazygit\n", cx));
                        }
                    }
                    project::Event::SendPlanNotes(payload) => {
                        if let Some(id) = this.workspace.active {
                            if let Some(view) = this.sessions.get(&id) {
                                let view = view.clone();
                                let payload = payload.clone();
                                view.update(cx, |view, cx| {
                                    view.enqueue_prompt_from_shell(payload, cx)
                                });
                            }
                        }
                    }
                    project::Event::OpenUrl(url) => {
                        this.open_browser(window, cx);
                        if let Some(browser) = &this.browser {
                            browser.update(cx, |browser, cx| browser.open_url(url, true, cx));
                        }
                    }
                    project::Event::PrCleanup {
                        slug,
                        branch,
                        alert_id,
                    } => {
                        let slug = slug.clone();
                        let branch = branch.clone();
                        let alert_id = alert_id.clone();
                        this.pr_cleanup(&slug, &branch, &alert_id, cx);
                    }
                    project::Event::PrKeep { alert_id } => {
                        let alert_id = alert_id.clone();
                        if let Some(view) = &this.project {
                            view.update(cx, |view, cx| view.pr_keep(&alert_id, cx));
                        }
                    }
                    project::Event::SaveWorkspace(name) => {
                        let name = name.clone();
                        this.save_workspace_snapshot(&name, cx);
                    }
                    project::Event::LoadWorkspace(name) => {
                        let name = name.clone();
                        this.load_workspace_saved(&name, window, cx);
                    }
                    project::Event::DeleteWorkspace(name) => {
                        let name = name.clone();
                        let root = this.mesh_root();
                        let _ = monocode_core::workspaces::delete_workspace(&root, &name);
                        if let Some(view) = &this.project {
                            view.update(cx, |view, cx| view.ws_changed(cx));
                        }
                    }
                    project::Event::OpenAnnotate => {
                        this.open_annotate(window, cx);
                    }
                    project::Event::OpenSession(id) => {
                        let id = *id;
                        if let Some(summary) = this.session_summaries.get(&id).cloned() {
                            this.add(summary, cx);
                        }
                        this.open(id, window, cx);
                    }
                },
            ));
            self.project = Some(view);
        }
        let project_root = self.workspace.project.clone();
        let active_provider = self
            .workspace
            .active
            .and_then(|id| self.sessions.get(&id))
            .map(|conv| conv.read(cx).summary.provider.clone());
        if let Some(view) = &self.project {
            view.update(cx, |view, cx| {
                view.refresh(project_root, active_provider, cx)
            });
        }
    }

    pub(super) fn open_graphify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_graphify(window, cx);
        self.show_app_view(AppView::Graphify, window, cx);
    }

    pub(super) fn ensure_graphify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.graphify.is_none() {
            let view = cx.new(|cx| graphify::GraphifyView::new(cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &graphify::Event, window, cx| match event {
                    graphify::Event::Close => this.close_app_view(window, cx),
                    graphify::Event::OpenPath(path) => {
                        let cwd = this.workspace.project.clone();
                        this.open_review(
                            crate::review::ReviewTab::File {
                                cwd,
                                path: path.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                },
            ));
            self.graphify = Some(view);
        }
        let project = std::path::PathBuf::from(self.workspace.project.clone());
        if let Some(view) = &self.graphify {
            view.update(cx, |view, cx| view.refresh(project, cx));
        }
    }

    pub(super) fn ensure_attention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attention.is_none() {
            let view = cx.new(|cx| attention::AttentionView::new(cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &attention::Event, window, cx| match event {
                    attention::Event::Close => this.close_app_view(window, cx),
                    attention::Event::OpenSession(id) => this.open(*id, window, cx),
                },
            ));
            self.attention = Some(view);
        }
        let items: Vec<monocode_core::resilience::AttentionItem> = self
            .sessions
            .values()
            .flat_map(|conv| conv.read(cx).attention_items(cx))
            .collect();
        let transcripts: std::collections::HashMap<String, String> = self
            .sessions
            .values()
            .flat_map(|conv| conv.read(cx).delegate_transcripts())
            .collect();
        let edges: Vec<attention::CommEdge> = self
            .sessions
            .values()
            .flat_map(|conv| {
                conv.read(cx)
                    .comm_edges()
                    .into_iter()
                    .map(|(from, to, kind)| attention::CommEdge { from, to, kind })
            })
            .collect();
        if let Some(view) = &self.attention {
            view.update(cx, |view, cx| view.refresh(items, transcripts, edges, cx));
        }
    }

    pub(super) fn ensure_background_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.is_none() {
            let projects = self.workspace.projects.iter().map(Into::into).collect();
            let cwd = self.workspace.project.clone().into();
            let view = cx.new(|cx| inbox::Inbox::new(self.store.clone(), projects, cwd, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &inbox::Event, window, cx| match event {
                    inbox::Event::Close => this.close_app_view(window, cx),
                    inbox::Event::OpenSession(id) => this.open(*id, window, cx),
                    inbox::Event::StartSession { item, prompt } => {
                        this.start_inbox_session(item.as_ref().clone(), prompt.clone(), cx);
                    }
                    inbox::Event::ItemsChanged(items) => {
                        this.inbox_automation_events(items.clone(), cx)
                    }
                    inbox::Event::LinkCurrent(item) => {
                        if let Some(id) = this.workspace.active {
                            let work_item = item.work_item();
                            let _ = locked(&this.store)
                                .map(|store| store.set_work_item(id, Some(&work_item)));
                        }
                    }
                },
            ));
            self.app_view_events
                .push(cx.observe(&view, |this, inbox, cx| {
                    if let Some(automations) = &this.automations {
                        let connections = inbox
                            .read(cx)
                            .connection_statuses()
                            .into_iter()
                            .map(|(provider, (connected, _))| (provider, connected))
                            .collect();
                        automations
                            .update(cx, |view, cx| view.set_trigger_connections(connections, cx));
                    }
                    this.invalidate_chrome(cx);
                    this.sync_settings(cx);
                    cx.notify();
                }));
            self.inbox = Some(view);
        }
        if let Some(inbox) = &self.inbox {
            let projects = self.workspace.projects.iter().map(Into::into).collect();
            let cwd = self.workspace.project.clone().into();
            inbox.update(cx, |inbox, cx| {
                inbox.set_appearances(self.workspace.project_appearance.clone(), cx);
                inbox.set_context(projects, cwd, cx);
            });
        }
    }

    pub(super) fn open_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.automation_state.service.clone() else {
            self.automation_state.open_requested = Some(self.navigation_revision);
            self.initialize_automations(cx);
            return;
        };
        self.prepare_app_view(window, cx);
        if self.automations.is_none() {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            let view = cx.new(|cx| automations::Automations::new(service, cwd, projects, cx));
            view.update(cx, |view, cx| view.set_database(self.store.clone(), cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &automations::Event, window, cx| match event {
                    automations::Event::Close => this.close_app_view(window, cx),
                    automations::Event::Launch(run) => {
                        this.launch_automation(run.as_ref().clone(), true, cx)
                    }
                    automations::Event::OpenSession(id) => {
                        let native = locked(&this.store)
                            .ok()
                            .and_then(|store| store.resolve_existing_session_id(id));
                        if let Some(id) = native {
                            this.open(id, window, cx);
                        }
                    }
                },
            ));
            self.automations = Some(view);
        }
        if let Some(view) = &self.automations {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            view.update(cx, |view, cx| {
                view.set_appearances(self.workspace.project_appearance.clone(), cx);
                let connections = self
                    .inbox
                    .as_ref()
                    .map(|inbox| inbox.read(cx).connection_statuses())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(provider, (connected, _))| (provider, connected))
                    .collect();
                view.set_trigger_connections(connections, cx);
                view.set_context(cwd, projects, cx);
                view.refresh(cx);
            });
        }
        self.show_app_view(AppView::Automations, window, cx);
    }

    pub(super) fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        let history_path = locked(&self.store)
            .ok()
            .map(|store| store.discovery_data_dir().join("usage-history.sqlite"));
        let sources = locked(&self.store)
            .ok()
            .and_then(|store| monocode_core::usage_import::default_sources(&store).ok())
            .unwrap_or_default();
        if self.usage_dashboard.is_none() {
            let view = cx.new(|cx| {
                let mut view = crate::usage_dashboard::UsageDashboardView::new(
                    history_path.clone(),
                    self.workspace.project.clone(),
                    cx,
                );
                view.set_sources(sources.clone(), cx);
                view
            });
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &crate::usage_dashboard::Event, window, cx| match event {
                    crate::usage_dashboard::Event::Close => this.close_app_view(window, cx),
                },
            ));
            self.usage_dashboard = Some(view);
        }
        if let Some(dashboard) = &self.usage_dashboard {
            let cwd = self.workspace.project.clone();
            dashboard.update(cx, |dashboard, cx| {
                if let Some(path) = history_path {
                    dashboard.set_history_path(path, cx);
                }
                dashboard.set_project(cwd, cx);
                dashboard.set_sources(sources, cx);
                dashboard.open_initialize_scan(cx);
            });
        }
        self.show_app_view(AppView::Usage, window, cx);
    }

    pub(super) fn open_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        let history_path = locked(&self.store)
            .ok()
            .map(|store| store.discovery_data_dir().join("usage-history.sqlite"));
        let sources = locked(&self.store)
            .ok()
            .and_then(|store| monocode_core::session_discovery::default_sources(&store).ok())
            .unwrap_or_default();
        if self.limits_dashboard.is_none() {
            let view = cx.new(|cx| {
                let mut view = crate::limits_dashboard::LimitsDashboardView::new(
                    history_path.clone(),
                    self.workspace.project.clone(),
                    cx,
                );
                view.set_sources(sources.clone(), cx);
                view
            });
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &crate::limits_dashboard::Event, window, cx| match event {
                    crate::limits_dashboard::Event::Close => this.close_app_view(window, cx),
                    crate::limits_dashboard::Event::Providers(providers) => {
                        this.workspace.preferences.limits_providers = providers.clone();
                        cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                            prefs.limits_providers = providers.clone();
                        });
                        this.save_state(cx);
                    }
                },
            ));
            self.limits_dashboard = Some(view);
        }
        if let Some(dashboard) = &self.limits_dashboard {
            let cwd = self.workspace.project.clone();
            dashboard.update(cx, |dashboard, cx| {
                if let Some(path) = history_path {
                    dashboard.set_history_path(path, cx);
                }
                dashboard.set_project(cwd, cx);
                dashboard.set_sources(sources, cx);
                dashboard.refresh(cx);
            });
        }
        self.show_app_view(AppView::Limits, window, cx);
    }

    /// Every limits entry point opens the board of providers and accounts.
    pub(super) fn open_provider_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_limits(window, cx);
    }

    fn note_to_chat(
        &mut self,
        note: monocode_core::notes::Note,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = note
            .source_cwd
            .clone()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| self.workspace.project.clone());
        let choice = self.new_chat_choice(&cwd);
        let kind = choice.kind;
        let store = self.store.clone();
        let settings = monocode_core::agent::Settings {
            model: choice.model,
            effort: crate::conversation::preferred_effort(kind.id(), cx),
            access: self
                .workspace
                .preferences
                .default_access
                .as_deref()
                .map(monocode_core::agent::AccessMode::from_id)
                .unwrap_or_default(),
            account: crate::accounts::get(cx)
                .map(|accounts| accounts.read(cx).selected(kind, &cwd))
                .unwrap_or_default(),
            ..Default::default()
        };
        self.leave_app_views(cx);
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let mut summary = store.create(kind.id(), &cwd)?;
            if !note.title.trim().is_empty() {
                store.title(summary.id, &note.title)?;
                summary.title = note.title.clone();
            }
            store.save_agent_settings(summary.id, &settings)?;
            Ok::<_, String>((summary, settings, note))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings, note)) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    this.sessions[&id].update(cx, |view, cx| {
                        view.seed_new_settings(settings, cx);
                        view.input.update(cx, |input, cx| {
                            input.set_text(format!("@note/{} ", note.slug), cx)
                        });
                    });
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    }
                    this.persist(cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
        self.update_chat_visibility(cx);
        self.focus_active(window, cx);
    }

    fn start_inbox_session(
        &mut self,
        item: monocode_core::inbox::Item,
        prompt: String,
        cx: &mut Context<Self>,
    ) {
        let cwd = if item.project_path.is_empty() {
            self.workspace.project.clone()
        } else {
            item.project_path.clone()
        };
        let choice = self.new_chat_choice(&cwd);
        let kind = choice.kind;
        let settings = monocode_core::agent::Settings {
            model: choice.model,
            effort: crate::conversation::preferred_effort(kind.id(), cx),
            access: self
                .workspace
                .preferences
                .default_access
                .as_deref()
                .map(monocode_core::agent::AccessMode::from_id)
                .unwrap_or_default(),
            account: crate::accounts::get(cx)
                .map(|accounts| accounts.read(cx).selected(kind, &cwd))
                .unwrap_or_default(),
            ..Default::default()
        };
        let store = self.store.clone();
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            if !std::path::Path::new(&cwd).is_dir() {
                return Err("Choose a project folder before starting work on this item".into());
            }
            let store = locked(&store)?;
            let mut summary = store.create(kind.id(), &cwd)?;
            summary.title = format!("{} · {}", item.reference(), item.title);
            summary.work_item = Some(item.work_item());
            store.title(summary.id, &summary.title)?;
            store.set_work_item(summary.id, summary.work_item.as_ref())?;
            store.save_agent_settings(summary.id, &settings)?;
            Ok::<_, String>((summary, settings, prompt))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings, prompt)) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    this.sessions[&id]
                        .update(cx, |view, cx| view.quick_submit(prompt, settings, cx));
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    }
                    this.persist(cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tool_navigation_tests {
    use super::*;
    #[gpui::test]
    fn autopilot_carries_on_stalled_session_and_logs(cx: &mut gpui::TestAppContext) {
        let (window, other, _active) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let root = shell.mesh_root();
                // Seed: target session's last row is a user message (turn
                // stopped mid-task) so health reports needs_carry_on.
                let target = shell.sessions.get(&other).expect("target view").clone();
                target.update(cx, |view, cx| {
                    let at = view.transcript.read(cx).source_rows().len();
                    view.transcript.update(cx, |transcript, cx| {
                        transcript.patch(
                            at,
                            vec![monocode_core::transcript::Row {
                                role: "user".into(),
                                text: "fix the remaining tests".into(),
                                first: true,
                                sent_at: Some(monocode_core::time::now_ms()),
                            }],
                            cx,
                        )
                    });
                });
                monocode_core::autopilot::save_settings(
                    &root,
                    &monocode_core::autopilot::Settings {
                        enabled: true,
                        ..Default::default()
                    },
                )
                .unwrap();
                shell.scan_autopilot(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                let root = shell.mesh_root();
                let saved = locked(&shell.store)
                    .and_then(|store| store.follow_ups(other))
                    .unwrap_or_default();
                let log = monocode_core::autopilot::recent_log(&root, 10);
                // Leave the shared ephemeral root disabled for other tests.
                monocode_core::autopilot::save_settings(
                    &root,
                    &monocode_core::autopilot::Settings::default(),
                )
                .unwrap();
                assert!(
                    saved
                        .messages
                        .iter()
                        .any(|message| message.text.contains("autopilot carry-on")),
                    "carry-on enqueued: {saved:?}"
                );
                assert!(
                    log.iter().any(
                        |decision| decision.session_id == other && decision.action == "CarryOn"
                    ),
                    "decision logged: {log:?}"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn mesh_message_delivers_to_mentioned_session(cx: &mut gpui::TestAppContext) {
        let (window, other, active) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let root = window
            .update(cx, |shell, _, cx| {
                let root = shell.mesh_root();
                shell.route_mesh_mentions(active, "@Codex mesh hello".into(), cx);
                root
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                assert!(
                    monocode_core::mesh::pending(&root).is_empty(),
                    "pending after delivery: {:?}",
                    monocode_core::mesh::pending(&root)
                );
                let saved = locked(&shell.store)
                    .and_then(|store| store.follow_ups(other))
                    .unwrap_or_default();
                assert!(
                    saved
                        .messages
                        .iter()
                        .any(|message| message.text.contains("mesh hello")),
                    "target follow-ups: {saved:?}"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn footer_limits_button_opens_a_tab_and_reuses_it(cx: &mut gpui::TestAppContext) {
        let (window, _, active) = crate::shell::tests::window(cx);
        let footer = window
            .update(cx, |shell, _, _| shell.usage_footer.clone())
            .unwrap();
        footer.update(cx, |_, cx| cx.emit(crate::usage_footer::OpenProviderLimits));
        cx.run_until_parked();
        window
            .update(cx, |shell, window, cx| {
                assert_eq!(shell.active_app_view, Some(AppView::Limits));
                assert!(
                    shell
                        .workspace
                        .title_order
                        .contains(&TitleTab::App(AppView::Limits))
                );
                assert!(shell.body_for_app_view(AppView::Limits).is_some());
                let first = shell.limits_dashboard.clone().unwrap();
                shell.open_provider_limits(window, cx);
                assert_eq!(shell.limits_dashboard.clone().unwrap(), first);
                shell.close_app_view(window, cx);
                assert_eq!(shell.workspace.active, Some(active));
            })
            .unwrap();
    }
    #[gpui::test]
    fn limits_provider_selection_is_saved_in_workspace_state(cx: &mut gpui::TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        let (view, store) = window
            .update(cx, |shell, window, cx| {
                shell.open_limits(window, cx);
                (shell.limits_dashboard.clone().unwrap(), shell.store.clone())
            })
            .unwrap();
        for selection in [Some(vec!["codex".to_owned()]), Some(vec![]), None] {
            view.update(cx, |_, cx| {
                cx.emit(crate::limits_dashboard::Event::Providers(selection.clone()));
            });
            cx.run_until_parked();
            let saved = locked(&store).unwrap().ui_state().unwrap().unwrap();
            let restored: crate::workspace::Workspace = serde_json::from_str(&saved).unwrap();
            assert_eq!(restored.preferences.limits_providers, selection);
        }
    }

    #[gpui::test]
    fn browser_and_computer_use_follow_title_navigation_without_replacing_chats(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, active) = crate::shell::tests::window(cx);
        let root = std::env::temp_dir().join(format!(
            "monocode-tool-navigation-{}-{}",
            std::process::id(),
            monocode_core::mono::new_id()
        ));
        window
            .update(cx, |shell, window, cx| {
                shell.browser = Some(cx.new(|cx| {
                    crate::browser::Browser::new(shell.workspace.project.clone(), root.clone(), cx)
                }));
                shell.computer_use =
                    Some(cx.new(|cx| crate::computer_use::ComputerUse::new(root.clone(), cx)));
                let tabs = shell.workspace.tabs.clone();
                shell.open_browser(window, cx);
                let browser = shell
                    .workspace
                    .view_pane(&TitleTab::App(AppView::Browser))
                    .unwrap();
                assert_eq!(shell.active_app_view, None);
                assert_eq!(shell.workspace.active, Some(browser));
                assert_eq!(shell.workspace.tabs, tabs);
                let tab = shell.workspace.tab_of(active).unwrap();
                assert_eq!(
                    shell.workspace.layout(tab).leaf_ids(),
                    vec![active, browser]
                );
                shell.open_computer_use(window, cx);
                assert!(
                    shell
                        .workspace
                        .view_pane(&TitleTab::App(AppView::ComputerUse))
                        .is_some()
                );
                shell.close_app_view(window, cx);
                shell.close_app_view(window, cx);
                assert_eq!(shell.workspace.active, Some(active));
                assert_eq!(shell.workspace.tabs, tabs);
            })
            .unwrap();
        cx.run_until_parked();
    }
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn approval_enables_agent_access_on_the_embedded_browser_without_a_new_window(
        cx: &mut gpui::TestAppContext,
    ) {
        use monocode_core::{access_request, browser};

        cx.executor().allow_parking();
        let profile = std::env::temp_dir().join(format!(
            "monocode-browser-approval-{}",
            monocode_core::mono::new_id()
        ));
        let root = profile.as_path();
        let (window, agent_session, active_session) = crate::shell::tests::window(cx);
        let windows_before = cx.windows().len();
        let (cwd, user_browser) = window
            .update(cx, |shell, window, cx| {
                shell.open(agent_session, window, cx);
                let cwd = shell.sessions[&agent_session]
                    .read(cx)
                    .execution_cwd()
                    .to_owned();
                shell.open(active_session, window, cx);
                let user_browser =
                    cx.new(|cx| crate::browser::Browser::new(cwd.clone(), root.to_path_buf(), cx));
                shell.browser = Some(user_browser.clone());
                let dir = browser::project_directory(root, &cwd);
                let stale = access_request::Request {
                    id: "11111111-1111-4111-8111-111111111111".into(),
                    kind: access_request::BROWSER.into(),
                    reason: String::new(),
                    target: String::new(),
                    cwd: cwd.clone(),
                    profile: root
                        .join("browser-agents")
                        .join(format!("{agent_session}-stale"))
                        .to_string_lossy()
                        .into_owned(),
                    created_ms: 0,
                };
                shell.answer_access_request(root, &stale, true, window, cx);
                assert!(!dir.join("agent-access.json").exists());

                let request = access_request::Request {
                    id: "75850481-5f51-4f51-bbfa-a17203705a4d".into(),
                    kind: access_request::BROWSER.into(),
                    reason: String::new(),
                    target: String::new(),
                    cwd: cwd.clone(),
                    profile: dir.to_string_lossy().into_owned(),
                    created_ms: 0,
                };
                shell.answer_access_request(root, &request, true, window, cx);
                assert_eq!(shell.browser.as_ref(), Some(&user_browser));
                assert!(
                    shell
                        .workspace
                        .view_pane(&TitleTab::App(AppView::Browser))
                        .is_some()
                );
                assert!(dir.join("agent-access.json").is_file());
                (cwd, user_browser)
            })
            .unwrap();
        assert_eq!(cx.windows().len(), windows_before);
        cx.run_until_parked();

        let directory = browser::project_directory(root, &cwd);
        let request = std::thread::spawn(move || {
            browser::request(
                &directory,
                serde_json::json!({"action":"claim","owner":"agent-test"}),
            )?;
            browser::request(
                &directory,
                serde_json::json!({
                    "action":"open","owner":"agent-test","url":"https://example.invalid/agent"
                }),
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !request.is_finished() {
            cx.run_until_parked();
            assert!(
                std::time::Instant::now() < deadline,
                "Embedded Browser transport did not answer"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(request.join().unwrap().unwrap()["tab"].is_string());
        user_browser.update(cx, |browser, cx| {
            assert_eq!(browser.selected_url(), "https://example.invalid/agent");
            browser.emergency_stop(cx);
        });
        assert!(
            !browser::project_directory(root, &cwd)
                .join("agent-access.json")
                .exists()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn web_links_open_in_monocode_unless_the_system_is_requested(cx: &mut gpui::TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        let request = |url: &str, external| crate::web_links::Open {
            url: url.into(),
            external,
        };
        window
            .update(cx, |shell, window, cx| {
                shell.route_web_link(&request("https://first.example", false), window, cx);
                shell.route_web_link(&request("https://example.com", false), window, cx);
                assert!(
                    shell
                        .workspace
                        .view_pane(&TitleTab::App(AppView::Browser))
                        .is_some()
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, window, cx| {
                assert_eq!(
                    shell.browser.as_ref().unwrap().read(cx).selected_url(),
                    "https://example.com/"
                );
                shell.route_web_link(&request("HTTPS://system.example", true), window, cx);
            })
            .unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some("https://system.example/"));
        window
            .update(cx, |shell, window, cx| {
                assert_eq!(
                    shell.browser.as_ref().unwrap().read(cx).selected_url(),
                    "https://example.com/"
                );
                shell.route_web_link(&request("MAILTO:test@example.com", false), window, cx);
            })
            .unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some("MAILTO:test@example.com"));
    }

    #[gpui::test]
    fn browser_context_targets_sibling_chat_when_browser_pane_is_active(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, other_session, chat_session) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, window, cx| {
                shell.open(other_session, window, cx);
                shell.open(chat_session, window, cx);
                let chat_cwd = shell.sessions[&chat_session]
                    .read(cx)
                    .execution_cwd()
                    .to_owned();
                shell.open_browser(window, cx);
                let browser_pane = shell
                    .workspace
                    .view_pane(&TitleTab::App(AppView::Browser))
                    .unwrap();
                // Simulate clicking inside the Browser pane before hitting Send.
                shell.workspace.active = Some(browser_pane);
                assert_ne!(shell.workspace.active, Some(chat_session));
                let target = shell.browser_context_target(&chat_cwd, cx).unwrap();
                assert_eq!(target.read(cx).summary.id, chat_session);

                // A different browser project reports both folder names instead of claiming no chat is open.
                let err = shell
                    .browser_context_target("/work/other-repo", cx)
                    .unwrap_err();
                assert!(err.contains("other-repo"), "{err}");
                assert!(err.contains("monocode"), "{err}");
            })
            .unwrap();
    }
}
