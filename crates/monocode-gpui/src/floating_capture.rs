//! Floating Capture windows (Ghostex parity): an always-on-top button
//! over every app with live session-count badges, and the capture
//! editor (markup rects/arrows/text over a screenshot + prompt box).
use gpui::Role;
use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, point,
    prelude::*, px, rgb,
};
use monocode_core::capture::Stroke;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FloatingCounts {
    /// Sessions waiting on the user (pending approvals).
    pub waiting: usize,
    /// Sessions asking a question.
    pub asking: usize,
    /// Sessions currently working.
    pub working: usize,
}
impl gpui::Global for FloatingCounts {}

/// Global-hotkey registration handle (real type on macOS release
/// builds; a stub elsewhere so test/other-platform builds compile).
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) use crate::quick_composer::hotkey::Registration as HotkeyRegistration;
#[cfg(not(all(target_os = "macos", not(test))))]
pub(crate) struct HotkeyRegistration;

pub(crate) enum FloatingButtonEvent {
    OpenPrompt,
}

pub(crate) enum CaptureEditorEvent {
    Send {
        text: String,
        paths: Vec<PathBuf>,
        to: Option<i64>,
    },
    CaptureMore,
}

/// The always-on-top launcher button (draggable; click opens the prompt).
pub(crate) struct FloatingButton {
    counts: FloatingCounts,
    down_origin: Option<Point<Pixels>>,
    _observe: Subscription,
}

impl FloatingButton {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let counts = cx.global::<FloatingCounts>().clone();
        let observation = cx.observe_global::<FloatingCounts>(|this, cx| {
            let next = cx.global::<FloatingCounts>().clone();
            if next != this.counts {
                this.counts = next;
                cx.notify();
            }
        });
        Self {
            counts,
            down_origin: None,
            _observe: observation,
        }
    }
}

impl EventEmitter<FloatingButtonEvent> for FloatingButton {}
impl Focusable for FloatingButton {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        cx.focus_handle()
    }
}

impl Render for FloatingButton {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let badge = |count: usize, color: gpui::Hsla| {
            if count == 0 {
                return div();
            }
            div()
                .min_w(px(15.))
                .h(px(15.))
                .px(px(3.))
                .rounded_full()
                .bg(color)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.))
                .text_color(rgb(0xffffff))
                .child(count.to_string())
        };
        div()
            .id("floating-capture-button")
            .size(px(52.))
            .rounded_full()
            .bg(rgb(0x1e2430))
            .border_1()
            .border_color(rgb(0xffffff).opacity(0.3))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    this.down_origin = Some(window.bounds().origin);
                    let _ = event;
                    #[cfg(target_os = "macos")]
                    window.start_window_move();
                }),
            )
            .on_click(cx.listener(|this, _event, window, cx| {
                let moved = this
                    .down_origin
                    .is_some_and(|origin| (window.bounds().origin - origin).magnitude() > 6.0);
                this.down_origin = None;
                if !moved {
                    cx.emit(FloatingButtonEvent::OpenPrompt);
                }
            }))
            .child(
                div()
                    .text_size(px(17.))
                    .text_color(rgb(0xffffff))
                    .child("◎"),
            )
            .when(
                self.counts.waiting + self.counts.asking + self.counts.working > 0,
                |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(badge(self.counts.waiting, rgb(0x3b82f6).into()))
                            .child(badge(self.counts.asking, rgb(0xec4899).into()))
                            .child(badge(self.counts.working, rgb(0xf59e0b).into())),
                    )
                },
            )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Rect,
    Arrow,
    Text,
}

struct TargetMenu {
    menu: Entity<crate::popover::Menu>,
    position: Point<Pixels>,
    _events: Subscription,
}

/// Capture editor: marked-up screenshot(s) + prompt + send-to picker.
pub(crate) struct CaptureEditor {
    images: Vec<PathBuf>,
    strokes: Vec<Stroke>,
    text_notes: Vec<(f32, f32, String)>,
    draft: Option<(f32, f32, f32, f32)>,
    tool: Tool,
    pub(crate) prompt: Entity<crate::input::Input>,
    note_input: Entity<crate::input::Input>,
    pending_text: Option<(f32, f32)>,
    targets: Vec<(i64, String)>,
    target: Option<i64>,
    target_label: String,
    status: Option<String>,
    menu: Option<TargetMenu>,
    bounds_slot: crate::popover::AnchorSlot,
    _subscriptions: Vec<Subscription>,
}

