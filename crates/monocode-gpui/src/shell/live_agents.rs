//! LiveAgentsPreview.tsx: the sidebar's card of working and unseen finished
//! sessions, across every project.
use super::*;

const LIVE_AGENT_CAP: usize = 4;
// Tailwind amber-400 and emerald-400.
const AMBER: u32 = 0xfbbf24;
const EMERALD: u32 = 0x34d399;

/// The shelf keeps its content mounted while the sidebar spring settles.
#[derive(Default)]
pub(super) struct StashMotion {
    target: bool,
    value: f32,
    slide: Option<crate::pane_motion::PaneSlide>,
}
impl StashMotion {
    fn sample(&mut self, expanded: bool, reduced: bool) -> (f32, bool) {
        let target = if expanded { 1. } else { 0. };
        if reduced {
            self.target = expanded;
            self.value = target;
            self.slide = None;
            return (target, false);
        }
        if self.target != expanded {
            let now = std::time::Instant::now();
            self.slide = Some(self.slide.as_ref().map_or_else(
                || crate::pane_motion::PaneSlide::new(self.value, target, 180.),
                |slide| slide.retarget(target, now),
            ));
            self.target = expanded;
        }
        if let Some(slide) = &self.slide {
            let (value, done) = slide.at(std::time::Instant::now());
            self.value = value;
            if done {
                self.slide = None;
            }
            (value, !done)
        } else {
            (self.value, false)
        }
    }
}

struct LiveAgent {
    id: i64,
    cwd: String,
    provider: String,
    title: String,
    activity: String,
    started_at: Option<u64>,
    duration_ms: Option<u64>,
    needs_approval: bool,
    done: bool,
    stashed: bool,
}

struct EmptyStashTooltip;
impl Render for EmptyStashTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(pane_fill())
            .border_1()
            .border_color(content(0.15))
            .text_size(px(12.))
            .text_color(content(1.))
            .child("No sessions stashed")
    }
}

/// liveAgents.ts's formatLiveElapsed.
fn live_elapsed(ms: u64) -> String {
    let seconds = ((ms + 500) / 1000).max(1);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let (minutes, rest) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        return if rest > 0 {
            format!("{minutes}m {rest}s")
        } else {
            format!("{minutes}m")
        };
    }
    let (hours, rest) = (minutes / 60, minutes % 60);
    if rest > 0 {
        format!("{hours}h {rest}m")
    } else {
        format!("{hours}h")
    }
}

/// Milliseconds until `live_elapsed` shows something else for a run this old:
/// labels count seconds for the first hour and minutes after that.
fn next_label_change(ms: u64) -> u64 {
    // live_elapsed rounds to the nearest second.
    let shown = ms + 500;
    let step = if shown >= 3_600_000 { 60_000 } else { 1_000 };
    step - shown % step
}

impl Shell {
    pub(super) fn toggle_stashed_sessions(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        let remove = ids
            .iter()
            .all(|id| self.workspace.stashed_sessions.contains(id));
        for &id in ids {
            if !self.session_summaries.contains_key(&id) {
                continue;
            }
            if remove {
                self.workspace.stashed_sessions.remove(&id);
                if self.workspace.stashed_needs_review.remove(&id) {
                    self.unseen_finished.insert(id);
                }
            } else if !self.session_metadata(id, cx).summary.archived {
                self.workspace.stashed_sessions.insert(id);
                if self.unseen_finished.contains(&id) {
                    self.workspace.stashed_needs_review.insert(id);
                }
                self.workspace.stashed_expanded = true;
            }
        }
        self.selected_sessions.clear();
        self.save_state(cx);
        self.invalidate_chrome(cx);
        cx.notify();
    }

    pub(super) fn remove_from_stash(&mut self, id: i64, cx: &mut Context<Self>) {
        let member = self.workspace.stashed_sessions.remove(&id);
        let review = self.workspace.stashed_needs_review.remove(&id);
        if member || review {
            self.save_state(cx);
            self.notify_sidebar(cx);
        }
    }

    pub(super) fn sync_stashed_review(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.workspace.stashed_sessions.contains(&id) {
            return;
        }
        let changed = if self.unseen_finished.contains(&id) {
            self.workspace.stashed_needs_review.insert(id)
        } else {
            self.workspace.stashed_needs_review.remove(&id)
        };
        if changed {
            self.save_state(cx);
            self.notify_sidebar(cx);
        }
    }

