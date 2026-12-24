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
        UsageFilterOptions, UsagePeriod, UsageReport,
    },
    usage_import::{ImportPhase, ImportProgress, ImportReport, SourceCoverage},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
mod filters;
#[cfg(test)]
mod tests;
use filters::OpenFilterPicker;

const RED: u32 = 0xf87171;

/// Unique reasons, joined and capped so a long scan history never fills the page.
fn summarize_reasons(joined: &str) -> String {
    const SHOWN: usize = 2;
    let reasons = monocode_core::usage_import::split_reasons(joined);
    match reasons.len() {
        0 => String::new(),
        n if n <= SHOWN => reasons.join("; "),
        n => format!("{}; +{} more", reasons[..SHOWN].join("; "), n - SHOWN),
    }
}

/// Every provider Monocode knows, with the ledger's own rows merged in. A
/// provider without usage in the selected range stays listed with zeros.
fn providers_with_known(
    rows: &[monocode_core::usage_history::ProviderUsage],
) -> Vec<monocode_core::usage_history::ProviderUsage> {
    let mut list = rows.to_vec();
    for kind in monocode_core::provider::Kind::ALL {
        if list.iter().any(|row| row.provider == kind.id()) {
            continue;
        }
        list.push(monocode_core::usage_history::ProviderUsage {
            provider: kind.id().into(),
            ..Default::default()
        });
    }
    list
}

/// When the public API rates behind the estimates were last fetched.
fn rates_freshness() -> String {
    match monocode_core::catalog::online::cached() {
        Some(catalog) => {
            let age_ms = (chrono::Utc::now().timestamp() - catalog.fetched_at).max(0) * 1000;
            format!(
                "Rates from models.dev, updated {} ago and refreshed automatically.",
                monocode_core::usage::duration(age_ms)
            )
        }
        None => "Public rates have not been downloaded yet.".to_owned(),
    }
}

/// Token totals, marked approximate for harnesses that report no tokens.
fn token_label(provider: &str, tokens: u64) -> String {
    let approximate = tokens > 0
        && monocode_core::provider::Kind::parse(provider)
            .is_some_and(|kind| !kind.reports_token_usage());
    format!(
        "{}{}",
        if approximate { "≈" } else { "" },
        format_tokens(tokens)
    )
}

fn credits_label(credits: f64) -> String {
    if credits > 0.0 && credits < 0.0001 {
        "<0.0001 Kiro credits".into()
    } else {
        let value = format!("{credits:.4}");
        format!(
            "{} Kiro credits",
            value.trim_end_matches('0').trim_end_matches('.')
        )
    }
}

fn usage_label(tokens: String, credits: Option<f64>, has_tokens: bool) -> String {
    match credits {
        Some(value) if has_tokens => format!("{tokens} · {}", credits_label(value)),
        Some(value) => credits_label(value),
        None => tokens,
    }
}

fn provider_display(id: &str) -> String {
    monocode_core::provider::Kind::parse(id)
        .map(|kind| kind.label().to_owned())
        .or_else(|| {
            monocode_core::provider::Kind::retired_label(id).map(|l| format!("{l} (removed)"))
        })
        .unwrap_or_else(|| id.to_owned())
}
fn source_refresh_due(report: Option<&ImportReport>, sources: &[Source], now_ms: u64) -> bool {
    let Some(report) = report else {
        return true;
    };
    now_ms.saturating_sub(report.completed_at_ms) >= 120_000
        || sources.iter().any(|source| {
            !report.sources.iter().any(|cached| {
                cached.source.harness == source.harness
                    && cached.source.account == source.account
                    && cached.source.root == source.root
            })
        })
}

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
    KiroCredits,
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

#[derive(Clone, Copy, PartialEq)]
enum UsagePage {
    History,
    Sources,
    Pricing,
}