impl CaptureEditor {
    pub(crate) fn new(
        images: Vec<PathBuf>,
        targets: Vec<(i64, String)>,
        target: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt = cx.new(|cx| {
            crate::input::Input::field(
                "Capture prompt",
                "Tell the agent what to do with this capture…",
                gpui::hsla(0., 0., 0.45, 1.),
                cx,
            )
        });
        let note_input = cx.new(|cx| {
            crate::input::Input::field(
                "Markup text",
                "Annotation text…",
                gpui::hsla(0., 0., 0.45, 1.),
                cx,
            )
        });
        let target_label = targets
            .iter()
            .find(|(id, _)| Some(*id) == target)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| "Last session".to_string());
        let subscriptions = vec![
            cx.subscribe(&prompt, |this, _, _: &crate::input::Submitted, cx| {
                this.send(cx);
            }),
            cx.subscribe(&note_input, |this, _, _: &crate::input::Submitted, cx| {
                this.commit_text_note(cx);
            }),
        ];
        Self {
            images,
            strokes: Vec::new(),
            text_notes: Vec::new(),
            draft: None,
            tool: Tool::Rect,
            prompt,
            note_input,
            pending_text: None,
            targets,
            target,
            target_label,
            status: None,
            menu: None,
            bounds_slot: crate::popover::AnchorSlot::default(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn add_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.images.push(path);
        cx.notify();
    }

    pub(crate) fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = Some(status);
        cx.notify();
    }

    fn rel_pos(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let bounds = self.bounds_slot.get()?;
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return None;
        }
        let x = ((position.x - bounds.origin.x) / bounds.size.width).clamp(0., 1.);
        let y = ((position.y - bounds.origin.y) / bounds.size.height).clamp(0., 1.);
        Some((x, y))
    }

    fn commit_text_note(&mut self, cx: &mut Context<Self>) {
        let Some((x, y)) = self.pending_text.take() else {
            return;
        };
        let text = self.note_input.read(cx).content.trim().to_string();
        if !text.is_empty() {
            self.text_notes.push((x, y, text));
        }
        self.note_input
            .update(cx, |input, cx| input.set_text("".into(), cx));
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let mut text = self.prompt.read(cx).content.trim().to_string();
        for (x, y, note) in &self.text_notes {
            text.push_str(&format!(
                "\n[markup text at {:.0}%,{:.0}%: {}]",
                x * 100.,
                y * 100.,
                note
            ));
        }
        if text.is_empty() {
            self.status = Some("Write a prompt first".into());
            cx.notify();
            return;
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        if let Some(first) = self.images.first() {
            if self.strokes.is_empty() {
                paths.push(first.clone());
            } else {
                let marked = first.with_extension("marked.png");
                match monocode_core::capture::flatten(first, &self.strokes, &marked) {
                    Ok(()) => paths.push(marked),
                    Err(_) => paths.push(first.clone()),
                }
            }
        }
        paths.extend(self.images.iter().skip(1).cloned());
        if paths.is_empty() {
            self.status = Some("Capture a screenshot first".into());
            cx.notify();
            return;
        }
        cx.emit(CaptureEditorEvent::Send {
            text,
            paths,
            to: self.target,
        });
    }

    fn open_target_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items: Vec<crate::popover::MenuItem> = self
            .targets
            .iter()
            .map(|(id, label)| {
                crate::popover::MenuAction::new(id.to_string(), label.clone()).into()
            })
            .collect();
        let menu = cx.new(|cx| crate::popover::Menu::new("Send capture to", items, window, cx));
        let events = cx.subscribe_in(
            &menu,
            window,
            |this, _, event: &crate::popover::MenuEvent, _, cx| {
                this.menu = None;
                if let crate::popover::MenuEvent::Picked(id, _) = event {
                    if let Ok(session) = id.parse::<i64>() {
                        this.target = Some(session);
                        this.target_label = this
                            .targets
                            .iter()
                            .find(|(candidate, _)| *candidate == session)
                            .map(|(_, label)| label.clone())
                            .unwrap_or_else(|| "Last session".to_string());
                    }
                }
                cx.notify();
            },
        );
        self.menu = Some(TargetMenu {
            menu,
            position,
            _events: events,
        });
        cx.notify();
    }
}

