use crate::{
    popover::{Anchor, AnchorSlot, Side, popover},
    theme::*,
};
use gpui::{
    App, Context, FocusHandle, FontWeight, KeyBinding, Role, Window, actions, div, prelude::*, px,
    rgb,
};
use monocode_core::agent::TurnMetrics;
use monocode_core::context::Usage as ContextUsage;
#[cfg(test)]
use monocode_core::usage::{FetchError, Snapshot};
use monocode_core::{provider::Kind, usage};
use std::time::{Duration, Instant};
mod history;
#[cfg(test)]
mod limits_window;
/// Every limits entry now routes to the shared provider/account dashboard.
pub(crate) struct OpenProviderLimits;
impl gpui::EventEmitter<OpenProviderLimits> for UsageFooter {}
mod native;
mod resets;

actions!(
    usage_footer,
    [
        DismissUsage,
        ToggleUsage,
        RefreshUsage,
        ShowUsageDashboard,
        SwitchUsageAccount
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenUsageDashboard;

impl gpui::EventEmitter<OpenUsageDashboard> for UsageFooter {}
pub(crate) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", DismissUsage, Some("UsageDetails")),
        KeyBinding::new("enter", ToggleUsage, Some("UsageChip")),
        KeyBinding::new("space", ToggleUsage, Some("UsageChip")),
        KeyBinding::new("enter", RefreshUsage, Some("UsageRefresh")),
        KeyBinding::new("space", RefreshUsage, Some("UsageRefresh")),
        KeyBinding::new("enter", ShowUsageDashboard, Some("UsageDashboardButton")),
        KeyBinding::new("space", ShowUsageDashboard, Some("UsageDashboardButton")),
        KeyBinding::new("enter", SwitchUsageAccount, Some("UsageAccount")),
        KeyBinding::new("space", SwitchUsageAccount, Some("UsageAccount")),
    ]);
}

use crate::accounts::{Cached as CachedUsage, Key};

