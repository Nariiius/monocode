//! Provider limits dashboard: CodexBar's plan-window visibility for every
//! harness Monocode supports. Quota snapshots come from the shared account
//! center; providers without a pollable quota still show local ledger usage.
use crate::theme::*;
use gpui::{
    App, Context, Div, EventEmitter, FocusHandle, Focusable, FontWeight, Render, Role,
    ScrollHandle, Subscription, Window, div, prelude::*, px, rgb,
};
use monocode_core::{
    accounts::{DEFAULT, Identity, supports_accounts},
    context::format_tokens,
    provider::Kind,
    usage::{self, QuotaMeter, Snapshot},
    usage_history::{Ledger, ProviderUsage, UsageFilter, UsagePeriod},
};
use std::path::PathBuf;

/// The local fallback window. Quota windows carry their own periods.
const LOCAL_PERIOD: UsagePeriod = UsagePeriod::Last7Days;

/// Every kind whose quota the account center can poll without a model choice.
/// Pi/Omp are model-scoped, so they are listed with local usage only.
fn probe_supported(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Codex
            | Kind::Claude
            | Kind::ClaudeWeb
            | Kind::Cursor
            | Kind::OpenCode
            | Kind::Devin
            | Kind::Freebuff
            | Kind::Kiro
            | Kind::Antigravity
    )
}

/// Every provider/account row the Limits screen lists, and the phone's
/// `limits.list`. Both read the same snapshots so their numbers agree.
pub(crate) fn limit_rows(
    center: Option<&crate::accounts::Accounts>,
    local: &[ProviderUsage],
) -> Vec<LimitRow> {
    let mut rows = Vec::new();
    for kind in Kind::ALL {
        let accounts: Vec<(String, String)> = center
            .map(|center| {
                center
                    .book
                    .list(kind)
                    .into_iter()
                    .map(|account| (account.id, account.label))
                    .collect()
            })
            .unwrap_or_default();
        let accounts = if accounts.is_empty() {
            vec![(
                DEFAULT.to_owned(),
                if supports_accounts(kind) {
                    "Default account".to_owned()
                } else {
                    "CLI login".to_owned()
                },
            )]
        } else {
            accounts
        };
        for (id, account) in accounts {
            let cached = center.and_then(|center| {
                let key = crate::accounts::Key::new(kind, center.profile(&id), None);
                center.usage.get(&key)
            });
            rows.push(LimitRow {
                kind,
                account_id: id.clone(),
                account,
                snapshot: cached.and_then(|cached| cached.snapshot.clone()),
                fetching: cached.is_some_and(|cached| cached.fetching),
                error: cached.and_then(|cached| cached.error.as_ref().map(|e| e.message.clone())),
                identity: center
                    .and_then(|center| center.identities.get(&(kind, id.clone())).cloned())
                    .or_else(|| {
                        cached.and_then(|cached| {
                            cached.snapshot.as_ref().and_then(|s| s.identity.clone())
                        })
                    }),
                local: local_usage(local, kind),
            });
        }
    }
    rows
}

/// Receipt provider names used by live transports and imported histories.
fn local_providers(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Codex => &["codex", "openai"],
        Kind::Claude | Kind::ClaudeWeb => &["claude", "anthropic"],
        Kind::QwenWeb => &["qwen-web", "qwen"],
        Kind::Cursor => &["cursor"],
        Kind::Grok => &["grok", "xai"],
        Kind::OpenCode => &["opencode"],
        Kind::Antigravity => &["antigravity", "agy"],
        Kind::Pi => &["pi"],
        Kind::Omp => &["omp"],
        Kind::Fx => &["fx"],
        Kind::Hermes => &["hermes"],
        Kind::Devin => &["devin"],
        Kind::Freebuff => &["freebuff", "codebuff", "manicode"],
        Kind::Kiro => &["kiro", "aws", "amazon"],
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct LocalUsage {
    pub(crate) tokens: u64,
    pub(crate) cost: Option<f64>,
    pub(crate) requests: u64,
}

pub(crate) fn local_usage(providers: &[ProviderUsage], kind: Kind) -> LocalUsage {
    let names = local_providers(kind);
    let mut local = LocalUsage::default();
    for row in providers
        .iter()
        .filter(|row| names.contains(&row.provider.as_str()))
    {
        local.tokens += row.total_tokens;
        local.requests += row.receipt_count;
        if let Some(cost) = row.cost_usd {
            local.cost = Some(local.cost.unwrap_or_default() + cost);
        }
    }
    local
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Ready,
    Low,
    Exhausted,
    Checking,
    Unavailable,
    Unsupported,
}

impl Tone {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Low => "Low",
            Self::Exhausted => "Exhausted",
            Self::Checking => "Checking",
            Self::Unavailable => "Unavailable",
            Self::Unsupported => "No quota",
        }
    }
    fn color(self) -> gpui::Hsla {
        match self {
            Self::Ready => rgb(0x34d399).into(),
            Self::Low => rgb(0xfbbf24).into(),
            Self::Exhausted => rgb(0xf87171).into(),
            Self::Checking | Self::Unavailable | Self::Unsupported => content(0.3),
        }
    }
}

