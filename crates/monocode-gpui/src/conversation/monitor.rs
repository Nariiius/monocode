use super::*;
use monocode_core::tool::tasks::AgentRun;

#[derive(Default)]
pub(super) struct State {
    pub open: bool,
    pub anchor: AnchorSlot,
    reader: Option<Entity<TranscriptView>>,
    loading: bool,
    error: Option<String>,
    expanded: std::collections::HashSet<String>,
}
pub(crate) struct OpenAgentSession(pub i64);
impl EventEmitter<OpenAgentSession> for Conversation {}

impl Conversation {
    pub(super) fn monitor_button(&self, cx: &mut Context<Self>) -> AnyElement {
        workspace_button("live-agent-monitor", "dashboard", "Agents".into(), true)
            .debug_selector(|| "live-agent-monitor".into())
            .aria_label("Conversation agents")
            .aria_expanded(self.monitor.open)
            .child(self.monitor.anchor.probe())
            .on_click(cx.listener(|this, _, window, cx| {
                if this.monitor.open {
                    if this.add_agent_picker_open() {
                        window.focus(&this.input.focus_handle(cx), cx);
                    }
                    this.close_monitor(cx);
                    return;
                }
                this.monitor.open = true;
                this.menu = None;
                if this.response_menu.is_some() {
                    this.close_response_menu(cx);
                }
                this.omp_tasks.open = false;
                this.tree.open = false;
                this.close_inspector(cx);
                cx.notify();
            }))
            .into_any_element()
    }
    pub(super) fn close_monitor(&mut self, cx: &mut Context<Self>) {
        if self.monitor.open {
            self.monitor.open = false;
            if self.add_agent_picker_open() {
                self.close_response_menu(cx);
            }
            cx.notify();
        }
    }
    fn inspect_agent(&mut self, run: AgentRun, cx: &mut Context<Self>) {
        let ids: Vec<_> = run
            .ids
            .iter()
            .cloned()
            .chain(run.session_id.iter().cloned())
            .collect();
        let account = self.settings.account.clone();
        let expected_source = self
            .settings
            .external_session
            .as_ref()
            .map(|binding| binding.source.key());
        let existing = locked(&self.store).ok().and_then(|store| {
            store.sessions().ok().and_then(|sessions| {
                sessions.into_iter().find(|session| {
                    if session.provider != self.summary.provider
                        || !session
                            .provider_id
                            .as_ref()
                            .is_some_and(|id| ids.contains(id))
                    {
                        return false;
                    }
                    store
                        .agent_settings(session.id)
                        .ok()
                        .flatten()
                        .is_some_and(|settings| {
                            settings.account == account
                                && settings
                                    .external_session
                                    .as_ref()
                                    .map(|binding| binding.source.key())
                                    == expected_source
                        })
                })
            })
        });
        if let Some(existing) = existing {
            cx.emit(OpenAgentSession(existing.id));
            return;
        }
        let path = run
            .task_path
            .or_else(|| run.session_id.filter(|path| Path::new(path).is_absolute()));
        let Some(path) = path else {
            self.monitor.error=Some("The provider reported a session ID but no readable transcript path. Its live steps are shown here.".into());
            cx.notify();
            return;
        };
        self.monitor.loading = true;
        self.monitor.error = None;
        let store = self.store.clone();
        let harness = self.summary.provider.clone();
        let account = self.settings.account.id.clone();
        let work = cx.background_executor().spawn(async move {
            let sources = monocode_core::session_discovery::default_sources(&*locked(&store)?)?;
            let path = std::path::PathBuf::from(path);
            let mut sources: Vec<_> = sources
                .into_iter()
                .filter(|source| {
                    source.harness == harness
                        && source.account == account
                        && path.starts_with(&source.root)
                })
                .collect();
            sources.sort_by_key(|source| std::cmp::Reverse(source.root.components().count()));
            let source = sources
                .first()
                .ok_or("The provider transcript is outside configured history roots")?;
            let chat = monocode_core::session_discovery::preview_auxiliary(source, &path)?;
            Ok::<_, String>(crate::transcript::PreparedHistory::new(
                chat.transcript().rows,
                false,
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.monitor.loading = false;
                match result {
                    Ok(history) => {
                        this.monitor.reader = Some(cx.new(|cx| {
                            let mut reader = TranscriptView::activity(Vec::new(), cx);
                            reader.install_prepared_history(history, cx);
                            reader
                        }))
                    }
                    Err(error) => this.monitor.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn monitor_thinking_block(
        &self,
        key: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.monitor.expanded.contains(&key);
        let display = if expanded {
            text
        } else {
            text.chars().take(400).collect()
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_color(content(0.55)).child(display))
            .child(
                div()
                    .id(SharedString::from(format!("expand-thinking-{key}")))
                    .role(Role::Button)
                    .aria_label(if expanded {
                        "Collapse thinking"
                    } else {
                        "Expand reported thinking"
                    })
                    .cursor_pointer()
                    .text_color(accent_color())
                    .child(if expanded {
                        "Collapse thinking"
                    } else {
                        "Expand thinking"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.monitor.expanded.insert(key.clone()) {
                            this.monitor.expanded.remove(&key);
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
    pub(super) fn monitor_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.monitor.open {
            return None;
        }
        let agents: Vec<crate::transcript::MonitoredAgent> =
            self.transcript.read(cx).monitored_agents();
        let thinking = self
            .busy
            .then(|| self.transcript.read(cx).monitor_thinking())
            .flatten();
        let weak = cx.entity().downgrade();
        let panel = popover(
            "live-agent-monitor-panel",
            Anchor::Slot(self.monitor.anchor.clone()),
        )
        .side(Side::Top)
        .width(400.)
        .height(480.)
        .allow_outside_press()
        .on_dismiss(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.add_agent_picker_open() {
                    window.focus(&this.input.focus_handle(cx), cx);
                }
                this.close_monitor(cx);
            });
        });
        let picker = self
            .response_menu
            .as_ref()
            .filter(|_| self.add_agent_picker_open());
        let mut body = div()
            .id("agent-monitor-content")
            .debug_selector(|| "agent-monitor-content".into())
            .role(Role::Group)
            .aria_label("Live agents")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .text_size(px(12.))
            .text_color(content(0.8))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(provider_icon(&self.summary.provider, 16.))
                    .child(div().flex_shrink_0().child("Main agent"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.status.clone()),
                    )
                    .when(!self.is_remote(), |d| d.child(self.add_agent_button(cx))),
            )
            .child(div().text_color(content(0.5)).child(format!(
                "{} · {}",
                self.model_label(),
                self.settings.account.id
            )))
            .when_some(picker, |d, picker| {
                d.child(
                    div()
                        .debug_selector(|| "inline-agent-picker".into())
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .max_h(px(320.))
                        .border_t_1()
                        .border_color(content(0.08))
                        .pt_2()
                        .child(picker.menu.clone()),
                )
            })
            .when_some(thinking, |d, text| {
                d.child(self.monitor_thinking_block("main".into(), text, cx))
            });
        if let Some(reader) = &self.monitor.reader {
            body = body
                .child(
                    div()
                        .id("close-child-preview")
                        .role(Role::Button)
                        .aria_label("Back to agent activity")
                        .cursor_pointer()
                        .child("Back to activity")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.monitor.reader = None;
                            cx.notify();
                        })),
                )
                .child(div().h(px(360.)).child(reader.clone()));
        } else {
            for agent in agents {
                let run = agent.run;
                let thinking_key = agent.tool_id.clone();
                let inspect = run.clone();
                let label = run
                    .name
                    .clone()
                    .or(run.agent_type.clone())
                    .unwrap_or_else(|| "Subagent".into());
                let state = run
                    .status
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", agent.state));
                let ids = run.session_id.clone().or_else(|| run.ids.first().cloned());
                let mut card = div()
                    .id(gpui::SharedString::from(format!(
                        "monitored-agent-{}",
                        agent.tool_id
                    )))
                    .border_t_1()
                    .border_color(content(0.08))
                    .pt_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("dashboard", 14.))
                            .child(label)
                            .child(div().ml_auto().text_color(content(0.5)).child(state)),
                    )
                    .child(
                        div().text_color(content(0.5)).child(
                            run.model
                                .clone()
                                .unwrap_or_else(|| "Model not reported".into()),
                        ),
                    )
                    .when_some(run.parent_id.clone(), |d, parent| {
                        d.child(format!("Parent: {parent}"))
                    })
                    .when_some(
                        run.current_tool.clone().or(run.last_intent.clone()),
                        |d, text| d.child(text),
                    )
                    .when_some(run.thinking.clone(), |d, text| {
                        d.child(self.monitor_thinking_block(thinking_key.clone(), text, cx))
                    });
                for step in run.steps.iter().rev().take(3).rev() {
                    card = card.child(
                        div()
                            .text_color(content(0.6))
                            .child(step.text.chars().take(220).collect::<String>()),
                    );
                }
                if let Some(id) = ids {
                    card = card.child(
                        div()
                            .id(gpui::SharedString::from(format!("inspect-agent-{id}")))
                            .role(Role::Button)
                            .aria_label(format!("Open agent session {id}"))
                            .cursor_pointer()
                            .text_color(accent_color())
                            .child(format!("Session {id}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.inspect_agent(inspect.clone(), cx)
                            })),
                    );
                }
                body = body.child(card);
            }
            body = body.children(self.linked_agents(cx));
        }
        body = body
            .when(self.monitor.loading, |d| {
                d.child("Loading saved transcript…")
            })
            .when_some(self.monitor.error.clone(), |d, error| {
                d.child(div().text_color(content(0.55)).child(error))
            });
        Some(panel.child(body).into_any_element())
    }
}
