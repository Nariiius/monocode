//! Native Usage & Analytics dashboard for token consumption, costs, and trends.
use crate::{input::Input, theme::*, workspace::project_name};
use chrono::{Local, NaiveDate, TimeZone};
use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement,
    Render, Role, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px, rgb,
};
use monocode_core::{
    context::format_tokens,
    session_discovery::Source,
    usage_history::{
        DailyUsage, Ledger, PriceOverride, UsageDashboard, UsageError, UsageFilter,
        UsageFilterOptions, UsagePeriod, UsageReport, UsageSummary,
    },
    usage_import::{ImportReport, SourceCoverage},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
#[cfg(test)]
mod tests;

const RED: u32 = 0xf87171;
fn red(alpha: f32) -> gpui::Hsla {
    let mut c: gpui::Hsla = rgb(RED).into();
    c.a = alpha;
    c
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum TrendMetric {
    #[default]
    Tokens,
    Cost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum BreakdownTab {
    #[default]
    Models,
    Providers,
    Accounts,
    Projects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum SortColumn {
    #[default]
    Tokens,
    Name,
    Cost,
    Turns,
}

struct UsageTooltip(String);
impl Render for UsageTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(black(0.92))
            .border_1()
            .border_color(content(0.18))
            .text_size(px(11.))
            .text_color(white(0.95))
            .child(self.0.clone())
    }
}

pub(crate) struct UsageDashboardView {
    focus_handle: FocusHandle,
    history_path: Option<PathBuf>,
    project: String,
    period: UsagePeriod,
    is_custom_period: bool,
    custom_since: Entity<Input>,
    custom_until: Entity<Input>,
    selected_provider: Option<String>,
    selected_account: Option<String>,
    selected_model: Option<String>,
    selected_project: Option<String>,
    filter_options: UsageFilterOptions,
    dashboard_data: Option<UsageDashboard>,
    trend_metric: TrendMetric,
    breakdown_tab: BreakdownTab,
    sort_column: SortColumn,
    sort_desc: bool,
    price_overrides: Vec<PriceOverride>,
    price_overrides_open: bool,
    override_provider: Entity<Input>,
    override_account: Entity<Input>,
    override_model: Entity<Input>,
    override_input_rate: Entity<Input>,
    override_output_rate: Entity<Input>,
    override_cache_read_rate: Entity<Input>,
    override_cache_write_rate: Entity<Input>,
    override_error: Option<String>,
    loading: bool,
    error: Option<String>,
    generation: u64,
    sources: Vec<Source>,
    scan_cancel: Option<Arc<AtomicBool>>,
    scan_generation: u64,
    is_scanning: bool,
    last_import_report: Option<ImportReport>,
    has_scanned_on_open: bool,
    custom_date_error: Option<String>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Event> for UsageDashboardView {}

impl Focusable for UsageDashboardView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl UsageDashboardView {
    pub(crate) fn new(
        history_path: Option<PathBuf>,
        project: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let custom_since = cx.new(|cx| Input::field("Start date", "YYYY-MM-DD", content(0.4), cx));
        let custom_until = cx.new(|cx| Input::field("End date", "YYYY-MM-DD", content(0.4), cx));
        let override_provider =
            cx.new(|cx| Input::field("Provider", "e.g. anthropic", content(0.4), cx));
        let override_account =
            cx.new(|cx| Input::field("Account ID (optional)", "optional", content(0.4), cx));
        let override_model =
            cx.new(|cx| Input::field("Model ID", "e.g. claude-3-5-sonnet", content(0.4), cx));
        let override_input_rate =
            cx.new(|cx| Input::field("Input $/M", "e.g. 3.0", content(0.4), cx));
        let override_output_rate =
            cx.new(|cx| Input::field("Output $/M", "e.g. 15.0", content(0.4), cx));
        let override_cache_read_rate =
            cx.new(|cx| Input::field("Cache read $/M", "e.g. 0.3", content(0.4), cx));
        let override_cache_write_rate =
            cx.new(|cx| Input::field("Cache write $/M", "e.g. 3.75", content(0.4), cx));

        for input in [
            &custom_since,
            &custom_until,
            &override_provider,
            &override_account,
            &override_model,
            &override_input_rate,
            &override_output_rate,
            &override_cache_read_rate,
            &override_cache_write_rate,
        ] {
            input.update(cx, |f, _| f.set_font_size(11.));
        }

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            history_path,
            project,
            period: UsagePeriod::Last30Days,
            is_custom_period: false,
            custom_since,
            custom_until,
            selected_provider: None,
            selected_account: None,
            selected_model: None,
            selected_project: None,
            filter_options: UsageFilterOptions::default(),
            dashboard_data: None,
            trend_metric: TrendMetric::Tokens,
            breakdown_tab: BreakdownTab::Models,
            sort_column: SortColumn::Tokens,
            sort_desc: true,
            price_overrides: Vec::new(),
            price_overrides_open: false,
            override_provider,
            override_account,
            override_model,
            override_input_rate,
            override_output_rate,
            override_cache_read_rate,
            override_cache_write_rate,
            override_error: None,
            loading: false,
            error: None,
            generation: 0,
            sources: Vec::new(),
            scan_cancel: None,
            scan_generation: 0,
            is_scanning: false,
            last_import_report: None,
            has_scanned_on_open: false,
            custom_date_error: None,
            scroll: ScrollHandle::new(),
            _subscriptions: Vec::new(),
        };

        this.refresh(cx);
        this
    }

    pub(crate) fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        self.sources = sources;
        cx.notify();
    }

    pub(crate) fn open_initialize_scan(&mut self, cx: &mut Context<Self>) {
        if !self.has_scanned_on_open {
            self.has_scanned_on_open = true;
            self.start_scan(cx);
        } else {
            self.refresh(cx);
        }
    }

    pub(crate) fn start_scan(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.history_path.clone() else {
            return;
        };
        if self.sources.is_empty() {
            return;
        }

        if let Some(cancel) = self.scan_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Some(cancel.clone());
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let current_gen = self.scan_generation;
        self.is_scanning = true;

        let sources = self.sources.clone();
        let work = cx
            .background_executor()
            .spawn(async move { monocode_core::usage_import::refresh(&path, &sources, &cancel) });

        cx.spawn(async move |this, cx| {
            let report = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.scan_generation != current_gen {
                    return;
                }
                this.is_scanning = false;
                this.scan_cancel = None;
                if !report.cancelled {
                    this.last_import_report = Some(report);
                    this.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
            self.is_scanning = false;
            cx.notify();
        }
    }

    pub(crate) fn set_project(&mut self, project: String, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            cx.notify();
        }
    }

    pub(crate) fn set_history_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.history_path = Some(path);
        self.refresh(cx);
    }

    pub(crate) fn parse_custom_dates(
        &self,
        cx: &App,
    ) -> Result<(Option<u64>, Option<u64>), String> {
        let since_text = self.custom_since.read(cx).content.trim().to_string();
        let until_text = self.custom_until.read(cx).content.trim().to_string();

        let since_ms = if since_text.is_empty() {
            None
        } else {
            match NaiveDate::parse_from_str(&since_text, "%Y-%m-%d") {
                Ok(d) => match d
                    .and_hms_opt(0, 0, 0)
                    .and_then(|dt| Local.from_local_datetime(&dt).single())
                {
                    Some(dt) => Some(dt.timestamp_millis().max(0) as u64),
                    None => {
                        return Err(format!("Invalid start date '{since_text}': use YYYY-MM-DD"));
                    }
                },
                Err(_) => return Err(format!("Invalid start date '{since_text}': use YYYY-MM-DD")),
            }
        };

        let until_ms = if until_text.is_empty() {
            None
        } else {
            match NaiveDate::parse_from_str(&until_text, "%Y-%m-%d") {
                Ok(d) => match d
                    .and_hms_milli_opt(23, 59, 59, 999)
                    .and_then(|dt| Local.from_local_datetime(&dt).single())
                {
                    Some(dt) => Some(dt.timestamp_millis().max(0) as u64),
                    None => return Err(format!("Invalid end date '{until_text}': use YYYY-MM-DD")),
                },
                Err(_) => return Err(format!("Invalid end date '{until_text}': use YYYY-MM-DD")),
            }
        };

        if let (Some(s), Some(u)) = (since_ms, until_ms)
            && s > u
        {
            return Err("Start date cannot be after end date".into());
        }

        Ok((since_ms, until_ms))
    }

    pub(crate) fn build_filter(&self, cx: &App) -> Result<UsageFilter, String> {
        let mut filter = UsageFilter::new();
        if self.is_custom_period {
            let (since, until) = self.parse_custom_dates(cx)?;
            if let Some(s) = since {
                filter = filter.since(s);
            }
            if let Some(u) = until {
                filter = filter.until(u);
            }
        } else {
            filter = filter.period(self.period);
        }

        if let Some(prov) = &self.selected_provider {
            filter = filter.provider(prov.clone());
        }
        if let Some(acc) = &self.selected_account {
            filter = filter.account(acc.clone());
        }
        if let Some(model) = &self.selected_model {
            filter = filter.model(model.clone());
        }
        if let Some(proj) = &self.selected_project {
            filter = filter.project(proj.clone());
        }

        Ok(filter)
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        if self.is_custom_period {
            match self.parse_custom_dates(cx) {
                Ok(_) => {
                    self.custom_date_error = None;
                }
                Err(e) => {
                    self.custom_date_error = Some(e);
                    self.loading = false;
                    self.dashboard_data = None;
                    cx.notify();
                    return;
                }
            }
        } else {
            self.custom_date_error = None;
        }

        let Some(path) = self.history_path.clone() else {
            self.loading = false;
            return;
        };

        let filter = match self.build_filter(cx) {
            Ok(f) => f,
            Err(e) => {
                self.custom_date_error = Some(e);
                self.loading = false;
                cx.notify();
                return;
            }
        };

        let current_gen = self.generation;
        self.loading = true;
        self.error = None;

        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(&path)?;
            let dashboard = ledger.query_dashboard(&filter)?;
            let options = ledger.filter_options()?;
            let overrides = ledger.list_price_overrides().unwrap_or_default();
            Ok::<_, UsageError>((dashboard, options, overrides))
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != current_gen {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((dashboard, options, overrides)) => {
                        this.dashboard_data = Some(dashboard);
                        this.filter_options = options;
                        this.price_overrides = overrides;
                        this.error = None;
                    }
                    Err(e) => {
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_period(&mut self, period: UsagePeriod, cx: &mut Context<Self>) {
        self.period = period;
        self.is_custom_period = false;
        self.refresh(cx);
    }

    pub(crate) fn set_custom_period(&mut self, cx: &mut Context<Self>) {
        self.is_custom_period = true;
        self.refresh(cx);
    }

    pub(crate) fn set_provider(&mut self, provider: Option<String>, cx: &mut Context<Self>) {
        self.selected_provider = provider;
        self.refresh(cx);
    }

    pub(crate) fn set_account(&mut self, account: Option<String>, cx: &mut Context<Self>) {
        self.selected_account = account;
        self.refresh(cx);
    }

    pub(crate) fn set_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        self.selected_model = model;
        self.refresh(cx);
    }

    pub(crate) fn set_project_filter(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        self.selected_project = project;
        self.refresh(cx);
    }

    pub(crate) fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.period = UsagePeriod::Last30Days;
        self.is_custom_period = false;
        self.selected_provider = None;
        self.selected_account = None;
        self.selected_model = None;
        self.selected_project = None;
        self.custom_date_error = None;
        self.refresh(cx);
    }

    fn save_price_override(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.history_path.clone() else {
            return;
        };

        let provider = self.override_provider.read(cx).content.trim().to_string();
        let account = self.override_account.read(cx).content.trim().to_string();
        let model = self.override_model.read(cx).content.trim().to_string();

        if provider.is_empty() || model.is_empty() {
            self.override_error = Some("Provider and Model are required".into());
            cx.notify();
            return;
        }

        let mut rates = Vec::new();
        for (label, input) in [
            ("Input", &self.override_input_rate),
            ("Output", &self.override_output_rate),
            ("Cache read", &self.override_cache_read_rate),
            ("Cache write", &self.override_cache_write_rate),
        ] {
            let text = input.read(cx).content.trim();
            let rate = if text.is_empty() {
                None
            } else {
                match text.parse::<f64>() {
                    Ok(rate) if rate.is_finite() && rate >= 0.0 => Some(rate),
                    _ => {
                        self.override_error = Some(format!(
                            "{label} rate must be a nonnegative number or blank"
                        ));
                        cx.notify();
                        return;
                    }
                }
            };
            rates.push(rate);
        }

        let mut price_override = PriceOverride::new(&provider, &model)
            .with_rates(rates[0], rates[1], rates[2], rates[3]);
        if !account.is_empty() {
            price_override = price_override.with_account(&account);
        }

        if let Err(e) = price_override.validate() {
            self.override_error = Some(e.to_string());
            cx.notify();
            return;
        }

        self.override_error = None;
        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(&path)?;
            ledger.set_price_override(&price_override)
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(_) => {
                    this.override_error = None;
                    this.refresh(cx);
                }
                Err(e) => {
                    this.override_error = Some(e.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn reset_single_override(
        &mut self,
        provider: String,
        account_id: Option<String>,
        model: String,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.history_path.clone() else {
            return;
        };

        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(&path)?;
            ledger.reset_price_override(&provider, account_id.as_deref(), &model)
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.override_error = result.err().map(|error| error.to_string());
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn reset_all_overrides(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.history_path.clone() else {
            return;
        };

        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(&path)?;
            ledger.reset_all_price_overrides()
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.override_error = result.err().map(|error| error.to_string());
                this.refresh(cx);
            });
        })
        .detach();
    }

    // -------------------------------------------------------------------------
    // Render Sections
    // -------------------------------------------------------------------------

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let loading = self.loading;
        let project = self.project.clone();

        div()
            .h(px(44.))
            .px_6()
            .border_b_1()
            .border_color(content(0.08))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(icon("chart-square", 16.).text_color(content(0.7)))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .text_color(content(0.95))
                            .child("Usage & Token History"),
                    )
                    .when(!project.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .bg(content(0.06))
                                .text_size(px(11.))
                                .text_color(content(0.6))
                                .child(format!("Project: {}", project_name(&project))),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .when(loading, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child("Querying ledger…"),
                        )
                    })
                    .when(self.is_scanning, |d| {
                        d.child(
                            div()
                                .id("cancel-scan-btn")
                                .role(Role::Button)
                                .aria_label("Cancel scan")
                                .cursor_pointer()
                                .px_2p5()
                                .py(px(3.))
                                .rounded_md()
                                .bg(red(0.15))
                                .hover(|s| s.bg(red(0.25)))
                                .text_size(px(11.))
                                .text_color(red(1.0))
                                .child("Cancel scan")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_scan(cx))),
                        )
                    })
                    .child(
                        div()
                            .id("scan-sources-btn")
                            .role(Role::Button)
                            .aria_label("Scan configured sources")
                            .cursor_pointer()
                            .px_3()
                            .py(px(4.))
                            .rounded_md()
                            .bg(content(0.06))
                            .hover(|s| s.bg(content(0.1)))
                            .text_size(px(12.))
                            .text_color(content(0.85))
                            .child(if self.is_scanning {
                                "Scanning…"
                            } else {
                                "Scan Sources"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.is_scanning {
                                    this.start_scan(cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .id("refresh-dashboard-btn")
                            .role(Role::Button)
                            .aria_label("Refresh dashboard")
                            .cursor_pointer()
                            .px_3()
                            .py(px(4.))
                            .rounded_md()
                            .bg(content(0.06))
                            .hover(|s| s.bg(content(0.1)))
                            .text_size(px(12.))
                            .text_color(content(0.85))
                            .child("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        div()
                            .id("close-dashboard-btn")
                            .role(Role::Button)
                            .aria_label("Close dashboard")
                            .cursor_pointer()
                            .p_1()
                            .rounded_md()
                            .hover(|s| s.bg(content(0.08)))
                            .child(icon("close", 14.).text_color(content(0.55)))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            )
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> Div {
        let period = self.period;
        let is_custom = self.is_custom_period;
        let has_filter = self.selected_provider.is_some()
            || self.selected_account.is_some()
            || self.selected_model.is_some()
            || self.selected_project.is_some()
            || self.is_custom_period
            || self.period != UsagePeriod::Last30Days;

        div()
            .px_6()
            .py_3()
            .border_b_1()
            .border_color(content(0.06))
            .bg(content(0.02))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(UsagePeriod::ALL.iter().map(|p| {
                                let target = *p;
                                let selected = !is_custom && period == target;
                                div()
                                    .id(SharedString::from(format!(
                                        "usage-period-{}",
                                        target.label()
                                    )))
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py(px(3.))
                                    .rounded_md()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .map(|d| {
                                        if selected {
                                            d.bg(content(0.12)).text_color(content(1.))
                                        } else {
                                            d.bg(content(0.03))
                                                .text_color(content(0.55))
                                                .hover(|s| s.bg(content(0.07)))
                                        }
                                    })
                                    .child(target.label())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_period(target, cx);
                                    }))
                            }))
                            .child(
                                div()
                                    .id("usage-period-custom")
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py(px(3.))
                                    .rounded_md()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .map(|d| {
                                        if is_custom {
                                            d.bg(content(0.12)).text_color(content(1.))
                                        } else {
                                            d.bg(content(0.03))
                                                .text_color(content(0.55))
                                                .hover(|s| s.bg(content(0.07)))
                                        }
                                    })
                                    .child("Custom")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_custom_period(cx);
                                    })),
                            ),
                    )
                    .when(has_filter, |d| {
                        d.child(
                            div()
                                .id("usage-reset-filters-btn")
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(11.))
                                .text_color(content(0.5))
                                .hover(|s| s.text_color(content(0.9)))
                                .child("Reset to default")
                                .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx))),
                        )
                    }),
            )
            .when(is_custom, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .pt_1()
                                .child(div().w(px(110.)).child(self.custom_since.clone()))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(content(0.4))
                                        .child("to"),
                                )
                                .child(div().w(px(110.)).child(self.custom_until.clone()))
                                .child(
                                    div()
                                        .id("usage-apply-dates-btn")
                                        .cursor_pointer()
                                        .px_2p5()
                                        .py(px(3.))
                                        .rounded_md()
                                        .bg(content(0.08))
                                        .hover(|s| s.bg(content(0.12)))
                                        .text_size(px(11.))
                                        .text_color(content(0.9))
                                        .child("Apply dates")
                                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                                ),
                        )
                        .when_some(self.custom_date_error.as_ref(), |d, err| {
                            d.child(
                                div()
                                    .id("usage-custom-date-error")
                                    .text_size(px(11.))
                                    .text_color(red(1.0))
                                    .child(err.clone()),
                            )
                        }),
                )
            })
            .child(self.render_dimension_selectors(cx))
    }

    fn render_dimension_selectors(&self, cx: &mut Context<Self>) -> Div {
        let providers = &self.filter_options.providers;
        let accounts = &self.filter_options.accounts;
        let models = &self.filter_options.models;
        let projects = &self.filter_options.projects;

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .pt_1()
            // Provider selector pills
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.4))
                            .child("Provider:"),
                    )
                    .child(
                        div()
                            .id("usage-prov-all")
                            .cursor_pointer()
                            .px_2()
                            .py(px(2.))
                            .rounded_md()
                            .text_size(px(10.))
                            .map(|d| {
                                if self.selected_provider.is_none() {
                                    d.bg(content(0.1)).text_color(content(0.95))
                                } else {
                                    d.bg(content(0.02)).text_color(content(0.5))
                                }
                            })
                            .child("All")
                            .on_click(cx.listener(|this, _, _, cx| this.set_provider(None, cx))),
                    )
                    .children(providers.iter().take(6).map(|p| {
                        let val = p.clone();
                        let selected = self.selected_provider.as_deref() == Some(&val);
                        div()
                            .id(SharedString::from(format!("usage-prov-{}", val)))
                            .cursor_pointer()
                            .px_2()
                            .py(px(2.))
                            .rounded_md()
                            .text_size(px(10.))
                            .map(|d| {
                                if selected {
                                    d.bg(content(0.1)).text_color(content(0.95))
                                } else {
                                    d.bg(content(0.02)).text_color(content(0.5))
                                }
                            })
                            .child(val.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_provider(Some(val.clone()), cx);
                            }))
                    })),
            )
            // Model selector
            .when(!models.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child("Model:"),
                        )
                        .child(
                            div()
                                .id("usage-mod-all")
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if self.selected_model.is_none() {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child("All")
                                .on_click(cx.listener(|this, _, _, cx| this.set_model(None, cx))),
                        )
                        .children(models.iter().take(5).map(|m| {
                            let val = m.clone();
                            let selected = self.selected_model.as_deref() == Some(&val);
                            div()
                                .id(SharedString::from(format!("usage-mod-{}", val)))
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if selected {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child(val.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_model(Some(val.clone()), cx);
                                }))
                        })),
                )
            })
            // Account selector
            .when(!accounts.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child("Account:"),
                        )
                        .child(
                            div()
                                .id("usage-acc-all")
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if self.selected_account.is_none() {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child("All")
                                .on_click(cx.listener(|this, _, _, cx| this.set_account(None, cx))),
                        )
                        .child(
                            div()
                                .id("usage-acc-unknown")
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if self.selected_account.as_deref() == Some("") {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child("Unknown")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_account(Some("".into()), cx);
                                })),
                        )
                        .children(accounts.iter().take(4).map(|acc| {
                            let val = acc.clone();
                            let selected = self.selected_account.as_deref() == Some(&val);
                            div()
                                .id(SharedString::from(format!("usage-acc-{}", val)))
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if selected {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child(val.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_account(Some(val.clone()), cx);
                                }))
                        })),
                )
            })
            // Project selector
            .when(!projects.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child("Project:"),
                        )
                        .child(
                            div()
                                .id("usage-proj-all")
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if self.selected_project.is_none() {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child("All")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_project_filter(None, cx);
                                })),
                        )
                        .children(projects.iter().take(4).map(|proj| {
                            let val = proj.clone();
                            let label = project_name(&val);
                            let selected = self.selected_project.as_deref() == Some(&val);
                            div()
                                .id(SharedString::from(format!("usage-proj-{}", label)))
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .text_size(px(10.))
                                .map(|d| {
                                    if selected {
                                        d.bg(content(0.1)).text_color(content(0.95))
                                    } else {
                                        d.bg(content(0.02)).text_color(content(0.5))
                                    }
                                })
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_project_filter(Some(val.clone()), cx);
                                }))
                        })),
                )
            })
    }

    fn render_metrics(&self, summary: &UsageSummary) -> Div {
        let total_tokens = summary.total_tokens;
        let uncached_input = summary.input_tokens;
        let output_tokens = summary.output_tokens;
        let cache_read = summary.cache_read_tokens;
        let cache_write = summary.cache_write_tokens;
        let cache_hit_pct = summary.cache_hit_ratio().map(|r| r * 100.0).unwrap_or(0.0);

        let has_cost = summary.total_cost_usd.is_some()
            || summary.cost_usd.is_some()
            || summary.estimated_cost_usd.is_some()
            || summary.recorded_cost_usd.is_some();
        let cost_str = if has_cost {
            summary.formatted_cost()
        } else if summary.receipt_count > 0 && summary.known_pricing_count == 0 {
            "—".to_string()
        } else {
            "$0.00".to_string()
        };
        let unpriced_count = summary.unknown_pricing_count;
        let priced_count = summary.known_pricing_count;

        div()
            .px_6()
            .py_4()
            .flex()
            .flex_wrap()
            .gap_4()
            // Total Tokens
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .p_3()
                    .rounded_lg()
                    .bg(content(0.03))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child("Total Tokens"),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(22.))
                            .text_color(content(0.95))
                            .child(format_tokens(total_tokens)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.5))
                            .child(format!(
                                "{} prompt · {} output · {} cache",
                                format_tokens(uncached_input),
                                format_tokens(output_tokens),
                                format_tokens(cache_read.saturating_add(cache_write))
                            )),
                    ),
            )
            // Cache Performance
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .p_3()
                    .rounded_lg()
                    .bg(content(0.03))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child("Prompt Cache"),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(22.))
                            .text_color(content(0.95))
                            .child(format!("{:.1}% hit", cache_hit_pct)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.5))
                            .child(format!(
                                "{} read · {} written",
                                format_tokens(cache_read),
                                format_tokens(cache_write)
                            )),
                    ),
            )
            // Estimated Cost
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .p_3()
                    .rounded_lg()
                    .bg(content(0.03))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child("Known usage cost"),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(22.))
                            .text_color(content(0.95))
                            .child(cost_str),
                    )
                    .child(div().text_size(px(10.)).text_color(content(0.45)).child(
                        if priced_count > 0 {
                            format!(
                                "{} estimated · {} reported · {priced_count} priced records",
                                summary
                                    .estimated_cost_usd
                                    .map(|v| format!("${v:.2}"))
                                    .unwrap_or_else(|| "—".into()),
                                summary
                                    .recorded_cost_usd
                                    .map(|v| format!("${v:.2}"))
                                    .unwrap_or_else(|| "—".into())
                            )
                        } else {
                            "API estimates only · subscription bills separate".to_string()
                        },
                    )),
            )
            // Unpriced Turns
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .p_3()
                    .rounded_lg()
                    .bg(content(0.03))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child("Unpriced records"),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(22.))
                            .text_color(if unpriced_count > 0 {
                                content(0.7)
                            } else {
                                content(0.4)
                            })
                            .child(format!("{unpriced_count}")),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.4))
                            .child("Unknown cost · no pricing rate"),
                    ),
            )
    }

    fn render_trend_chart(&self, days: &[DailyUsage], cx: &mut Context<Self>) -> Div {
        let trend_metric = self.trend_metric;
        let is_cost = trend_metric == TrendMetric::Cost;

        let max_val: f64 = days
            .iter()
            .map(|d| {
                if is_cost {
                    d.summary
                        .total_cost_usd
                        .or(d.summary.estimated_cost_usd)
                        .unwrap_or(0.0)
                } else {
                    d.summary.total_tokens as f64
                }
            })
            .fold(0.0, f64::max);

        div()
            .px_6()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(13.))
                            .text_color(content(0.9))
                            .child("Daily Trend"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id("usage-trend-tokens-btn")
                                    .cursor_pointer()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_md()
                                    .text_size(px(10.))
                                    .map(|d| {
                                        if !is_cost {
                                            d.bg(content(0.1)).text_color(content(0.95))
                                        } else {
                                            d.bg(content(0.02)).text_color(content(0.5))
                                        }
                                    })
                                    .child("Tokens")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trend_metric = TrendMetric::Tokens;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("usage-trend-cost-btn")
                                    .cursor_pointer()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_md()
                                    .text_size(px(10.))
                                    .map(|d| {
                                        if is_cost {
                                            d.bg(content(0.1)).text_color(content(0.95))
                                        } else {
                                            d.bg(content(0.02)).text_color(content(0.5))
                                        }
                                    })
                                    .child("Cost ($)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trend_metric = TrendMetric::Cost;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .h(px(110.))
                    .w_full()
                    .p_2()
                    .rounded_lg()
                    .bg(content(0.025))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .children(days.iter().map(|d| {
                        let val = if is_cost {
                            d.summary
                                .total_cost_usd
                                .or(d.summary.estimated_cost_usd)
                                .unwrap_or(0.0)
                        } else {
                            d.summary.total_tokens as f64
                        };
                        let height_pct = if max_val > 0.0 {
                            (val / max_val * 100.0).max(4.0)
                        } else {
                            2.0
                        };

                        let cost_str = d
                            .summary
                            .total_cost_usd
                            .or(d.summary.cost_usd)
                            .or(d.summary.estimated_cost_usd)
                            .or(d.summary.recorded_cost_usd)
                            .map(|c| format!("${:.3}", c))
                            .unwrap_or_else(|| {
                                if d.summary.receipt_count > 0 && d.summary.known_pricing_count == 0
                                {
                                    "Unknown cost".into()
                                } else {
                                    "$0.00".into()
                                }
                            });

                        let tooltip_text = format!(
                            "{} · {} tokens · {}",
                            d.date,
                            format_tokens(d.summary.total_tokens),
                            cost_str
                        );

                        div()
                            .id(SharedString::from(format!("trend-bar-{}", d.date)))
                            .flex_1()
                            .min_w(px(2.))
                            .max_w(px(14.))
                            .h(gpui::relative(height_pct as f32 / 100.0))
                            .rounded_t_sm()
                            .bg(accent_color().opacity(if val > 0.0 { 0.8 } else { 0.15 }))
                            .hover(|s| s.bg(accent_color()))
                            .tooltip(move |_, cx| {
                                cx.new(|_| UsageTooltip(tooltip_text.clone())).into()
                            })
                    })),
            )
            .when(!days.is_empty(), |d| {
                let first = days.first().map(|d| d.date.clone()).unwrap_or_default();
                let last = days.last().map(|d| d.date.clone()).unwrap_or_default();
                d.child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(10.))
                        .text_color(content(0.4))
                        .child(first)
                        .child(last),
                )
            })
    }

    fn render_heatmap(&self, days: &[DailyUsage]) -> Div {
        let max_tokens = days
            .iter()
            .map(|d| d.summary.total_tokens)
            .max()
            .unwrap_or(1);

        div()
            .px_6()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.))
                    .text_color(content(0.9))
                    .child("Activity Calendar Heatmap"),
            )
            .child(
                div()
                    .p_3()
                    .rounded_lg()
                    .bg(content(0.025))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_wrap()
                    .gap(px(3.))
                    .children(days.iter().map(|d| {
                        let tokens = d.summary.total_tokens;
                        let ratio = if max_tokens > 0 {
                            tokens as f64 / max_tokens as f64
                        } else {
                            0.0
                        };

                        let (bg_color, border_color) = if tokens == 0 {
                            (content(0.04), content(0.06))
                        } else if ratio <= 0.25 {
                            (accent_color().opacity(0.3), accent_color().opacity(0.4))
                        } else if ratio <= 0.5 {
                            (accent_color().opacity(0.55), accent_color().opacity(0.65))
                        } else if ratio <= 0.75 {
                            (accent_color().opacity(0.75), accent_color().opacity(0.85))
                        } else {
                            (accent_color(), accent_color())
                        };

                        let cost_str = d
                            .summary
                            .total_cost_usd
                            .or(d.summary.cost_usd)
                            .or(d.summary.estimated_cost_usd)
                            .or(d.summary.recorded_cost_usd)
                            .map(|c| format!("${:.2}", c))
                            .unwrap_or_else(|| {
                                if d.summary.receipt_count > 0 && d.summary.known_pricing_count == 0
                                {
                                    "Unknown cost".into()
                                } else {
                                    "$0.00".into()
                                }
                            });

                        let tooltip_text = format!(
                            "{}: {} tokens · {}",
                            d.date,
                            format_tokens(tokens),
                            cost_str
                        );

                        div()
                            .id(SharedString::from(format!("heatmap-cell-{}", d.date)))
                            .size(px(12.))
                            .rounded_sm()
                            .bg(bg_color)
                            .border_1()
                            .border_color(border_color)
                            .hover(|s| s.border_color(content(0.8)))
                            .tooltip(move |_, cx| {
                                cx.new(|_| UsageTooltip(tooltip_text.clone())).into()
                            })
                    })),
            )
    }

    fn render_breakdowns(&self, report: &UsageReport, cx: &mut Context<Self>) -> Div {
        let tab = self.breakdown_tab;

        div()
            .px_6()
            .py_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(self.breakdown_tab_button(BreakdownTab::Models, "Models", cx))
                            .child(self.breakdown_tab_button(
                                BreakdownTab::Providers,
                                "Providers",
                                cx,
                            ))
                            .child(self.breakdown_tab_button(
                                BreakdownTab::Accounts,
                                "Accounts",
                                cx,
                            ))
                            .child(self.breakdown_tab_button(
                                BreakdownTab::Projects,
                                "Projects",
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child("Click column header to sort"),
                    ),
            )
            .child(match tab {
                BreakdownTab::Models => self.render_models_table(&report.models, cx),
                BreakdownTab::Providers => self.render_providers_table(&report.providers, cx),
                BreakdownTab::Accounts => self.render_accounts_table(&report.accounts, cx),
                BreakdownTab::Projects => self.render_projects_table(&report.projects, cx),
            })
    }

    fn breakdown_tab_button(
        &self,
        target: BreakdownTab,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let selected = self.breakdown_tab == target;
        div()
            .id(SharedString::from(format!("breakdown-tab-{}", label)))
            .cursor_pointer()
            .px_3()
            .py(px(4.))
            .rounded_md()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .map(|d| {
                if selected {
                    d.bg(content(0.12)).text_color(content(1.))
                } else {
                    d.bg(content(0.03))
                        .text_color(content(0.55))
                        .hover(|s| s.bg(content(0.08)))
                }
            })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.breakdown_tab = target;
                cx.notify();
            }))
    }

    fn render_models_table(
        &self,
        models: &[monocode_core::usage_history::ModelUsage],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = models.to_vec();
        match self.sort_column {
            SortColumn::Name => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.model.cmp(&a.model)
                } else {
                    a.model.cmp(&b.model)
                }
            }),
            SortColumn::Tokens => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.total_tokens.cmp(&a.total_tokens)
                } else {
                    a.total_tokens.cmp(&b.total_tokens)
                }
            }),
            SortColumn::Cost => list.sort_by(|a, b| {
                let ca = a.cost_usd.unwrap_or(0.0);
                let cb = b.cost_usd.unwrap_or(0.0);
                if self.sort_desc {
                    cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
                }
            }),
            SortColumn::Turns => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.receipt_count.cmp(&a.receipt_count)
                } else {
                    a.receipt_count.cmp(&b.receipt_count)
                }
            }),
        }

        div()
            .rounded_lg()
            .bg(content(0.025))
            .border_1()
            .border_color(content(0.06))
            .child(self.render_table_header(cx))
            .children(list.into_iter().map(|item| {
                let cost_str = item
                    .cost_usd
                    .map(|c| format!("${:.3}", c))
                    .unwrap_or_else(|| {
                        if item.unknown_pricing {
                            "Unpriced".into()
                        } else {
                            "$0.00".into()
                        }
                    });

                div()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(content(0.9))
                            .child(item.model),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .text_color(content(0.75))
                            .child(format_tokens(item.total_tokens)),
                    )
                    .child(div().w(px(100.)).text_color(content(0.75)).child(cost_str))
                    .child(
                        div()
                            .w(px(80.))
                            .text_color(content(0.55))
                            .child(item.receipt_count.to_string()),
                    )
            }))
    }

    fn render_providers_table(
        &self,
        providers: &[monocode_core::usage_history::ProviderUsage],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = providers.to_vec();
        match self.sort_column {
            SortColumn::Name => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.provider.cmp(&a.provider)
                } else {
                    a.provider.cmp(&b.provider)
                }
            }),
            SortColumn::Tokens => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.total_tokens.cmp(&a.total_tokens)
                } else {
                    a.total_tokens.cmp(&b.total_tokens)
                }
            }),
            SortColumn::Cost => list.sort_by(|a, b| {
                let ca = a.cost_usd.unwrap_or(0.0);
                let cb = b.cost_usd.unwrap_or(0.0);
                if self.sort_desc {
                    cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
                }
            }),
            SortColumn::Turns => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.receipt_count.cmp(&a.receipt_count)
                } else {
                    a.receipt_count.cmp(&b.receipt_count)
                }
            }),
        }

        div()
            .rounded_lg()
            .bg(content(0.025))
            .border_1()
            .border_color(content(0.06))
            .child(self.render_table_header(cx))
            .children(list.into_iter().map(|item| {
                let cost_str = item
                    .cost_usd
                    .map(|c| format!("${:.3}", c))
                    .unwrap_or_else(|| "Unknown".into());

                div()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(content(0.9))
                            .child(item.provider),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .text_color(content(0.75))
                            .child(format_tokens(item.total_tokens)),
                    )
                    .child(div().w(px(100.)).text_color(content(0.75)).child(cost_str))
                    .child(
                        div()
                            .w(px(80.))
                            .text_color(content(0.55))
                            .child(item.receipt_count.to_string()),
                    )
            }))
    }

    fn render_accounts_table(
        &self,
        accounts: &[monocode_core::usage_history::AccountUsage],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = accounts.to_vec();
        match self.sort_column {
            SortColumn::Name => list.sort_by(|a, b| {
                let sa = a.account_id.as_deref().unwrap_or("Unknown");
                let sb = b.account_id.as_deref().unwrap_or("Unknown");
                if self.sort_desc {
                    sb.cmp(sa)
                } else {
                    sa.cmp(sb)
                }
            }),
            SortColumn::Tokens => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.total_tokens.cmp(&a.total_tokens)
                } else {
                    a.total_tokens.cmp(&b.total_tokens)
                }
            }),
            SortColumn::Cost => list.sort_by(|a, b| {
                let ca = a.cost_usd.unwrap_or(0.0);
                let cb = b.cost_usd.unwrap_or(0.0);
                if self.sort_desc {
                    cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
                }
            }),
            SortColumn::Turns => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.receipt_count.cmp(&a.receipt_count)
                } else {
                    a.receipt_count.cmp(&b.receipt_count)
                }
            }),
        }

        div()
            .rounded_lg()
            .bg(content(0.025))
            .border_1()
            .border_color(content(0.06))
            .child(self.render_table_header(cx))
            .children(list.into_iter().map(|item| {
                let acc_label = item
                    .account_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unknown account");
                let cost_str = item
                    .cost_usd
                    .map(|c| format!("${:.3}", c))
                    .unwrap_or_else(|| "Unknown".into());

                div()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(content(0.9))
                            .child(format!("{} · {}", item.provider, acc_label)),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .text_color(content(0.75))
                            .child(format_tokens(item.total_tokens)),
                    )
                    .child(div().w(px(100.)).text_color(content(0.75)).child(cost_str))
                    .child(
                        div()
                            .w(px(80.))
                            .text_color(content(0.55))
                            .child(item.receipt_count.to_string()),
                    )
            }))
    }

    fn render_projects_table(
        &self,
        projects: &[monocode_core::usage_history::ProjectUsage],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = projects.to_vec();
        match self.sort_column {
            SortColumn::Name => list.sort_by(|a, b| {
                let sa = a.project.as_deref().unwrap_or("Unknown");
                let sb = b.project.as_deref().unwrap_or("Unknown");
                if self.sort_desc {
                    sb.cmp(sa)
                } else {
                    sa.cmp(sb)
                }
            }),
            SortColumn::Tokens => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.total_tokens.cmp(&a.total_tokens)
                } else {
                    a.total_tokens.cmp(&b.total_tokens)
                }
            }),
            SortColumn::Cost => list.sort_by(|a, b| {
                let ca = a.cost_usd.unwrap_or(0.0);
                let cb = b.cost_usd.unwrap_or(0.0);
                if self.sort_desc {
                    cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
                }
            }),
            SortColumn::Turns => list.sort_by(|a, b| {
                if self.sort_desc {
                    b.receipt_count.cmp(&a.receipt_count)
                } else {
                    a.receipt_count.cmp(&b.receipt_count)
                }
            }),
        }

        div()
            .rounded_lg()
            .bg(content(0.025))
            .border_1()
            .border_color(content(0.06))
            .child(self.render_table_header(cx))
            .children(list.into_iter().map(|item| {
                let proj_label = item
                    .project
                    .as_deref()
                    .map(project_name)
                    .unwrap_or_else(|| "Unknown project".into());
                let cost_str = item
                    .cost_usd
                    .map(|c| format!("${:.3}", c))
                    .unwrap_or_else(|| "Unknown".into());

                div()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(content(0.9))
                            .child(proj_label),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .text_color(content(0.75))
                            .child(format_tokens(item.total_tokens)),
                    )
                    .child(div().w(px(100.)).text_color(content(0.75)).child(cost_str))
                    .child(
                        div()
                            .w(px(80.))
                            .text_color(content(0.55))
                            .child(item.receipt_count.to_string()),
                    )
            }))
    }

    fn render_table_header(&self, cx: &mut Context<Self>) -> Div {
        div()
            .px_4()
            .py_2()
            .bg(content(0.035))
            .flex()
            .items_center()
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(content(0.5))
            .child(
                div()
                    .id("col-name")
                    .flex_1()
                    .cursor_pointer()
                    .child("Name")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.sort_column == SortColumn::Name {
                            this.sort_desc = !this.sort_desc;
                        } else {
                            this.sort_column = SortColumn::Name;
                            this.sort_desc = false;
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("col-tokens")
                    .w(px(120.))
                    .cursor_pointer()
                    .child("Tokens")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.sort_column == SortColumn::Tokens {
                            this.sort_desc = !this.sort_desc;
                        } else {
                            this.sort_column = SortColumn::Tokens;
                            this.sort_desc = true;
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("col-cost")
                    .w(px(100.))
                    .cursor_pointer()
                    .child("Cost")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.sort_column == SortColumn::Cost {
                            this.sort_desc = !this.sort_desc;
                        } else {
                            this.sort_column = SortColumn::Cost;
                            this.sort_desc = true;
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("col-turns")
                    .w(px(80.))
                    .cursor_pointer()
                    .child("Turns")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.sort_column == SortColumn::Turns {
                            this.sort_desc = !this.sort_desc;
                        } else {
                            this.sort_column = SortColumn::Turns;
                            this.sort_desc = true;
                        }
                        cx.notify();
                    })),
            )
    }

    fn render_price_overrides(&self, cx: &mut Context<Self>) -> Div {
        let open = self.price_overrides_open;
        let overrides = &self.price_overrides;
        let error = self.override_error.clone();

        div()
            .px_6()
            .py_4()
            .border_t_1()
            .border_color(content(0.06))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(13.))
                                    .text_color(content(0.9))
                                    .child("Custom Price Overrides"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .bg(content(0.06))
                                    .text_size(px(10.))
                                    .text_color(content(0.5))
                                    .child(format!("{} active", overrides.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(!overrides.is_empty(), |d| {
                                d.child(
                                    div()
                                        .id("reset-all-overrides-btn")
                                        .cursor_pointer()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded_md()
                                        .text_size(px(11.))
                                        .text_color(red(0.85))
                                        .hover(|s| s.bg(content(0.06)))
                                        .child("Reset all")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reset_all_overrides(cx);
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .id("toggle-overrides-btn")
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py(px(3.))
                                    .rounded_md()
                                    .bg(content(0.06))
                                    .hover(|s| s.bg(content(0.1)))
                                    .text_size(px(11.))
                                    .text_color(content(0.85))
                                    .child(if open { "Hide editor" } else { "Configure rates" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.price_overrides_open = !this.price_overrides_open;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child("Rates in USD per million tokens. Applied to calculate estimated costs; not official provider bills."),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .bg(content(0.025))
                        .border_1()
                        .border_color(content(0.06))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(11.))
                                .text_color(content(0.7))
                                .child("Add or update rate override"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(div().w(px(120.)).child(self.override_provider.clone()))
                                .child(div().w(px(130.)).child(self.override_model.clone()))
                                .child(div().w(px(110.)).child(self.override_account.clone()))
                                .child(div().w(px(80.)).child(self.override_input_rate.clone()))
                                .child(div().w(px(80.)).child(self.override_output_rate.clone()))
                                .child(div().w(px(90.)).child(self.override_cache_read_rate.clone()))
                                .child(div().w(px(90.)).child(self.override_cache_write_rate.clone()))
                                .child(
                                    div()
                                        .id("save-override-btn")
                                        .cursor_pointer()
                                        .self_end()
                                        .px_3()
                                        .py(px(4.))
                                        .rounded_md()
                                        .bg(accent_color())
                                        .text_color(black(1.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(px(11.))
                                        .child("Save override")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_price_override(cx);
                                        })),
                                ),
                        )
                        .when_some(error, |d, err| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(red(0.9))
                                    .child(err.clone()),
                            )
                        }),
                )
            })
            .when(!overrides.is_empty(), |d| {
                d.child(
                    div()
                        .rounded_lg()
                        .bg(content(0.02))
                        .border_1()
                        .border_color(content(0.06))
                        .children(overrides.iter().map(|item| {
                            let prov = item.provider.clone();
                            let acc = item.account_id.clone();
                            let model = item.model.clone();
                            let reset_id = format!("reset-ov-{}-{}-{}", prov, acc.as_deref().unwrap_or(""), model);
                            div()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(content(0.04))
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(11.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(content(0.9))
                                                .child(item.model.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_color(content(0.5))
                                                .child(format!("({})", item.provider)),
                                        )
                                        .child(
                                            div()
                                                .text_color(content(0.45))
                                                .child(format!(
                                                    "In: {}/M · Out: {}/M",
                                                    item.input_per_million.map(|v|format!("${v:.2}")).unwrap_or_else(||"—".into()),
                                                    item.output_per_million.map(|v|format!("${v:.2}")).unwrap_or_else(||"—".into())
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(reset_id))
                                        .cursor_pointer()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded_md()
                                        .text_size(px(10.))
                                        .text_color(content(0.45))
                                        .hover(|s| s.text_color(content(0.9)))
                                        .child("Reset")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.reset_single_override(
                                                prov.clone(),
                                                acc.clone(),
                                                model.clone(),
                                                cx,
                                            );
                                        })),
                                )
                        })),
                )
            })
    }

    fn render_sources_section(&self, cx: &mut Context<Self>) -> Div {
        let is_scanning = self.is_scanning;
        let sources = &self.sources;
        let report = self.last_import_report.as_ref();

        div()
            .px_6()
            .py_4()
            .border_t_1()
            .border_color(content(0.06))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("archive", 14.).text_color(content(0.6)))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(13.))
                                    .text_color(content(0.9))
                                    .child("Historical Sources & Import"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(content(0.45))
                                    .child(format!("({} configured)", sources.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(is_scanning, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(content(0.5))
                                        .child("Scanning sources…"),
                                )
                            })
                            .when(!is_scanning && report.is_some(), |d| {
                                let r = report.unwrap();
                                d.child(div().text_size(px(11.)).text_color(content(0.45)).child(
                                    format!(
                                        "Last scan: {} imported · {} dup · {} err",
                                        r.total_imported, r.total_duplicate, r.total_errors
                                    ),
                                ))
                            })
                            .child(
                                div()
                                    .id("rescan-sources-btn")
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py(px(3.))
                                    .rounded_md()
                                    .bg(content(0.06))
                                    .hover(|s| s.bg(content(0.1)))
                                    .text_size(px(11.))
                                    .text_color(content(0.85))
                                    .child(if is_scanning {
                                        "Scanning…"
                                    } else {
                                        "Rescan Sources"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.is_scanning {
                                            this.start_scan(cx);
                                        }
                                    })),
                            ),
                    ),
            )
            .when(sources.is_empty(), |d| {
                d.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(content(0.02))
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child("No configured sources in active store."),
                )
            })
            .when(!sources.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .children(sources.iter().map(|src| {
                            let src_report = report.and_then(|r| {
                                r.sources.iter().find(|sr| {
                                    sr.source.root == src.root && sr.source.harness == src.harness
                                })
                            });

                            let (badge_text, badge_color): (&str, gpui::Hsla) =
                                match src_report.map(|sr| &sr.coverage) {
                                    Some(SourceCoverage::Full) => {
                                        ("Full coverage", rgb(0x22c55e).into())
                                    }
                                    Some(SourceCoverage::Partial { reason: _ }) => {
                                        ("Partial", rgb(0xeab308).into())
                                    }
                                    Some(SourceCoverage::Ambiguous {
                                        skipped_count: _, ..
                                    }) => ("Ambiguous", rgb(0xf97316).into()),
                                    Some(SourceCoverage::Failed { .. }) => ("Failed", red(1.0)),
                                    None => ("Pending scan", content(0.4)),
                                };

                            let reason_detail = match src_report.map(|sr| &sr.coverage) {
                                Some(SourceCoverage::Partial { reason }) => Some(reason.clone()),
                                Some(SourceCoverage::Ambiguous {
                                    reason,
                                    skipped_count,
                                }) => Some(format!("{skipped_count} turns skipped ({reason})")),
                                Some(SourceCoverage::Failed { error }) => Some(error.clone()),
                                _ => None,
                            };

                            let stats_detail = src_report.map(|sr| {
                                let time =
                                    chrono::DateTime::from_timestamp_millis(sr.last_scan_ms as i64)
                                        .map(|at| {
                                            at.with_timezone(&Local)
                                                .format("%d %b %H:%M")
                                                .to_string()
                                        })
                                        .unwrap_or_else(|| "Unknown".into());
                                format!(
                                    "{} imported · {} dup · {} scanned · {time}",
                                    sr.receipts_imported, sr.receipts_duplicate, sr.files_scanned
                                )
                            });

                            div()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(content(0.025))
                                .border_1()
                                .border_color(content(0.05))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_size(px(11.))
                                                        .text_color(content(0.9))
                                                        .child(src.label.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(10.))
                                                        .text_color(content(0.45))
                                                        .child(format!("({})", src.harness)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .when_some(stats_detail, |d, stats| {
                                                    d.child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(content(0.5))
                                                            .child(stats),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .px_1p5()
                                                        .py(px(1.))
                                                        .rounded_sm()
                                                        .bg(content(0.06))
                                                        .text_size(px(10.))
                                                        .text_color(badge_color)
                                                        .child(badge_text),
                                                ),
                                        ),
                                )
                                .when_some(reason_detail, |d, r| {
                                    d.child(
                                        div().text_size(px(10.)).text_color(badge_color).child(r),
                                    )
                                })
                        })),
                )
            })
    }

    fn render_quotas_and_notices(&self, cx: &mut Context<Self>) -> Div {
        let center = crate::accounts::get(cx);
        let mut account_entries = Vec::new();
        if let Some(center) = &center {
            let center_read = center.read(cx);
            for kind in monocode_core::provider::Kind::ALL
                .into_iter()
                .filter(|kind| {
                    matches!(
                        kind,
                        monocode_core::provider::Kind::Claude
                            | monocode_core::provider::Kind::Codex
                    ) || self
                        .sources
                        .iter()
                        .any(|source| source.harness == kind.id())
                })
            {
                for account in center_read.book.list(kind) {
                    let profile =
                        monocode_core::accounts::Profile::new(&account.id, &center_read.root);
                    let key = crate::accounts::Key::new(kind, profile, None);
                    let cached = center_read.usage.get(&key).cloned();
                    account_entries.push((kind, account.label.clone(), cached));
                }
            }
        }

        div()
            .px_6()
            .py_4()
            .border_t_1()
            .border_color(content(0.06))
            .bg(content(0.015))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("dashboard", 14.).text_color(content(0.6)))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(13.))
                                    .text_color(content(0.9))
                                    .child("Account Quotas & Provider Limits"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child("Cached account limits · separate from historical usage"),
                    ),
            )
            .when(!account_entries.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .children(account_entries.into_iter().map(|(kind, label, cached)| {
                            let (status_label, quota_detail) = match &cached {
                                Some(c) if c.fetching => ("Checking quota…".to_string(), None),
                                Some(c) if let Some(snap) = &c.snapshot => {
                                    if !snap.windows.is_empty() {
                                        let w_str = snap.windows.iter().map(|w| {
                                            format!("{}: {:.0}% used · {}", w.label(), w.used_percent.clamp(0., 100.),
                                                w.reset_label(chrono::Utc::now().timestamp_millis()))
                                        }).collect::<Vec<_>>().join(" · ");
                                        let fresh = chrono::Utc::now().timestamp_millis().saturating_sub(snap.updated_at) < 120_000 && c.error.is_none();
                                        let updated = chrono::DateTime::from_timestamp_millis(snap.updated_at)
                                            .map(|at|at.with_timezone(&Local).format("%d %b %H:%M").to_string()).unwrap_or_else(||"Unknown".into());
                                        (format!("{} · updated {updated}", if fresh { "Quota snapshot" } else { "Stale quota snapshot" }), Some(w_str))
                                    } else if let Some(bal) = snap.extra_usage_balance {
                                        ("Credit balance active".to_string(), Some(format!("Balance: ${:.2}", bal)))
                                    } else {
                                        ("Quota unavailable (no windows reported)".to_string(), None)
                                    }
                                }
                                Some(c) if let Some(err) = &c.error => {
                                    (format!("Quota unavailable: {}", err.message), None)
                                }
                                _ => ("Quota unavailable (provider offline/unsupported)".to_string(), None),
                            };

                            div()
                                .flex_1()
                                .min_w(px(220.))
                                .p_3()
                                .rounded_md()
                                .bg(content(0.025))
                                .border_1()
                                .border_color(content(0.05))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(px(11.))
                                                .text_color(content(0.9))
                                                .child(label),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(content(0.45))
                                                .child(kind.label()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(if quota_detail.is_some() { content(0.8) } else { content(0.45) })
                                        .child(status_label),
                                )
                                .when_some(quota_detail, |d, q| {
                                    d.child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(content(0.6))
                                            .child(q),
                                    )
                                })
                        })),
                )
            })
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(content(0.02))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.5))
                            .child("Billing & Invoice Notice:"),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.4))
                            .child("All token costs shown above are API-rate estimates and reported per-turn actuals. Subscription plans, fixed monthly billing cycles, and invoice discounts are managed exclusively by providers."),
                    ),
            )
    }
}