fn index(kind: Kind) -> usize {
    match kind {
        Kind::Codex => 0,
        Kind::Claude => 1,
        _ => {
            2 + Kind::ALL
                .iter()
                .filter(|k| !matches!(k, Kind::Codex | Kind::Claude))
                .position(|k| *k == kind)
                .unwrap()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotFreshness {
    Fresh,
    Stale,
    NotSupported,
    Unavailable,
    NotConnected,
}

fn is_real_connection_failure(err: &monocode_core::usage::FetchError) -> bool {
    let lower = err.message.to_lowercase();
    if lower.contains("no subscription")
        || lower.contains("not support")
        || lower.contains("unsupported")
        || lower.contains("quota not")
    {
        return false;
    }
    lower.contains("not signed in")
        || lower.contains("not authenticated")
        || lower.contains("authentication required")
        || lower.contains("sign in")
        || lower.contains("not installed")
        || lower.contains("connection refused")
        || lower.contains("failed to connect")
        || lower.contains("signed out")
        || lower.contains("offline")
        || lower.contains("network error")
        || lower.contains("unauthorized")
}

fn meter_countdown(w: &usage::Window, detail: Option<&usage::WindowDetail>, now: i64) -> String {
    detail
        .and_then(|d| Some((d.reset_label.as_deref()?, d.resets_at?)))
        .map(|(verb, at)| format!("{verb} {}", usage::duration(at.saturating_sub(now))))
        .unwrap_or_else(|| w.countdown(now))
}

/// Its own cached surface: clock ticks and probe completions don't rebuild chat.
pub(crate) struct UsageFooter {
    kind: Kind,
    key: Key,
    model: Option<String>,
    source: usage::Source,
    quota_generation: u64,
    project: String,
    session: Option<i64>,
    session_metrics: Option<TurnMetrics>,
    session_context: Option<ContextUsage>,
    show_accounts: bool,
    confirm_reset: Option<String>,
    _accounts_observation: Option<gpui::Subscription>,
    _account_events: Option<gpui::Subscription>,
    cache: [CachedUsage; Kind::ALL.len()],
    anchor: AnchorSlot,
    details_scroll: gpui::ScrollHandle,
    trigger: FocusHandle,
    account_focus: FocusHandle,
    refresh_focus: FocusHandle,
    dashboard_focus: FocusHandle,
    details: FocusHandle,
    previous_focus: Option<FocusHandle>,
    open: bool,
    /// UsageFooter's `footer` variant: the classic layout's bordered strip.
    classic: bool,
    show_remaining: bool,
    _clock: gpui::Task<()>,
    history_path: Option<std::path::PathBuf>,
    history_period: monocode_core::usage_history::UsagePeriod,
    history_project_only: bool,
    history_summary: Option<monocode_core::usage_history::UsageSummary>,
    history_loading: bool,
    history_error: Option<String>,
    history_generation: u64,
}
impl UsageFooter {
    #[cfg(test)]
    pub(crate) fn context(
        &mut self,
        kind: Kind,
        profile: monocode_core::accounts::Profile,
        model: Option<&str>,
        project: String,
        session: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.context_with_source(
            kind,
            profile,
            model,
            usage::Source::default(),
            (project, session),
            cx,
        );
    }
    /// Supply the same environment/imported home as the conversation transport.
    /// OMP account affinity is read using Source.session_id, never changed here.
    pub(crate) fn context_with_source(
        &mut self,
        kind: Kind,
        profile: monocode_core::accounts::Profile,
        model: Option<&str>,
        source: usage::Source,
        location: (String, Option<i64>),
        cx: &mut Context<Self>,
    ) {
        let (project, session) = location;
        let key = Key::new(kind, profile, model);
        let source_changed =
            kind.is_pi() && (self.source != source || self.model.as_deref() != model);
        let project_changed = self.project != project;
        let session_changed = self.session != session;
        self.project = project;
        if session_changed {
            self.session = session;
            self.session_metrics = None;
            self.session_context = None;
        }
        if self.key != key || source_changed {
            self.quota_generation = self.quota_generation.wrapping_add(1);
            self.session_metrics = None;
            self.session_context = None;
            self.history_generation = self.history_generation.wrapping_add(1);
            self.history_summary = None;
            self.history_error = None;
            self.history_loading = false;
            self.kind = kind;
            self.key = key;
            self.model = model.map(str::to_owned);
            self.source = source;
            self.open = false;
            self.show_accounts = false;
            self.confirm_reset = None;
            self.cache[index(kind)] = Default::default();
            self.refresh(false, cx);
            cx.notify();
        } else if project_changed && self.open && self.history_project_only {
            self.refresh_history(cx);
        }
    }
    pub(crate) fn new(kind: Kind, cx: &mut Context<Self>) -> Self {
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.refresh(false, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let observation = crate::accounts::get(cx).map(|center| {
            cx.observe(&center, |this, center, cx| {
                if this.kind.is_pi() {
                    return;
                }
                if let Some(state) = center.read(cx).usage.get(&this.key).cloned() {
                    this.cache[index(this.kind)] = state;
                }
                cx.notify();
            })
        });
        let mut this = Self {
            _account_events: crate::accounts::get(cx).map(|center| {
                cx.subscribe(
                    &center,
                    |_this, center, event: &crate::accounts::AccountEvent, cx| {
                        let modal_auth =
                            matches!(event, crate::accounts::AccountEvent::AuthStarted)
                                && center.read(cx).has_modal_auth();
                        if modal_auth
                            || matches!(
                                event,
                                crate::accounts::AccountEvent::Select { .. }
                                    | crate::accounts::AccountEvent::PickerDismiss
                                    | crate::accounts::AccountEvent::Manage
                            )
                        {
                            cx.spawn(async move |this, cx| {
                                let _ =
                                    this.update_in(cx, |this, window, cx| this.dismiss(window, cx));
                            })
                            .detach();
                        }
                    },
                )
            }),
            kind,
            key: Key::new(kind, Default::default(), None),
            model: None,
            source: usage::Source::default(),
            quota_generation: 0,
            project: String::new(),
            session: None,
            session_metrics: None,
            session_context: None,
            show_accounts: false,
            confirm_reset: None,
            _accounts_observation: observation,
            cache: Default::default(),
            anchor: AnchorSlot::default(),
            details_scroll: gpui::ScrollHandle::new(),
            trigger: cx.focus_handle(),
            account_focus: cx.focus_handle(),
            refresh_focus: cx.focus_handle(),
            dashboard_focus: cx.focus_handle(),
            details: cx.focus_handle(),
            previous_focus: None,
            open: false,
            classic: false,
            show_remaining: false,
            _clock: clock,
            history_path: None,
            history_period: monocode_core::usage_history::UsagePeriod::Today,
            history_project_only: false,
            history_summary: None,
            history_loading: false,
            history_error: None,
            history_generation: 0,
        };
        this.refresh(false, cx);
        this
    }
    pub(crate) fn set_history_path(&mut self, path: impl Into<std::path::PathBuf>) {
        self.history_path = Some(path.into());
    }
    pub(crate) fn set_remaining(&mut self, remaining: bool, cx: &mut Context<Self>) {
        if self.show_remaining != remaining {
            self.show_remaining = remaining;
            cx.notify();
        }
    }
    fn display_percent(&self, used: f64) -> f64 {
        if self.show_remaining {
            100. - used
        } else {
            used
        }
    }
    pub(crate) fn set_classic(&mut self, classic: bool, cx: &mut Context<Self>) {
        if self.classic != classic {
            self.classic = classic;
            cx.notify();
        }
    }
    #[cfg(test)]
    pub(crate) fn provider(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.kind != kind {
            self.kind = kind;
            self.key = Key::new(kind, Default::default(), None);
            self.session_metrics = None;
            self.session_context = None;
            self.open = false;
            self.refresh(false, cx);
            cx.notify();
        }
    }
    #[cfg(test)]
    pub(crate) fn set_session_metrics(
        &mut self,
        metrics: Option<TurnMetrics>,
        context: Option<ContextUsage>,
        cx: &mut Context<Self>,
    ) {
        self.session_metrics = metrics;
        self.session_context = context;
        cx.notify();
    }
    pub(crate) fn set_session_info(
        &mut self,
        session_id: Option<i64>,
        metrics: Option<TurnMetrics>,
        context: Option<ContextUsage>,
        cx: &mut Context<Self>,
    ) {
        if session_id.is_none() || session_id == self.session {
            if session_id.is_none() {
                self.session = None;
            }
            self.session_metrics = metrics;
            self.session_context = context;
            cx.notify();
        }
    }
    pub(crate) fn snapshot_freshness(&self) -> SnapshotFreshness {
        let state = &self.cache[index(self.kind)];
        if let Some(snapshot) = &state.snapshot {
            let now = usage::now_ms();
            let age_ms = now.saturating_sub(snapshot.updated_at);
            if state.error.is_some() || age_ms > 30 * 60 * 1000 {
                SnapshotFreshness::Stale
            } else {
                SnapshotFreshness::Fresh
            }
        } else if let Some(err) = &state.error {
            if is_real_connection_failure(err) {
                SnapshotFreshness::NotConnected
            } else if (!self.kind.subscription_usage() && self.kind != Kind::ClaudeWeb)
                || (err.unavailable && err.message.to_lowercase().contains("not supported"))
            {
                SnapshotFreshness::NotSupported
            } else {
                SnapshotFreshness::Unavailable
            }
        } else if !self.kind.subscription_usage() && self.kind != Kind::ClaudeWeb {
            SnapshotFreshness::NotSupported
        } else {
            SnapshotFreshness::Unavailable
        }
    }
    pub(crate) fn account_label(&self, cx: &App) -> Option<String> {
        crate::accounts::get(cx).and_then(|center| {
            center
                .read(cx)
                .book
                .list(self.kind)
                .into_iter()
                .find(|a| a.id == self.key.profile.id)
                .map(|a| a.label)
        })
    }
    pub(crate) fn chip_summary(&self, now: i64, _cx: &App) -> (String, Option<String>) {
        let summary = self.chip_parts(now).join("   ");
        let description = format!("{} {summary}", self.kind.label());
        (summary, Some(description))
    }
    fn chip_parts(&self, now: i64) -> Vec<String> {
        let state = &self.cache[index(self.kind)];
        let freshness = self.snapshot_freshness();
        let mut parts = Vec::new();
        if self.kind == Kind::ClaudeWeb
            && matches!(
                freshness,
                SnapshotFreshness::Fresh | SnapshotFreshness::Stale
            )
            && let Some(meter) = state
                .snapshot
                .as_ref()
                .and_then(|s| s.native.as_ref())
                .and_then(|n| n.meters.iter().find(|m| m.id == "local-session"))
            && let Some(window) = &meter.window
        {
            parts.push(format!(
                "≈5h {:.0}% {}{}",
                self.display_percent(window.used_percent),
                if self.show_remaining { "left" } else { "used" },
                if freshness == SnapshotFreshness::Stale {
                    " (cached)"
                } else {
                    ""
                }
            ));
        }

        match freshness {
            SnapshotFreshness::Fresh => {
                if let Some(snapshot) = &state.snapshot {
                    let quota = snapshot
                        .windows
                        .iter()
                        .enumerate()
                        .map(|(index, w)| {
                            format!(
                                "{} {:.0}%  {}",
                                snapshot
                                    .window_details
                                    .get(index)
                                    .map(|d| d.label.clone())
                                    .unwrap_or_else(|| w.label()),
                                self.display_percent(w.used_percent),
                                meter_countdown(w, snapshot.window_details.get(index), now)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("   ");
                    if !quota.is_empty() {
                        parts.push(quota);
                    }
                }
            }
            SnapshotFreshness::Stale => {
                if let Some(snapshot) = &state.snapshot {
                    let quota = snapshot
                        .windows
                        .iter()
                        .enumerate()
                        .map(|(index, w)| {
                            format!(
                                "{} {:.0}%  {}",
                                snapshot
                                    .window_details
                                    .get(index)
                                    .map(|d| d.label.clone())
                                    .unwrap_or_else(|| w.label()),
                                self.display_percent(w.used_percent),
                                meter_countdown(w, snapshot.window_details.get(index), now)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("   ");
                    if !quota.is_empty() {
                        parts.push(format!("{quota} (cached)"));
                    } else if parts.is_empty() {
                        parts.push("cached quota".into());
                    }
                }
            }
            SnapshotFreshness::NotConnected => {
                parts.push("not connected".into());
            }
            SnapshotFreshness::NotSupported => {
                if self.session_metrics.is_none()
                    && self.session_context.is_none()
                    && self.session.is_some()
                {
                    parts.push("active".into());
                }
            }
            SnapshotFreshness::Unavailable => {
                if state.fetching {
                    parts.push("loading".into());
                } else if self.session_metrics.is_none() && self.session_context.is_none() {
                    parts.push("usage unavailable".into());
                }
            }
        }

        if let Some(ctx) = self.session_context {
            if let Some(ratio) = ctx.ratio() {
                parts.push(format!(
                    "{} ctx ({:.0}%)",
                    monocode_core::context::format_tokens(ctx.used),
                    ratio * 100.
                ));
            } else if ctx.used > 0 {
                parts.push(format!(
                    "{}{} {}",
                    if ctx.estimated { "≈" } else { "" },
                    monocode_core::context::format_tokens(ctx.used),
                    if ctx.estimated { "tokens est." } else { "ctx" }
                ));
            }
        }

        if let Some(metrics) = self.session_metrics {
            if let Some(hit) = metrics.cache_hit_percent {
                parts.push(format!("{hit:.0}% hit"));
            } else if metrics.cache_read_tokens > 0 {
                let total = metrics
                    .input_tokens
                    .saturating_add(metrics.cache_read_tokens)
                    .saturating_add(metrics.cache_write_tokens);
                if total > 0 {
                    let hit = (metrics.cache_read_tokens as f64 / total as f64) * 100.;
                    parts.push(format!("{hit:.0}% hit"));
                } else {
                    parts.push(format!(
                        "{} hit",
                        monocode_core::context::format_tokens(metrics.cache_read_tokens)
                    ));
                }
            } else if self.session_context.is_none()
                && (metrics.input_tokens > 0
                    || metrics.output_tokens > 0
                    || metrics.cache_write_tokens > 0
                    || metrics.other_tokens > 0)
            {
                let total = metrics
                    .input_tokens
                    .saturating_add(metrics.output_tokens)
                    .saturating_add(metrics.cache_write_tokens)
                    .saturating_add(metrics.other_tokens);
                parts.push(format!(
                    "{} tokens",
                    monocode_core::context::format_tokens(total)
                ));
            }
        }

        if parts.is_empty() {
            parts.push(
                if self.session.is_some() {
                    "active"
                } else {
                    "ready"
                }
                .into(),
            );
        }
        parts
    }
    fn refresh(&mut self, force: bool, cx: &mut Context<Self>) {
        // The shared account key only retains Pi's provider name and no OMP
        // model/environment. Native meters need the exact model and source.
        if !self.kind.is_pi()
            && let Some(center) = crate::accounts::get(cx)
        {
            let key = self.key.clone();
            center.update(cx, |center, cx| {
                center.refresh_visible(key.clone(), force, cx)
            });
            if let Some(state) = center.read(cx).usage.get(&key).cloned() {
                self.cache[index(self.kind)] = state;
            }
            cx.notify();
            return;
        }
        if cfg!(test) {
            return;
        }
        let slot = index(self.kind);
        let state = &mut self.cache[slot];
        if !state.begin_probe(
            force,
            crate::accounts::ACTIVE_REFRESH_INTERVAL,
            Instant::now(),
        ) {
            return;
        }
        let kind = self.kind;
        let profile = self.key.profile.clone();
        let model = self.model.clone();
        let source = self.source.clone();
        let generation = self.quota_generation;
        let work = cx.background_executor().spawn(async move {
            usage::fetch_for_source(kind, &profile, model.as_deref(), &source)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.complete_probe(generation, slot, result, cx);
            });
        })
        .detach();
        cx.notify();
    }
    fn complete_probe(
        &mut self,
        generation: u64,
        slot: usize,
        result: Result<usage::Snapshot, usage::FetchError>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.quota_generation != generation {
            return false;
        }
        let queued = std::mem::take(&mut self.cache[slot].queued);
        self.cache[slot].complete(result);
        if queued {
            self.refresh(true, cx);
        }
        cx.notify();
        true
    }
    #[cfg(test)]
    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }
    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.dismiss(window, cx);
        } else {
            self.previous_focus = window.focused(cx).filter(|f| *f != self.trigger);
            self.open = true;
            self.details_scroll.set_offset(gpui::point(px(0.), px(0.)));
            self.show_accounts = false;
            self.refresh_history(cx);
            if let Some(center) = crate::accounts::get(cx) {
                let kind = self.kind;
                let key = self.key.clone();
                center.update(cx, |center, cx| {
                    if center
                        .reset_actions
                        .get(&key)
                        .is_some_and(|a| !a.applying() && a.row.is_none())
                    {
                        center.reset_actions.remove(&key);
                    }
                    center.hide_emails();
                    center.load_provider(kind, false, cx);
                });
            }
            window.focus(&self.details, cx);
            cx.notify();
        }
    }
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.confirm_reset = None;
        window.focus(self.previous_focus.as_ref().unwrap_or(&self.trigger), cx);
        cx.notify();
    }
    fn login_view(&self, cx: &App) -> bool {
        let state = &self.cache[index(self.kind)];
        monocode_core::accounts::login_arguments(
            self.kind,
            monocode_core::accounts::AuthAction::SignIn,
        )
        .is_some()
            && state.snapshot.as_ref().is_none_or(|s| {
                s.windows.is_empty()
                    && s.native
                        .as_ref()
                        .is_none_or(|quota| quota.meters.is_empty())
            })
            && (state.error.as_ref().is_some_and(is_real_connection_failure)
                || crate::accounts::get(cx).is_some_and(|center| {
                    center
                        .read(cx)
                        .has_footer_auth(self.kind, &self.key.profile.id)
                }))
    }
    /// React's AccountSwitchRow, above the sign-in panel.
    fn account_row(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let label = crate::accounts::get(cx)
            .and_then(|center| {
                center
                    .read(cx)
                    .book
                    .list(self.kind)
                    .into_iter()
                    .find(|a| a.id == self.key.profile.id)
            })
            .map(|a| a.label)
            .unwrap_or_else(|| "Removed account".into());
        div()
            .id("usage-switch-account")
            .track_focus(&self.account_focus)
            .tab_index(0)
            .key_context("UsageAccount")
            .on_action(cx.listener(|this, _: &SwitchUsageAccount, window, cx| {
                this.open_accounts(window, cx)
            }))
            .role(Role::Button)
            .aria_label(format!("Switch account from {label}"))
            .h_8()
            .px(px(10.))
            .rounded_lg()
            .bg(content(0.045))
            .border_1()
            .border_color(content(0.06))
            .hover(|s| s.bg(content(0.08)))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(11.))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(content(0.4))
                    .child("Switch"),
            )
            .child(icon("chevron-right", 12.).text_color(content(0.35)))
            .on_click(cx.listener(|this, _, window, cx| this.open_accounts(window, cx)))
            .into_any_element()
    }
    fn details(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.show_accounts
            && let Some(center) = crate::accounts::get(cx)
        {
            let kind = self.kind;
            let selected = self.key.profile.id.clone();
            let project = self.project.clone();
            let session = self.session;
            let weak = cx.weak_entity();
            let picker = center.update(cx, |center, cx| {
                center.picker(
                    kind,
                    &selected,
                    &project,
                    session,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.show_accounts = false;
                            window.focus(&this.details, cx);
                            cx.notify();
                        });
                    },
                    cx,
                )
            });
            return div()
                .id("footer-account-picker")
                .role(Role::Dialog)
                .aria_label("Choose account")
                .track_focus(&self.details)
                .key_context("UsageDetails")
                .on_action(
                    cx.listener(|this, _: &DismissUsage, window, cx| this.dismiss(window, cx)),
                )
                .child(picker)
                .into_any_element();
        }

        if self.login_view(cx)
            && let Some(center) = crate::accounts::get(cx)
        {
            let panel = center.update(cx, |center, cx| {
                center.footer_auth_panel(self.kind, &self.key.profile.id, cx)
            });
            return div()
                .id("usage-details-content")
                .role(Role::Dialog)
                .aria_label(format!("{} usage details", self.kind.label()))
                .track_focus(&self.details)
                .key_context("UsageDetails")
                .on_action(
                    cx.listener(|this, _: &DismissUsage, window, cx| this.dismiss(window, cx)),
                )
                .flex()
                .flex_col()
                .when(monocode_core::accounts::supports_accounts(self.kind), |d| {
                    d.child(div().px(px(10.)).pt(px(10.)).child(self.account_row(cx)))
                })
                .child(panel)
                .into_any_element();
        }
        let state = &self.cache[index(self.kind)];
        let now = usage::now_ms();
        let updated = match &state.snapshot {
            Some(snapshot) if snapshot.updated_at > 0 => {
                match (now - snapshot.updated_at).max(0) / 60_000 {
                    0 => "Updated just now".to_owned(),
                    minutes @ 1..60 => format!("Updated {minutes}m ago"),
                    minutes => format!("Updated {}h ago", minutes / 60),
                }
            }
            _ => "Rate-limit details".into(),
        };
        let windows = state.snapshot.iter().flat_map(|s| {
            s.windows
                .iter()
                .enumerate()
                .map(move |(index, w)| (w, s.window_details.get(index)))
        });
        let native = state
            .snapshot
            .as_ref()
            .filter(|snapshot| snapshot.native.is_some());
        let has_windows = native.is_some()
            || state
                .snapshot
                .as_ref()
                .is_some_and(|s| !s.windows.is_empty());
        div()
            .id("usage-details-content")
            .role(Role::Dialog)
            .aria_label(format!("{} usage details", self.kind.label()))
            .track_focus(&self.details)
            .key_context("UsageDetails")
            .on_action(cx.listener(|this, _: &DismissUsage, window, cx| {
                this.dismiss(window, cx);
            }))
            .flex()
            .flex_col()
            .text_size(px(11.))
            .text_color(content(1.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .px_1()
                    .pt(px(2.))
                    .pb(px(10.))
                    .child(
                        div()
                            .size_7()
                            .flex_shrink_0()
                            .rounded_lg()
                            .bg(content(0.06))
                            .border_1()
                            .border_color(content(0.07))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(provider_icon(self.kind.id(), 16.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!("{} usage", self.kind.label())),
                            )
                            .child(
                                div()
                                    .mt(px(2.))
                                    .text_size(px(10.))
                                    .line_height(px(16.))
                                    .text_color(content(0.4))
                                    .child(updated),
                            )
                            .when(monocode_core::accounts::supports_accounts(self.kind), |d| {
                                d.child(self.account_line(cx))
                            }),
                    )
                    .when(state.fetching, |d| {
                        d.child(
                            div()
                                .mt(px(2.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child(icon("refresh", 10.).text_color(content(0.4)))
                                .child("Updating"),
                        )
                    }),
            )
            .when(
                state.error.is_some() && (has_windows || self.has_banked_resets()),
                |d| {
                    d.child(
                        div()
                            .mb_2()
                            .rounded_lg()
                            .px(px(10.))
                            .py_2()
                            .bg(gpui::rgba(0xfbbf241a))
                            .text_size(px(10.))
                            .line_height(px(16.))
                            .text_color(rgb(0xfcd34d))
                            .child("Couldn’t refresh. Showing the last available snapshot."),
                    )
                },
            )
            .when(!has_windows && !self.has_banked_resets(), |d| {
                let loading = state.fetching || (state.snapshot.is_none() && state.error.is_none());
                d.child(
                    div()
                        .rounded_lg()
                        .bg(content(0.04))
                        .border_1()
                        .border_color(content(0.06))
                        .px_3()
                        .py_4()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(content(0.65))
                                .child(match self.snapshot_freshness() {
                                    SnapshotFreshness::NotSupported => {
                                        "Quota reporting not supported"
                                    }
                                    SnapshotFreshness::NotConnected => "Not connected",
                                    _ if loading => "Loading usage…",
                                    _ => "Quota unavailable",
                                }),
                        )
                        .children(state.error.as_ref().map(|error| {
                            div()
                                .mt_1()
                                .max_w(px(240.))
                                .text_center()
                                .text_size(px(10.))
                                .line_height(px(16.))
                                .text_color(content(0.4))
                                .child(error.message.clone())
                        })),
                )
            })
            .children(native.map(|snapshot| self.native_quota_details(snapshot, now)))
            .child(
                div().flex().flex_col().gap(px(6.)).children(
                    windows
                        .filter(|_| native.is_none())
                        .map(|(w, detail)| self.window_card(w, detail, now)),
                ),
            )
            .children(
                state
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.extra_usage_balance)
                    .map(|balance| {
                        div()
                            .mt(px(6.))
                            .rounded_lg()
                            .bg(content(0.045))
                            .border_1()
                            .border_color(content(0.06))
                            .px_3()
                            .py(px(10.))
                            .flex()
                            .justify_between()
                            .items_baseline()
                            .gap_3()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(content(0.65))
                                    .child("Extra usage balance"),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!("${balance:.2}")),
                            )
                    }),
            )
            .children(self.suggestion(cx))
            .children(self.banked_resets(cx))
            .children(self.other_accounts(cx))
            .child(self.history_section(cx))
            .into_any()
    }
    /// The active account under the title: "Default account Pro · email ›".
    fn account_line(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let kind = self.kind;
        let id = self.key.profile.id.clone();
        let center = crate::accounts::get(cx);
        let label = center
            .as_ref()
            .and_then(|center| {
                center
                    .read(cx)
                    .book
                    .list(kind)
                    .into_iter()
                    .find(|a| a.id == id)
            })
            .map(|a| a.label)
            .unwrap_or_else(|| "Removed account".into());
        let subtitle = center
            .and_then(|center| center.update(cx, |center, cx| center.subtitle(kind, &id, cx)));
        div()
            .id("usage-switch-account")
            .track_focus(&self.account_focus)
            .tab_index(0)
            .key_context("UsageAccount")
            .on_action(cx.listener(|this, _: &SwitchUsageAccount, window, cx| {
                this.open_accounts(window, cx)
            }))
            .role(Role::Button)
            .aria_label(format!("Switch {} account", kind.label()))
            .mt_1()
            .ml(px(-4.))
            .max_w_full()
            .px_1()
            .py(px(2.))
            .rounded_sm()
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(10.))
            .text_color(content(0.55))
            .cursor_pointer()
            .hover(|s| s.bg(content(0.1)))
            .child(
                div()
                    .max_w(gpui::relative(0.6))
                    .flex_shrink_0()
                    .truncate()
                    .child(label),
            )
            .children(subtitle.map(|d| d.text_color(content(0.35))))
            .child(icon("chevron-right", 10.).text_color(content(0.55)))
            .on_click(cx.listener(|this, _, window, cx| this.open_accounts(window, cx)))
            .into_any_element()
    }
    fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_reset = None;
        self.show_accounts = true;
        if let Some(center) = crate::accounts::get(cx) {
            center.update(cx, |center, cx| {
                center.open_picker(
                    self.kind,
                    &self.key.profile.id,
                    &self.project,
                    self.session,
                    window,
                    cx,
                )
            });
        }
        cx.notify();
    }
    fn window_card(
        &self,
        w: &usage::Window,
        detail: Option<&usage::WindowDetail>,
        now: i64,
    ) -> gpui::Div {
        let used = w.used_percent.clamp(0., 100.);
        let shown = self.display_percent(used);
        let label = detail.map(|d| d.label.clone()).unwrap_or_else(|| {
            match w.minutes {
                300 => "5-hour limit",
                1_440 => "Daily limit",
                10_080 => "Weekly limit",
                43_200 => "Monthly limit",
                _ => return format!("{} limit", w.label()),
            }
            .into()
        });
        let reset = detail
            .and_then(|d| Some((d.reset_label.as_deref()?, d.resets_at?)))
            .map(|(verb, at)| format!("{verb} in {}", usage::duration(at.saturating_sub(now))))
            .unwrap_or_else(|| w.reset_label(now));
        div()
            .rounded_lg()
            .bg(content(0.045))
            .border_1()
            .border_color(content(0.06))
            .px_3()
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_baseline()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(0.65))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!(
                                "{shown:.0}% {}",
                                if self.show_remaining {
                                    "remaining"
                                } else {
                                    "used"
                                }
                            )),
                    ),
            )
            .child(
                div()
                    .mt_2()
                    .h(px(6.))
                    .w_full()
                    .rounded_full()
                    .bg(content(0.1))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(shown as f32 / 100.))
                            .rounded_full()
                            .bg(usage_color(used)),
                    ),
            )
            .child(
                div()
                    .mt(px(6.))
                    .flex()
                    .justify_between()
                    .gap_3()
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .text_color(content(0.4))
                    .child(format!(
                        "{:.0}% {}",
                        100. - shown,
                        if self.show_remaining {
                            "used"
                        } else {
                            "remaining"
                        }
                    ))
                    .child(div().truncate().child(reset)),
            )
    }
    fn suggestion(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let center = crate::accounts::get(cx)?;
        let account = center
            .read(cx)
            .suggestion(self.kind, &self.key.profile.id)?;
        let kind = self.kind;
        let project = self.project.clone();
        let session = self.session;
        let (status, exhausted) = {
            let center = center.read(cx);
            (
                center.status(kind, &account.id),
                center.status(kind, &self.key.profile.id).tone == crate::accounts::Tone::Exhausted,
            )
        };
        Some(
            div()
                .mt_2()
                .rounded_lg()
                .bg(content(0.045))
                .border_1()
                .border_color(content(0.06))
                .px_3()
                .py(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(10.))
                                .line_height(px(16.))
                                .text_color(content(0.45))
                                .child(format!(
                                    "{} · switch to",
                                    if exhausted {
                                        "Out of usage"
                                    } else {
                                        "Running low"
                                    }
                                )),
                        )
                        .child(
                            div()
                                .mt(px(2.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(account.label.clone()),
                                )
                                .child(
                                    crate::accounts::ui::status_label(&status).text_size(px(10.)),
                                ),
                        ),
                )
                .child(
                    crate::settings::widgets::primary_button(
                        "switch-suggested-account",
                        "Switch account",
                        false,
                    )
                    .h_7()
                    .flex_shrink_0()
                    .px(px(10.))
                    .rounded_md()
                    .text_size(px(11.))
                    .child("Switch")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        center.update(cx, |center, cx| {
                            center.choose(kind, account.id.clone(), project.clone(), session, cx)
                        });
                    })),
                )
                .into_any_element(),
        )
    }
    fn other_accounts(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let center = crate::accounts::get(cx)?;
        let kind = self.kind;
        let selected_id = self.key.profile.id.clone();
        let project = self.project.clone();
        let session = self.session;
        let accounts = center
            .read(cx)
            .book
            .list(kind)
            .into_iter()
            .filter(|a| a.id != selected_id)
            .collect::<Vec<_>>();
        if accounts.is_empty() {
            return None;
        }
        let rows = accounts.into_iter().map(|account| {
            let status = center.read(cx).status(kind, &account.id);
            let account_id = account.id.clone();
            let center_entity = center.clone();
            let project = project.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .py_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(account.label),
                        )
                        .child(crate::accounts::ui::status_label(&status).text_size(px(10.))),
                )
                .child(
                    div()
                        .id(format!("switch-account-{}", account_id))
                        .role(Role::Button)
                        .cursor_pointer()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded_md()
                        .bg(content(0.06))
                        .hover(|s| s.bg(content(0.12)))
                        .text_size(px(10.))
                        .text_color(content(0.75))
                        .child("Switch")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            center_entity.update(cx, |center, cx| {
                                center.choose(
                                    kind,
                                    account_id.clone(),
                                    project.clone(),
                                    session,
                                    cx,
                                );
                            });
                        })),
                )
        });
        Some(
            div()
                .mt_2()
                .rounded_lg()
                .bg(content(0.035))
                .border_1()
                .border_color(content(0.06))
                .px_3()
                .py_2()
                .child(
                    div()
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(0.5))
                        .child("Other available accounts"),
                )
                .child(div().mt_1().flex().flex_col().gap_1().children(rows))
                .into_any_element(),
        )
    }
}
struct FooterTooltip(String);
impl Render for FooterTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .max_w(px(480.))
            .bg(floating_fill())
            .border_1()
            .border_color(content(0.12))
            .text_size(px(11.))
            .text_color(content(0.85))
            .child(self.0.clone())
    }
}
use crate::accounts::ui::bar_color as usage_color;
pub(crate) fn session_card(
    session: Option<i64>,
    metrics: Option<TurnMetrics>,
    context: Option<ContextUsage>,
) -> Option<gpui::Div> {
    if metrics.is_none() && context.is_none() {
        return None;
    }
    let mut card = div()
        .rounded_lg()
        .bg(content(0.045))
        .border_1()
        .border_color(content(0.06))
        .px_3()
        .py(px(10.))
        .child(
            div()
                .flex()
                .justify_between()
                .items_baseline()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(0.75))
                        .child("Active session"),
                )
                .children(session.map(|id| {
                    div()
                        .text_size(px(10.))
                        .text_color(content(0.4))
                        .child(format!("#{id}"))
                })),
        );

    if let Some(ctx) = context {
        if ctx.estimated {
            card = card.child(div().mt_2().text_size(px(10.)).text_color(content(0.5))
                .child("o200k × 1.4, following Claude Usage Extension. Includes rendered messages and the extension’s approximate fixed system context when available. Hidden reasoning, files, project knowledge and off-screen history may be missing. Not billed usage or confirmed remaining quota."));
        }
        let used_str = monocode_core::context::format_tokens(ctx.used);
        if let Some(w) = ctx.window.filter(|&w| w > 0) {
            let ratio = ctx.ratio().unwrap_or(0.);
            card = card
                .child(
                    div()
                        .mt_2()
                        .flex()
                        .justify_between()
                        .text_size(px(10.))
                        .text_color(content(0.55))
                        .child("Context window")
                        .child(format!(
                            "{used_str} / {} ({:.0}%)",
                            monocode_core::context::format_tokens(w),
                            ratio * 100.
                        )),
                )
                .child(
                    div()
                        .mt_1()
                        .h(px(5.))
                        .w_full()
                        .rounded_full()
                        .bg(content(0.1))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(ratio))
                                .rounded_full()
                                .bg(usage_color((ratio * 100.) as f64)),
                        ),
                );
        } else if ctx.used > 0 {
            card = card.child(
                div()
                    .mt_2()
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(content(0.55))
                    .child(if ctx.estimated {
                        "Visible conversation estimate"
                    } else {
                        "Context tokens"
                    })
                    .child(format!(
                        "{}{used_str} tokens",
                        if ctx.estimated { "≈" } else { "" }
                    )),
            );
        }
    }

    if let Some(m) = metrics {
        let mut rows = Vec::new();
        if m.input_tokens > 0 {
            rows.push((
                "Input tokens",
                monocode_core::context::format_tokens(m.input_tokens),
            ));
        }
        if m.output_tokens > 0 {
            rows.push((
                "Output tokens",
                monocode_core::context::format_tokens(m.output_tokens),
            ));
        }
        if m.other_tokens > 0 {
            rows.push((
                "Reasoning / other tokens",
                monocode_core::context::format_tokens(m.other_tokens),
            ));
        }
        if m.cache_read_tokens > 0 {
            rows.push((
                "Cache read",
                monocode_core::context::format_tokens(m.cache_read_tokens),
            ));
        }
        if m.cache_write_tokens > 0 {
            rows.push((
                "Cache write",
                monocode_core::context::format_tokens(m.cache_write_tokens),
            ));
        }
        if let Some(hit) = m.cache_hit_percent {
            rows.push(("Cache hit rate", format!("{hit:.1}%")));
        } else if m.cache_read_tokens > 0 {
            let total = m
                .input_tokens
                .saturating_add(m.cache_read_tokens)
                .saturating_add(m.cache_write_tokens);
            if total > 0 {
                let hit = (m.cache_read_tokens as f64 / total as f64) * 100.;
                rows.push(("Cache hit rate", format!("{hit:.1}%")));
            }
        }

        if !rows.is_empty() {
            card = card.child(
                div()
                    .mt_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(content(0.06))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows.into_iter().map(|(label, val)| {
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(10.))
                            .child(div().text_color(content(0.5)).child(label))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(content(0.85))
                                    .child(val),
                            )
                    })),
            );
        }
    }

    Some(card)
}

