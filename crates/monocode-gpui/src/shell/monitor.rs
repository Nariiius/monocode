//! System Monitor view (Ghostex plugin parity): live CPU/memory/disk
//! pressure plus the processes MonoCode owns. Session counts come from
//! the shared FloatingCounts global the Shell updates.
use super::*;
use gpui::{EventEmitter, Task};
use monocode_core::resources::{self, OwnedProcess, Usage};
use std::time::Duration;

pub(crate) enum Event {
    Close,
}

pub(crate) struct Monitor {
    usage: Usage,
    disk_free: Option<u64>,
    processes: Vec<OwnedProcess>,
    process_error: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _timer: Task<()>,
}

impl Monitor {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let alive = this
                    .update(cx, |this, cx| {
                        this.refresh();
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        let mut monitor = Self {
            usage: Usage::default(),
            disk_free: None,
            processes: Vec::new(),
            process_error: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _timer: timer,
        };
        monitor.refresh();
        monitor
    }

    fn refresh(&mut self) {
        self.usage = resources::usage();
        self.disk_free = resources::free_disk_bytes(std::path::Path::new("/"));
        match resources::processes() {
            Ok(processes) => {
                self.processes = processes;
                self.process_error = None;
            }
            Err(error) => self.process_error = Some(error),
        }
    }
}

impl EventEmitter<Event> for Monitor {}
impl Focusable for Monitor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn bar(fraction: f32, color: gpui::Rgba) -> gpui::Div {
    div()
        .w_full()
        .h(px(8.))
        .rounded_full()
        .bg(gpui::Hsla::from(color).opacity(0.18))
        .child(
            div()
                .h_full()
                .w(gpui::relative(fraction.clamp(0., 1.)))
                .rounded_full()
                .bg(gpui::Hsla::from(color)),
        )
}

impl Render for Monitor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let counts = cx
            .try_global::<crate::floating_capture::FloatingCounts>()
            .cloned()
            .unwrap_or_default();
        let cpu = self.usage.cpu_percent.unwrap_or(0.);
        let disk_gb = self.disk_free.map(|free| free as f64 / 1_073_741_824.);
        let mut ui = div()
            .id("system-monitor")
            .key_context("SystemMonitor")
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
                        .child("System Monitor"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(format!(
                            "sessions: {} working · {} asking · {} waiting",
                            counts.working, counts.asking, counts.waiting
                        )),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("monitor-close")
                        .role(Role::Button)
                        .aria_label("Close System Monitor")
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
        let mut body = div()
            .id("monitor-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_4()
            .p_3();
        body = body
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).child(format!("CPU {cpu:.0}%")))
                    .child(bar((cpu / 100.) as f32, rgb(0x3b82f6))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).child(format!(
                        "Memory pressure level {}",
                        self.usage.memory_pressure.unwrap_or(0)
                    )))
                    .child(bar(
                        (self.usage.memory_pressure.unwrap_or(0) as f32 / 4.).clamp(0., 1.),
                        rgb(0xec4899),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).child(match disk_gb {
                        Some(gb) => format!(
                            "Disk free {gb:.1} GB {}",
                            if gb < 20. {
                                "(low — under 20 GB)"
                            } else {
                                ""
                            }
                        ),
                        None => "Disk free unavailable".to_string(),
                    }))
                    .child(bar(
                        disk_gb
                            .map(|gb| (gb / 500.).clamp(0., 1.) as f32)
                            .unwrap_or(0.),
                        rgb(0x22c55e),
                    )),
            );
        body = body.child(
            div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(content(0.6))
                .child(format!("MonoCode processes ({})", self.processes.len())),
        );
        if let Some(error) = &self.process_error {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .child(format!("Could not list processes: {error}")),
            );
        }
        for process in self.processes.iter().take(60) {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded_md()
                    .bg(content(0.04))
                    .child(
                        div()
                            .w(px(64.))
                            .text_size(px(11.))
                            .text_color(content(0.5))
                            .child(process.pid.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .child(process.command.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.5))
                            .child(format!(
                                "{:.0}% · {} MB · session {}",
                                process.cpu_percent,
                                process.memory_bytes / 1_048_576,
                                process.session
                            )),
                    )
                    .when(process.agent, |d| {
                        d.child(
                            div()
                                .px(px(6.))
                                .h(px(18.))
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(content(0.12))
                                .text_size(px(10.))
                                .child("agent"),
                        )
                    }),
            );
        }
        ui.child(body).into_any_element()
    }
}
