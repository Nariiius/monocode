//! Project floating window (Ghostex floating-window pattern borrowed):
//! a per-project task panel that floats anywhere, docks to a screen
//! edge as a thin tab when dropped near it (snap range 28px, tab 24px),
//! expands on hover (and collapses 350ms after the pointer leaves),
//! and remembers its place per screen in `project-float.json`.
//! Drag the header to move it; drop near an edge to dock.
use super::*;
use gpui::{EventEmitter, MouseButton, MouseDownEvent, MouseMoveEvent};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FloatLayout {
    Floating,
    Docked(monocode_core::float_state::DockEdge),
    DockedOpen(monocode_core::float_state::DockEdge),
}

#[derive(Clone, Debug)]
pub(crate) enum TaskRef {
    Bead { id: String },
    Todo { lane: usize, line: usize },
    Plan { plan_id: String, task_id: String },
}

#[derive(Clone)]
pub(crate) struct FloatTask {
    pub task_ref: TaskRef,
    pub title: String,
    pub meta: String,
    /// 0 in progress · 1 open · 2 blocked
    pub group: u8,
    pub brief: String,
}

pub(crate) enum Event {
    Close,
    StartCloud,
    AddTask(String),
    DelegateAll,
    Delegate(FloatTask),
    Assign { session_id: i64, task: FloatTask },
    MarkDone(FloatTask),
}

const FULL_W: f32 = 680.;
const FULL_H: f32 = 600.;

struct Drag {
    start_pos: gpui::Point<gpui::Pixels>,
    start_origin: gpui::Point<gpui::Pixels>,
    rel_offset: gpui::Point<gpui::Pixels>,
    moved: bool,
}

pub(crate) struct ProjectFloat {
    project: PathBuf,
    plans_root: PathBuf,
    tasks: Vec<FloatTask>,
    sessions: Vec<(i64, String)>,
    selected: Option<usize>,
    task_input: gpui::Entity<crate::input::Input>,
    layout: FloatLayout,
    drag: Option<Drag>,
    hovered: bool,
    hover_generation: u64,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

fn group_name(group: u8) -> &'static str {
    match group {
        0 => "In progress",
        2 => "Blocked",
        _ => "Open",
    }
}

pub(crate) fn load_tasks(project: &Path, plans_root: &Path) -> Vec<FloatTask> {
    let mut tasks: Vec<FloatTask> = Vec::new();
    for bead in monocode_core::beads::list(project) {
        let group = match bead.status {
            monocode_core::beads::BeadStatus::InProgress => 0,
            monocode_core::beads::BeadStatus::Blocked => 2,
            monocode_core::beads::BeadStatus::Done => continue,
            monocode_core::beads::BeadStatus::Open => 1,
        };
        let mut brief = bead.title.clone();
        if !bead.body.trim().is_empty() {
            brief.push_str(&format!(
                "\n\n{}",
                monocode_core::response::limit(bead.body.trim(), 800)
            ));
        }
        tasks.push(FloatTask {
            task_ref: TaskRef::Bead {
                id: bead.id.clone(),
            },
            title: bead.title.clone(),
            meta: format!("bead {} · P{}", bead.id, bead.priority),
            group,
            brief,
        });
    }
    let board = monocode_core::todo_board::load(project);
    let done_lane = board.done_lane();
    for (lane_ix, lane) in board.lanes.iter().enumerate() {
        if Some(lane_ix) == done_lane {
            continue;
        }
        let title_lower = lane.title.to_lowercase();
        let group = if title_lower.contains("block") {
            2
        } else if title_lower.contains("progress")
            || title_lower.contains("doing")
            || title_lower.contains("active")
            || title_lower.contains("wip")
        {
            0
        } else {
            1
        };
        for card in &lane.cards {
            if card.done {
                continue;
            }
            tasks.push(FloatTask {
                task_ref: TaskRef::Todo {
                    lane: lane_ix,
                    line: card.line,
                },
                title: card.text.clone(),
                meta: format!("todo · {}", lane.title),
                group,
                brief: card.text.clone(),
            });
        }
    }
    let project_str = project.display().to_string();
    for plan in monocode_core::orchestrate::load_plans(plans_root) {
        if plan.cwd != project_str {
            continue;
        }
        for task in &plan.tasks {
            let group = match task.status {
                monocode_core::orchestrate::TaskStatus::Running => 0,
                monocode_core::orchestrate::TaskStatus::Pending => 1,
                _ => continue,
            };
            tasks.push(FloatTask {
                task_ref: TaskRef::Plan {
                    plan_id: plan.id.clone(),
                    task_id: task.id.clone(),
                },
                title: task.title.clone(),
                meta: format!("plan · {}", plan.title),
                group,
                brief: format!("{}\n\nGoal: {}", task.title, plan.goal),
            });
        }
    }
    tasks.sort_by_key(|task| task.group);
    tasks
}