    pub(super) fn stashed_remote_activity(
        &mut self,
        id: i64,
        was_running: bool,
        running: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.stashed_sessions.contains(&id) {
            return;
        }
        if running {
            self.unseen_finished.remove(&id);
        } else if was_running {
            self.unseen_finished.insert(id);
        }
        self.sync_stashed_review(id, cx);
    }

    pub(super) fn acknowledge_visible_stashed(
        &mut self,
        shown: &HashSet<i64>,
        cx: &mut Context<Self>,
    ) {
        if !self.window_active {
            return;
        }
        let viewed: Vec<_> = self
            .workspace
            .stashed_needs_review
            .intersection(shown)
            .copied()
            .filter(|id| {
                self.session_summaries.contains_key(id)
                    && !self.session_metadata(*id, cx).busy
                    && self
                        .workspace
                        .reviews
                        .get(id)
                        .is_none_or(|review| !review.chat_hidden)
            })
            .collect();
        if viewed.is_empty() {
            return;
        }
        for id in viewed {
            self.workspace.stashed_needs_review.remove(&id);
            self.unseen_finished.remove(&id);
            self.refresh_session_mark(id, cx);
        }
        self.save_state(cx);
        self.notify_sidebar(cx);
    }

    fn stashed_session_ids(&self, cx: &App) -> Vec<i64> {
        self.order
            .iter()
            .copied()
            .filter(|id| {
                self.workspace.stashed_sessions.contains(id)
                    && !self.workspace.stashed_needs_review.contains(id)
                    && !self.unseen_finished.contains(id)
                    && !self.deleting.contains(id)
                    && self.session_summaries.contains_key(id)
                    && {
                        let session = self.session_metadata(*id, cx);
                        !session.summary.archived && !session.busy
                    }
            })
            .collect()
    }