impl Render for UsageFooter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.cache[index(self.kind)];
        let now = usage::now_ms();
        let (summary, description) = self.chip_summary(now, cx);
        let tightest = state
            .snapshot
            .as_ref()
            .and_then(|s| s.windows.iter().map(|w| w.used_percent).reduce(f64::max));
        let fetching = state.fetching;
        let weak = cx.weak_entity();
        let classic = self.classic;
        let footer_height = if classic { 28. } else { 30. };
        // Grow above the footer, retaining the anchor gap and window margin.
        let available_height =
            (f32::from(window.viewport_size().height) - footer_height - 7. - 8.).max(0.);
        let details_width: f32 = if self.show_accounts {
            340.
        } else if state
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.native.is_some())
        {
            390.
        } else {
            310.
        };
        let details_width =
            details_width.min((f32::from(window.viewport_size().width) - 16.).max(0.));
        let account = self.account_label(cx);
        let identity = self.kind.label().to_string();
        let details_tip = account
            .as_ref()
            .map(|account| format!("{identity} ({account}) {summary}"))
            .unwrap_or_else(|| description.unwrap_or_else(|| identity.clone()));
        let mut limits = hover_surface("usage-provider-chip", window, cx)
            .debug_selector(|| "usage-provider-chip".into())
            .role(Role::Button)
            .aria_label(format!("{} usage details", self.kind.label()))
            .aria_description(details_tip.clone())
            .track_focus(&self.trigger)
            .key_context("UsageChip")
            .tab_index(0)
            .relative()
            .h(px(20.))
            .px(px(4.))
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(self.anchor.probe())
            .child(provider_icon(self.kind.id(), 12.))
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM)
                    .child(identity),
            )
            .when_some(account, |d, account| {
                d.child(
                    div()
                        .min_w_0()
                        .max_w(px(140.))
                        .flex_shrink(2.)
                        .truncate()
                        .text_color(content(0.5))
                        .child(account),
                )
            })
            .when_some(tightest, |d, percent| {
                d.child(
                    div()
                        .w(px(28.))
                        .h(px(4.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(content(0.1))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative((percent as f32 / 100.).clamp(0., 1.)))
                                .rounded_full()
                                .bg(usage_color(percent)),
                        ),
                )
            })
            .child(div().min_w_0().truncate().child(summary))
            .tooltip(move |_, cx| cx.new(|_| FooterTooltip(details_tip.clone())).into())
            .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleUsage, window, cx| this.toggle(window, cx)));
        if self.open {
            limits = limits.bg(content(0.08));
        }
        div()
            .id("usage-footer")
            .role(Role::Group)
            .aria_label("Provider usage")
            .h(px(footer_height))
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .when(!classic, |d| d.pb(px(2.)))
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(11.))
            .text_color(content(0.55))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(limits)
                    .child(
                        hover_surface("refresh-usage", window, cx)
                            .role(Role::Button)
                            .aria_label("Refresh usage")
                            .debug_selector(|| "refresh-usage".into())
                            .track_focus(&self.refresh_focus)
                            .tab_index(0)
                            .key_context("UsageRefresh")
                            .size(px(20.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .opacity(if fetching { 0.5 } else { 1. })
                            .child(icon("refresh", 12.))
                            .tooltip(|_, cx| {
                                cx.new(|_| FooterTooltip("Refresh provider limits now. Connected account limits also update automatically about once a minute.".into()))
                                    .into()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx)))
                            .on_action(
                                cx.listener(|this, _: &RefreshUsage, _, cx| this.refresh(true, cx)),
                            ),
                    ),
            )
            .child(
                hover_surface("footer-usage-limits", window, cx)
                    .aria_label("Open provider usage limits in a tab")
                    .cursor_pointer()
                    .px(px(6.))
                    .child(icon("external-link", 12.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss(window, cx);
                        cx.emit(OpenProviderLimits);
                    })),
            )
            .child(
                hover_surface("footer-usage-dashboard", window, cx)
                    .debug_selector(|| "footer-usage-dashboard".into())
                    .role(Role::Button)
                    .aria_label("Open usage dashboard")
                    .track_focus(&self.dashboard_focus)
                    .tab_index(0)
                    .key_context("UsageDashboardButton")
                    .h(px(20.))
                    .px(px(6.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .child(icon("chart-square", 12.))
                    .child("Usage")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss(window, cx);
                        cx.emit(OpenUsageDashboard);
                    }))
                    .on_action(cx.listener(|this, _: &ShowUsageDashboard, window, cx| {
                        this.dismiss(window, cx);
                        cx.emit(OpenUsageDashboard);
                    })),
            )
            .when(self.open, |d| {
                d.child(
                    popover("usage-details", Anchor::Slot(self.anchor.clone()))
                        .side(Side::Top)
                        .gap(7.)
                        .width(details_width)
                        .max_height(available_height)
                        .padding(if !self.show_accounts && self.login_view(cx) {
                            0.
                        } else {
                            10.
                        })
                        .on_dismiss(move |window, cx| {
                            let _ = weak.update(cx, |this, cx| this.dismiss(window, cx));
                        })
                        .child(
                            div()
                                .id("usage-details-scroll")
                                .debug_selector(|| "usage-details-scroll".into())
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&self.details_scroll)
                                .child(div().flex_shrink_0().child(self.details(cx))),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn unified_status_opens_the_same_details_from_both_ends_at_narrow_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        struct FooterWindow(gpui::Entity<UsageFooter>);
        impl Render for FooterWindow {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().flex().items_end().child(self.0.clone())
            }
        }
        cx.update(|cx| cx.set_reduce_motion(true));
        let (root, visual) = cx
            .add_window_view(|_, cx| FooterWindow(cx.new(|cx| UsageFooter::new(Kind::Codex, cx))));
        let footer = root.read_with(visual, |root, _| root.0.clone());
        footer.update(visual, |footer, cx| {
            footer.cache[0].complete(Ok(Snapshot {
                windows: vec![usage::Window {
                    used_percent: 18.,
                    minutes: 300,
                    resets_at: Some(usage::now_ms() + 10_800_000),
                }],
                updated_at: usage::now_ms(),
                ..Default::default()
            }));
            footer.set_session_metrics(
                Some(TurnMetrics {
                    kiro_credits: None,
                    cache_hit_percent: Some(99.),
                    ..Default::default()
                }),
                Some(ContextUsage {
                    estimated: false,
                    used: 216_000,
                    window: Some(480_000),
                }),
                cx,
            );
            let (summary, _) = footer.chip_summary(usage::now_ms(), cx);
            assert!(!summary.chars().any(|ch| matches!(ch, '*' | '·' | '•')));
        });
        for width in [1000., 480., 320.] {
            visual.simulate_resize(gpui::size(px(width), px(240.)));
            visual.run_until_parked();
            let limits = visual.debug_bounds("usage-provider-chip").unwrap();
            let reload = visual.debug_bounds("refresh-usage").unwrap();
            let usage = visual.debug_bounds("footer-usage-dashboard").unwrap();
            assert!(
                limits.right() <= reload.left(),
                "reload follows limits: {width}"
            );
            assert!(
                reload.right() <= usage.left(),
                "Usage follows reload: {width}"
            );
            assert!(usage.right() <= px(width), "Usage remains visible: {width}");
            for x in [limits.left() + px(6.), limits.right() - px(6.)] {
                let point = gpui::point(x, limits.center().y);
                visual.simulate_click(point, Default::default());
                visual.run_until_parked();
                footer.read_with(visual, |footer, _| {
                    assert!(footer.open, "provider and status share one click target");
                    assert!(
                        !footer.show_accounts,
                        "the unified strip opens usage details"
                    );
                });
                visual.simulate_click(point, Default::default());
                visual.run_until_parked();
                footer.read_with(visual, |footer, _| assert!(!footer.open));
            }
        }
    }

    #[gpui::test]
    fn usage_details_grow_with_content_and_scroll_to_the_end_in_short_windows(
        cx: &mut gpui::TestAppContext,
    ) {
        struct FooterWindow(gpui::Entity<UsageFooter>);
        impl Render for FooterWindow {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(self.0.clone())
            }
        }
        cx.update(|cx| cx.set_reduce_motion(true));
        let (root, visual) = cx
            .add_window_view(|_, cx| FooterWindow(cx.new(|cx| UsageFooter::new(Kind::Codex, cx))));
        let footer = root.read_with(visual, |root, _| root.0.clone());
        visual.simulate_resize(gpui::size(px(600.), px(1200.)));
        visual.update(|window, cx| {
            footer.update(cx, |footer, cx| {
                footer.cache[0].complete(Ok(Snapshot {
                    windows: (0..8)
                        .map(|_| usage::Window {
                            used_percent: 69.,
                            minutes: 300,
                            resets_at: None,
                        })
                        .collect(),
                    updated_at: usage::now_ms(),
                    ..Default::default()
                }));
                footer.toggle(window, cx);
            })
        });
        visual.run_until_parked();
        let tall = visual.debug_bounds("usage-details-scroll").unwrap();
        assert!(
            tall.size.height > px(560.),
            "use spare height instead of the old fixed cap: {tall:?}"
        );
        footer.read_with(visual, |footer, _| {
            assert_eq!(footer.details_scroll.max_offset().y, px(0.))
        });

        visual.simulate_resize(gpui::size(px(600.), px(500.)));
        visual.run_until_parked();
        let short = visual.debug_bounds("usage-details-scroll").unwrap();
        assert!(
            short.top() >= px(0.) && short.bottom() <= px(500.),
            "the popup stays in the window: {short:?}"
        );
        footer.read_with(visual, |footer, _| {
            assert!(footer.details_scroll.max_offset().y > px(0.))
        });
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: short.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-3000.))),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        visual.run_until_parked();
        let end = visual.debug_bounds("usage-history-section").unwrap();
        assert!(
            short.contains(&end.center()),
            "the last section is reachable by scrolling: {end:?}"
        );
    }

    #[gpui::test]
    fn details_open_with_keyboard_escape_restores_focus_and_provider_caches_stay_separate(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(bind);
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Codex, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, w, cx| {
                footer.cache[0].complete(Ok(Snapshot {
                    windows: vec![usage::Window {
                        used_percent: 28.,
                        minutes: 300,
                        resets_at: None,
                    }],
                    updated_at: usage::now_ms(),
                    ..Default::default()
                }));
                w.focus(&footer.trigger, cx);
            })
            .unwrap();
        cx.refresh().unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |footer, w, cx| {
                assert!(footer.open);
                assert!(footer.details.is_focused(w));
                cx.notify();
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "escape");
        cx.run_until_parked();
        window
            .update(cx, |footer, w, cx| {
                assert!(!footer.open);
                assert!(footer.trigger.is_focused(w));
                footer.provider(Kind::Claude, cx);
                assert!(footer.cache[index(footer.kind)].snapshot.is_none());
                // A late Codex response belongs to Codex, while Claude stays in view.
                footer.cache[0].complete(Ok(Snapshot {
                    windows: vec![usage::Window {
                        used_percent: 42.,
                        minutes: 300,
                        resets_at: None,
                    }],
                    updated_at: usage::now_ms(),
                    ..Default::default()
                }));
                assert!(footer.cache[index(footer.kind)].snapshot.is_none());
                footer.provider(Kind::Codex, cx);
                assert_eq!(
                    footer.cache[0].snapshot.as_ref().unwrap().windows[0].used_percent,
                    42.
                );
            })
            .unwrap();
    }
    #[test]
    fn failed_refresh_keeps_snapshot_but_sign_out_clears_it() {
        let mut state = CachedUsage {
            snapshot: Some(Snapshot::default()),
            fetching: true,
            ..Default::default()
        };
        state.complete(Err(FetchError {
            message: "Offline".into(),
            unavailable: false,
        }));
        assert!(state.snapshot.is_some());
        assert!(!state.fetching);
        state.complete(Err(FetchError {
            message: "Signed out".into(),
            unavailable: true,
        }));
        assert!(state.snapshot.is_none());
        state.complete(Ok(Snapshot::default()));
        assert!(state.error.is_none());
    }

    #[gpui::test]
    fn history_defaults_and_filters(cx: &mut gpui::TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Claude, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, _w, cx| {
                assert_eq!(
                    footer.history_period,
                    monocode_core::usage_history::UsagePeriod::Today
                );
                assert!(!footer.history_project_only);
                assert!(footer.history_path.is_none());

                // Toggle project filter
                footer.toggle_history_project(cx);
                assert!(footer.history_project_only);

                // Change period
                footer.set_history_period(monocode_core::usage_history::UsagePeriod::Last7Days, cx);
                assert_eq!(
                    footer.history_period,
                    monocode_core::usage_history::UsagePeriod::Last7Days
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn switching_accounts_discards_pending_usage_totals(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!(
            "monocode-footer-usage-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("usage-history.sqlite");
        let ledger = monocode_core::usage_history::Ledger::open(&path).unwrap();
        ledger
            .record(&monocode_core::usage_history::UsageReceipt {
                kiro_credits: None,
                other_tokens: 0,
                id: "receipt".into(),
                provider: "codex".into(),
                model: "model".into(),
                account_id: Some("default".into()),
                input_tokens: 100,
                session_id: None,
                project: None,
                model_id: None,
                started_at: None,
                completed_at: None,
                duration_ms: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: None,
            })
            .unwrap();
        let footer = cx.new(|cx| UsageFooter::new(Kind::Codex, cx));
        footer.update(cx, |footer, cx| {
            footer.set_history_path(path);
            footer.set_history_period(monocode_core::usage_history::UsagePeriod::AllTime, cx);
            footer.refresh_history(cx);
            footer.context(
                Kind::Codex,
                monocode_core::accounts::Profile::new("different-account", &dir),
                None,
                "/project".into(),
                None,
                cx,
            );
        });
        cx.run_until_parked();
        footer.update(cx, |footer, cx| {
            assert!(
                footer.history_summary.is_none(),
                "late totals from another account cannot be painted"
            );
            footer.refresh_history(cx);
        });
        cx.run_until_parked();
        footer.update(cx, |footer, _| {
            assert_eq!(footer.history_summary.as_ref().unwrap().receipt_count, 0)
        });
        drop(ledger);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn omp_active_session_with_known_metrics_but_no_quota(cx: &mut gpui::TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Omp, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, _w, cx| {
                footer.context(
                    Kind::Omp,
                    monocode_core::accounts::Profile::default(),
                    None,
                    "/projects/mono".into(),
                    Some(42),
                    cx,
                );
                // OMP quota probe returns unavailable error
                footer.cache[index(Kind::Omp)].complete(Err(FetchError {
                    message: "No subscription usage is available for Omp.".into(),
                    unavailable: true,
                }));
                footer.set_session_metrics(
                    Some(TurnMetrics {
                        other_tokens: 0,
                        input_tokens: 1500,
                        output_tokens: 450,
                        cache_read_tokens: 850,
                        cache_write_tokens: 200,
                        kiro_credits: None,
                        cache_hit_percent: Some(85.0),
                    }),
                    Some(monocode_core::context::Usage {
                        estimated: false,
                        used: 2800,
                        window: Some(128_000),
                    }),
                    cx,
                );

                assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Unavailable);
                let (summary, description) = footer.chip_summary(usage::now_ms(), cx);
                assert!(!summary.contains("not connected"));
                assert!(!summary.contains("usage unavailable"));
                assert!(summary.contains("2.8K ctx (2%)"));
                assert!(summary.contains("85% hit"));
                assert!(description.unwrap().contains(Kind::Omp.label()));
            })
            .unwrap();
    }

    #[gpui::test]
    fn stale_quota_distinguished_from_fresh_and_unavailable(cx: &mut gpui::TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Claude, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, _w, cx| {
                let now = usage::now_ms();
                // 1. Fresh snapshot
                footer.cache[index(Kind::Claude)].complete(Ok(Snapshot {
                    windows: vec![usage::Window {
                        used_percent: 25.0,
                        minutes: 300,
                        resets_at: Some(now + 3_600_000),
                    }],
                    updated_at: now,
                    ..Default::default()
                }));
                assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Fresh);
                let (summary, _) = footer.chip_summary(now, cx);
                assert!(!summary.contains("(cached)"));

                // 2. Stale snapshot (>30min old)
                footer.cache[index(Kind::Claude)]
                    .snapshot
                    .as_mut()
                    .unwrap()
                    .updated_at = now - (45 * 60 * 1000);
                assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Stale);
                let (summary, _) = footer.chip_summary(now, cx);
                assert!(summary.contains("(cached)"));

                // 3. Failed refresh keeping snapshot stays stale
                footer.cache[index(Kind::Claude)].complete(Err(FetchError {
                    message: "Offline network timeout".into(),
                    unavailable: false,
                }));
                assert!(footer.cache[index(Kind::Claude)].snapshot.is_some());
                assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Stale);
            })
            .unwrap();
    }

    #[gpui::test]
    fn cache_hit_measured_metrics_and_no_unknown_zeros(cx: &mut gpui::TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Omp, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, _w, cx| {
                footer.context(
                    Kind::Omp,
                    monocode_core::accounts::Profile::default(),
                    None,
                    "/projects/mono".into(),
                    Some(10),
                    cx,
                );
                // Turn with computed cache hit (read=600, input=400 -> 60% hit) and unknown window
                footer.set_session_metrics(
                    Some(TurnMetrics {
                        other_tokens: 0,
                        input_tokens: 400,
                        output_tokens: 150,
                        cache_read_tokens: 600,
                        cache_write_tokens: 0,
                        kiro_credits: None,
                        cache_hit_percent: None,
                    }),
                    Some(monocode_core::context::Usage {
                        estimated: false,
                        used: 1200,
                        window: None,
                    }),
                    cx,
                );

                let (summary, _) = footer.chip_summary(usage::now_ms(), cx);
                assert!(summary.contains("60% hit"));
                assert!(summary.contains("1.2K ctx"));
                assert!(!summary.contains("/ 0"));
                assert!(
                    !summary
                        .split(" · ")
                        .any(|part| part == "0%" || part == "0% hit")
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn responsive_geometry_and_compact_rendering(cx: &mut gpui::TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Claude, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, _w, cx| {
                footer.set_classic(true, cx);
                assert!(footer.classic);
                footer.set_classic(false, cx);
                assert!(!footer.classic);

                footer.set_session_metrics(
                    Some(TurnMetrics {
                        other_tokens: 0,
                        input_tokens: 500,
                        output_tokens: 100,
                        cache_read_tokens: 200,
                        cache_write_tokens: 50,
                        kiro_credits: None,
                        cache_hit_percent: Some(28.0),
                    }),
                    Some(monocode_core::context::Usage {
                        estimated: false,
                        used: 850,
                        window: Some(100_000),
                    }),
                    cx,
                );
                let (summary, description) = footer.chip_summary(usage::now_ms(), cx);
                assert!(summary.contains("850 ctx (1%)"));
                assert!(summary.contains("28% hit"));
                assert!(description.unwrap().contains("Claude"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn switching_session_clearing_old_values(cx: &mut gpui::TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Omp, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |footer, _w, cx| {
                footer.context(
                    Kind::Omp,
                    monocode_core::accounts::Profile::default(),
                    None,
                    "/proj".into(),
                    Some(1),
                    cx,
                );
                footer.set_session_metrics(
                    Some(TurnMetrics {
                        other_tokens: 0,
                        input_tokens: 500,
                        output_tokens: 100,
                        ..Default::default()
                    }),
                    Some(monocode_core::context::Usage {
                        estimated: false,
                        used: 600,
                        window: Some(100_000),
                    }),
                    cx,
                );
                assert!(footer.session_metrics.is_some());
                assert!(footer.session_context.is_some());

                // Switch to session 2
                footer.context(
                    Kind::Omp,
                    monocode_core::accounts::Profile::default(),
                    None,
                    "/proj".into(),
                    Some(2),
                    cx,
                );
                assert!(footer.session_metrics.is_none());
                assert!(footer.session_context.is_none());
                assert_eq!(footer.session, Some(2));
            })
            .unwrap();
    }

    #[gpui::test]
    fn native_quota_cache_is_bound_to_model_environment_account_and_session(
        cx: &mut gpui::TestAppContext,
    ) {
        let footer = cx.new(|cx| UsageFooter::new(Kind::Omp, cx));
        footer.update(cx, |footer, cx| {
            let profile = monocode_core::accounts::Profile::default();
            let mut source = usage::Source {
                agent_dir: Some("/fixture/account-a".into()),
                session_id: Some("native-a".into()),
                ..Default::default()
            };
            footer.context_with_source(
                Kind::Omp,
                profile.clone(),
                Some("anthropic/opus"),
                source.clone(),
                ("/project".into(), Some(1)),
                cx,
            );
            let first = footer.quota_generation;
            let snapshot = || Snapshot {
                windows: vec![usage::Window {
                    used_percent: 40.,
                    minutes: 300,
                    resets_at: None,
                }],
                updated_at: usage::now_ms(),
                ..Default::default()
            };
            assert!(footer.complete_probe(first, index(Kind::Omp), Ok(snapshot()), cx));
            footer.context_with_source(
                Kind::Omp,
                profile.clone(),
                Some("anthropic/opus"),
                source.clone(),
                ("/project".into(), Some(1)),
                cx,
            );
            assert_eq!(footer.quota_generation, first);
            assert!(footer.cache[index(Kind::Omp)].snapshot.is_some());
            // A different model can spend a separate meter within one provider.
            footer.context_with_source(
                Kind::Omp,
                profile.clone(),
                Some("anthropic/sonnet"),
                source.clone(),
                ("/project".into(), Some(1)),
                cx,
            );
            assert!(footer.cache[index(Kind::Omp)].snapshot.is_none());
            assert!(!footer.complete_probe(first, index(Kind::Omp), Ok(snapshot()), cx));
            let second = footer.quota_generation;
            source
                .environment
                .insert("OMP_PROFILE".into(), "work".into());
            footer.context_with_source(
                Kind::Omp,
                profile.clone(),
                Some("anthropic/sonnet"),
                source.clone(),
                ("/project".into(), Some(1)),
                cx,
            );
            assert_ne!(footer.quota_generation, second);
            let third = footer.quota_generation;
            source.session_id = Some("native-b".into());
            source.credential_id = Some(22);
            footer.context_with_source(
                Kind::Omp,
                profile.clone(),
                Some("anthropic/sonnet"),
                source.clone(),
                ("/project".into(), Some(2)),
                cx,
            );
            assert!(!footer.complete_probe(third, index(Kind::Omp), Ok(snapshot()), cx));
            let fourth = footer.quota_generation;
            source.agent_dir = Some("/fixture/account-b".into());
            source.remote = true;
            footer.context_with_source(
                Kind::Omp,
                profile,
                Some("openai-codex/gpt-model"),
                source,
                ("/project".into(), Some(2)),
                cx,
            );
            assert_ne!(footer.quota_generation, fourth);
            assert!(footer.cache[index(Kind::Omp)].snapshot.is_none());
        });
    }

    #[gpui::test]
    fn native_quota_support_errors_and_cached_refresh_are_distinct(cx: &mut gpui::TestAppContext) {
        let footer = cx.new(|cx| UsageFooter::new(Kind::Omp, cx));
        footer.update(cx, |footer, cx| {
            assert_ne!(footer.snapshot_freshness(), SnapshotFreshness::NotSupported);
            footer.cache[index(Kind::Omp)].complete(Err(FetchError {
                message: "Quota reporting not supported for this native provider.".into(),
                unavailable: true,
            }));
            assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::NotSupported);
            footer.cache[index(Kind::Omp)].complete(Err(FetchError {
                message: "Several native accounts are available.".into(),
                unavailable: true,
            }));
            assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Unavailable);
            let generation = footer.quota_generation;
            footer.complete_probe(
                generation,
                index(Kind::Omp),
                Ok(Snapshot {
                    windows: vec![usage::Window {
                        used_percent: 20.,
                        minutes: 300,
                        resets_at: None,
                    }],
                    updated_at: usage::now_ms(),
                    ..Default::default()
                }),
                cx,
            );
            assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Fresh);
            footer.complete_probe(
                generation,
                index(Kind::Omp),
                Err(FetchError {
                    message: "Usage endpoint rate limited.".into(),
                    unavailable: false,
                }),
                cx,
            );
            assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Stale);
            assert!(footer.cache[index(Kind::Omp)].snapshot.is_some());
        });
    }

    #[gpui::test]
    fn kiro_and_cursor_account_quota_are_supported_and_cached(cx: &mut gpui::TestAppContext) {
        for kind in [Kind::Kiro, Kind::Cursor] {
            let footer = cx.new(|cx| UsageFooter::new(kind, cx));
            footer.update(cx, |footer, cx| {
                assert_ne!(footer.snapshot_freshness(), SnapshotFreshness::NotSupported);
                let generation = footer.quota_generation;
                assert!(footer.complete_probe(
                    generation,
                    index(kind),
                    Ok(Snapshot {
                        windows: vec![usage::Window {
                            used_percent: 12.5,
                            minutes: 43200,
                            resets_at: Some(1900000000000)
                        }],
                        native: Some(usage::NativeQuota {
                            provider: kind.id().into(),
                            ..Default::default()
                        }),
                        updated_at: usage::now_ms(),
                        ..Default::default()
                    }),
                    cx
                ));
                assert_eq!(footer.snapshot_freshness(), SnapshotFreshness::Fresh);
                assert_eq!(
                    footer.cache[index(kind)].snapshot.as_ref().unwrap().windows[0].used_percent,
                    12.5
                );
            });
        }
    }
    #[test]
    fn regeneration_countdowns_do_not_promise_a_full_reset() {
        let w = usage::Window {
            used_percent: 80.,
            minutes: 0,
            resets_at: None,
        };
        let detail = usage::WindowDetail {
            label: "Rolling quota".into(),
            resets_at: Some(1800000600000),
            reset_label: Some("regen".into()),
        };
        assert_eq!(
            meter_countdown(&w, Some(&detail), 1800000000000),
            "regen 10m"
        );
        assert_eq!(w.resets_at, None);
    }
}