/// Theme-chip button (MonoCode design system: hairline border, tone fill).
fn mini_button<F>(
    cx: &mut Context<ProjectFloat>,
    id: String,
    label: impl Into<gpui::SharedString>,
    tone: crate::theme::Chip,
    on_click: F,
) -> gpui::AnyElement
where
    F: Fn(&mut ProjectFloat, &mut Context<ProjectFloat>) + 'static,
{
    crate::theme::chip_button(id, None, label, tone)
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .into_any_element()
}

impl ProjectFloat {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            project: PathBuf::new(),
            plans_root: PathBuf::new(),
            tasks: Vec::new(),
            sessions: Vec::new(),
            selected: None,
            task_input: cx.new(|cx| {
                crate::input::Input::field(
                    "New task",
                    "New task title…",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            layout: FloatLayout::Floating,
            drag: None,
            hovered: false,
            hover_generation: 0,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn set_project(
        &mut self,
        project: PathBuf,
        plans_root: PathBuf,
        sessions: Vec<(i64, String)>,
        layout: FloatLayout,
        cx: &mut Context<Self>,
    ) {
        self.project = project;
        self.plans_root = plans_root;
        self.layout = layout;
        self.refresh_sessions(sessions, cx);
    }

    pub(crate) fn refresh_sessions(
        &mut self,
        sessions: Vec<(i64, String)>,
        cx: &mut Context<Self>,
    ) {
        self.sessions = sessions;
        self.reload(cx);
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.tasks = load_tasks(&self.project, &self.plans_root);
        if self.selected.is_some_and(|ix| ix >= self.tasks.len()) {
            self.selected = None;
        }
        cx.notify();
    }

    fn selected_task(&self) -> Option<FloatTask> {
        self.selected.and_then(|ix| self.tasks.get(ix)).cloned()
    }

    fn display_key(&self, window: &Window, cx: &App) -> String {
        match window.display(cx) {
            Some(display) => display
                .uuid()
                .map(|uuid| uuid.to_string())
                .unwrap_or_else(|_| format!("{:?}", display.id())),
            None => "primary".to_string(),
        }
    }

    fn display_size(&self, window: &Window, cx: &App) -> (f32, f32) {
        match window.display(cx) {
            Some(display) => {
                let size = display.bounds().size;
                (f32::from(size.width), f32::from(size.height))
            }
            None => (1920., 1080.),
        }
    }

    fn persist(
        &self,
        window: &Window,
        cx: &App,
        dock: Option<monocode_core::float_state::DockEdge>,
    ) {
        if self.plans_root.as_os_str().is_empty() {
            return;
        }
        let key = self.display_key(window, cx);
        let bounds = window.bounds();
        let mut state = monocode_core::float_state::load(&self.plans_root);
        state.display = Some(key.clone());
        state.placements.insert(
            key.clone(),
            monocode_core::float_state::SavedPlacement {
                x: f32::from(bounds.origin.x),
                y: f32::from(bounds.origin.y),
                dock,
            },
        );
        if dock.is_none() {
            state.frame = Some(monocode_core::float_state::SavedWindowFrame {
                display: key,
                x: f32::from(bounds.origin.x),
                y: f32::from(bounds.origin.y),
                width: f32::from(bounds.size.width),
                height: f32::from(bounds.size.height),
            });
        }
        let _ = monocode_core::float_state::save(&self.plans_root, &state);
    }

    fn frame_for(
        &self,
        window: &Window,
        cx: &App,
        layout: FloatLayout,
    ) -> gpui::Bounds<gpui::Pixels> {
        use monocode_core::float_state::{DockEdge, TAB_HEIGHT, TAB_WIDTH};
        let current = window.bounds();
        let (disp_w, disp_h) = self.display_size(window, cx);
        let cur_x = f32::from(current.origin.x);
        let cur_y = f32::from(current.origin.y);
        let cur_h = f32::from(current.size.height);
        let center_y = cur_y + cur_h / 2.;
        let (x, y, w, h) = match layout {
            FloatLayout::Docked(edge) => {
                let x = match edge {
                    DockEdge::Left => 0.,
                    DockEdge::Right => disp_w - TAB_WIDTH,
                };
                (x, center_y - TAB_HEIGHT / 2., TAB_WIDTH, TAB_HEIGHT)
            }
            FloatLayout::DockedOpen(edge) => {
                let x = match edge {
                    DockEdge::Left => 0.,
                    DockEdge::Right => disp_w - FULL_W,
                };
                (x, center_y - FULL_H / 2., FULL_W, FULL_H)
            }
            FloatLayout::Floating => (cur_x, cur_y, f32::from(current.size.width), cur_h),
        };
        let (x, y) =
            monocode_core::float_state::clamp_origin((x, y), (w, h), (0., 0., disp_w, disp_h));
        gpui::Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(w), px(h)))
    }

    fn apply_layout(&mut self, window: &mut Window, cx: &mut Context<Self>, layout: FloatLayout) {
        self.layout = layout;
        let frame = self.frame_for(window, cx, layout);
        let resized = window.bounds().size != frame.size;
        window.set_window_frame(frame);
        if resized {
            window.bounds_changed(cx);
        }
        cx.notify();
    }

    fn on_drag_start(&mut self, event: &MouseDownEvent, window: &Window) {
        if event.button != MouseButton::Left {
            return;
        }
        let origin = window.bounds().origin;
        self.drag = Some(Drag {
            start_pos: event.position,
            start_origin: origin,
            rel_offset: gpui::point(event.position.x - origin.x, event.position.y - origin.y),
            moved: false,
        });
        self.hover_generation += 1;
    }

    fn on_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let delta_x = f32::from(event.position.x - drag.start_pos.x);
        let delta_y = f32::from(event.position.y - drag.start_pos.y);
        if !drag.moved && delta_x.abs() < 3. && delta_y.abs() < 3. {
            return;
        }
        let was_docked = matches!(
            self.layout,
            FloatLayout::Docked(_) | FloatLayout::DockedOpen(_)
        );
        drag.moved = true;
        if was_docked {
            // Undock into a full floating panel, cursor keeping its grip spot.
            self.layout = FloatLayout::Floating;
            let origin = gpui::point(
                event.position.x - drag.rel_offset.x,
                event.position.y - drag.rel_offset.y,
            );
            let frame = gpui::Bounds::new(origin, gpui::size(px(FULL_W), px(FULL_H)));
            window.set_window_frame(frame);
            window.bounds_changed(cx);
            drag.start_origin = origin;
            drag.start_pos = event.position;
            cx.notify();
            return;
        }
        let origin = gpui::point(
            drag.start_origin.x + px(delta_x),
            drag.start_origin.y + px(delta_y),
        );
        let size = window.bounds().size;
        window.set_window_frame(gpui::Bounds::new(origin, size));
    }

