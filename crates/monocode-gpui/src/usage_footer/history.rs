use super::*;
use monocode_core::context::format_tokens;
use monocode_core::usage_history::{Ledger, UsageFilter, UsagePeriod, UsageSummary};

impl UsageFooter {
    /// Refreshes the usage history dashboard from the local ledger database.
    pub(super) fn refresh_history(&mut self, cx: &mut Context<Self>) {
        self.history_generation = self.history_generation.wrapping_add(1);
        let generation = self.history_generation;
        let Some(path) = self.history_path.clone() else {
            self.history_loading = false;
            return;
        };

        self.history_loading = true;
        let provider = self.kind.id().to_string();
        let account = if self.key.profile.id.is_empty() {
            None
        } else {
            Some(self.key.profile.id.clone())
        };
        let project = if self.history_project_only && !self.project.is_empty() {
            Some(self.project.clone())
        } else {
            None
        };
        let period = self.history_period;
        let key = self.key.clone();
        let cwd = self.project.clone();
        let project_only = self.history_project_only;

        let work = cx.background_executor().spawn(async move {
            let mut filter = UsageFilter::new().provider(provider).period(period);
            if let Some(acc) = account {
                filter = filter.account(acc);
            }
            if let Some(proj) = project {
                filter = filter.project(proj);
            }
            Ledger::open(path).and_then(|ledger| ledger.query(&filter))
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.history_generation
                    || this.key != key
                    || (project_only && this.project != cwd)
                {
                    return;
                }
                this.history_loading = false;
                match result {
                    Ok(summary) => {
                        this.history_summary = Some(summary);
                        this.history_error = None;
                    }
                    Err(e) => {
                        this.history_error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Selects a different aggregation period and re-queries history.
    pub(super) fn set_history_period(&mut self, period: UsagePeriod, cx: &mut Context<Self>) {
        if self.history_period != period {
            self.history_period = period;
            self.refresh_history(cx);
            cx.notify();
        }
    }

    /// Toggles between current project only and all projects.
    pub(super) fn toggle_history_project(&mut self, cx: &mut Context<Self>) {
        self.history_project_only = !self.history_project_only;
        self.refresh_history(cx);
        cx.notify();
    }

    /// Renders the enriched usage history dashboard section.
    pub(super) fn history_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let period = self.history_period;
        let project_only = self.history_project_only;
        let loading = self.history_loading;
        let summary = self.history_summary.as_ref();
        let has_path = self.history_path.is_some();

        div()
            .id("usage-history-section")
            .debug_selector(|| "usage-history-section".into())
            .mt(px(10.))
            .pt(px(10.))
            .border_t_1()
            .border_color(content(0.08))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(content(0.85))
                                    .child("History & Tokens"),
                            )
                            .when(loading, |d| {
                                d.child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(content(0.4))
                                        .child("Refreshing…"),
                                )
                            }),
                    )
                    .child(
                        // Project toggle pill
                        div()
                            .id("usage-history-project-toggle")
                            .role(Role::Button)
                            .aria_label("Toggle project filter")
                            .cursor_pointer()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded_md()
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .map(|d| {
                                if project_only {
                                    d.bg(content(0.12)).text_color(content(0.9))
                                } else {
                                    d.bg(content(0.04))
                                        .text_color(content(0.5))
                                        .hover(|s| s.bg(content(0.08)))
                                }
                            })
                            .child(if project_only {
                                "Current project"
                            } else {
                                "All projects"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_history_project(cx);
                            })),
                    ),
            )
            .child(
                // Period choice tabs
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .children(UsagePeriod::ALL.iter().map(|p| {
                        let selected = *p == period;
                        let target = *p;
                        div()
                            .id(format!("usage-period-{}", target.label().to_lowercase()))
                            .role(Role::Tab)
                            .aria_selected(selected)
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_md()
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .map(|d| {
                                if selected {
                                    d.bg(content(0.12)).text_color(content(1.))
                                } else {
                                    d.bg(content(0.035))
                                        .text_color(content(0.55))
                                        .hover(|s| s.bg(content(0.08)))
                                }
                            })
                            .child(target.label())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_history_period(target, cx);
                            }))
                    })),
            )
            .child(self.history_metrics_card(summary, has_path, loading))
            .child(
                div()
                    .id("open-usage-dashboard-action")
                    .role(Role::Button)
                    .aria_label("Open usage dashboard")
                    .cursor_pointer()
                    .mt_1()
                    .py_1()
                    .px_2()
                    .rounded_md()
                    .bg(content(0.04))
                    .hover(|s| s.bg(content(0.08)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(content(0.8))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(icon("chart-square", 12.))
                            .child("Open usage dashboard"),
                    )
                    .child(icon("chevron-right", 12.).text_color(content(0.4)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open = false;
                        cx.emit(OpenUsageDashboard);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn history_metrics_card(
        &self,
        summary: Option<&UsageSummary>,
        has_path: bool,
        loading: bool,
    ) -> gpui::AnyElement {
        if !has_path {
            return div()
                .rounded_lg()
                .bg(content(0.03))
                .border_1()
                .border_color(content(0.06))
                .px_3()
                .py(px(8.))
                .text_size(px(10.))
                .text_color(content(0.45))
                .child("Usage ledger initializing beside database")
                .into_any_element();
        }

        if let Some(err) = &self.history_error {
            return div()
                .rounded_lg()
                .bg(content(0.04))
                .border_1()
                .border_color(content(0.06))
                .px_3()
                .py(px(8.))
                .text_size(px(10.))
                .text_color(content(0.5))
                .child(format!("Ledger unavailable: {err}"))
                .into_any_element();
        }

        let Some(summary) = summary else {
            return div()
                .rounded_lg()
                .bg(content(0.03))
                .border_1()
                .border_color(content(0.06))
                .px_3()
                .py(px(8.))
                .text_size(px(10.))
                .text_color(content(0.45))
                .child(if loading {
                    "Loading ledger…"
                } else {
                    "No usage recorded"
                })
                .into_any_element();
        };

        if summary.receipt_count == 0 {
            return div()
                .rounded_lg()
                .bg(content(0.03))
                .border_1()
                .border_color(content(0.06))
                .px_3()
                .py(px(8.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(content(0.55))
                        .child("No activity recorded for this period"),
                )
                .into_any_element();
        }

        let cache_ratio_text = summary
            .cache_hit_ratio()
            .map(|r| format!("{:.0}% hit", r * 100.0))
            .unwrap_or_else(|| "—".into());

        div()
            .rounded_lg()
            .bg(content(0.04))
            .border_1()
            .border_color(content(0.06))
            .p_3()
            .flex()
            .flex_col()
            .gap(px(8.))
            // Row 1: Cost & Cache
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(content(0.45))
                                    .child("Estimated Cost"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(13.))
                                            .text_color(content(0.95))
                                            .child(summary.formatted_cost()),
                                    )
                                    .when(summary.unknown_pricing_count > 0, |d| {
                                        d.child(
                                            div().text_size(px(9.)).text_color(content(0.4)).child(
                                                format!(
                                                    "(+{} unpriced)",
                                                    summary.unknown_pricing_count
                                                ),
                                            ),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(content(0.45))
                                    .child("Cache Ratio"),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(12.))
                                    .text_color(content(0.9))
                                    .child(cache_ratio_text),
                            ),
                    ),
            )
            // Row 2: Tokens grid
            .child(
                div()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(10.))
                            .child(div().text_color(content(0.45)).child("Total Tokens"))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(content(0.85))
                                    .child(format_tokens(summary.total_tokens)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(10.))
                            .child(div().text_color(content(0.45)).child("Input / Output"))
                            .child(div().text_color(content(0.7)).child(format!(
                                "{} in · {} out",
                                format_tokens(summary.input_tokens),
                                format_tokens(summary.output_tokens)
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(10.))
                            .child(div().text_color(content(0.45)).child("Cache Read / Write"))
                            .child(div().text_color(content(0.7)).child(format!(
                                "{} read · {} write",
                                format_tokens(summary.cache_read_tokens),
                                format_tokens(summary.cache_write_tokens)
                            ))),
                    ),
            )
            // Row 3: Activity & Duration
            .child(
                div()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(content(0.06))
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(content(0.45))
                    .child(format!(
                        "{} {}",
                        summary.receipt_count,
                        if summary.receipt_count == 1 {
                            "turn"
                        } else {
                            "turns"
                        }
                    ))
                    .child(summary.formatted_duration()),
            )
            .into_any_element()
    }
}