pub(crate) struct UsageDashboardView {
    focus_handle: FocusHandle,
    bounds: crate::popover::AnchorSlot,
    page: UsagePage,
    show_calendar: bool,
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
    filter_anchors: [crate::popover::AnchorSlot; 4],
    filter_picker: Option<OpenFilterPicker>,
    dashboard_data: Option<UsageDashboard>,
    reported_cost_usd: Option<f64>,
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
    scan_progress: Option<ImportProgress>,
    scan_elapsed_secs: u64,
    _scan_timer: Option<gpui::Task<()>>,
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
            bounds: Default::default(),
            page: UsagePage::History,
            show_calendar: false,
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
            filter_anchors: std::array::from_fn(|_| Default::default()),
            filter_picker: None,
            dashboard_data: None,
            reported_cost_usd: None,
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
            scan_progress: None,
            scan_elapsed_secs: 0,
            _scan_timer: None,
            custom_date_error: None,
            scroll: ScrollHandle::new(),
            _subscriptions: Vec::new(),
        };
        this.refresh(cx);
        this
    }

    pub(crate) fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        self.sources = sources;
        self.sync_filter_picker(cx);
        cx.notify();
    }

    pub(crate) fn open_initialize_scan(&mut self, cx: &mut Context<Self>) {
        // Show the durable ledger first. A source refresh can run behind it;
        // it resumes saved file offsets instead of reparsing cached histories.
        self.refresh_cached(true, cx);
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
        self.scan_progress = Some(ImportProgress::new(ImportPhase::WaitingLock));
        self.scan_elapsed_secs = 0;

        let (progress_tx, progress_rx) = async_channel::bounded::<ImportProgress>(8);

        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let res = this.update(cx, |this, cx| {
                    if this.scan_generation == current_gen && this.is_scanning {
                        this.scan_elapsed_secs = this.scan_elapsed_secs.saturating_add(1);
                        cx.notify();
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        });
        self._scan_timer = Some(timer);

        let sources = self.sources.clone();
        let cancel_for_work = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            let mut last_phase = None;
            let mut last_sent = std::time::Instant::now();
            monocode_core::usage_import::refresh_with_progress(
                &path,
                &sources,
                &cancel_for_work,
                |p| {
                    if last_phase != Some(p.phase)
                        || last_sent.elapsed() >= std::time::Duration::from_millis(100)
                    {
                        let phase = p.phase;
                        if progress_tx.try_send(p).is_ok() {
                            last_phase = Some(phase);
                            last_sent = std::time::Instant::now();
                        }
                    }
                },
            )
        });

        // Forward progress updates to the UI worker
        cx.spawn(async move |this, cx| {
            while let Ok(progress) = progress_rx.recv().await {
                let updated = this.update(cx, |this, cx| {
                    if this.scan_generation == current_gen && this.is_scanning {
                        this.scan_progress = Some(progress);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let report = work.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_scan(current_gen, report, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
            self.is_scanning = false;
            self.scan_progress = None;
            self.scan_elapsed_secs = 0;
            self._scan_timer = None;
            // Completion of this cancelled scan may refresh partial commits.
            // Starting a new scan increments the generation and rejects it.
            cx.notify();
        }
    }

    fn finish_scan(&mut self, generation: u64, report: ImportReport, cx: &mut Context<Self>) {
        if self.scan_generation != generation {
            return;
        }
        self.is_scanning = false;
        self.scan_cancel = None;
        self._scan_timer = None;
        self.scan_progress = None;
        self.scan_elapsed_secs = 0;
        self.last_import_report = Some(report);
        self.refresh(cx);
        cx.notify();
    }

    pub(crate) fn format_scan_progress_summary(&self) -> String {
        let elapsed = format!("{}s", self.scan_elapsed_secs);
        let Some(p) = self.scan_progress.as_ref() else {
            return format!("Scanning… ({elapsed})");
        };
        match p.phase {
            ImportPhase::WaitingLock => format!("Waiting for lock… ({elapsed})"),
            ImportPhase::Discovering => {
                let target = p.harness.as_deref().unwrap_or("sources");
                format!("Discovering {target}… ({elapsed})")
            }
            ImportPhase::Parsing => {
                let target = p.harness.as_deref().unwrap_or("sources");
                if p.files_total > 0 {
                    format!(
                        "Parsing {target} ({}/{} files) ({elapsed})",
                        p.files_scanned, p.files_total
                    )
                } else {
                    format!("Parsing {target} ({} files) ({elapsed})", p.files_scanned)
                }
            }
            ImportPhase::Reconciling => format!("Reconciling receipts… ({elapsed})"),
            ImportPhase::Writing => format!(
                "Writing receipts ({} imported) ({elapsed})",
                p.receipts_imported
            ),
            ImportPhase::Completed => "Completed".into(),
            ImportPhase::Cancelled => "Cancelled".into(),
        }
    }

    pub(crate) fn format_scan_progress_detail(&self) -> String {
        let elapsed = format!("{}s", self.scan_elapsed_secs);
        let Some(p) = self.scan_progress.as_ref() else {
            return format!("Scanning sources… ({elapsed})");
        };
        let label = match (&p.harness, &p.account) {
            (Some(h), Some(a)) if !a.is_empty() && a != "default" => format!("{h} ({a})"),
            (Some(h), _) => h.clone(),
            _ => "sources".into(),
        };
        match p.phase {
            ImportPhase::WaitingLock => format!("Waiting for lock… ({elapsed})"),
            ImportPhase::Discovering => format!("Discovering {label}… ({elapsed})"),
            ImportPhase::Parsing => {
                if p.files_total > 0 {
                    format!(
                        "Parsing {label}: {}/{} files ({elapsed})",
                        p.files_scanned, p.files_total
                    )
                } else {
                    format!("Parsing {label}: {} files ({elapsed})", p.files_scanned)
                }
            }
            ImportPhase::Reconciling => format!("Reconciling {label}… ({elapsed})"),
            ImportPhase::Writing => format!(
                "Writing {label}: {} imported · {} dup ({elapsed})",
                p.receipts_imported, p.receipts_duplicate
            ),
            ImportPhase::Completed => "Scan completed".into(),
            ImportPhase::Cancelled => "Scan cancelled".into(),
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
        self.refresh_cached(false, cx);
    }

    fn refresh_cached(&mut self, check_sources: bool, cx: &mut Context<Self>) {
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
        let scan_generation = self.scan_generation;
        self.loading = true;
        self.error = None;

        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(&path)?;
            let reported_cost = ledger.query(&filter)?.recorded_cost_usd;
            // OMP publishes the cross-provider catalog without inference. Its
            // normal catalog cache bounds refreshes; failures leave rates unknown.
            if !cfg!(test) {
                let _ = monocode_core::catalog::models(monocode_core::provider::Kind::Omp);
                let _ = monocode_core::catalog::online::load_cached(
                    &crate::data_dir().join("model-metadata.json"),
                );
            }
            let rates = monocode_core::catalog::cached_api_rates();
            let dashboard = ledger.query_api_dashboard(&filter, &rates)?;
            let options = ledger.filter_options()?;
            let overrides = ledger.list_price_overrides().unwrap_or_default();
            let cached_report = monocode_core::usage_import::cached_report(&path);
            Ok::<_, UsageError>((dashboard, options, overrides, cached_report, reported_cost))
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != current_gen {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((dashboard, options, overrides, cached_report, reported_cost)) => {
                        this.dashboard_data = Some(dashboard);
                        this.reported_cost_usd = reported_cost;
                        this.filter_options = options;
                        this.sync_filter_picker(cx);
                        this.price_overrides = overrides;
                        if cached_report.as_ref().is_some_and(|cached| {
                            this.last_import_report.as_ref().is_none_or(|current| {
                                cached.completed_at_ms > current.completed_at_ms
                            })
                        }) {
                            this.last_import_report = cached_report;
                        }
                        this.error = None;
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64;
                        if check_sources
                            && !this.is_scanning
                            && this.scan_generation == scan_generation
                            && source_refresh_due(
                                this.last_import_report.as_ref(),
                                &this.sources,
                                now,
                            )
                        {
                            this.start_scan(cx);
                        }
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
        self.filter_picker = None;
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

    fn render_header(&self, width: f32, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(content(0.08))
            .flex_shrink_0()
            .child(
                div()
                    .w_full()
                    .max_w(px(1200.))
                    .mx_auto()
                    .px_4()
                    .pt_3()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(34.))
                            .flex_shrink_0()
                            .rounded_lg()
                            .bg(accent_color().opacity(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("chart-square", 18.).text_color(accent_color())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(content(0.96))
                            .child("Usage"),
                    )
                    .when(self.page != UsagePage::Sources || self.is_scanning, |d| {
                        d.child(self.render_update_status(width, cx))
                    })
                    .child(
                        icon_button("close-dashboard-btn", "Close Usage", "close")
                            .size(px(28.))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .max_w(px(1200.))
                    .mx_auto()
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        [
                            (UsagePage::History, "usage-history", "History"),
                            (UsagePage::Sources, "usage-sources", "Sources"),
                            (UsagePage::Pricing, "usage-pricing", "Pricing"),
                        ]
                        .into_iter()
                        .map(|(page, id, label)| {
                            let selected = self.page == page;
                            div()
                                .id(id)
                                .debug_selector(move || id.into())
                                .role(Role::Tab)
                                .aria_label(label)
                                .aria_selected(selected)
                                .h(px(34.))
                                .px_2p5()
                                .border_b_2()
                                .border_color(if selected {
                                    accent_color()
                                } else {
                                    content(0.)
                                })
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_color(content(if selected { 0.96 } else { 0.66 }))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .hover(|d| d.bg(content(0.055)))
                                .child(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_filter_picker(window, cx);
                                    this.page = page;
                                    this.scroll.set_offset(gpui::point(px(0.), px(0.)));
                                    cx.notify();
                                }))
                        }),
                    ),
            )
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let is_custom = self.is_custom_period;
        let has_filter = self.has_filters();
        div()
            .id("usage-history-filters")
            .debug_selector(|| "usage-history-filters".into())
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .p(px(3.))
                            .rounded_md()
                            .bg(content(0.045))
                            .children(UsagePeriod::ALL.iter().enumerate().map(|(i, &period)| {
                                usage_segment(
                                    ("usage-period", i),
                                    period.label(),
                                    !is_custom && self.period == period,
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.set_period(period, cx)),
                                )
                            }))
                            .child(
                                usage_segment("usage-period-custom", "Custom", is_custom).on_click(
                                    cx.listener(|this, _, _, cx| this.set_custom_period(cx)),
                                ),
                            ),
                    )
                    .when(has_filter, |d| {
                        d.child(
                            chip_button(
                                "usage-reset-filters-btn",
                                None,
                                "Reset Filters",
                                Chip::Quiet,
                            )
                            .h(px(28.))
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
                                .flex_wrap()
                                .items_end()
                                .gap_2()
                                .children(
                                    [
                                        ("From", self.custom_since.clone()),
                                        ("Through", self.custom_until.clone()),
                                    ]
                                    .into_iter()
                                    .map(|(label, field)| {
                                        div()
                                            .w(px(116.))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(usage_note(label))
                                            .child(field)
                                    }),
                                )
                                .child(
                                    chip_button(
                                        "usage-apply-dates-btn",
                                        None,
                                        "Apply Dates",
                                        Chip::Primary,
                                    )
                                    .h(px(30.))
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                                ),
                        )
                        .when_some(self.custom_date_error.as_ref(), |d, error| {
                            d.child(usage_note(error.clone()).text_color(red(1.)))
                        }),
                )
            })
            .child(self.render_dimension_selectors(cx))
    }

    fn has_filters(&self) -> bool {
        self.selected_provider.is_some()
            || self.selected_account.is_some()
            || self.selected_model.is_some()
            || self.selected_project.is_some()
            || self.is_custom_period
            || self.period != UsagePeriod::Last30Days
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> Div {
        let filtered = self.has_filters();
        usage_panel()
            .p_5()
            .items_start()
            .child(icon("chart-square", 22.).text_color(accent_color()))
            .child(usage_heading(if self.loading {
                "Loading usage…"
            } else if filtered {
                "No usage in this view"
            } else {
                "No usage recorded yet"
            }))
            .when(!self.loading, |panel| {
                panel
                    .child(usage_note(if filtered {
                        "Change your filters or choose a longer date range."
                    } else {
                        "Completed turns appear here. Open Sources to scan saved sessions."
                    }))
                    .child(if filtered {
                        chip_button("usage-empty-reset", None, "Reset Filters", Chip::Quiet)
                            .h(px(30.))
                            .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
                    } else {
                        chip_button(
                            "usage-empty-sources",
                            Some("archive"),
                            "Open Sources",
                            Chip::Quiet,
                        )
                        .h(px(30.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = UsagePage::Sources;
                            this.scroll.set_offset(gpui::point(px(0.), px(0.)));
                            cx.notify();
                        }))
                    })
            })
    }

    fn render_metrics(&self, report: &UsageReport, width: f32) -> gpui::Stateful<Div> {
        let summary = &report.summary;
        let has_estimates = report
            .providers
            .iter()
            .any(|p| p.provider == "kiro" && p.total_tokens > 0);
        let total = summary.total_tokens;
        let cache = summary
            .cache_read_tokens
            .saturating_add(summary.cache_write_tokens);
        let credits = summary.kiro_credits;
        let columns = match width {
            w if w >= 880. && credits.is_some() => 4,
            w if w >= 660. && credits.is_none() => 3,
            w if w >= 270. => 2,
            _ => 1,
        };
        let cost = summary.formatted_cost();
        let cost_note = if summary.unknown_pricing_count > 0 {
            format!("{} turns unpriced", summary.unknown_pricing_count)
        } else {
            format!("{} priced turns", summary.known_pricing_count)
        };
        let breakdown = [
            ("Input", summary.input_tokens, accent_color()),
            (
                "Output",
                summary.output_tokens,
                accent_color().opacity(0.60),
            ),
            ("Cache", cache, accent_color().opacity(0.28)),
            ("Other", summary.other_tokens, content(0.26)),
        ];
        let source_note = if has_estimates {
            "Includes estimated Kiro tokens"
        } else {
            ""
        };
        div()
            .id("usage-metrics-grid")
            .debug_selector(|| "usage-metrics-grid".into())
            .grid()
            .grid_cols(columns)
            .gap_2p5()
            .child(
                usage_metric(
                    "Tokens",
                    format!(
                        "{}{}",
                        if has_estimates { "≈" } else { "" },
                        format_tokens(total)
                    ),
                )
                .when(columns == 2 && credits.is_none(), |d| d.col_span(2))
                .when(total > 0, |d| {
                    d.child(
                        div()
                            .flex()
                            .h(px(4.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(content(0.07))
                            .children(
                                breakdown
                                    .into_iter()
                                    .filter(|(_, count, _)| *count > 0)
                                    .map(|(_, count, color)| {
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (count as f64 / total as f64).clamp(0., 1.) as f32,
                                            ))
                                            .bg(color)
                                    }),
                            ),
                    )
                })
                .child(
                    div().flex().flex_wrap().gap_x_2().gap_y_1().children(
                        breakdown
                            .into_iter()
                            .filter(|(label, count, _)| *label != "Other" || *count > 0)
                            .map(|(label, count, color)| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div().size(px(6.)).rounded_full().flex_shrink_0().bg(color),
                                    )
                                    .child(usage_note(format!("{} {label}", format_tokens(count))))
                            }),
                    ),
                )
                .when(has_estimates, |d| d.child(usage_note(source_note))),
            )
            .child(
                usage_metric(
                    "Cache hit rate",
                    summary
                        .cache_hit_ratio()
                        .map_or_else(|| "—".to_owned(), |r| format!("{:.1}%", r * 100.)),
                )
                .child(usage_note(format!(
                    "{} read · {} written",
                    format_tokens(summary.cache_read_tokens),
                    format_tokens(summary.cache_write_tokens)
                ))),
            )
            .child(
                usage_metric("API cost", cost)
                    .child(usage_note(cost_note))
                    .when_some(self.reported_cost_usd, |d, reported| {
                        d.child(usage_note(format!("${reported:.2} reported")))
                    }),
            )
            .when_some(credits, |d, credits| {
                d.child(
                    usage_metric("Kiro credits", format!("{credits:.2}"))
                        .child(usage_note("Reported by Kiro")),
                )
            })
    }

    fn render_activity(
        &self,
        days: &[DailyUsage],
        limited: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        usage_panel()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(usage_heading("Activity"))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .p(px(3.))
                            .rounded_md()
                            .bg(content(0.05))
                            .children([(false, "Trend"), (true, "Calendar")].into_iter().map(
                                |(calendar, label)| {
                                    usage_segment(
                                        ("usage-activity-mode", usize::from(calendar)),
                                        label,
                                        self.show_calendar == calendar,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.show_calendar = calendar;
                                            cx.notify();
                                        },
                                    ))
                                },
                            )),
                    ),
            )
            .child(if self.show_calendar {
                self.render_heatmap(days)
            } else {
                self.render_trend_chart(days, width, cx)
            })
            .when(limited, |d| {
                d.child(usage_note(
                    "Charts show up to 366 days. Totals include the full selected period.",
                ))
            })
    }

    fn render_trend_chart(&self, days: &[DailyUsage], width: f32, cx: &mut Context<Self>) -> Div {
        let has_credits = days.iter().any(|day| day.summary.kiro_credits.is_some());
        let metric = match self.trend_metric {
            TrendMetric::KiroCredits if !has_credits => TrendMetric::Tokens,
            metric => metric,
        };
        let value = |day: &DailyUsage| match metric {
            TrendMetric::Tokens => day.summary.total_tokens as f64,
            TrendMetric::Cost => day
                .summary
                .total_cost_usd
                .or(day.summary.cost_usd)
                .or(day.summary.estimated_cost_usd)
                .or(day.summary.recorded_cost_usd)
                .unwrap_or_default(),
            TrendMetric::KiroCredits => day.summary.kiro_credits.unwrap_or_default(),
        };
        let format_value = |v: f64| match metric {
            TrendMetric::Tokens => format_tokens(v.round() as u64),
            TrendMetric::Cost => format!("${v:.2}"),
            TrendMetric::KiroCredits => format!("{v:.2}"),
        };
        let date_label = |date: &str| {
            NaiveDate::parse_from_str(date, "%Y-%m-%d").map_or_else(
                |_| date.to_owned(),
                |date| date.format("%b %-d").to_string(),
            )
        };
        let range_crosses_year = days
            .first()
            .zip(days.last())
            .is_some_and(|(first, last)| first.date.get(..4) != last.date.get(..4));
        let axis_label = |day: &DailyUsage| {
            if range_crosses_year {
                NaiveDate::parse_from_str(&day.date, "%Y-%m-%d").map_or_else(
                    |_| day.date.clone(),
                    |date| date.format("%b %-d, %Y").to_string(),
                )
            } else {
                date_label(&day.date)
            }
        };
        let first = days.first().map(axis_label).unwrap_or_default();
        let last = days.last().map(axis_label).unwrap_or_default();
        let slots = (((width - 112.) / 8.) as usize).clamp(12, 76);
        let interval = days.len().div_ceil(slots).max(1);
        // Align the most recent bar to a full group. An incomplete oldest bin is labelled in its tooltip.
        let first_len = days
            .len()
            .checked_rem(interval)
            .filter(|n| *n > 0)
            .unwrap_or(interval)
            .min(days.len());
        let (first_group, rest) = days.split_at(first_len);
        let bars: Vec<_> = std::iter::once(first_group)
            .chain(rest.chunks(interval))
            .filter(|group| !group.is_empty())
            .map(|group| (group, group.iter().map(value).sum::<f64>()))
            .collect();
        let peak = bars.iter().map(|(_, value)| *value).fold(0.0, f64::max);
        let plot_height = px(132.);
        let top = chart_ceiling(peak);
        let selectors = div().flex().flex_wrap().gap_1().children(
            [
                (TrendMetric::Tokens, "usage-trend-tokens-btn", "Tokens"),
                (TrendMetric::Cost, "usage-trend-cost-btn", "Cost"),
                (
                    TrendMetric::KiroCredits,
                    "usage-trend-kiro-btn",
                    "Kiro credits",
                ),
            ]
            .into_iter()
            .filter(|(kind, _, _)| *kind != TrendMetric::KiroCredits || has_credits)
            .map(|(kind, id, label)| {
                usage_segment(id, label, metric == kind).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.trend_metric = kind;
                        cx.notify();
                    },
                ))
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(selectors)
                    .child(usage_note(if interval == 1 {
                        "Daily totals".into()
                    } else {
                        format!("{interval}-day totals")
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .w(px(48.))
                            .flex_shrink_0()
                            .h(plot_height)
                            .relative()
                            .text_right()
                            .children([top, top / 2., 0.].into_iter().enumerate().map(|(i, v)| {
                                usage_note(format_value(v))
                                    .absolute()
                                    .right_0()
                                    .top(px(i as f32 * 66. - 8.))
                            })),
                    )
                    .child(
                        div()
                            .id("usage-trend-plot")
                            .debug_selector(|| "usage-trend-plot".into())
                            .flex_1()
                            .min_w_0()
                            .h(plot_height)
                            .relative()
                            .flex()
                            .items_end()
                            .gap(px(if bars.len() <= 31 { 3. } else { 2. }))
                            .children([0., 0.5, 1.].into_iter().map(|at| {
                                div()
                                    .absolute()
                                    .top(gpui::relative(at))
                                    .left_0()
                                    .right_0()
                                    .h(px(1.))
                                    .bg(content(0.1))
                            }))
                            .children(bars.into_iter().map(|(group, val)| {
                                let date = &group[0].date;
                                let end = &group[group.len() - 1].date;
                                let label = if date == end {
                                    date_label(date)
                                } else {
                                    format!("{} – {}", date_label(date), date_label(end))
                                };
                                let tooltip = format!(
                                    "{label} · {} {}",
                                    format_value(val),
                                    match metric {
                                        TrendMetric::Tokens => "tokens",
                                        TrendMetric::Cost => "API cost",
                                        TrendMetric::KiroCredits => "Kiro credits",
                                    }
                                );
                                div()
                                    .id(SharedString::from(format!("trend-bar-{date}")))
                                    .role(Role::Image)
                                    .aria_label(tooltip.clone())
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(if val > 0. {
                                        (132. * (val / top) as f32).max(2.)
                                    } else {
                                        2.
                                    }))
                                    .rounded_t_sm()
                                    .bg(if val > 0. {
                                        chart_accent()
                                    } else {
                                        content(0.13)
                                    })
                                    .hover(|d| d.bg(chart_accent().opacity(0.8)))
                                    .tooltip(move |_, cx| {
                                        cx.new(|_| UsageTooltip(tooltip.clone())).into()
                                    })
                            })),
                    ),
            )
            .child(
                div()
                    .pl(px(56.))
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(usage_note(first))
                    .when(
                        last != days
                            .first()
                            .map(|d| date_label(&d.date))
                            .unwrap_or_default(),
                        |d| d.child(usage_note(last)),
                    ),
            )
    }

    fn render_heatmap(&self, days: &[DailyUsage]) -> Div {
        use chrono::Datelike;
        let max_tokens = days
            .iter()
            .map(|d| d.summary.total_tokens)
            .max()
            .unwrap_or(1);
        let level = |ratio: f64, tokens: u64| -> (gpui::Hsla, gpui::Hsla) {
            if tokens == 0 {
                (content(0.04), content(0.06))
            } else if ratio <= 0.25 {
                (accent_color().opacity(0.3), accent_color().opacity(0.4))
            } else if ratio <= 0.5 {
                (accent_color().opacity(0.55), accent_color().opacity(0.65))
            } else if ratio <= 0.75 {
                (accent_color().opacity(0.75), accent_color().opacity(0.85))
            } else {
                (accent_color(), accent_color())
            }
        };
        // One column per calendar week, Monday at the top, so the chart grows
        // to the right as the range gets longer. Cells shrink for long ranges.
        let week_count = days.len().div_ceil(7) + 1;
        let cell: f32 = if week_count <= 6 {
            28.
        } else if week_count <= 20 {
            20.
        } else {
            14.
        };
        let gap = if cell > 16. { 4. } else { 3. };
        let mut columns: Vec<Vec<gpui::AnyElement>> = Vec::new();
        let mut column_start: Vec<Option<NaiveDate>> = Vec::new();
        let mut column: Vec<gpui::AnyElement> = Vec::new();
        let mut first_in_column: Option<NaiveDate> = None;
        for d in days {
            let date = NaiveDate::parse_from_str(&d.date, "%Y-%m-%d").ok();
            let weekday = date.map_or(0, |date| date.weekday().num_days_from_monday() as usize);
            if column.is_empty() {
                first_in_column = date;
                for _ in 0..weekday {
                    column.push(div().size(px(cell)).into_any_element());
                }
            }
            let tokens = d.summary.total_tokens;
            let ratio = if max_tokens > 0 {
                tokens as f64 / max_tokens as f64
            } else {
                0.0
            };
            let (fill, line) = level(ratio, tokens);
            let cost_str = d
                .summary
                .total_cost_usd
                .or(d.summary.cost_usd)
                .or(d.summary.estimated_cost_usd)
                .or(d.summary.recorded_cost_usd)
                .map(|c| format!("${:.2}", c))
                .unwrap_or_else(|| {
                    if d.summary.receipt_count > 0 && d.summary.known_pricing_count == 0 {
                        "Unknown cost".into()
                    } else {
                        "$0.00".into()
                    }
                });
            let tooltip_text = format!(
                "{}: {} · {}",
                d.date,
                usage_label(
                    format!("{} tokens", format_tokens(tokens)),
                    d.summary.kiro_credits,
                    tokens > 0
                ),
                cost_str
            );
            column.push(
                div()
                    .id(SharedString::from(format!("heatmap-cell-{}", d.date)))
                    .size(px(cell))
                    .rounded(px(if cell > 16. { 6. } else { 3. }))
                    .bg(fill)
                    .border_1()
                    .border_color(line)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.))
                    .text_color(content(0.84))
                    .hover(|s| s.border_color(content(0.8)))
                    .when(cell >= 24., |c| {
                        c.child(date.map_or(String::new(), |date| date.day().to_string()))
                    })
                    .tooltip(move |_, cx| cx.new(|_| UsageTooltip(tooltip_text.clone())).into())
                    .into_any_element(),
            );
            if column.len() == 7 {
                columns.push(std::mem::take(&mut column));
                column_start.push(first_in_column.take());
            }
        }
        if !column.is_empty() {
            columns.push(column);
            column_start.push(first_in_column);
        }
        // A month name above the first week that starts in it, skipping labels
        // that would collide with the next month on narrow week columns.
        let min_label_gap = if cell < 18. { 2 } else { 1 };
        let mut previous_month = None;
        let mut last_label_col: Option<usize> = None;
        let headers: Vec<String> = column_start
            .iter()
            .enumerate()
            .map(|(col_ix, start)| {
                let month = start.map(|date| date.month());
                let next_is_new_month = column_start
                    .get(col_ix + 1)
                    .and_then(|next| *next)
                    .zip(month)
                    .is_some_and(|(next, m)| next.month() != m);
                let spaced = last_label_col.is_none_or(|prev| col_ix - prev >= min_label_gap);
                let label = match (month, previous_month) {
                    (Some(month), previous)
                        if previous != Some(month)
                            && spaced
                            && !(min_label_gap > 1 && next_is_new_month) =>
                    {
                        last_label_col = Some(col_ix);
                        start
                            .map(|date| date.format("%b").to_string())
                            .unwrap_or_default()
                    }
                    _ => String::new(),
                };
                previous_month = month.or(previous_month);
                label
            })
            .collect();
        let legend_swatch = |ratio: f64| {
            let (fill, line) = level(ratio, 1);
            div()
                .size(px(10.))
                .rounded_sm()
                .bg(fill)
                .border_1()
                .border_color(line)
        };
        let weekday_labels = div().flex().flex_col().gap(px(gap)).pt(px(14.)).children(
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                .into_iter()
                .enumerate()
                .map(|(ix, day)| {
                    let text = if cell > 16. || matches!(ix, 0 | 2 | 4) {
                        day
                    } else {
                        ""
                    };
                    div()
                        .h(px(cell))
                        .flex()
                        .items_center()
                        .text_size(px(10.))
                        .text_color(content(0.67))
                        .child(text)
                }),
        );
        let weeks = div()
            .flex()
            .gap(px(gap))
            .children(columns.into_iter().zip(headers).map(|(cells, header)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(gap))
                    .child(
                        div()
                            .h(px(11.))
                            .w(px(cell))
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .text_color(content(0.67))
                            .child(header),
                    )
                    .children(cells)
            }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(12.))
                            .text_color(content(0.84))
                            .child("Daily tokens"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(px(10.))
                            .text_color(content(0.67))
                            .child("Less")
                            .child(
                                div()
                                    .size(px(10.))
                                    .rounded_sm()
                                    .bg(content(0.04))
                                    .border_1()
                                    .border_color(content(0.06)),
                            )
                            .child(legend_swatch(0.2))
                            .child(legend_swatch(0.4))
                            .child(legend_swatch(0.7))
                            .child(legend_swatch(1.0))
                            .child("More"),
                    ),
            )
            .child(
                div()
                    .id("usage-heatmap-scroll")
                    .p_3()
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .rounded_lg()
                    .bg(content(0.025))
                    .border_1()
                    .border_color(content(0.06))
                    .flex()
                    .gap(px(8.))
                    .child(weekday_labels.flex_shrink_0())
                    .child(weeks.flex_shrink_0()),
            )
    }

    fn render_breakdowns(&self, report: &UsageReport, cx: &mut Context<Self>) -> Div {
        usage_panel()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(usage_heading("Breakdown"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .p(px(3.))
                            .rounded_md()
                            .bg(content(0.05))
                            .children(
                                [
                                    (BreakdownTab::Models, "Models"),
                                    (BreakdownTab::Providers, "Providers"),
                                    (BreakdownTab::Accounts, "Accounts"),
                                    (BreakdownTab::Projects, "Projects"),
                                ]
                                .into_iter()
                                .map(|(tab, label)| {
                                    usage_segment(
                                        SharedString::from(format!("breakdown-tab-{label}")),
                                        label,
                                        self.breakdown_tab == tab,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.breakdown_tab = tab;
                                            cx.notify();
                                        },
                                    ))
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .id("usage-breakdown-scroll")
                    .debug_selector(|| "usage-breakdown-scroll".into())
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(div().min_w(px(270.)).child(match self.breakdown_tab {
                        BreakdownTab::Models => self.render_models_table(&report.models, cx),
                        BreakdownTab::Providers => {
                            self.render_providers_table(&report.providers, cx)
                        }
                        BreakdownTab::Accounts => self.render_accounts_table(&report.accounts, cx),
                        BreakdownTab::Projects => self.render_projects_table(&report.projects, cx),
                    })),
            )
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
                let unpriced = item.cost_usd.is_none() && item.unknown_pricing;
                let provider_id = item.provider.clone();
                let model_id = item.model.clone();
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
                    .px_2p5()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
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
                            .w(px(84.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(usage_label(
                                token_label(&item.provider, item.total_tokens),
                                item.kiro_credits,
                                item.total_tokens > 0,
                            )),
                    )
                    .child(
                        div()
                            .w(px(76.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_1()
                            .text_color(content(0.78))
                            .when(!unpriced, |d| d.child(cost_str))
                            .when(unpriced, |cell| {
                                let provider = provider_id.clone();
                                let model = model_id.clone();
                                cell.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "set-rate-{provider}-{model}"
                                        )))
                                        .role(Role::Button)
                                        .aria_label("Set rate for unpriced model")
                                        .cursor_pointer()
                                        .px_1p5()
                                        .rounded_sm()
                                        .bg(content(0.08))
                                        .hover(|s| s.bg(content(0.14)))
                                        .text_size(px(10.))
                                        .text_color(content(0.8))
                                        .child("Set rate")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.start_rate_override(&provider, &model, cx);
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(px(46.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.72))
                            .child(item.receipt_count.to_string()),
                    )
            }))
    }

    /// Open the rate editor with this provider and model already filled in.
    fn start_rate_override(&mut self, provider: &str, model: &str, cx: &mut Context<Self>) {
        self.override_provider
            .update(cx, |input, cx| input.set_text(provider.to_owned(), cx));
        self.override_model
            .update(cx, |input, cx| input.set_text(model.to_owned(), cx));
        self.price_overrides_open = true;
        self.page = UsagePage::Pricing;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.override_error = None;
        cx.notify();
    }

    fn render_providers_table(
        &self,
        providers: &[monocode_core::usage_history::ProviderUsage],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = providers_with_known(providers);
        match self.sort_column {
            SortColumn::Name => list.sort_by(|a, b| {
                let (a, b) = (provider_display(&a.provider), provider_display(&b.provider));
                if self.sort_desc { b.cmp(&a) } else { a.cmp(&b) }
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
                let unused = item.receipt_count == 0;
                let cost_str = match item.cost_usd {
                    _ if unused => "-".to_string(),
                    Some(c) => format!("${:.3}", c),
                    None => "Unpriced".to_string(),
                };

                div()
                    .px_2p5()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .when(unused, |row| row.opacity(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(content(0.9))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(provider_icon(&item.provider, 13.))
                            .child(provider_display(&item.provider)),
                    )
                    .child(
                        div()
                            .w(px(84.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(usage_label(
                                token_label(&item.provider, item.total_tokens),
                                item.kiro_credits,
                                item.total_tokens > 0,
                            )),
                    )
                    .child(
                        div()
                            .w(px(76.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(cost_str),
                    )
                    .child(
                        div()
                            .w(px(46.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.72))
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
                    .px_2p5()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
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
                            .w(px(84.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(usage_label(
                                format_tokens(item.total_tokens),
                                item.kiro_credits,
                                item.total_tokens > 0,
                            )),
                    )
                    .child(
                        div()
                            .w(px(76.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(cost_str),
                    )
                    .child(
                        div()
                            .w(px(46.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.72))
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
                    .px_2p5()
                    .py_2()
                    .border_t_1()
                    .border_color(content(0.04))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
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
                            .w(px(84.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(usage_label(
                                format_tokens(item.total_tokens),
                                item.kiro_credits,
                                item.total_tokens > 0,
                            )),
                    )
                    .child(
                        div()
                            .w(px(76.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.75))
                            .child(cost_str),
                    )
                    .child(
                        div()
                            .w(px(46.))
                            .flex_shrink_0()
                            .text_right()
                            .pl_1()
                            .text_color(content(0.72))
                            .child(item.receipt_count.to_string()),
                    )
            }))
    }

    fn render_table_header(&self, cx: &mut Context<Self>) -> Div {
        div()
            .px_2p5()
            .py_1()
            .bg(content(0.055))
            .flex()
            .items_center()
            .children(
                [
                    (SortColumn::Name, "col-name", "Name", 0.),
                    (SortColumn::Tokens, "col-tokens", "Tokens", 84.),
                    (SortColumn::Cost, "col-cost", "Cost", 76.),
                    (SortColumn::Turns, "col-turns", "Turns", 46.),
                ]
                .into_iter()
                .map(|(column, id, label, width)| {
                    let sorted = self.sort_column == column;
                    div()
                        .id(id)
                        .role(Role::Button)
                        .aria_label(format!("Sort by {label}"))
                        .aria_description(if sorted {
                            if self.sort_desc {
                                "Descending"
                            } else {
                                "Ascending"
                            }
                        } else {
                            ""
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .min_h(px(24.))
                        .gap(px(3.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(if sorted { 0.94 } else { 0.72 }))
                        .hover(|d| d.text_color(content(1.)))
                        .when(width == 0., |d| d.flex_1().min_w_0())
                        .when(width > 0., |d| d.w(px(width)).flex_shrink_0().justify_end())
                        .child(label)
                        .when(sorted, |d| {
                            d.child(icon(
                                if self.sort_desc {
                                    "chevron-down"
                                } else {
                                    "chevron-up"
                                },
                                10.,
                            ))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.sort_column == column {
                                this.sort_desc = !this.sort_desc;
                            } else {
                                this.sort_column = column;
                                this.sort_desc = column != SortColumn::Name;
                            }
                            cx.notify();
                        }))
                }),
            )
    }

    fn render_price_overrides(&self, cx: &mut Context<Self>) -> Div {
        let open = self.price_overrides_open;
        let overrides = &self.price_overrides;
        let error = self.override_error.clone();

        div()
            .px_4()
            .py_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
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
                                    .child("Price Overrides"),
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
                                    .child(if open {
                                        "Hide editor"
                                    } else {
                                        "Configure rates"
                                    })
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
                    .text_color(content(0.68))
                    .child("Override the USD rate per million tokens used for API estimates."),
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
                            div().flex().flex_wrap().gap_2().children(
                                [
                                    ("Provider", self.override_provider.clone()),
                                    ("Model", self.override_model.clone()),
                                    ("Account (optional)", self.override_account.clone()),
                                ]
                                .into_iter()
                                .map(|(label, field)| usage_rate_field(label, field, 130.)),
                            ),
                        )
                        .child(
                            div().flex().flex_wrap().gap_2().children(
                                [
                                    ("Input", self.override_input_rate.clone()),
                                    ("Output", self.override_output_rate.clone()),
                                    ("Cache read", self.override_cache_read_rate.clone()),
                                    ("Cache write", self.override_cache_write_rate.clone()),
                                ]
                                .into_iter()
                                .map(|(label, field)| usage_rate_field(label, field, 98.)),
                            ),
                        )
                        .child(
                            chip_button(
                                "save-override-btn",
                                Some("check"),
                                "Save Override",
                                Chip::Primary,
                            )
                            .h(px(30.))
                            .self_start()
                            .on_click(cx.listener(|this, _, _, cx| this.save_price_override(cx))),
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
                            let reset_id = format!(
                                "reset-ov-{}-{}-{}",
                                prov,
                                acc.as_deref().unwrap_or(""),
                                model
                            );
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
                                        .items_baseline()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_wrap()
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
                                        .child(div().text_color(content(0.45)).child(format!(
                                                "In: {}/M · Out: {}/M",
                                                item.input_per_million
                                                    .map(|v| format!("${v:.2}"))
                                                    .unwrap_or_else(|| "—".into()),
                                                item.output_per_million
                                                    .map(|v| format!("${v:.2}"))
                                                    .unwrap_or_else(|| "—".into())
                                            ))),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(reset_id))
                                        .flex_shrink_0()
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

    /// What the stored data is doing, in one place. Scans that finish in a
    /// moment stay out of sight; a long one shows its progress and can be
    /// cancelled. Everything scanned is kept, so an update only reads what is new.
    fn render_update_status(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let long_scan = self.is_scanning && self.scan_elapsed_secs >= 2;
        let age = self.last_import_report.as_ref().map(|report| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            now.saturating_sub(report.completed_at_ms)
        });
        let label = if long_scan {
            self.format_scan_progress_summary()
        } else if self.is_scanning {
            "Checking for new usage…".to_owned()
        } else {
            match age {
                None => "Not scanned yet".to_owned(),
                Some(ms) if ms < 60_000 => "Up to date".to_owned(),
                Some(ms) => format!("Updated {} ago", monocode_core::usage::duration(ms as i64)),
            }
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .when(width >= 630., |d| {
                d.child(
                    div()
                        .id("scan-progress-label")
                        .role(Role::Status)
                        .text_size(px(11.))
                        .text_color(content(0.68))
                        .child(label.clone()),
                )
            })
            .child(if long_scan {
                chip_button("cancel-scan-btn", None, "Cancel", Chip::Danger)
                    .h(px(28.))
                    .aria_label("Cancel scan")
                    .aria_description(label.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_scan(cx)))
            } else {
                chip_button(
                    "scan-sources-btn",
                    Some("refresh-cw"),
                    "Update",
                    Chip::Quiet,
                )
                .h(px(28.))
                .aria_label("Scan configured sources for new usage")
                .aria_description(label)
                .opacity(if self.sources.is_empty() { 0.55 } else { 1. })
                .when(self.is_scanning, |chip| chip.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.is_scanning {
                        this.start_scan(cx);
                    }
                }))
            })
    }

    fn render_sources_section(&self, cx: &mut Context<Self>) -> Div {
        let is_scanning = self.is_scanning;
        let sources = &self.sources;
        let report = self.last_import_report.as_ref();

        div()
            .px_4()
            .py_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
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
                                    .child("Saved Sessions"),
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
                            .flex_wrap()
                            .gap_2()
                            .when(is_scanning, |d| {
                                let progress_text = self.format_scan_progress_detail();
                                d.child(
                                    div()
                                        .id("sources-scan-progress-label")
                                        .text_size(px(11.))
                                        .text_color(content(0.5))
                                        .child(progress_text),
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
                                chip_button(
                                    "rescan-sources-btn",
                                    Some("refresh-cw"),
                                    "Rescan",
                                    Chip::Quiet,
                                )
                                .aria_label("Rescan every source")
                                .when(is_scanning, |chip| chip.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if !this.is_scanning {
                                            this.start_scan(cx);
                                        }
                                    },
                                )),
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
                        .child("No saved-session sources are configured."),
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
                                    Some(SourceCoverage::Full) => ("Complete", content(0.76)),
                                    Some(SourceCoverage::Partial { reason: _ }) => (
                                        "Partial",
                                        rgb(if is_light() { 0x835200 } else { 0xf9c562 }).into(),
                                    ),
                                    Some(SourceCoverage::Ambiguous {
                                        skipped_count: _, ..
                                    }) => (
                                        "Ambiguous",
                                        rgb(if is_light() { 0x894214 } else { 0xf7b178 }).into(),
                                    ),
                                    Some(SourceCoverage::Failed { .. }) => (
                                        "Failed",
                                        rgb(if is_light() { 0xb6282e } else { 0xff8c8c }).into(),
                                    ),
                                    None => ("Pending", content(0.7)),
                                };

                            let reason_detail = match src_report.map(|sr| &sr.coverage) {
                                Some(SourceCoverage::Partial { reason }) => {
                                    Some(summarize_reasons(reason))
                                }
                                Some(SourceCoverage::Ambiguous {
                                    reason,
                                    skipped_count,
                                }) => Some(format!(
                                    "{skipped_count} turns skipped ({})",
                                    summarize_reasons(reason)
                                )),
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
                                .py_2p5()
                                .rounded_md()
                                .bg(content(0.04))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap_2()
                                        .child(provider_icon(&src.harness, 16.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_size(px(13.))
                                                        .text_color(content(0.94))
                                                        .child(src.label.clone()),
                                                )
                                                .when_some(stats_detail, |d, stats| {
                                                    d.child(usage_note(stats))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px_2()
                                                .py(px(2.))
                                                .rounded_sm()
                                                .bg(content(0.07))
                                                .text_size(px(11.))
                                                .text_color(badge_color)
                                                .child(badge_text),
                                        ),
                                )
                                .when_some(reason_detail, |d, r| {
                                    d.child(usage_note(r).text_color(badge_color))
                                })
                                .when(src_report.is_some_and(|sr| !sr.notes.is_empty()), |d| {
                                    let count = src_report.map_or(0, |sr| sr.notes.len());
                                    d.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "source-notes-{}",
                                                src.harness
                                            )))
                                            .text_size(px(10.))
                                            .text_color(content(0.4))
                                            .child(format!(
                                                "{count} format note{} · counted normally",
                                                if count == 1 { "" } else { "s" }
                                            ))
                                            .tooltip({
                                                let notes = src_report
                                                    .map(|sr| sr.notes.join("\n"))
                                                    .unwrap_or_default();
                                                move |_, cx| {
                                                    cx.new(|_| UsageTooltip(notes.clone())).into()
                                                }
                                            }),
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
            .px_4()
            .py_4()
            .bg(content(0.015))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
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
                                    .child("Cached Account Quotas"),
                            ),
                    )
,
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
                    .min_w_0()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(content(0.035))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.72))
                            .child("How costs are estimated"),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.68))
                            .child(format!("Costs above use current model API rates, including cache rates and your price overrides. Provider-reported amounts remain separate. Unpriced records are excluded from estimates. {}", rates_freshness())),
                    ),
            )
    }
}

fn usage_rate_field(label: &'static str, field: Entity<Input>, width: f32) -> Div {
    div()
        .min_w(px(width))
        .flex_1()
        .flex()
        .flex_col()
        .gap_1()
        .child(usage_note(label))
        .child(
            div()
                .px_2()
                .border_1()
                .border_color(content(0.11))
                .rounded_md()
                .child(field),
        )
}

fn usage_heading(label: &'static str) -> Div {
    div()
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(content(0.94))
        .child(label)
}

fn usage_note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(content(0.68))
        .child(text.into())
}

fn usage_panel() -> Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(content(0.09))
        .bg(content(0.025))
}

fn usage_metric(label: &'static str, value: String) -> Div {
    usage_panel()
        .gap(px(5.))
        .child(usage_note(label).text_size(px(12.)))
        .child(
            div()
                .text_size(px(25.))
                .line_height(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(content(0.96))
                .child(value),
        )
}

fn usage_segment(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    selected: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Tab)
        .tab_index(0)
        .focus_visible(|d| d.bg(accent_color().opacity(0.17)))
        .aria_label(label)
        .aria_selected(selected)
        .h(px(27.))
        .px_2()
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(content(if selected { 0.98 } else { 0.68 }))
        .bg(content(if selected { 0.1 } else { 0. }))
        .hover(|d| d.bg(content(0.09)))
        .child(label)
}

fn chart_accent() -> gpui::Hsla {
    let mut paint = accent_color();
    if is_light() {
        paint.l = paint.l.min(0.38);
    }
    paint
}

fn chart_ceiling(value: f64) -> f64 {
    if !value.is_finite() || value <= 0. {
        return 1.;
    }
    let unit = 10_f64.powf(value.log10().floor());
    [1., 2., 5., 10.]
        .into_iter()
        .map(|step| step * unit)
        .find(|ceiling| *ceiling >= value)
        .unwrap_or(value)
}

impl Render for UsageDashboardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self
            .bounds
            .get()
            .map_or(560., |bounds| bounds.size.width.as_f32());
        let inner_width = width.min(1200.) - 32.;
        let data = self.dashboard_data.as_ref();
        let mut content = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(1200.))
            .mx_auto()
            .min_w_0()
            .gap_4()
            .p_4();
        let section = |body: Div| {
            div()
                .rounded_lg()
                .border_1()
                .border_color(crate::theme::content(0.09))
                .bg(crate::theme::content(0.025))
                .min_w_0()
                .child(body)
        };
        content = match self.page {
            UsagePage::History => content.child(self.render_filters(cx)),
            UsagePage::Sources => content.child(section(self.render_sources_section(cx))),
            UsagePage::Pricing => content
                .child(section(self.render_price_overrides(cx)))
                .child(section(self.render_quotas_and_notices(cx))),
        };
        if let Some(error) = self.error.as_deref() {
            content = content.child(
                usage_panel()
                    .items_start()
                    .child(usage_heading("Usage could not load"))
                    .child(usage_note(error.to_owned()))
                    .child(
                        chip_button(
                            "retry-dashboard-error-btn",
                            Some("refresh-cw"),
                            "Retry",
                            Chip::Quiet,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            );
        } else if self.page == UsagePage::History {
            content = content.child(match data {
                Some(data) if data.report.summary.receipt_count > 0 => div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(self.render_metrics(&data.report, inner_width))
                    .child(self.render_activity(&data.days, data.trend_limited, inner_width, cx))
                    .child(self.render_breakdowns(&data.report, cx)),
                _ => self.render_empty(cx),
            });
        }

        div()
            .id("usage-dashboard-view")
            .key_context("UsageDashboard")
            .tab_group()
            .track_focus(&self.focus_handle)
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .bg(background_base())
            .child(self.bounds.layout_probe_for(cx.weak_entity()))
            .child(self.render_header(width, cx))
            .child(
                div()
                    .id("usage-dashboard-scroll")
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
            .when_some(self.filter_picker.as_ref(), |d, picker| {
                d.child(self.render_filter_popover(picker, cx))
            })
    }
}