    fn on_drag_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if !drag.moved {
            return;
        }
        let bounds = window.bounds();
        let (disp_w, disp_h) = self.display_size(window, cx);
        let edge = monocode_core::float_state::dock_edge_for(
            disp_w,
            f32::from(bounds.origin.x),
            f32::from(bounds.size.width),
        );
        match edge {
            Some(edge) => {
                self.apply_layout(window, cx, FloatLayout::Docked(edge));
                self.persist(window, cx, Some(edge));
            }
            None => {
                self.layout = FloatLayout::Floating;
                let (x, y) = monocode_core::float_state::clamp_origin(
                    (f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
                    (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                    (0., 0., disp_w, disp_h),
                );
                if x != f32::from(bounds.origin.x) || y != f32::from(bounds.origin.y) {
                    window.set_window_frame(gpui::Bounds::new(
                        gpui::point(px(x), px(y)),
                        bounds.size,
                    ));
                }
                self.persist(window, cx, None);
            }
        }
        cx.notify();
    }

    fn on_hover(&mut self, hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.hovered = hovered;
        self.hover_generation += 1;
        if hovered {
            if let FloatLayout::Docked(edge) = self.layout {
                self.apply_layout(window, cx, FloatLayout::DockedOpen(edge));
            }
            return;
        }
        // Collapse back to the tab after a short grace (Ghostex: 350ms).
        let generation = self.hover_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    monocode_core::float_state::DOCK_CLOSE_DELAY_MS,
                ))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.hover_generation == generation && !this.hovered && this.drag.is_none() {
                    if let FloatLayout::DockedOpen(edge) = this.layout {
                        this.apply_layout(window, cx, FloatLayout::Docked(edge));
                    }
                }
            });
        })
        .detach();
    }
}

