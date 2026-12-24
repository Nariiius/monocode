//! Linked agents use full conversations and the normal queue/approval controls.
use super::*;
use gpui::Div;
use monocode_core::{response::TransferKind, store::TeamWatch};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Member {
    pub id: i64,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub state: String,
}

#[derive(Default)]
pub(super) struct State {
    pub members: Vec<Member>,
    receiving: std::collections::HashSet<String>,
}
pub(crate) struct StopMember(pub i64);
impl EventEmitter<StopMember> for Conversation {}

impl Conversation {
    pub(super) fn dismiss_team_return(&mut self, id: &str, cx: &mut Context<Self>) {
        if !id.starts_with("team-") {
            return;
        }
        let store = self.store.clone();
        let id = id.to_owned();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.dismiss_team_result(&id) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = work.await {
                let _ = this.update(cx, |this, cx| {
                    this.status = format!("Could not dismiss agent result: {error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn set_team_members(&mut self, members: Vec<Member>, cx: &mut Context<Self>) {
        if self.team.members != members {
            self.team.members = members;
            cx.notify();
        }
    }
    pub(crate) fn receive_team_result(
        &mut self,
        watch: TeamWatch,
        recovery: bool,
        cx: &mut Context<Self>,
    ) {
        if self.team.receiving.contains(&watch.id) {
            return;
        }
        if !self.history_ready() {
            self.defer_history_action(
                move |this, cx| this.receive_team_result(watch, recovery, cx),
                cx,
            );
            return;
        }
        let Some(text) = watch.report else {
            return;
        };
        if !self
            .follow_ups
            .state
            .messages
            .iter()
            .any(|m| m.id == watch.id)
        {
            self.follow_ups
                .state
                .messages
                .push(monocode_core::follow_up::Message {
                    id: watch.id.clone(),
                    text,
                    ..Default::default()
                });
        }
        // Return messages never borrow the user's input, attachments, or mode.
        self.follow_ups.state.paused |= recovery;
        self.follow_ups.state.revision += 1;
        let snapshot = self.follow_ups.state.clone();
        let revision = snapshot.revision;
        let store = self.store.clone();
        let caller = self.summary.id;
        let id = watch.id;
        self.team.receiving.insert(id.clone());
        let pending = id.clone();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.queue_team_result(caller, &pending, &snapshot) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(delivered) => {
                        if delivered {
                            this.follow_ups.state.messages.retain(|m| m.id != id);
                            this.save_follow_ups(cx);
                        }
                        this.follow_ups.persisted = this.follow_ups.persisted.max(revision);
                        this.pump_follow_ups(cx);
                    }
                    Err(error) => {
                        this.team.receiving.remove(&id);
                        this.follow_ups.state.paused = true;
                        this.status = format!("Could not queue agent result: {error}");
                    }
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn linked_agents(&self, cx: &mut Context<Self>) -> Option<Div> {
        let mut members = self
            .team
            .members
            .iter()
            .filter(|member| member.id != self.summary.id)
            .peekable();
        if members.peek().is_none() {
            return None;
        }
        let mut body = div()
            .debug_selector(|| "linked-agents".into())
            .border_t_1()
            .border_color(content(0.08))
            .pt_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_color(content(0.55)).child("Linked agents"));
        for member in members {
            let id = member.id;
            let working = member.state == "Working" || member.state == "Needs input";
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .id(format!("team-member-{id}"))
                            .role(Role::Button)
                            .aria_label(format!("Open {}", member.title))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1p5()
                            .rounded_md()
                            .text_color(content(0.65))
                            .hover(|d| d.bg(content(0.08)))
                            .child(provider_icon(&member.provider, 14.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().child(member.title.clone()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(content(0.45))
                                            .child(member.model.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(content(0.5))
                                    .child(member.state.clone()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_monitor(cx);
                                cx.emit(super::monitor::OpenAgentSession(id));
                                cx.notify();
                            })),
                    )
                    .when(working, |d| {
                        d.child(
                            div()
                                .id(format!("team-stop-{id}"))
                                .role(Role::Button)
                                .aria_label("Stop agent")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .hover(|s| s.bg(content(0.08)))
                                .child("Stop")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(StopMember(id));
                                })),
                        )
                    }),
            );
        }
        Some(body)
    }

    pub(super) fn add_agent_picker_open(&self) -> bool {
        self.response_request
            .is_some_and(|(_, kind, _)| kind == TransferKind::Team)
    }

    pub(super) fn add_agent_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        workspace_button("team-add-agent", "square-plus", "Add agent".into(), true)
            .debug_selector(|| "team-add-agent".into())
            .aria_label("Add an agent to this conversation")
            .aria_expanded(self.add_agent_picker_open())
            .on_click(cx.listener(|this, _, window, cx| {
                if this.add_agent_picker_open() {
                    this.close_response_menu(cx);
                    window.focus(&this.input.focus_handle(cx), cx);
                    return;
                }
                let turn = this
                    .transcript
                    .read(cx)
                    .source_rows()
                    .len()
                    .saturating_sub(1);
                let token = Instant::now();
                let kind = TransferKind::Team;
                this.response_request = Some((turn, kind, token));
                this.open_response_menu(turn, kind, token, this.monitor.anchor.clone(), window, cx);
                cx.notify();
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    #[gpui::test]
    fn returned_reports_preserve_user_draft_attachments_and_pause_on_recovery(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let parent = store.create("codex", "/project").unwrap();
        let child = store.create("claude", "/project").unwrap();
        store
            .watch_team_session(parent.id, child.id, "return")
            .unwrap();
        store
            .finish_team_session(child.id, "Review", "claude", "Stopped", &[])
            .unwrap();
        let watch = store.team_watches().unwrap().remove(0);
        let db = Arc::new(std::sync::Mutex::new(store));
        let view = cx.update(|cx| cx.new(|cx| Conversation::new(parent, db.clone(), cx)));
        view.update(cx, |v, cx| v.load(cx));
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.input
                .update(cx, |i, cx| i.set_text("My unsent draft".into(), cx));
            v.attachments.push("/draft-image.png".into());
            v.receive_team_result(watch.clone(), true, cx);
            v.receive_team_result(watch.clone(), true, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert_eq!(v.input.read(cx).content.as_ref(), "My unsent draft");
            assert_eq!(
                v.attachments,
                vec![std::path::PathBuf::from("/draft-image.png")]
            );
            assert!(!v.busy);
            assert!(v.follow_ups.state.paused);
            assert_eq!(v.follow_ups.state.messages.len(), 1);
            assert!(v.follow_ups.state.messages[0].attachments.is_empty());
            assert!(v.follow_ups.state.messages[0].mode.is_none());
            assert_eq!(v.follow_ups.state.messages[0].id, watch.id);
        });
        assert_eq!(
            locked(&db).unwrap().team_watches().unwrap()[0].status,
            "queued"
        );
    }
}