    pub(super) fn stashed_agents_preview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ids = self.stashed_session_ids(cx);
        let count = ids.len();
        let expanded = count > 0 && self.workspace.stashed_expanded;
        let (progress, animating) = self.stash_motion.sample(expanded, cx.reduce_motion());
        let height = (count as f32 * 38. + 6.).min(240.);
        let frame = cx.weak_entity();
        let cards: Vec<_> = if progress > 0. || expanded {
            ids.into_iter()
                .map(|id| {
                    let session = self.session_metadata(id, cx);
                    let agent = LiveAgent {
                        id,
                        cwd: session.summary.cwd.clone(),
                        provider: session.summary.provider.clone(),
                        title: session.display_title(),
                        activity: String::new(),
                        started_at: None,
                        duration_ms: None,
                        needs_approval: false,
                        done: false,
                        stashed: true,
                    };
                    self.live_agent_card(agent, monocode_core::time::now_ms(), cx)
                })
                .collect()
        } else {
            Vec::new()
        };
        div()
            .id("stashed-agents")
            .debug_selector(|| "sidebar-stashed-card".into())
            .role(Role::Group)
            .aria_label(format!("{count} stashed sessions"))
            .flex_shrink_0()
            .px_2()
            .pb_2()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, cx| {
                        if animating {
                            window.request_animation_frame();
                            let _ = frame.update(cx, |this, cx| {
                                this.notify_sidebar(cx);
                                cx.notify();
                            });
                        }
                    },
                )
                .absolute()
                .size(px(1.)),
            )
            .child(
                div()
                    .rounded_lg()
                    .overflow_hidden()
                    .bg(content(0.025))
                    .child(
                        div()
                            .id("stashed-toggle")
                            .debug_selector(|| "stashed-toggle".into())
                            .role(Role::Button)
                            .aria_label("Stashed")
                            .aria_expanded(expanded)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(14.))
                            .py_1p5()
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                            .when(count == 0, |d| {
                                d.aria_description("No sessions stashed")
                                    .tooltip(|_, cx| cx.new(|_| EmptyStashTooltip).into())
                            })
                            .active(|s| s.bg(content(0.1)))
                            .child(icon("chevron-right", 12.).with_transformation(
                                gpui::Transformation::rotate(gpui::percentage(progress * 0.25)),
                            ))
                            .child(div().flex_1().min_w_0().child("Stashed"))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(content(0.4))
                                    .child(count.to_string()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if count > 0 {
                                    this.workspace.stashed_expanded =
                                        !this.workspace.stashed_expanded;
                                    this.save_state(cx);
                                    this.notify_sidebar(cx);
                                    cx.notify();
                                }
                            })),
                    )
                    .when(progress > 0. || expanded, |d| {
                        d.child(
                            div().h(px(height * progress)).overflow_hidden().child(
                                div()
                                    .id("stashed-list")
                                    .debug_selector(|| "stashed-list".into())
                                    .h(px(height))
                                    .opacity(progress.clamp(0., 1.))
                                    .flex()
                                    .flex_col()
                                    .gap_px()
                                    .px_1()
                                    .pb_1()
                                    .overflow_y_scroll()
                                    .children(cards),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn live_agents(&self, cx: &App) -> Vec<LiveAgent> {
        let mut agents: Vec<_> = self
            .order
            .iter()
            .filter_map(|id| {
                let metadata = self.session_metadata(*id, cx);
                let done = !metadata.busy
                    && (self.unseen_finished.contains(id)
                        || self.workspace.stashed_needs_review.contains(id));
                let working =
                    metadata.responding() || self.remote_marks.get(id).is_some_and(|state| state.0);
                if metadata.summary.archived || self.deleting.contains(id) || !(working || done) {
                    return None;
                }
                let (tool, started_at, duration_ms) = self
                    .sessions
                    .get(id)
                    .map(|view| {
                        view.read(cx)
                            .transcript
                            .read(cx)
                            .live_turn(&metadata.summary.cwd)
                    })
                    .unwrap_or_default();
                let needs_approval = metadata.needs_approval();
                Some(LiveAgent {
                    id: *id,
                    cwd: metadata.summary.cwd.clone(),
                    provider: metadata.summary.provider.clone(),
                    title: metadata.display_title(),
                    activity: if needs_approval {
                        "Need approval".into()
                    } else if done {
                        "Done".into()
                    } else {
                        tool.unwrap_or_else(|| "Working".into())
                    },
                    started_at,
                    duration_ms: duration_ms.filter(|_| done),
                    needs_approval,
                    done,
                    stashed: false,
                })
            })
            .collect();
        // compareLiveAgents: approvals first, finished last, then oldest first.
        agents.sort_by_key(|a| (!a.needs_approval, a.done, a.started_at.unwrap_or(u64::MAX)));
        agents
    }

    pub(super) fn live_agents_preview(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let show_all =
            self.workspace.preferences.working_agents && self.workspace.sidebar_activity_visible;
        let agents: Vec<_> = self
            .live_agents(cx)
            .into_iter()
            .filter(|agent| show_all || self.workspace.stashed_sessions.contains(&agent.id))
            .collect();
        let shown = !agents.is_empty();
        self.live_marks
            .retain(|id, _| shown && agents.iter().any(|a| a.id == *id && !a.done));
        let ticking = shown && agents.iter().any(|a| !a.done && a.started_at.is_some());
        let now = monocode_core::time::now_ms();
        self.live_next_change = agents
            .iter()
            .filter(|a| !a.done)
            .filter_map(|a| a.started_at)
            .map(|at| next_label_change(now.saturating_sub(at)))
            .min()
            .unwrap_or(1000);
        if !ticking {
            self.live_tick = None;
        } else if self.live_tick.is_none() {
            self.live_tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    let Ok(wait) = this.update(cx, |this, _| this.live_next_change) else {
                        break;
                    };
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(wait.max(50)))
                        .await;
                    // The card only matters while someone is looking at the app.
                    let result = this.update(cx, |this, cx| {
                        if crate::pulse::app_active(cx) {
                            this.notify_sidebar(cx);
                        }
                    });
                    if result.is_err() {
                        break;
                    }
                }
            }));
        }
        if !shown {
            self.live_agents_expanded = false;
            return None;
        }
        let count = agents.len();
        let extra = count.saturating_sub(LIVE_AGENT_CAP);
        let expanded = self.live_agents_expanded;
        let now = monocode_core::time::now_ms();
        let cards: Vec<_> = agents
            .into_iter()
            .take(if expanded { count } else { LIVE_AGENT_CAP })
            .map(|agent| self.live_agent_card(agent, now, cx))
            .collect();
        Some(
            div()
                .id("live-agents")
                .debug_selector(|| "sidebar-activity-card".into())
                .role(Role::Group)
                .aria_label(format!(
                    "{count} working {}",
                    if count == 1 { "agent" } else { "agents" }
                ))
                .flex_shrink_0()
                .px_2()
                .when(self.workspace.boxy_layout(), |d| d.pb_2())
                .child(
                    div()
                        .overflow_hidden()
                        .rounded_lg()
                        .bg(content(0.05))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px(px(14.))
                                .py_1p5()
                                .child(
                                    div()
                                        .size(px(6.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(accent_color())
                                        .shadow(vec![
                                            BoxShadow::new(px(0.), px(0.), accent_color())
                                                .blur_radius(px(8.)),
                                        ]),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child("Working"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(content(0.4))
                                        .child(count.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .id("live-agents-list")
                                .flex()
                                .flex_col()
                                .gap_px()
                                .px_1()
                                .when(extra == 0, |d| d.pb_1())
                                .when(expanded, |d| d.max_h(px(360.)).overflow_y_scroll())
                                .children(cards),
                        )
                        .when(extra > 0, |d| {
                            d.child(
                                div()
                                    .id("live-agents-more")
                                    .group("live-agents-more")
                                    .role(Role::Button)
                                    .aria_expanded(expanded)
                                    .cursor_pointer()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1()
                                    .px_2()
                                    .py_1p5()
                                    .text_size(px(11.))
                                    .text_color(content(0.5))
                                    .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                                    .child(
                                        icon(
                                            if expanded {
                                                "chevron-up"
                                            } else {
                                                "chevron-down"
                                            },
                                            12.,
                                        )
                                        .text_color(content(0.5))
                                        .group_hover("live-agents-more", |s| {
                                            s.text_color(content(1.))
                                        }),
                                    )
                                    .child(if expanded {
                                        "Show less".to_owned()
                                    } else {
                                        format!("{extra} more")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.live_agents_expanded = !this.live_agents_expanded;
                                        this.notify_sidebar(cx);
                                    })),
                            )
                        }),
                )
                .into_any(),
        )
    }

    fn live_agent_card(
        &mut self,
        agent: LiveAgent,
        now: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = agent.id;
        let project = self.project_label(&agent.cwd);
        let elapsed = if agent.done {
            agent.duration_ms.map(live_elapsed)
        } else {
            agent
                .started_at
                .map(|at| live_elapsed(now.saturating_sub(at)))
        };
        let selected = self.selected_sessions.contains(&id)
            || (self.workspace.active == Some(id) && !self.mono_active(cx));
        if agent.stashed {
            let cross_project = agent.cwd != self.workspace.project;
            return div()
                .id(("stashed-agent", id as usize))
                .debug_selector(move || format!("stashed-agent-{id}"))
                .role(Role::Button)
                .aria_label(format!("{}, {}", agent.title, project))
                .cursor_pointer()
                .w_full()
                .h(px(36.))
                .flex_shrink_0()
                .rounded_md()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .when(selected, |d| d.bg(content(0.08)))
                .hover(|s| s.bg(content(0.06)))
                .active(|s| s.bg(content(0.12)))
                .child(provider_icon(&agent.provider, 14.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(content(0.85))
                                .child(agent.title),
                        )
                        .when(cross_project, |d| {
                            d.child(
                                div()
                                    .truncate()
                                    .text_size(px(10.))
                                    .line_height(px(12.))
                                    .text_color(content(0.4))
                                    .child(project),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected_sessions.clear();
                    this.selection_anchor = Some(id);
                    this.open(id, window, cx);
                    this.invalidate_chrome(cx);
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.context_selection = true;
                        this.selected_sessions.clear();
                        this.selected_sessions.insert(id);
                        this.open_menu(
                            MenuTarget::Session(id),
                            Anchor::Point(event.position),
                            window,
                            cx,
                        );
                    }),
                )
                .into_any_element();
        }
        let status: AnyElement = if agent.needs_approval {
            icon("alert-circle", 12.)
                .text_color(rgb(AMBER))
                .into_any_element()
        } else if agent.done {
            icon("check", 12.)
                .text_color(rgb(EMERALD))
                .into_any_element()
        } else {
            let provider = agent.provider.clone();
            let mark = self
                .live_marks
                .entry(id)
                .or_insert_with(|| {
                    cx.new(|cx| {
                        let mut mark = SessionMark::tab(provider.clone());
                        mark.set(&provider, MarkState::Working, cx);
                        mark
                    })
                })
                .clone();
            div()
                .size(px(12.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(mark)
                .into_any_element()
        };
        let label = [
            Some(agent.title.clone()),
            Some(project.clone()),
            Some(agent.activity.clone()),
            elapsed.clone(),
        ]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
        let prefix = if agent.stashed {
            "stashed-agent"
        } else {
            "live-agent"
        };
        div()
            .id((prefix, id as usize))
            .debug_selector(move || format!("{prefix}-{id}"))
            .role(Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .w_full()
            .flex()
            .flex_col()
            .rounded_md()
            .px_2()
            .py_1p5()
            .when(selected, |d| d.bg(content(0.1)))
            .when(!selected, |d| d.hover(|s| s.bg(content(0.08))))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.project_mark(&agent.cwd, 8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(content(1.))
                            .child(agent.title),
                    ),
            )
            .when(!agent.stashed, |d| {
                d.child(
                    div()
                        .mt_1()
                        .pl_4()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(11.))
                        .line_height(px(14.))
                        .text_color(if agent.needs_approval {
                            rgb(AMBER).into()
                        } else if agent.done {
                            rgb(EMERALD).into()
                        } else {
                            content(0.5)
                        })
                        .child(status)
                        .child(div().min_w_0().truncate().child(agent.activity)),
                )
            })
            .child(
                div()
                    .mt_1()
                    .pl_4()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .text_color(content(0.45))
                    .child(provider_icon(&agent.provider, 12.))
                    .child(div().flex_1().min_w_0().truncate().child(project))
                    .children(elapsed.map(|elapsed| div().flex_shrink_0().child(elapsed))),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected_sessions.clear();
                this.selection_anchor = Some(id);
                this.open(id, window, cx);
                this.invalidate_chrome(cx);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.context_selection = true;
                    this.selected_sessions.clear();
                    this.selected_sessions.insert(id);
                    this.open_menu(
                        MenuTarget::Session(id),
                        Anchor::Point(event.position),
                        window,
                        cx,
                    );
                }),
            )
            .into_any()
    }
}
#[cfg(test)]
mod stash_tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[test]
    fn stash_reveal_reverses_from_its_current_position_and_honors_reduce_motion() {
        let mut motion = StashMotion::default();
        assert_eq!(motion.sample(false, false), (0., false));
        assert_eq!(motion.sample(true, false), (0., true));
        motion
            .slide
            .as_ref()
            .unwrap()
            .freeze_elapsed(std::time::Duration::from_millis(50));
        let (opened, moving) = motion.sample(true, false);
        assert!(opened > 0. && opened < 1. && moving);
        let (reversed, moving) = motion.sample(false, false);
        assert!((opened - reversed).abs() < 0.01 && moving);
        assert_eq!(motion.sample(false, true), (0., false));
        assert_eq!(motion.sample(true, true), (1., false));
        assert!(motion.slide.is_none());
    }

    #[gpui::test]
    fn stashed_sessions_move_to_working_until_viewed_and_keep_membership(cx: &mut TestAppContext) {
        let (window, stashed, other) = super::super::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.window_active = true;
                shell.workspace.active = Some(other);
                shell.workspace.project = shell.session_metadata(stashed, cx).summary.cwd.clone();
                let before = shell.sidebar_session_ids(cx);
                assert!(before.contains(&stashed));
                shell.toggle_stashed_sessions(&[stashed], cx);
                assert_eq!(shell.stashed_session_ids(cx), vec![stashed]);
                assert_eq!(shell.sidebar_session_ids(cx), before);
                shell.sessions[&stashed].update(cx, |chat, _| chat.busy = true);
                shell.refresh_session_mark(stashed, cx);
                assert!(shell.stashed_session_ids(cx).is_empty());
                assert!(
                    shell
                        .live_agents(cx)
                        .iter()
                        .any(|agent| agent.id == stashed && !agent.done)
                );
                shell.sessions[&stashed].update(cx, |chat, _| chat.busy = false);
                shell.refresh_session_mark(stashed, cx);
                assert!(shell.workspace.stashed_needs_review.contains(&stashed));
                assert!(shell.stashed_session_ids(cx).is_empty());
                assert!(
                    shell
                        .live_agents(cx)
                        .iter()
                        .any(|agent| agent.id == stashed && agent.done)
                );
                shell.workspace.preferences.working_agents = false;
                shell.workspace.sidebar_activity_visible = false;
                assert!(shell.live_agents_preview(cx).is_some());
                let saved = serde_json::to_string(&shell.workspace).unwrap();
                let restored = Workspace::restore(
                    Some(&saved),
                    &[(stashed, "/work/one".into()), (other, "/work/two".into())],
                    "/work/two",
                );
                assert!(restored.stashed_sessions.contains(&stashed));
                assert!(restored.stashed_needs_review.contains(&stashed));
                // Simply seeing its project list or hovering the card isn't a view.
                shell.acknowledge_visible_stashed(&HashSet::from([other]), cx);
                assert!(shell.workspace.stashed_needs_review.contains(&stashed));
                shell.acknowledge_visible_stashed(&HashSet::from([stashed]), cx);
                assert!(!shell.workspace.stashed_needs_review.contains(&stashed));
                assert!(!shell.unseen_finished.contains(&stashed));
                assert_eq!(shell.stashed_session_ids(cx), vec![stashed]);
                assert!(shell.workspace.stashed_sessions.contains(&stashed));
                shell.toggle_stashed_sessions(&[stashed], cx);
                assert!(!shell.workspace.stashed_sessions.contains(&stashed));
                shell.workspace.project = shell.session_metadata(stashed, cx).summary.cwd.clone();
                assert!(shell.sidebar_session_ids(cx).contains(&stashed));
            })
            .unwrap();
    }

    #[gpui::test]
    fn stash_keeps_project_order_tabs_and_pins_in_every_sidebar_layout(cx: &mut TestAppContext) {
        let (window, id, _) = super::super::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.workspace.project = shell.session_metadata(id, cx).summary.cwd.clone();
                for (classic, boxy) in [(false, false), (false, true), (true, true)] {
                    shell.workspace.classic_layout = classic;
                    shell.workspace.new_layout_boxy = boxy;
                    let before = shell.sidebar_session_ids(cx);
                    let order = shell.order.clone();
                    let tabs = shell.workspace.tabs.clone();
                    let pinned = shell.session_metadata(id, cx).summary.pinned;
                    shell.toggle_stashed_sessions(&[id], cx);
                    assert!(shell.stashed_session_ids(cx).contains(&id));
                    assert_eq!(shell.sidebar_session_ids(cx), before);
                    assert_eq!(shell.order, order);
                    assert_eq!(shell.workspace.tabs, tabs);
                    assert_eq!(shell.session_metadata(id, cx).summary.pinned, pinned);
                    shell.toggle_stashed_sessions(&[id], cx);
                    assert_eq!(shell.sidebar_session_ids(cx), before);
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn stashed_active_chat_is_unseen_while_window_is_inactive(cx: &mut TestAppContext) {
        let (window, id, _) = super::super::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.workspace.active = Some(id);
                shell.window_active = false;
                shell.toggle_stashed_sessions(&[id], cx);
                shell.sessions[&id].update(cx, |chat, _| chat.busy = true);
                shell.refresh_session_mark(id, cx);
                shell.sessions[&id].update(cx, |chat, _| chat.busy = false);
                shell.refresh_session_mark(id, cx);
                assert!(shell.workspace.stashed_needs_review.contains(&id));
                shell.acknowledge_visible_stashed(&HashSet::from([id]), cx);
                assert!(shell.workspace.stashed_needs_review.contains(&id));
                shell.window_active = true;
                shell.acknowledge_visible_stashed(&HashSet::from([id]), cx);
                assert!(shell.stashed_session_ids(cx).contains(&id));
            })
            .unwrap();
    }

    #[gpui::test]
    fn stash_header_is_always_present_and_one_card_can_collapse_in_both_layouts(
        cx: &mut TestAppContext,
    ) {
        // This checks layout and click behavior; animation transitions and
        // reversals have their own deterministic StashMotion clock test above.
        cx.update(|cx| cx.set_reduce_motion(true));
        let (window, id, _) = super::super::tests::window(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        for classic in [false, true] {
            window
                .update(visual, |shell, _, cx| {
                    shell.workspace.classic_layout = classic;
                    shell.workspace.project_rail_open = false;
                    shell.workspace.stashed_sessions.clear();
                    shell.workspace.stashed_needs_review.clear();
                    shell.invalidate_chrome(cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("sidebar-stashed-card").is_some());
            assert!(visual.debug_bounds("stashed-list").is_none());
            window
                .update(visual, |shell, _, cx| {
                    shell.toggle_stashed_sessions(&[id], cx)
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("stashed-list").is_some());
            assert!(
                visual
                    .debug_bounds(Box::leak(format!("stashed-agent-{id}").into_boxed_str()))
                    .is_some()
            );
            let header = visual.debug_bounds("stashed-toggle").unwrap();
            visual.simulate_click(header.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("stashed-list").is_none());
            window
                .update(visual, |shell, _, _| {
                    assert!(!shell.workspace.stashed_expanded)
                })
                .unwrap();
            let header = visual.debug_bounds("stashed-toggle").unwrap();
            visual.simulate_click(header.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("stashed-list").is_some());
        }
    }

    #[test]
    fn stash_restore_prunes_deleted_sessions_and_orphan_review_markers() {
        let state = Workspace {
            stashed_sessions: HashSet::from([1, 2]),
            stashed_needs_review: HashSet::from([1, 2, 3]),
            stashed_expanded: false,
            ..Default::default()
        };
        let restored = Workspace::restore(
            Some(&serde_json::to_string(&state).unwrap()),
            &[(1, "/work".into()), (3, "/work".into())],
            "/work",
        );
        assert_eq!(restored.stashed_sessions, HashSet::from([1]));
        assert_eq!(restored.stashed_needs_review, HashSet::from([1]));
        assert!(!restored.stashed_expanded);
        let old = Workspace::restore(Some("{}"), &[(1, "/work".into())], "/work");
        assert!(old.stashed_sessions.is_empty() && old.stashed_needs_review.is_empty());
    }

    #[gpui::test]
    fn remote_stashed_activity_waits_for_review_after_a_real_running_transition(
        cx: &mut TestAppContext,
    ) {
        let (window, id, _) = super::super::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.toggle_stashed_sessions(&[id], cx);
                shell.stashed_remote_activity(id, false, false, cx);
                assert!(!shell.workspace.stashed_needs_review.contains(&id));
                shell.remote_marks.insert(id, (true, false));
                shell.stashed_remote_activity(id, false, true, cx);
                assert!(shell.stashed_session_ids(cx).is_empty());
                assert!(
                    shell
                        .live_agents(cx)
                        .iter()
                        .any(|agent| agent.id == id && !agent.done)
                );
                shell.remote_marks.insert(id, (false, false));
                shell.stashed_remote_activity(id, true, false, cx);
                assert!(shell.workspace.stashed_needs_review.contains(&id));
                assert!(
                    shell
                        .live_agents(cx)
                        .iter()
                        .any(|agent| agent.id == id && agent.done)
                );
                shell.window_active = true;
                shell.acknowledge_visible_stashed(&HashSet::from([id]), cx);
                assert!(shell.stashed_session_ids(cx).contains(&id));
            })
            .unwrap();
    }

    #[gpui::test]
    fn restored_stashed_completion_stays_in_working_without_loading_its_history(
        cx: &mut TestAppContext,
    ) {
        let (window, id, _) = super::super::tests::window(cx);
        let (store, summaries, saved) = window
            .update(cx, |shell, _, _| {
                shell.workspace.stashed_sessions.insert(id);
                shell.workspace.stashed_needs_review.insert(id);
                (
                    shell.store.clone(),
                    shell.session_summaries.values().cloned().collect(),
                    serde_json::to_string(&shell.workspace).unwrap(),
                )
            })
            .unwrap();
        let restored = cx.update(|cx| {
            cx.new(|cx| Shell::new(store, summaries, "/work/monocode".into(), Some(saved), cx))
        });
        restored.update(cx, |shell, cx| {
            assert!(shell.workspace.stashed_needs_review.contains(&id));
            assert!(shell.unseen_finished.contains(&id));
            assert!(shell.stashed_session_ids(cx).is_empty());
            assert!(
                shell
                    .live_agents(cx)
                    .iter()
                    .any(|agent| agent.id == id && agent.done)
            );
            shell.ensure_session(id, cx);
            shell.refresh_session_mark(id, cx);
            assert!(shell.workspace.stashed_needs_review.contains(&id));
        });
    }
}