impl EventEmitter<Event> for ProjectFloat {}
impl Focusable for ProjectFloat {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ProjectFloat {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Docked tab: thin rail at the screen edge.
        if let FloatLayout::Docked(edge) = self.layout {
            use monocode_core::float_state::DockEdge;
            let initial = self
                .project
                .file_name()
                .map(|name| {
                    name.to_string_lossy()
                        .chars()
                        .next()
                        .unwrap_or('P')
                        .to_ascii_uppercase()
                })
                .unwrap_or('P');
            let open_count = self.tasks.len();
            let chevron = match edge {
                DockEdge::Left => "›",
                DockEdge::Right => "‹",
            };
            return div()
                .id("project-float-tab")
                .key_context("ProjectFloat")
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .pt(px(10.))
                .bg(background_base())
                .text_color(content(0.85))
                .border_color(content(0.15))
                .when(edge == DockEdge::Left, |div| div.border_r_1())
                .when(edge == DockEdge::Right, |div| div.border_l_1())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event, window, _cx| this.on_drag_start(event, window)),
                )
                .on_mouse_move(
                    cx.listener(|this, event, window, cx| this.on_drag_move(event, window, cx)),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.on_drag_end(window, cx)),
                )
                .on_hover(
                    cx.listener(|this, hovered, window, cx| this.on_hover(*hovered, window, cx)),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(initial.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.6))
                        .child(open_count.to_string()),
                )
                .child(div().text_size(px(14.)).child(chevron))
                .into_any_element();
        }
        let project_name = self
            .project
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.project.display().to_string());
        let mut ui = div()
            .id("project-float")
            .key_context("ProjectFloat")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.85))
            .on_mouse_move(
                cx.listener(|this, event, window, cx| this.on_drag_move(event, window, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.on_drag_end(window, cx)),
            )
            .on_hover(cx.listener(|this, hovered, window, cx| this.on_hover(*hovered, window, cx)));
        // Draggable header (Ghostex-style press-and-drag from the header).
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(12.))
            .py(px(10.))
            .border_b_1()
            .border_color(content(0.08))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, _cx| this.on_drag_start(event, window)),
            );
        header = header
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(format!("Project · {project_name}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child(self.project.display().to_string()),
            )
            .child(mini_button(
                cx,
                "project-float-cloud".to_string(),
                "Start in cloud".to_string(),
                crate::theme::Chip::Quiet,
                |_this, cx| cx.emit(Event::StartCloud),
            ))
            .child(div().w(px(4.)))
            .child(mini_button(
                cx,
                "project-float-close".to_string(),
                "Close".to_string(),
                crate::theme::Chip::Quiet,
                |_this, cx| cx.emit(Event::Close),
            ));
        ui = ui.child(header);
        // Atomic intake: type a task, hit Add — it lands on the board.
        // (/add-tasks in the composer does whole pasted lists.)
        let mut add_row = div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(content(0.08));
        add_row = add_row.child(div().flex_1().child(self.task_input.clone()));
        add_row = add_row.child(mini_button(
            cx,
            "project-float-add".to_string(),
            "Add task".to_string(),
            crate::theme::Chip::Primary,
            |this, cx| {
                let title = this.task_input.read(cx).content.trim().to_string();
                if !title.is_empty() {
                    cx.emit(Event::AddTask(title));
                }
            },
        ));
        ui = ui.child(add_row);
        let mut body = div()
            .id("project-float-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_2()
            .p_3();
        if self.tasks.is_empty() {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("No open tasks in this project. Add beads or a TODO.md, or run /captain in a chat — plan tasks appear here too."),
            );
        }
        for group in [0u8, 1, 2] {
            let indexed: Vec<(usize, &FloatTask)> = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, task)| task.group == group)
                .collect();
            if indexed.is_empty() {
                continue;
            }
            body = body.child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.6))
                    .child(format!("{} ({})", group_name(group), indexed.len())),
            );
            for (ix, task) in indexed {
                let selected = self.selected == Some(ix);
                body = body.child(
                    div()
                        .id(format!("project-float-task-{ix}"))
                        .role(Role::Button)
                        .aria_label(task.title.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |div| div.bg(content(0.12)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .child(task.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(task.meta.clone()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected = Some(ix);
                            cx.notify();
                        })),
                );
            }
        }
        ui = ui.child(body);
        // Action bar
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px(px(12.))
            .py(px(10.))
            .border_t_1()
            .border_color(content(0.08));
        bar = bar.child(mini_button(
            cx,
            "project-float-delegate-all".to_string(),
            "Delegate all open".to_string(),
            crate::theme::Chip::Quiet,
            |_this, cx| cx.emit(Event::DelegateAll),
        ));
        bar = bar.child(mini_button(
            cx,
            "project-float-delegate".to_string(),
            "Delegate to worker".to_string(),
            crate::theme::Chip::Primary,
            |this, cx| {
                if let Some(task) = this.selected_task() {
                    cx.emit(Event::Delegate(task));
                }
            },
        ));
        bar = bar.child(mini_button(
            cx,
            "project-float-done".to_string(),
            "Mark done".to_string(),
            crate::theme::Chip::Quiet,
            |this, cx| {
                if let Some(task) = this.selected_task() {
                    cx.emit(Event::MarkDone(task));
                }
            },
        ));
        if !self.sessions.is_empty() {
            bar = bar.child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child("Assign to:"),
            );
            for (session_id, title) in self.sessions.iter().take(8) {
                let session_id = *session_id;
                let label: String = title.chars().take(22).collect();
                bar = bar.child(mini_button(
                    cx,
                    format!("project-float-assign-{session_id}"),
                    label,
                    crate::theme::Chip::Quiet,
                    move |this, cx| {
                        if let Some(task) = this.selected_task() {
                            cx.emit(Event::Assign { session_id, task });
                        }
                    },
                ));
            }
        }
        ui.child(bar).into_any_element()
    }
}