#[derive(Clone)]
pub(crate) struct LimitRow {
    pub(crate) kind: Kind,
    /// The account's ID, as the book stores it.
    pub(crate) account_id: String,
    /// The account's display label.
    pub(crate) account: String,
    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) fetching: bool,
    pub(crate) error: Option<String>,
    pub(crate) identity: Option<Identity>,
    pub(crate) local: LocalUsage,
}

impl LimitRow {
    /// A row for tests and the phone's mapping, without a live account center.
    #[cfg(test)]
    pub(crate) fn preview(
        kind: Kind,
        account: &str,
        snapshot: Option<Snapshot>,
        fetching: bool,
        error: Option<&str>,
    ) -> Self {
        Self {
            kind,
            account_id: DEFAULT.into(),
            account: account.into(),
            snapshot,
            fetching,
            error: error.map(str::to_owned),
            identity: None,
            local: LocalUsage::default(),
        }
    }

    pub(crate) fn tone(&self, now: i64) -> Tone {
        if let Some(snapshot) = &self.snapshot {
            return match snapshot.headroom(now) {
                Some(headroom) if headroom <= 0. => Tone::Exhausted,
                Some(headroom) if headroom <= 20. => Tone::Low,
                Some(_) => Tone::Ready,
                None => Tone::Unsupported,
            };
        }
        if self.fetching {
            Tone::Checking
        } else if self.error.is_some() {
            Tone::Unavailable
        } else if probe_supported(self.kind) {
            Tone::Checking
        } else {
            Tone::Unsupported
        }
    }
}

pub(crate) struct LimitsDashboardView {
    focus_handle: FocusHandle,
    history_path: Option<PathBuf>,
    project: String,
    sources: usize,
    local: Vec<ProviderUsage>,
    loading: bool,
    refreshing: bool,
    generation: u64,
    scroll: ScrollHandle,
    selected_providers: Option<std::collections::HashSet<Kind>>,
    provider_picker_open: bool,
    provider_anchor: crate::popover::AnchorSlot,
    board_anchor: crate::popover::AnchorSlot,
    list_view: bool,
    compact: bool,
    _subscriptions: Vec<Subscription>,
    #[cfg(test)]
    preview_rows: Vec<LimitRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Close,
}

impl EventEmitter<Event> for LimitsDashboardView {}