impl EventEmitter<CaptureEditorEvent> for CaptureEditor {}
impl Focusable for CaptureEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.prompt.focus_handle(cx)
    }
}

impl Render for CaptureEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tool_button = |id: &'static str,
                           label: &'static str,
                           tool: Tool,
                           this: &CaptureEditor,
                           cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .px(px(10.))
                .h(px(26.))
                .flex()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(12.))
                .bg(if this.tool == tool {
                    rgb(0x2563eb)
                } else {
                    rgb(0x2a2f3a)
                })
                .text_color(rgb(0xffffff))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tool = tool;
                    this.pending_text = None;
                    this.draft = None;
                    cx.notify();
                }))
        };
        let mut ui = div()
            .id("floating-capture-editor")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(rgb(0x171a21))
            .text_color(rgb(0xe8e8e8));
        ui = ui.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_size(px(13.)).child("Floating Capture"))
                .child(tool_button(
                    "capture-tool-select",
                    "Select",
                    Tool::Select,
                    self,
                    cx,
                ))
                .child(tool_button(
                    "capture-tool-rect",
                    "Rectangle (R)",
                    Tool::Rect,
                    self,
                    cx,
                ))
                .child(tool_button(
                    "capture-tool-arrow",
                    "Arrow (A)",
                    Tool::Arrow,
                    self,
                    cx,
                ))
                .child(tool_button(
                    "capture-tool-text",
                    "Text (T)",
                    Tool::Text,
                    self,
                    cx,
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .id("capture-add-shot")
                        .role(Role::Button)
                        .aria_label("Capture more")
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(0x2a2f3a))
                        .text_size(px(12.))
                        .child("Add screenshot")
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(CaptureEditorEvent::CaptureMore);
                        })),
                )
                .child(
                    div()
                        .id("capture-close")
                        .role(Role::Button)
                        .aria_label("Close")
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(0x2a2f3a))
                        .text_size(px(12.))
                        .child("Close")
                        .on_click(cx.listener(|_, _, window, _| {
                            window.remove_window();
                        })),
                ),
        );
        let strokes = self.strokes.clone();
        let draft = self.draft;
        let tool = self.tool;
        let text_notes = self.text_notes.clone();
        let pending_text = self.pending_text;
        let mut image_area = div()
            .relative()
            .flex_1()
            .min_h(px(200.))
            .rounded_md()
            .overflow_hidden()
            .bg(rgb(0x0e1016))
            .child(self.bounds_slot.probe());
        if let Some(first) = self.images.first() {
            image_area = image_area.child(gpui::img(first.clone()).size_full());
        } else {
            image_area = image_area.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(rgb(0x9a9a9a))
                    .child("No screenshot yet — use Add screenshot or a capture shortcut"),
            );
        }
        image_area = image_area.child(
            canvas(
                move |bounds, _, _| {
                    let _ = bounds;
                },
                move |bounds, _, window, _| {
                    let mut paint_line = |x1: f32, y1: f32, x2: f32, y2: f32, arrow: bool| {
                        let p1 = point(
                            bounds.origin.x + bounds.size.width * x1,
                            bounds.origin.y + bounds.size.height * y1,
                        );
                        let p2 = point(
                            bounds.origin.x + bounds.size.width * x2,
                            bounds.origin.y + bounds.size.height * y2,
                        );
                        let mut path = gpui::PathBuilder::stroke(px(2.5));
                        path.move_to(p1);
                        path.line_to(p2);
                        if arrow {
                            let angle = f32::from(p2.y - p1.y).atan2(f32::from(p2.x - p1.x));
                            for spread in [-0.45f32, 0.45] {
                                let a = angle + std::f32::consts::PI + spread;
                                path.move_to(p2);
                                path.line_to(point(
                                    p2.x + px(12.) * a.cos(),
                                    p2.y + px(12.) * a.sin(),
                                ));
                            }
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, rgb(0xdc2626));
                        }
                    };
                    for stroke in &strokes {
                        match *stroke {
                            Stroke::Rect { x, y, w, h } => {
                                paint_line(x, y, x + w, y, false);
                                paint_line(x + w, y, x + w, y + h, false);
                                paint_line(x + w, y + h, x, y + h, false);
                                paint_line(x, y + h, x, y, false);
                            }
                            Stroke::Arrow { x1, y1, x2, y2 } => paint_line(x1, y1, x2, y2, true),
                        }
                    }
                    if let Some((x1, y1, x2, y2)) = draft {
                        match tool {
                            Tool::Arrow => paint_line(x1, y1, x2, y2, true),
                            _ => {
                                let (lx, rx) = (x1.min(x2), x1.max(x2));
                                let (ty, by) = (y1.min(y2), y1.max(y2));
                                paint_line(lx, ty, rx, ty, false);
                                paint_line(rx, ty, rx, by, false);
                                paint_line(rx, by, lx, by, false);
                                paint_line(lx, by, lx, ty, false);
                            }
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        );
        for (x, y, note) in &text_notes {
            image_area = image_area.child(
                div()
                    .absolute()
                    .left(gpui::relative(*x))
                    .top(gpui::relative(*y))
                    .px(px(4.))
                    .rounded_sm()
                    .bg(rgb(0xdc2626))
                    .text_color(rgb(0xffffff))
                    .text_size(px(11.))
                    .child(note.clone()),
            );
        }
        if let Some((px_, py_)) = pending_text {
            image_area = image_area.child(
                div()
                    .absolute()
                    .left(gpui::relative(px_))
                    .top(gpui::relative(py_))
                    .w(px(220.))
                    .child(self.note_input.clone()),
            );
        }
        ui = ui.child(
            image_area
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        let Some((x, y)) = this.rel_pos(event.position) else {
                            return;
                        };
                        match this.tool {
                            Tool::Rect | Tool::Arrow => this.draft = Some((x, y, x, y)),
                            Tool::Text => {
                                this.pending_text = Some((x, y));
                                cx.notify();
                            }
                            Tool::Select => {}
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if let Some((x1, y1, _, _)) = this.draft {
                        if let Some((x2, y2)) = this.rel_pos(event.position) {
                            this.draft = Some((x1, y1, x2, y2));
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseUpEvent, _, cx| {
                        if let Some((x1, y1, x2, y2)) = this.draft.take() {
                            let (ex, ey) = this.rel_pos(event.position).unwrap_or((x2, y2));
                            let stroke = match this.tool {
                                Tool::Arrow => Stroke::Arrow {
                                    x1,
                                    y1,
                                    x2: ex,
                                    y2: ey,
                                },
                                _ => Stroke::Rect {
                                    x: x1.min(ex),
                                    y: y1.min(ey),
                                    w: (ex - x1).abs(),
                                    h: (ey - y1).abs(),
                                },
                            };
                            let ok = match stroke {
                                Stroke::Rect { w, h, .. } => w > 0.01 && h > 0.01,
                                Stroke::Arrow { x1, y1, x2, y2 } => {
                                    (x2 - x1).abs() + (y2 - y1).abs() > 0.01
                                }
                            };
                            if ok {
                                this.strokes.push(stroke);
                            }
                            cx.notify();
                        }
                    }),
                ),
        );
        let target_label = self.target_label.clone();
        ui = ui.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("capture-target")
                        .role(Role::Button)
                        .aria_label("Send to")
                        .px(px(10.))
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(0x2a2f3a))
                        .text_size(px(12.))
                        .child(format!("Send to: {target_label}"))
                        .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                            this.open_target_menu(event.position(), window, cx);
                        })),
                )
                .child(div().flex_1().child(self.prompt.clone()))
                .child(
                    div()
                        .id("capture-send")
                        .role(Role::Button)
                        .aria_label("Send to agent")
                        .px(px(14.))
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(0x2563eb))
                        .text_color(rgb(0xffffff))
                        .text_size(px(12.))
                        .child("Send to agent")
                        .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                ),
        );
        if let Some(status) = &self.status {
            ui = ui.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0x9a9a9a))
                    .child(status.clone()),
            );
        }
        if let Some(menu) = &self.menu {
            ui = ui.child(crate::popover::menu_popover(
                &menu.menu,
                crate::popover::Anchor::Point(menu.position),
                cx,
            ));
        }
        let _ = window;
        ui.into_any_element()
    }
}
