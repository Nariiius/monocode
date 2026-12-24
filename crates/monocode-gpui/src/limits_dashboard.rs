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
use std::{collections::HashSet, path::PathBuf};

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
            | Kind::Kiro
            | Kind::Antigravity
    )
}

/// Every provider/account row the Limits screen lists, and the phone's
/// `limits.list`. Both read the same snapshots so their numbers agree.
pub(crate) fn limit_rows(
    center: Option<&crate::accounts::Accounts>,
    local: &[ProviderUsage],
    history: &[ProviderUsage],
) -> Vec<LimitRow> {
    let mut rows = Vec::new();
    for kind in Kind::ALL {
        let seen = has_usage(history, kind) || has_usage(local, kind);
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
            let identity = center
                .and_then(|center| center.identities.get(&(kind, id.clone())).cloned())
                .or_else(|| cached.and_then(|cached| cached.snapshot.as_ref()?.identity.clone()));
            if identity.is_none()
                && !cached.is_some_and(|cached| cached.snapshot.is_some())
                && !(id == DEFAULT && seen)
            {
                continue;
            }
            rows.push(LimitRow {
                kind,
                account_id: id.clone(),
                account,
                snapshot: cached.and_then(|cached| cached.snapshot.clone()),
                fetching: cached.is_some_and(|cached| cached.fetching),
                error: cached.and_then(|cached| cached.error.as_ref().map(|e| e.message.clone())),
                identity,
                local: local_usage(local, kind),
            });
        }
    }
    rows
}

pub(crate) fn has_usage(history: &[ProviderUsage], kind: Kind) -> bool {
    history.iter().any(|row| {
        let matches = if kind == Kind::ClaudeWeb {
            row.provider == kind.id()
        } else {
            local_providers(kind).contains(&row.provider.as_str())
        };
        matches && (row.receipt_count > 0 || row.total_tokens > 0)
    })
}