impl Focusable for LimitsDashboardView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl LimitsDashboardView {
    pub(crate) fn new(
        history_path: Option<PathBuf>,
        project: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            history_path,
            project,
            sources: 0,
            local: Vec::new(),
            loading: false,
            refreshing: false,
            generation: 0,
            scroll: ScrollHandle::new(),
            selected_providers: None,
            provider_picker_open: false,
            provider_anchor: Default::default(),
            board_anchor: Default::default(),
            list_view: false,
            compact: false,
            _subscriptions: Vec::new(),
            #[cfg(test)]
            preview_rows: Vec::new(),
        };
        if let Some(center) = crate::accounts::get(cx) {
            this._subscriptions
                .push(cx.observe(&center, |_, _, cx| cx.notify()));
        }
        this.refresh(cx);
        this
    }

    pub(crate) fn set_history_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.history_path.as_ref() != Some(&path) {
            self.history_path = Some(path);
            self.refresh(cx);
        }
    }

    pub(crate) fn set_project(&mut self, project: String, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            cx.notify();
        }
    }

    pub(crate) fn set_sources(
        &mut self,
        sources: Vec<monocode_core::session_discovery::Source>,
        cx: &mut Context<Self>,
    ) {
        if self.sources != sources.len() {
            self.sources = sources.len();
            cx.notify();
        }
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_quotas(false, cx);
        self.load_local(cx);
    }

    /// Poll every provider the account center can reach. The center deduplicates
    /// probes and backs off providers it already knows are unavailable.
    fn refresh_quotas(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(center) = crate::accounts::get(cx) else {
            return;
        };
        self.refreshing = true;
        center.update(cx, |center, cx| {
            for kind in Kind::ALL.into_iter().filter(|kind| probe_supported(*kind)) {
                let accounts: Vec<String> = if supports_accounts(kind) {
                    center
                        .book
                        .list(kind)
                        .into_iter()
                        .map(|account| account.id)
                        .collect()
                } else {
                    vec![DEFAULT.into()]
                };
                for id in accounts {
                    let key = crate::accounts::Key::new(kind, center.profile(&id), None);
                    center.refresh_visible(key, force, cx);
                }
            }
        });
        self.refreshing = false;
        cx.notify();
    }

    fn load_local(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.history_path.clone() else {
            self.local.clear();
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.loading = true;
        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(path).ok()?;
            let filter = UsageFilter::new().period(LOCAL_PERIOD);
            ledger.query_providers(&filter).ok()
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                this.local = result.unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
    }

    fn rows(&self, cx: &App) -> Vec<LimitRow> {
        #[cfg(test)]
        if !self.preview_rows.is_empty() {
            return self.preview_rows.clone();
        }
        let center = crate::accounts::get(cx);
        let center = center.as_ref().map(|center| center.read(cx));
        limit_rows(center, &self.local)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        div()
            .px_5()
            .pt_5()
            .pb_4()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .rounded_lg()
                    .bg(content(0.04))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("gauge", 17.)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(content(0.9))
                            .child("Provider limits"),
                    )
                    .child(
                        div()
                            .mt_1()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child("All your accounts, in one place"),
                    ),
            )
            .child(
                div()
                    .id("limits-refresh-all")
                    .role(Role::Button)
                    .aria_label("Refresh all provider limits")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(content(0.08))
                    .hover(|style| style.bg(content(0.06)))
                    .text_size(px(11.))
                    .text_color(content(0.65))
                    .child(icon("refresh-cw", 12.))
                    .child("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_quotas(true, cx))),
            )
            .child(
                div()
                    .id("close-limits-btn")
                    .role(Role::Button)
                    .aria_label("Close provider limits")
                    .cursor_pointer()
                    .p_1()
                    .rounded_md()
                    .hover(|style| style.bg(content(0.06)))
                    .child(icon("close", 13.))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
            )
    }

    fn provider_selected(&self, kind: Kind) -> bool {
        self.selected_providers
            .as_ref()
            .is_none_or(|selected| selected.contains(&kind))
    }

    fn toggle_provider(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let selected = self
            .selected_providers
            .get_or_insert_with(|| Kind::ALL.into_iter().collect());
        if !selected.remove(&kind) {
            selected.insert(kind);
        }
        if selected.len() == Kind::ALL.len() {
            self.selected_providers = None;
        }
        self.scroll.scroll_to_top_of_item(0);
        cx.notify();
    }

    fn provider_label(&self) -> String {
        match &self.selected_providers {
            None => "All providers".into(),
            Some(selected) if selected.is_empty() => "Choose providers".into(),
            Some(selected) if selected.len() == 1 => selected.iter().next().unwrap().label().into(),
            Some(selected) => format!("{} providers", selected.len()),
        }
    }

    fn render_controls(&self, cx: &mut Context<Self>) -> Div {
        let mut controls = div()
            .px_5()
            .pb_4()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("limits-provider-picker")
                    .debug_selector(|| "limits-provider-picker".into())
                    .role(Role::Button)
                    .aria_label(format!("Providers: {}", self.provider_label()))
                    .aria_expanded(self.provider_picker_open)
                    .cursor_pointer()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(content(if self.provider_picker_open { 0.25 } else { 0.1 }))
                    .bg(content(0.03))
                    .hover(|style| style.bg(content(0.07)))
                    .text_size(px(11.))
                    .text_color(content(0.75))
                    .child(icon("filter", 12.))
                    .child(self.provider_label())
                    .child(icon("chevron-down", 11.))
                    .child(self.provider_anchor.probe())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.provider_picker_open = !this.provider_picker_open;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .p(px(3.))
                    .gap(px(2.))
                    .rounded_md()
                    .bg(content(0.035))
                    .children(
                        [(false, "Grid", "dashboard"), (true, "List", "queue-list")]
                            .into_iter()
                            .map(|(list, label, glyph)| {
                                div()
                                    .id(if list {
                                        "limits-view-list"
                                    } else {
                                        "limits-view-grid"
                                    })
                                    .debug_selector(move || {
                                        if list {
                                            "limits-view-list".into()
                                        } else {
                                            "limits-view-grid".into()
                                        }
                                    })
                                    .role(Role::Button)
                                    .aria_label(format!("{label} view"))
                                    .aria_selected(self.list_view == list)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .py(px(4.))
                                    .rounded_md()
                                    .bg(content(if self.list_view == list { 0.09 } else { 0. }))
                                    .text_size(px(10.))
                                    .text_color(content(if self.list_view == list {
                                        0.85
                                    } else {
                                        0.4
                                    }))
                                    .child(icon(glyph, 12.))
                                    .child(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.list_view = list;
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .id("limits-density")
                    .debug_selector(|| "limits-density".into())
                    .role(Role::Button)
                    .aria_label(if self.compact {
                        "Use comfortable spacing"
                    } else {
                        "Use compact spacing"
                    })
                    .cursor_pointer()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(content(0.08))
                    .text_size(px(10.))
                    .text_color(content(0.55))
                    .child(if self.compact {
                        "Compact"
                    } else {
                        "Comfortable"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.compact = !this.compact;
                        cx.notify();
                    })),
            );
        if self.provider_picker_open {
            let entity = cx.entity().downgrade();
            let panel = div()
                .text_color(content(0.8))
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .text_size(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.4))
                                .child("SHOW PROVIDERS"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .child(
                                    div()
                                        .id("limits-select-all")
                                        .role(Role::Button)
                                        .aria_label("Select all providers")
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(content(0.7))
                                        .child("All")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_providers = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("limits-select-none")
                                        .role(Role::Button)
                                        .aria_label("Clear provider selection")
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(content(0.5))
                                        .child("None")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_providers = Some(Default::default());
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("limits-provider-options")
                        .max_h(px(340.))
                        .overflow_y_scroll()
                        .children(Kind::ALL.into_iter().map(|kind| {
                            let selected = self.provider_selected(kind);
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "limits-provider-{}",
                                    kind.id()
                                )))
                                .debug_selector(move || format!("limits-provider-{}", kind.id()))
                                .role(Role::Button)
                                .aria_label(format!(
                                    "{} {}",
                                    if selected { "Hide" } else { "Show" },
                                    kind.label()
                                ))
                                .aria_selected(selected)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_2()
                                .py_2()
                                .rounded_md()
                                .hover(|style| style.bg(content(0.06)))
                                .child(provider_icon(kind.id(), 14.))
                                .child(div().flex_1().text_color(content(0.8)).child(kind.label()))
                                .child(
                                    icon(if selected { "check" } else { "plus" }, 12.)
                                        .text_color(content(if selected { 0.75 } else { 0.2 })),
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_provider(kind, cx)
                                    }),
                                )
                        })),
                );
            controls = controls.child(
                crate::popover::popover(
                    "limits-provider-popover",
                    crate::popover::Anchor::Slot(self.provider_anchor.clone()),
                )
                .width(250.)
                .ignore(self.provider_anchor.clone())
                .on_dismiss(move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.provider_picker_open = false;
                        cx.notify();
                    });
                })
                .child(panel),
            );
        }
        controls
    }

    fn render_summary(&self, rows: &[LimitRow], now: i64) -> Div {
        let count = |tone: Tone| rows.iter().filter(|row| row.tone(now) == tone).count();
        let pills = [
            (Tone::Checking, count(Tone::Checking)),
            (Tone::Exhausted, count(Tone::Exhausted)),
            (Tone::Low, count(Tone::Low)),
            (Tone::Ready, count(Tone::Ready)),
            (Tone::Unavailable, count(Tone::Unavailable)),
            (Tone::Unsupported, count(Tone::Unsupported)),
        ];
        div()
            .px_5()
            .py_3()
            .border_b_1()
            .border_color(content(0.05))
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .children(pills.into_iter().filter(|(_, n)| *n > 0).map(|(tone, n)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px_2()
                    .py(px(2.))
                    .rounded_md()
                    .bg(content(0.04))
                    .text_size(px(10.))
                    .text_color(content(0.55))
                    .child(div().size(px(6.)).rounded_full().bg(tone.color()))
                    .child(format!("{n} {}", tone.label().to_lowercase()))
            }))
            .child(
                div()
                    .ml_auto()
                    .text_size(px(10.))
                    .text_color(content(0.35))
                    .child(if self.sources > 0 {
                        format!(
                            "{} local · {} sources imported",
                            LOCAL_PERIOD.label(),
                            self.sources
                        )
                    } else {
                        format!("{} local usage", LOCAL_PERIOD.label())
                    }),
            )
    }

    fn account_line(&self, row: &LimitRow) -> String {
        let mut line = row.account.clone();
        if let Some(identity) = &row.identity {
            if let Some(plan) = identity.plan.as_ref().filter(|plan| !plan.is_empty()) {
                line.push_str(" · ");
                line.push_str(plan);
            }
            if let Some(org) = identity
                .organization
                .as_ref()
                .filter(|org| !org.is_empty())
                .filter(|org| identity.plan.as_deref() != Some(org.as_str()))
            {
                line.push_str(" · ");
                line.push_str(org);
            }
        }
        line
    }

    fn render_card(&self, row: &LimitRow, now: i64, width: f32) -> Div {
        let tone = row.tone(now);
        let mut lines: Vec<Div> = Vec::new();
        if let Some(snapshot) = &row.snapshot {
            if !snapshot.windows.is_empty() {
                lines.extend(
                    snapshot
                        .windows
                        .iter()
                        .take(6)
                        .map(|window| window_row(window, now)),
                );
            } else if let Some(native) = &snapshot.native {
                lines.extend(
                    native
                        .meters
                        .iter()
                        .take(6)
                        .map(|meter| meter_row(meter, now)),
                );
            }
            if let Some(balance) = snapshot.extra_usage_balance {
                lines.push(
                    div()
                        .rounded_md()
                        .bg(content(0.04))
                        .px_2()
                        .py(px(4.))
                        .text_size(px(10.))
                        .text_color(content(0.65))
                        .child(format!("Credit balance · ${balance:.2}")),
                );
            }
            if let Some(count) = snapshot
                .reset_credits
                .as_ref()
                .map(|credits| credits.available_count)
                .filter(|count| *count > 0)
            {
                lines.push(
                    div()
                        .text_size(px(10.))
                        .text_color(content(0.5))
                        .child(format!(
                            "{count} usage reset{} available",
                            if count == 1 { "" } else { "s" }
                        )),
                );
            }
            let updated = now.saturating_sub(snapshot.updated_at);
            if snapshot.updated_at > 0 {
                lines.push(div().text_size(px(10.)).text_color(content(0.3)).child(
                    if updated < 60_000 {
                        "Updated just now".to_owned()
                    } else {
                        format!("Updated {} ago", usage::duration(updated))
                    },
                ));
            }
        } else if let Some(error) = &row.error {
            lines.push(
                div()
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .text_color(content(0.45))
                    .child(error.chars().take(220).collect::<String>()),
            );
        } else {
            lines.push(
                div()
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .text_color(content(0.4))
                    .child(match row.kind {
                        Kind::Pi | Kind::Omp => {
                            "Quota is model-scoped for this harness; open a chat to see its meters."
                        }
                        _ if !probe_supported(row.kind) => {
                            "No account quota API for this provider. Local usage is below."
                        }
                        _ => "No quota snapshot yet.",
                    }),
            );
        }

        let local = row.local;
        let local_text = if local.requests == 0 {
            "No local usage".to_owned()
        } else {
            let mut text = format!("{} tokens", format_tokens(local.tokens));
            if let Some(cost) = local.cost {
                text.push_str(&format!(" · ${cost:.2}"));
            }
            text.push_str(&format!(
                " · {} request{}",
                local.requests,
                if local.requests == 1 { "" } else { "s" }
            ));
            text
        };

        div()
            .w(px(width))
            .flex_shrink_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(if self.compact { 12. } else { 16. }))
            .rounded_lg()
            .bg(content(0.025))
            .border_1()
            .border_color(content(0.06))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .size(px(26.))
                            .flex_shrink_0()
                            .rounded_md()
                            .bg(content(0.06))
                            .border_1()
                            .border_color(content(0.07))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(provider_icon(row.kind.id(), 15.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(content(0.92))
                                    .truncate()
                                    .child(row.kind.label()),
                            )
                            .child(
                                div()
                                    .mt(px(1.))
                                    .text_size(px(10.))
                                    .text_color(content(0.4))
                                    .truncate()
                                    .child(self.account_line(row)),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(10.))
                            .text_color(if tone == Tone::Unavailable {
                                content(0.35)
                            } else {
                                tone.color()
                            })
                            .child(div().size(px(6.)).rounded_full().bg(tone.color()))
                            .child(tone.label()),
                    ),
            )
            .children(lines)
            .child(
                div()
                    .border_t_1()
                    .border_color(content(0.05))
                    .pt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.3))
                            .child(format!("{} provider total", LOCAL_PERIOD.label())),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.55))
                            .truncate()
                            .child(local_text),
                    ),
            )
    }
}

