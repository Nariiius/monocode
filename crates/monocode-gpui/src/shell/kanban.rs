//! Kanban board (Ghostex plugin parity): beads + TODO.md cards from
//! every open project in four status columns, with inline moves.
use super::*;
use gpui::EventEmitter;
use std::path::{Path, PathBuf};

pub(crate) enum Event {
    Close,
    OpenBead { project: PathBuf, id: String },
}

#[derive(Clone)]
enum CardKind {
    Bead {
        project: PathBuf,
        bead: monocode_core::beads::Bead,
    },
    Todo {
        project: PathBuf,
        lane: usize,
        card: monocode_core::todo_board::TodoCard,
    },
}

#[derive(Clone)]
struct KanbanCard {
    kind: CardKind,
    column: usize,
    title: String,
    meta: String,
}

pub(crate) struct Kanban {
    projects: Vec<String>,
    cards: Vec<KanbanCard>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

const COLUMN_NAMES: [&str; 4] = ["Open", "In progress", "Blocked", "Done"];

fn lane_column(board: &monocode_core::todo_board::TodoBoard, lane_index: usize) -> usize {
    if board.done_lane() == Some(lane_index) {
        return 3;
    }
    let title = board.lanes[lane_index].title.to_lowercase();
    if title.contains("block") {
        2
    } else if title.contains("progress")
        || title.contains("doing")
        || title.contains("active")
        || title.contains("wip")
    {
        1
    } else {
        0
    }
}

fn lane_for_column(
    board: &monocode_core::todo_board::TodoBoard,
    column: usize,
) -> Option<monocode_core::todo_board::Lane> {
    if column == 3 {
        let index = board.done_lane()?;
        return board.lanes.get(index).cloned();
    }
    board
        .lanes
        .iter()
        .enumerate()
        .find(|(index, _)| lane_column(board, *index) == column)
        .map(|(_, lane)| lane.clone())
}

fn project_label(project: &str) -> String {
    Path::new(project)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| project.to_string())
}

fn load_cards(projects: &[String]) -> Vec<KanbanCard> {
    let mut cards = Vec::new();
    for project in projects.iter().take(16) {
        let root = PathBuf::from(project);
        let label = project_label(project);
        for bead in monocode_core::beads::list(&root) {
            let column = match bead.status {
                monocode_core::beads::BeadStatus::Open => 0,
                monocode_core::beads::BeadStatus::InProgress => 1,
                monocode_core::beads::BeadStatus::Blocked => 2,
                monocode_core::beads::BeadStatus::Done => 3,
            };
            cards.push(KanbanCard {
                meta: format!("bead {label} · P{} · {}", bead.priority, bead.id),
                title: bead.title.clone(),
                column,
                kind: CardKind::Bead {
                    project: root.clone(),
                    bead,
                },
            });
        }
        let board = monocode_core::todo_board::load(&root);
        for (lane_index, lane) in board.lanes.iter().enumerate() {
            for card in &lane.cards {
                let column = if card.done {
                    3
                } else {
                    lane_column(&board, lane_index)
                };
                cards.push(KanbanCard {
                    meta: format!("todo {label} · {}", lane.title),
                    title: card.text.clone(),
                    column,
                    kind: CardKind::Todo {
                        project: root.clone(),
                        lane: lane_index,
                        card: card.clone(),
                    },
                });
            }
        }
    }
    cards
}