/// Receipt provider names used by live transports and imported histories.
fn local_providers(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Codex => &["codex", "openai"],
        Kind::Claude | Kind::ClaudeWeb => &["claude", "anthropic"],
        Kind::Cursor => &["cursor"],
        Kind::Grok => &["grok", "xai"],
        Kind::OpenCode => &["opencode"],
        Kind::Antigravity => &["antigravity", "agy"],
        Kind::Pi => &["pi"],
        Kind::Omp => &["omp"],
        Kind::Fx => &["fx"],
        Kind::Hermes => &["hermes"],
        Kind::Devin => &["devin"],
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
            Self::Low => rgb(if is_light() { 0x855300 } else { 0xf9c562 }).into(),
            Self::Exhausted => rgb(if is_light() { 0xb6282e } else { 0xff8c8c }).into(),
            Self::Ready => accent_color(),
            Self::Checking | Self::Unavailable | Self::Unsupported => content(0.68),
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
            let remaining = snapshot.headroom(now).or_else(|| {
                snapshot
                    .native
                    .as_ref()?
                    .meters
                    .iter()
                    .filter_map(|meter| meter_usage_percent(meter, now).map(|used| 100. - used))
                    .reduce(f64::min)
            });
            return match remaining {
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
    history: Vec<ProviderUsage>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Close,
    Providers(Option<Vec<String>>),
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
            history: Vec::new(),
            loading: false,
            refreshing: false,
            generation: 0,
            scroll: ScrollHandle::new(),
            selected_providers: cx
                .try_global::<crate::settings::Preferences>()
                .and_then(|prefs| prefs.limits_providers.as_ref())
                .map(|ids| ids.iter().filter_map(|id| Kind::parse(id)).collect()),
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
            self.history.clear();
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.loading = true;
        let work = cx.background_executor().spawn(async move {
            let ledger = Ledger::open(path).ok()?;
            let filter = UsageFilter::new().period(LOCAL_PERIOD);
            Some((
                ledger.query_providers(&filter).ok()?,
                ledger
                    .query_providers(&UsageFilter::new().period(UsagePeriod::AllTime))
                    .unwrap_or_default(),
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                (this.local, this.history) = result.unwrap_or_default();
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
        limit_rows(center, &self.local, &self.history)
    }

    fn render_header(&self, rows: usize, providers: usize, cx: &mut Context<Self>) -> Div {
        div()
            .w_full()
            .max_w(px(1240.))
            .mx_auto()
            .px_5()
            .pt_3()
            .pb_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .size(px(34.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .bg(accent_color().opacity(0.12))
                    .child(icon("gauge", 18.).text_color(accent_color())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(20.))
                            .text_color(content(0.96))
                            .child("Limits"),
                    )
                    .child(limit_note(format!(
                        "{rows} {} · {providers} {}",
                        if rows == 1 { "account" } else { "accounts" },
                        if providers == 1 {
                            "provider"
                        } else {
                            "providers"
                        },
                    ))),
            )
            .child(
                chip_button(
                    "limits-refresh-all",
                    Some("refresh-cw"),
                    "Refresh",
                    Chip::Quiet,
                )
                .h(px(28.))
                .aria_label("Refresh all provider limits")
                .on_click(cx.listener(|this, _, _, cx| this.refresh_quotas(true, cx))),
            )
            .child(
                icon_button("close-limits-btn", "Close Limits", "close")
                    .size(px(28.))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
            )
    }

    fn provider_selected(&self, kind: Kind) -> bool {
        self.selected_providers
            .as_ref()
            .is_none_or(|selected| selected.contains(&kind))
    }

    fn toggle_provider(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let mut selected = self
            .selected_providers
            .take()
            .unwrap_or_else(|| self.rows(cx).iter().map(|row| row.kind).collect());
        if !selected.remove(&kind) {
            selected.insert(kind);
        }
        self.set_provider_filter(Some(selected), cx);
    }

    fn set_provider_filter(&mut self, selected: Option<HashSet<Kind>>, cx: &mut Context<Self>) {
        self.selected_providers = selected;
        cx.emit(Event::Providers(self.selected_providers.as_ref().map(
            |selected| {
                Kind::ALL
                    .into_iter()
                    .filter(|kind| selected.contains(kind))
                    .map(|kind| kind.id().to_owned())
                    .collect()
            },
        )));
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

    fn render_controls(&self, providers: &[Kind], cx: &mut Context<Self>) -> Div {
        let mut controls = div()
            .w_full()
            .max_w(px(1240.))
            .mx_auto()
            .px_5()
            .pt_1()
            .pb_3()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .justify_between()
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
                    .px_2p5()
                    .h(px(30.))
                    .rounded_md()
                    .border_1()
                    .border_color(content(if self.provider_picker_open { 0.25 } else { 0.1 }))
                    .bg(content(0.03))
                    .hover(|style| style.bg(content(0.07)))
                    .text_size(px(11.))
                    .text_color(content(0.75))
                    .child(icon("filter", 12.))
                    .child(
                        div()
                            .max_w(px(148.))
                            .min_w_0()
                            .truncate()
                            .child(self.provider_label()),
                    )
                    .child(icon("chevron-down", 11.))
                    .child(self.provider_anchor.probe())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.provider_picker_open = !this.provider_picker_open;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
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
                                            .h(px(24.))
                                            .rounded_md()
                                            .bg(content(if self.list_view == list {
                                                0.09
                                            } else {
                                                0.
                                            }))
                                            .text_size(px(11.))
                                            .text_color(content(if self.list_view == list {
                                                0.85
                                            } else {
                                                0.67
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
                            .h(px(30.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .rounded_md()
                            .border_1()
                            .border_color(content(0.08))
                            .text_size(px(11.))
                            .text_color(content(if self.compact { 0.96 } else { 0.72 }))
                            .bg(content(if self.compact { 0.09 } else { 0. }))
                            .hover(|d| d.bg(content(0.06)))
                            .aria_selected(self.compact)
                            .child("Compact")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.compact = !this.compact;
                                cx.notify();
                            })),
                    ),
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
                                .child("Show providers"),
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
                                            this.set_provider_filter(None, cx);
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
                                            this.set_provider_filter(Some(HashSet::new()), cx);
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("limits-provider-options")
                        .max_h(px(340.))
                        .overflow_y_scroll()
                        .children(providers.iter().copied().map(|kind| {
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

    fn render_group_header(&self, kind: Kind, group: &[LimitRow]) -> Div {
        div()
            .w_full()
            .pt_1()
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
                    .child(provider_icon(kind.id(), 17.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(content(0.94))
                            .child(kind.label()),
                    )
                    .child(limit_note(format!("{} accounts", group.len()))),
            )
            .child(limit_note(local_usage_label(group[0].local)))
    }

    fn render_summary(&self, rows: &[LimitRow], now: i64) -> Option<Div> {
        let mut low = 0;
        let mut exhausted = 0;
        let mut unavailable = 0;
        let mut checking = 0;
        for row in rows {
            match row.tone(now) {
                Tone::Low => low += 1,
                Tone::Exhausted => exhausted += 1,
                Tone::Unavailable => unavailable += 1,
                Tone::Checking => checking += 1,
                Tone::Ready | Tone::Unsupported => {}
            }
        }
        let states = [
            (exhausted, "exhausted", Tone::Exhausted),
            (low, "low quota", Tone::Low),
            (checking, "checking", Tone::Checking),
            (unavailable, "unavailable", Tone::Unavailable),
        ];
        states.iter().any(|(count, _, _)| *count > 0).then(|| {
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2p5()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(content(0.025))
                .border_1()
                .border_color(content(0.08))
                .children(states.into_iter().filter(|(count, _, _)| *count > 0).map(
                    |(count, label, tone)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded_full().bg(tone.color()))
                            .child(
                                limit_note(if label == "low quota" {
                                    format!(
                                        "{count} {} low on quota",
                                        if count == 1 { "account" } else { "accounts" }
                                    )
                                } else {
                                    format!("{count} {label}")
                                })
                                .text_color(tone.color()),
                            )
                    },
                ))
        })
    }

    /// The plan and organisation, without the account name.
    fn account_detail(&self, row: &LimitRow) -> String {
        let line = self.account_line(row);
        match line.strip_prefix(row.account.as_str()) {
            Some(rest) if !rest.trim_start_matches(" · ").is_empty() => {
                rest.trim_start_matches(" · ").to_owned()
            }
            _ => String::new(),
        }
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

    fn render_account(&self, row: &LimitRow, now: i64, width: f32, grouped: bool) -> Div {
        let tone = row.tone(now);
        let wide_list = self.list_view && width >= 650.;
        let title = if grouped {
            row.account.clone()
        } else {
            row.kind.label().into()
        };
        let subtitle = if grouped {
            self.account_detail(row)
        } else {
            self.account_line(row)
        };
        let identity = div()
            .flex()
            .gap_2p5()
            .min_w_0()
            .when(wide_list, |d| d.w(px(182.)).flex_shrink_0())
            .child(
                div()
                    .size(px(30.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .bg(content(0.06))
                    .child(provider_icon(row.kind.id(), 17.)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(content(0.96))
                            .child(title),
                    )
                    .when(!subtitle.is_empty(), |d| {
                        d.child(limit_note(subtitle).truncate())
                    }),
            )
            .when(tone != Tone::Ready && !wide_list, |d| {
                d.child(limit_status(tone))
            });
        let snapshot = row.snapshot.as_ref();
        // Rich native meters can report fractional credits and units even when a
        // percentage-based window is unavailable.
        let mut meters = Vec::new();
        if let Some(snapshot) = snapshot {
            if !snapshot.windows.is_empty() {
                meters.extend(
                    snapshot
                        .windows
                        .iter()
                        .zip(window_labels(&snapshot.windows))
                        .take(6)
                        .map(|(window, label)| window_row(window, label, now)),
                );
            } else if let Some(native) = &snapshot.native {
                meters.extend(
                    native
                        .meters
                        .iter()
                        .take(6)
                        .map(|meter| meter_row(meter, now)),
                );
            }
        }
        let quota_error = row.error.as_ref().filter(|_| tone != Tone::Checking);
        let detail = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .when(wide_list && tone != Tone::Ready, |d| {
                d.child(limit_status(tone).self_start())
            })
            .when(meters.is_empty() && quota_error.is_none(), |d| {
                d.child(limit_note(match tone {
                    Tone::Checking => "Waiting for provider quota…",
                    Tone::Unavailable => "Quota is unavailable.",
                    _ if matches!(row.kind, Kind::Pi | Kind::Omp) => {
                        "Quota varies by model. See the meters in a chat."
                    }
                    _ => "No quota reported by this provider.",
                }))
            })
            .when(!meters.is_empty(), |d| {
                d.child(
                    div()
                        .grid()
                        .grid_cols(
                            if width >= 450. && !wide_list || wide_list && width >= 720. {
                                2
                            } else {
                                1
                            },
                        )
                        .gap_x_4()
                        .gap_y_2()
                        .children(meters),
                )
            })
            .when_some(quota_error, |d, error| {
                d.child(limit_note(error.chars().take(240).collect::<String>()))
            })
            .when_some(
                snapshot.and_then(|snapshot| snapshot.extra_usage_balance),
                |d, balance| d.child(limit_note(format!("Credit balance ${balance:.2}"))),
            )
            .when_some(
                snapshot
                    .and_then(|snapshot| snapshot.reset_credits.as_ref())
                    .map(|credits| credits.available_count)
                    .filter(|count| *count > 0),
                |d, count| {
                    d.child(limit_note(format!(
                        "{count} usage reset{} available",
                        if count == 1 { "" } else { "s" }
                    )))
                },
            );
        let last_updated = snapshot.filter(|s| s.updated_at > 0).map(|s| {
            let elapsed = now.saturating_sub(s.updated_at);
            if elapsed < 60_000 {
                "Updated just now".into()
            } else {
                format!("Updated {} ago", usage::duration(elapsed))
            }
        });
        div()
            .w(px(width))
            .flex_shrink_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if self.compact { 8. } else { 12. }))
            .p(px(if self.compact { 11. } else { 14. }))
            .rounded_lg()
            .bg(content(0.03))
            .border_1()
            .border_color(if matches!(tone, Tone::Low | Tone::Exhausted) {
                tone.color().opacity(0.40)
            } else {
                content(0.09)
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .min_w_0()
                    .when(!wide_list, |d| d.flex_col())
                    .child(identity)
                    .child(detail),
            )
            .when(!grouped || last_updated.is_some(), |d| {
                d.child(
                    div()
                        .mt_auto()
                        .pt_2()
                        .border_t_1()
                        .border_color(content(0.08))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .when(!grouped, |d| {
                            d.child(limit_note(local_usage_label(row.local)))
                        })
                        .when_some(last_updated, |d, label| d.child(limit_note(label))),
                )
            })
    }
}

fn limit_note(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(content(0.66))
        .child(text.into())
}

fn limit_status(tone: Tone) -> Div {
    div()
        .flex_shrink_0()
        .self_start()
        .px_2()
        .py(px(2.))
        .rounded_md()
        .bg(tone.color().opacity(0.11))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(tone.color())
        .child(match tone {
            Tone::Low => "Low quota",
            other => other.label(),
        })
}

fn local_usage_label(local: LocalUsage) -> String {
    if local.requests == 0 {
        return format!("{} · No local activity", LOCAL_PERIOD.label());
    }
    let mut text = format!(
        "{} local · {} tokens · {} {}",
        LOCAL_PERIOD.label(),
        format_tokens(local.tokens),
        local.requests,
        if local.requests == 1 { "turn" } else { "turns" }
    );
    if let Some(cost) = local.cost {
        text.push_str(&format!(" · ${cost:.2}"));
    }
    text
}

fn quota_gauge(label: String, value: String, used: Option<f64>, reset: Option<String>) -> Div {
    let remaining = used
        .filter(|v| v.is_finite())
        .map(|v| 100. - v.clamp(0., 100.));
    let paint = match remaining {
        Some(0.) => Tone::Exhausted.color(),
        Some(v) if v <= 20. => Tone::Low.color(),
        _ => accent_color(),
    };
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .items_baseline()
                .flex_wrap()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(0.83))
                        .child(label),
                )
                .child(
                    div()
                        .max_w_full()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if remaining.is_some_and(|v| v <= 20.) {
                            paint
                        } else {
                            content(0.94)
                        })
                        .child(value),
                ),
        )
        .when_some(remaining, |d, left| {
            d.child(
                div()
                    .h(px(5.))
                    .rounded_full()
                    .bg(content(0.09))
                    .overflow_hidden()
                    .when(left > 0., |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative(left as f32 / 100.))
                                .bg(paint)
                                .rounded_full(),
                        )
                    }),
            )
        })
        .when_some(reset, |d, reset| d.child(limit_note(reset)))
}

fn window_row(window: &usage::Window, label: String, now: i64) -> Div {
    let used = if window.resets_at.is_some_and(|at| at <= now) {
        0.
    } else {
        window.used_percent
    };
    quota_gauge(
        label,
        format!("{:.0}% left", 100. - used.clamp(0., 100.)),
        Some(used),
        Some(window.reset_label(now)),
    )
}

/// Names for a card's windows. Two windows of the same length (one per model
/// family, for example) get a number so they can be told apart.
fn window_labels(windows: &[usage::Window]) -> Vec<String> {
    let names: Vec<String> = windows.iter().map(|window| window.long_label()).collect();
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let total = names.iter().filter(|other| *other == name).count();
            if total > 1 {
                let nth = names[..=index]
                    .iter()
                    .filter(|other| *other == name)
                    .count();
                format!("{name} · {nth} of {total}")
            } else {
                name.clone()
            }
        })
        .collect()
}

fn meter_usage_percent(meter: &QuotaMeter, now: i64) -> Option<f64> {
    meter
        .window
        .as_ref()
        .map(|window| {
            if window.resets_at.is_some_and(|at| at <= now) {
                0.
            } else {
                window.used_percent
            }
        })
        .or_else(|| {
            let limit = meter.limit.filter(|limit| *limit > 0.)?;
            let used = meter
                .remaining
                .map(|remaining| limit - remaining)
                .or(meter.used)?;
            Some(used / limit * 100.)
        })
        .filter(|percent| percent.is_finite())
        .map(|percent| percent.clamp(0., 100.))
}

fn meter_row(meter: &QuotaMeter, now: i64) -> Div {
    let percent = meter_usage_percent(meter, now);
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
    let remaining = meter
        .remaining
        .or_else(|| Some((meter.limit? - meter.used?).max(0.)));
    let value = if let Some(left) = remaining.filter(|v| v.is_finite())
        && !meter.unit.is_empty()
    {
        if left.fract() == 0. {
            format!("{left:.0} {} left", meter.unit)
        } else {
            format!("{left:.2} {} left", meter.unit)
        }
    } else {
        percent.map_or_else(
            || "Reported".into(),
            |used| format!("{:.0}% left", 100. - used),
        )
    };
    quota_gauge(meter.label.clone(), value, percent, reset)
}

fn board_card_width(available: f32, compact: bool, columns_max: usize) -> f32 {
    let width = (available - 40.).max(1.);
    if columns_max == 1 {
        return width;
    }
    let minimum = if compact { 260. } else { 340. };
    let columns = ((width + 12.) / (minimum + 12.))
        .floor()
        .clamp(1., columns_max.max(1) as f32);
    ((width - (columns - 1.) * 12.) / columns).floor()
}

impl Render for LimitsDashboardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = usage::now_ms();
        let rows = self.rows(cx);
        let providers: Vec<_> = Kind::ALL
            .into_iter()
            .filter(|kind| rows.iter().any(|row| row.kind == *kind))
            .collect();
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| self.provider_selected(row.kind))
            .collect();
        let available = self
            .board_anchor
            .get()
            .map_or(f32::from(window.viewport_size().width), |bounds| {
                f32::from(bounds.size.width)
            })
            .min(1240.);

        let shown_providers = providers
            .iter()
            .filter(|kind| self.provider_selected(**kind))
            .count();
        let mut board = div()
            .id("limits-board")
            .w_full()
            .max_w(px(1240.))
            .mx_auto()
            .px_5()
            .py_3()
            .flex()
            .flex_wrap()
            .content_start()
            .gap_3()
            .children(self.render_summary(&rows, now));
        if providers.is_empty() {
            board = board.child(div().w_full().py_12().text_center().child(if self.loading {
                "Loading provider limits…"
            } else {
                "No connected providers found"
            }));
        } else if rows.is_empty() {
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
            let mut index = 0;
            let mut start = 0;
            let mut previous_grouped = false;
            while start < rows.len() {
                let kind = rows[start].kind;
                let end = rows[start..]
                    .iter()
                    .position(|row| row.kind != kind)
                    .map_or(rows.len(), |len| start + len);
                let group = &rows[start..end];
                let grouped = group.len() > 1;
                let columns_max = if self.list_view {
                    1
                } else if grouped {
                    group.len()
                } else {
                    usize::MAX
                };
                let width = board_card_width(available, self.compact, columns_max);
                // Keep a lone provider from reading as part of the group above it.
                if start > 0 && (grouped || previous_grouped) {
                    board = board.child(div().w_full().h(px(1.)).my_2().bg(content(0.05)));
                }
                previous_grouped = grouped;
                if grouped {
                    board = board.child(self.render_group_header(kind, group));
                }
                for row in group {
                    let this_index = index;
                    index += 1;
                    board = board.child(
                        div()
                            .id(gpui::SharedString::from(format!(
                                "limits-account-{this_index}"
                            )))
                            .debug_selector(move || format!("limits-account-{this_index}"))
                            .child(self.render_account(row, now, width, grouped)),
                    );
                }
                start = end;
            }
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
            .text_color(content(0.9))
            .relative()
            .child(self.board_anchor.layout_probe_for(cx.weak_entity()))
            .child(
                div()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(content(0.08))
                    .child(self.render_header(rows.len(), shown_providers, cx))
                    .child(self.render_controls(&providers, cx)),
            )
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
                let width = board_card_width(available, compact, usize::MAX);
                assert!(width <= available - 40. && width > 0.);
                let columns = ((available - 40. + 12.) / (width + 12.)).round();
                assert!(
                    (columns * width + (columns - 1.) * 12. - (available - 40.)).abs() < columns
                );
                assert_eq!(board_card_width(available, compact, 1), available - 40.);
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
        let second = visual.debug_bounds("limits-account-1").unwrap();
        let third = visual.debug_bounds("limits-account-2").unwrap();
        assert_eq!(
            first.top(),
            second.top(),
            "accounts of one provider share a row: first={first:?}, second={second:?}"
        );
        assert!(
            third.top() > first.top(),
            "a new provider starts below its own group header"
        );
        assert!(second.right() <= px(1080.));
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
        visual.simulate_resize(gpui::size(px(320.), px(740.)));
        for _ in 0..3 {
            visual.refresh().unwrap();
            visual.run_until_parked();
        }
        for selector in [
            "limits-provider-picker",
            "limits-density",
            "limits-account-0",
        ] {
            let bounds = visual.debug_bounds(selector).unwrap();
            assert!(
                bounds.size.width > px(0.) && bounds.right() <= px(320.),
                "{selector} {bounds:?}"
            );
        }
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
        for (width, light, name, list, compact, picker) in [
            (1100., false, "limits-wide-grid", false, false, false),
            (320., true, "limits-narrow-grid-light", false, true, false),
            (1100., true, "limits-wide-list-light", true, false, false),
            (390., false, "limits-narrow-list", true, true, false),
            (320., false, "limits-provider-picker", false, true, true),
        ] {
            let mut cx = crate::ui_test::context_with_appearance(light);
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
    fn limits_exclude_unconnected_providers_and_keep_previously_used_ones() {
        assert!(limit_rows(None, &[], &[]).is_empty());
        let history = [ProviderUsage {
            provider: "anthropic".into(),
            receipt_count: 1,
            ..Default::default()
        }];
        let rows = limit_rows(None, &[], &history);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, Kind::Claude);
        assert_eq!(rows[0].local.requests, 0);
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
            Kind::Kiro,
            Kind::Antigravity,
        ] {
            assert!(probe_supported(kind), "{}", kind.id());
        }
        for kind in [Kind::Pi, Kind::Omp, Kind::Grok, Kind::Fx, Kind::Hermes] {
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