fn window_row(window: &usage::Window, now: i64) -> Div {
    let reset_due = window.resets_at.is_some_and(|at| at <= now);
    let used = if reset_due {
        0.
    } else {
        window.used_percent.clamp(0., 100.)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .text_size(px(10.))
                .child(div().text_color(content(0.55)).child(window.label()))
                .child(
                    div()
                        .text_color(content(0.75))
                        .child(format!("{used:.0}% used")),
                ),
        )
        .child(
            div()
                .h(px(4.))
                .rounded_full()
                .bg(content(0.08))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(used as f32 / 100.))
                        .rounded_full()
                        .bg(crate::accounts::ui::bar_color(used)),
                ),
        )
        .child(
            div()
                .text_size(px(10.))
                .text_color(content(0.32))
                .child(window.reset_label(now)),
        )
}

fn meter_row(meter: &QuotaMeter, now: i64) -> Div {
    let percent = meter
        .window
        .as_ref()
        .map(|window| window.used_percent)
        .or_else(|| match (meter.used, meter.limit) {
            (Some(used), Some(limit)) if limit > 0. => Some(used / limit * 100.),
            _ => None,
        })
        .map(|percent| percent.clamp(0., 100.));
    let reset = meter
        .resets_at
        .map(|at| {
            if at <= now {
                "Resets now".to_owned()
            } else {
                format!("Resets in {}", usage::duration(at - now))
            }
        })
        .or_else(|| meter.reset_label.clone());
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .gap_2()
                .text_size(px(10.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(content(0.55))
                        .child(meter.label.clone()),
                )
                .child(
                    div().flex_shrink_0().text_color(content(0.75)).child(
                        match (meter.used, meter.limit) {
                            (Some(used), Some(limit)) => format!(
                                "{:.0}/{:.0} {}",
                                used,
                                limit,
                                if meter.unit.is_empty() {
                                    "used"
                                } else {
                                    meter.unit.as_str()
                                }
                            ),
                            _ => percent
                                .map(|percent| format!("{percent:.0}% used"))
                                .unwrap_or_else(|| "Reported".into()),
                        },
                    ),
                ),
        )
        .child(
            div()
                .h(px(4.))
                .rounded_full()
                .bg(content(0.08))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(percent.unwrap_or(0.) as f32 / 100.))
                        .rounded_full()
                        .bg(crate::accounts::ui::bar_color(percent.unwrap_or(0.))),
                ),
        )
        .children(reset.map(|reset| {
            div()
                .text_size(px(10.))
                .text_color(content(0.32))
                .child(reset)
        }))
}