impl Kanban {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            projects: Vec::new(),
            cards: Vec::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn set_projects(&mut self, projects: Vec<String>, cx: &mut Context<Self>) {
        if self.projects != projects {
            self.projects = projects;
            self.reload(cx);
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.cards = load_cards(&self.projects);
        cx.notify();
    }

    fn move_card(&mut self, ix: usize, delta: i32, cx: &mut Context<Self>) {
        let Some(card) = self.cards.get(ix).cloned() else {
            return;
        };
        let target = (card.column as i32 + delta).clamp(0, 3) as usize;
        if target == card.column {
            return;
        }
        match &card.kind {
            CardKind::Bead { project, bead } => {
                let status = match target {
                    0 => monocode_core::beads::BeadStatus::Open,
                    1 => monocode_core::beads::BeadStatus::InProgress,
                    2 => monocode_core::beads::BeadStatus::Blocked,
                    _ => monocode_core::beads::BeadStatus::Done,
                };
                let _ = monocode_core::beads::set_status(project, &bead.id, status);
            }
            CardKind::Todo {
                project,
                card: todo,
                ..
            } => {
                let todo_path = project.join("TODO.md");
                let Ok(text) = std::fs::read_to_string(&todo_path) else {
                    return;
                };
                let board = monocode_core::todo_board::parse(&text);
                let Some(lane) = lane_for_column(&board, target) else {
                    return;
                };
                if let Ok(updated) =
                    monocode_core::todo_board::move_card(&text, todo.line, &lane, &board)
                {
                    let _ = std::fs::write(&todo_path, updated);
                }
            }
        }
        self.reload(cx);
    }
}

impl EventEmitter<Event> for Kanban {}
impl Focusable for Kanban {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Kanban {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut ui = div()
            .id("kanban-view")
            .key_context("Kanban")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.85));
        ui = ui.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(content(0.08))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("Kanban"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(format!(
                            "{} cards · {} projects",
                            self.cards.len(),
                            self.projects.len()
                        )),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("kanban-refresh")
                        .role(Role::Button)
                        .aria_label("Refresh board")
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(content(0.08))
                        .text_size(px(12.))
                        .child("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
                .child(
                    div()
                        .id("kanban-close")
                        .role(Role::Button)
                        .aria_label("Close Kanban")
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(content(0.08))
                        .text_size(px(12.))
                        .child("Close")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                ),
        );
        let mut board = div()
            .id("kanban-board-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .items_start()
            .gap_2()
            .p_3();
        for column in 0..4 {
            let mut col = div()
                .w(px(240.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(content(0.6))
                        .child(format!(
                            "{} ({})",
                            COLUMN_NAMES[column],
                            self.cards.iter().filter(|c| c.column == column).count()
                        )),
                );
            for (ix, card) in self.cards.iter().enumerate() {
                if card.column != column {
                    continue;
                }
                let mut actions = div().flex().items_center().gap_1();
                if column > 0 {
                    actions = actions.child(
                        div()
                            .id(format!("kanban-move-left-{ix}"))
                            .role(Role::Button)
                            .aria_label("Move left")
                            .px(px(7.))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(content(0.1))
                            .text_size(px(11.))
                            .child("‹")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.move_card(ix, -1, cx)),
                            ),
                    );
                }
                if column < 3 {
                    actions = actions.child(
                        div()
                            .id(format!("kanban-move-right-{ix}"))
                            .role(Role::Button)
                            .aria_label("Move right")
                            .px(px(7.))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(content(0.1))
                            .text_size(px(11.))
                            .child("›")
                            .on_click(cx.listener(move |this, _, _, cx| this.move_card(ix, 1, cx))),
                    );
                }
                if let CardKind::Bead { project, bead } = &card.kind {
                    let project = project.clone();
                    let id = bead.id.clone();
                    actions = actions.child(
                        div()
                            .id(format!("kanban-open-bead-{ix}"))
                            .role(Role::Button)
                            .aria_label("Open in Issues")
                            .px(px(7.))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(content(0.1))
                            .text_size(px(11.))
                            .child("Issues")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Event::OpenBead {
                                    project: project.clone(),
                                    id: id.clone(),
                                })
                            })),
                    );
                }
                col = col.child(
                    div()
                        .rounded_md()
                        .border_1()
                        .border_color(content(0.08))
                        .bg(content(0.04))
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(13.)).child(card.title.clone()))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(card.meta.clone()),
                        )
                        .child(actions),
                );
            }
            board = board.child(col);
        }
        if self.cards.is_empty() {
            board = board.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("No beads or TODO cards in open projects yet."),
            );
        }
        ui.child(board).into_any_element()
    }
}