impl Render for UsageDashboardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_path = self.history_path.is_some();
        let error = self.error.as_deref();
        let data = self.dashboard_data.as_ref();

        div()
            .id("usage-dashboard-view")
            .key_context("UsageDashboard")
            .track_focus(&self.focus_handle)
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .child(self.render_header(cx))
            .child(self.render_filters(cx))
            .child(
                div()
                    .id("usage-dashboard-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .when(!has_path, |d| {
                        d.child(
                            div()
                                .p_8()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(px(14.))
                                        .text_color(content(0.7))
                                        .child("Usage Ledger Initializing"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(content(0.45))
                                        .child("A private usage database will be opened beside your project data."),
                                ),
                        )
                    })
                    .when_some(error, |d, err| {
                        d.child(
                            div()
                                .m_6()
                                .p_4()
                                .rounded_lg()
                                .bg(red(0.12))
                                .border_1()
                                .border_color(red(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(red(0.95))
                                        .child(format!("Error loading usage history: {err}")),
                                )
                                .child(
                                    div()
                                        .id("retry-dashboard-error-btn")
                                        .cursor_pointer()
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .bg(content(0.1))
                                        .text_size(px(11.))
                                        .text_color(content(0.9))
                                        .child("Retry")
                                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                                ),
                        )
                    })
                    .when_some(data, |d, data| {
                        let is_empty = data.report.summary.receipt_count == 0;
                        d.child(self.render_metrics(&data.report.summary))
                            .when(data.trend_limited, |d| {
                                d.child(
                                    div()
                                        .mx_6()
                                        .mb_2()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .bg(content(0.04))
                                        .border_1()
                                        .border_color(content(0.08))
                                        .text_size(px(11.))
                                        .text_color(content(0.55))
                                        .child("Note: Daily trend and heatmap are capped at the latest 366 days; total metrics reflect your entire selected filter."),
                                )
                            })
                            .when(!is_empty, |d| {
                                d.child(self.render_trend_chart(&data.days, cx))
                                    .child(self.render_heatmap(&data.days))
                                    .child(self.render_breakdowns(&data.report, cx))
                            })
                            .when(is_empty, |d| {
                                d.child(
                                    div()
                                        .p_8()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(px(13.))
                                                .text_color(content(0.6))
                                                .child("No recorded usage matching filters"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(content(0.4))
                                                .child("Token receipts will be recorded as model requests complete."),
                                        ),
                                )
                            })
                            .child(self.render_price_overrides(cx))
                            .child(self.render_sources_section(cx))
                            .child(self.render_quotas_and_notices(cx))
                    }),
            )
    }
}