fn board_card_width(available: f32, compact: bool, list: bool) -> f32 {
    let width = (available - 40.).max(1.);
    if list {
        return width;
    }
    let minimum = if compact { 260. } else { 340. };
    let columns = ((width + 12.) / (minimum + 12.)).floor().max(1.);
    ((width - (columns - 1.) * 12.) / columns).floor()
}

impl LimitsDashboardView {
    fn render_list_row(&self, row: &LimitRow, now: i64, width: f32) -> Div {
        let tone = row.tone(now);
        let mut details = div().flex_1().min_w(px(180.)).flex().flex_col().gap_2();
        if let Some(snapshot) = &row.snapshot {
            if !snapshot.windows.is_empty() {
                details = details.children(
                    snapshot
                        .windows
                        .iter()
                        .take(6)
                        .map(|window| window_row(window, now)),
                );
            } else if let Some(native) = &snapshot.native {
                details = details.children(
                    native
                        .meters
                        .iter()
                        .take(6)
                        .map(|meter| meter_row(meter, now)),
                );
            }
            if snapshot.windows.is_empty()
                && snapshot
                    .native
                    .as_ref()
                    .is_none_or(|native| native.meters.is_empty())
            {
                details = details.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.35))
                        .child("No quota reported"),
                );
            }
        } else {
            details = details.child(
                div().text_size(px(11.)).text_color(content(0.4)).child(
                    row.error
                        .as_deref()
                        .map(|error| error.chars().take(180).collect::<String>())
                        .unwrap_or_else(|| {
                            if row.fetching {
                                "Checking limits…"
                            } else {
                                "No quota reported"
                            }
                            .into()
                        }),
                ),
            );
        }
        div()
            .w(px(width))
            .min_w_0()
            .p(px(if self.compact { 12. } else { 18. }))
            .rounded_lg()
            .border_1()
            .border_color(content(0.07))
            .bg(content(0.02))
            .flex()
            .flex_wrap()
            .items_start()
            .gap_4()
            .child(
                div()
                    .w(px(if width < 620. {
                        (width - 36.).max(0.)
                    } else {
                        210.
                    }))
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(provider_icon(row.kind.id(), 18.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(content(0.85))
                                    .child(row.kind.label()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .truncate()
                                    .text_color(content(0.45))
                                    .child(self.account_line(row)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(tone.color())
                                    .child(tone.label()),
                            ),
                    ),
            )
            .child(details)
    }
}

impl Render for LimitsDashboardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = usage::now_ms();
        let rows: Vec<_> = self
            .rows(cx)
            .into_iter()
            .filter(|row| self.provider_selected(row.kind))
            .collect();
        let available = self.board_anchor.get().map_or(
            f32::from(window.viewport_size().width).min(1240.),
            |bounds| f32::from(bounds.size.width),
        );
        let width = board_card_width(available, self.compact, self.list_view);
        let anchor = self.board_anchor.clone();
        let entity = cx.entity().downgrade();
        let mut board = div()
            .id("limits-board")
            .relative()
            .w_full()
            .max_w(px(1240.))
            .mx_auto()
            .px_5()
            .py_4()
            .flex()
            .flex_wrap()
            .content_start()
            .gap_3()
            .child(
                gpui::canvas(
                    move |bounds, _, cx| {
                        if anchor.get() != Some(bounds) {
                            anchor.set(Some(bounds));
                            let _ = entity.update(cx, |_, cx| cx.notify());
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        if rows.is_empty() {
            board = board.child(
                div()
                    .w_full()
                    .py_12()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(icon("gauge", 24.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(content(0.7))
                            .child("Choose providers to show their limits"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child("Every account for each selected provider appears here."),
                    )
                    .child(
                        div()
                            .id("limits-empty-select")
                            .role(Role::Button)
                            .aria_label("Choose providers")
                            .cursor_pointer()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(content(0.07))
                            .text_size(px(12.))
                            .child("Choose providers")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.provider_picker_open = true;
                                cx.notify();
                            })),
                    ),
            );
        } else {
            board = board.children(rows.iter().enumerate().map(|(index, row)| {
                div()
                    .id(gpui::SharedString::from(format!("limits-account-{index}")))
                    .debug_selector(move || format!("limits-account-{index}"))
                    .child(if self.list_view {
                        self.render_list_row(row, now, width)
                    } else {
                        self.render_card(row, now, width)
                    })
            }));
        }
        div()
            .id("limits-dashboard-view")
            .key_context("LimitsDashboard")
            .track_focus(&self.focus_handle)
            .w_full()
            .h_full()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.8))
            .child(self.render_header(cx))
            .child(self.render_controls(cx))
            .child(self.render_summary(&rows, now))
            .child(
                div()
                    .id("limits-dashboard-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(board),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_rows() -> Vec<LimitRow> {
        [
            (Kind::Codex, "Personal", 28.),
            (Kind::Codex, "Work", 91.),
            (Kind::Claude, "Personal", 54.),
            (Kind::Kiro, "Workspace", 8.),
            (Kind::Pi, "Local", 0.),
        ]
        .into_iter()
        .map(|(kind, label, used)| LimitRow {
            kind,
            account_id: DEFAULT.into(),
            account: label.into(),
            fetching: false,
            error: None,
            identity: None,
            snapshot: (kind != Kind::Pi).then(|| Snapshot {
                windows: vec![
                    usage::Window {
                        used_percent: used,
                        minutes: 300,
                        resets_at: Some(usage::now_ms() + 7_200_000),
                    },
                    usage::Window {
                        used_percent: used / 2.,
                        minutes: 10080,
                        resets_at: Some(usage::now_ms() + 86_400_000),
                    },
                ],
                updated_at: usage::now_ms(),
                ..Default::default()
            }),
            local: LocalUsage {
                tokens: 142_800,
                requests: 18,
                cost: Some(2.34),
            },
        })
        .collect()
    }

    #[test]
    fn card_sizing_fills_even_columns_and_never_exceeds_the_viewport() {
        for available in [280., 360., 480., 768., 1100., 1240.] {
            for compact in [true, false] {
                let width = board_card_width(available, compact, false);
                assert!(width <= available - 40. && width > 0.);
                let columns = ((available - 40. + 12.) / (width + 12.)).round();
                assert!(
                    (columns * width + (columns - 1.) * 12. - (available - 40.)).abs() < columns
                );
                assert_eq!(board_card_width(available, compact, true), available - 40.);
            }
        }
    }

    #[gpui::test]
    fn board_grid_uses_available_columns_and_controls_change_the_view(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let prefs = crate::settings::Preferences::default();
            crate::theme::configure(&prefs, false);
            cx.set_global(prefs);
            cx.set_reduce_motion(true);
        });
        let window = cx.update(|cx| {
            cx.open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        gpui::point(px(0.), px(0.)),
                        gpui::size(px(1100.), px(740.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = LimitsDashboardView::new(None, String::new(), cx);
                        view.preview_rows = fixture_rows();
                        view
                    })
                },
            )
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        for _ in 0..3 {
            visual.refresh().unwrap();
            visual.run_until_parked();
        }
        let first = visual.debug_bounds("limits-account-0").unwrap();
        let third = visual.debug_bounds("limits-account-2").unwrap();
        assert_eq!(
            first.top(),
            third.top(),
            "three cards should fit across: first={first:?}, third={third:?}"
        );
        assert!(third.right() <= px(1080.));
        let picker = visual.debug_bounds("limits-provider-picker").unwrap();
        visual.simulate_click(picker.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| assert!(view.provider_picker_open))
            .unwrap();
        let claude = visual.debug_bounds("limits-provider-claude").unwrap();
        visual.simulate_click(claude.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| {
                assert!(
                    view.provider_picker_open,
                    "Multiple choices keep the picker open"
                );
                assert!(!view.provider_selected(Kind::Claude));
                assert!(view.provider_selected(Kind::Codex));
            })
            .unwrap();
        visual.simulate_click(picker.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| assert!(!view.provider_picker_open))
            .unwrap();
        let list = visual.debug_bounds("limits-view-list").unwrap();
        visual.simulate_click(list.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| assert!(view.list_view))
            .unwrap();
        let density = visual.debug_bounds("limits-density").unwrap();
        visual.simulate_click(density.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        window
            .update(visual, |view, _, _| assert!(view.compact))
            .unwrap();
    }

    #[gpui::test]
    fn provider_picker_supports_multiple_providers_and_keeps_all_accounts(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let view = cx.new(|cx| LimitsDashboardView::new(None, String::new(), cx));
            view.update(cx, |view, cx| {
                view.preview_rows = fixture_rows();
                view.selected_providers = Some(Default::default());
                view.toggle_provider(Kind::Codex, cx);
                view.toggle_provider(Kind::Claude, cx);
                let visible: Vec<_> = view
                    .rows(cx)
                    .into_iter()
                    .filter(|row| view.provider_selected(row.kind))
                    .collect();
                assert_eq!(visible.len(), 3);
                assert_eq!(
                    visible.iter().filter(|row| row.kind == Kind::Codex).count(),
                    2
                );
                assert!(!view.provider_selected(Kind::Kiro));
                assert_eq!(view.provider_label(), "2 providers");
                view.toggle_provider(Kind::Claude, cx);
                assert_eq!(view.provider_label(), "Codex");
                view.toggle_provider(Kind::Codex, cx);
                assert_eq!(view.provider_label(), "Choose providers");
                view.selected_providers = None;
                assert!(
                    Kind::ALL
                        .into_iter()
                        .all(|kind| view.provider_selected(kind))
                );
            });
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opt-in offscreen Metal snapshots"]
    fn capture_limits_layouts() {
        use gpui::AppContext;
        for (width, name, list, compact, picker) in [
            (1100., "limits-wide-grid", false, false, false),
            (480., "limits-narrow-grid", false, true, false),
            (1100., "limits-wide-list", true, false, false),
            (480., "limits-narrow-list", true, true, false),
            (480., "limits-provider-picker", false, true, true),
        ] {
            let mut cx = crate::ui_test::context();
            let window = cx
                .open_window(gpui::size(px(width), px(740.)), |_, cx| {
                    cx.new(|cx| {
                        let mut view = LimitsDashboardView::new(None, String::new(), cx);
                        view.preview_rows = fixture_rows();
                        view.list_view = list;
                        view.compact = compact;
                        view.provider_picker_open = picker;
                        view
                    })
                })
                .unwrap();
            crate::ui_test::capture(&mut cx, window.into(), name);
        }
    }

    #[test]
    fn every_supported_provider_has_a_row_and_local_alias() {
        for kind in Kind::ALL {
            assert!(!local_providers(kind).is_empty(), "{}", kind.id());
        }
    }

    #[test]
    fn quota_polling_covers_the_transport_backed_providers() {
        for kind in [
            Kind::Codex,
            Kind::Claude,
            Kind::ClaudeWeb,
            Kind::Cursor,
            Kind::OpenCode,
            Kind::Devin,
            Kind::Freebuff,
            Kind::Kiro,
            Kind::Antigravity,
        ] {
            assert!(probe_supported(kind), "{}", kind.id());
        }
        for kind in [
            Kind::Pi,
            Kind::Omp,
            Kind::Grok,
            Kind::Fx,
            Kind::Hermes,
            Kind::QwenWeb,
        ] {
            assert!(!probe_supported(kind), "{}", kind.id());
        }
    }

    #[test]
    fn local_usage_aggregates_aliases_and_costs() {
        let rows = vec![
            ProviderUsage {
                provider: "codex".into(),
                total_tokens: 10,
                receipt_count: 1,
                cost_usd: Some(0.5),
                ..Default::default()
            },
            ProviderUsage {
                provider: "openai".into(),
                total_tokens: 5,
                receipt_count: 2,
                cost_usd: Some(0.25),
                ..Default::default()
            },
            ProviderUsage {
                provider: "claude".into(),
                total_tokens: 99,
                ..Default::default()
            },
        ];
        let local = local_usage(&rows, Kind::Codex);
        assert_eq!(local.tokens, 15);
        assert_eq!(local.requests, 3);
        assert_eq!(local.cost, Some(0.75));
    }

    #[test]
    fn unsupported_tone_when_a_snapshot_has_no_windows_or_meters() {
        let row = LimitRow {
            kind: Kind::Grok,
            account_id: DEFAULT.into(),
            account: "CLI login".into(),
            snapshot: Some(Snapshot::default()),
            fetching: false,
            error: None,
            identity: None,
            local: LocalUsage::default(),
        };
        assert_eq!(row.tone(0), Tone::Unsupported);
    }
}
