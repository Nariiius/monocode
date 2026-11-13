//! Provider limits dashboard: CodexBar's plan-window visibility for every
//! harness Monocode supports. Quota snapshots come from the shared account
//! center; providers without a pollable quota still show local ledger usage.
use crate::{theme::*, workspace::project_name};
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
    )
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
        Kind::Antigravity => &["antigravity", "google", "gemini"],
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
    cost: Option<f64>,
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
enum Tone {
    Ready,
    Low,
    Exhausted,
    Checking,
    Unavailable,
    Unsupported,
}

impl Tone {
    fn label(self) -> &'static str {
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

struct LimitRow {
    kind: Kind,
    account: String,
    snapshot: Option<Snapshot>,
    fetching: bool,
    error: Option<String>,
    identity: Option<Identity>,
    local: LocalUsage,
}

impl LimitRow {
    fn tone(&self, now: i64) -> Tone {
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
    _subscriptions: Vec<Subscription>,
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
            _subscriptions: Vec::new(),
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
        let center = crate::accounts::get(cx);
        let center = center.as_ref().map(|center| center.read(cx));
        let mut rows = Vec::new();
        for kind in Kind::ALL {
            let accounts: Vec<(String, String)> = center
                .as_ref()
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
                let cached = center.as_ref().and_then(|center| {
                    let key = crate::accounts::Key::new(kind, center.profile(&id), None);
                    center.usage.get(&key)
                });
                rows.push(LimitRow {
                    kind,
                    account,
                    snapshot: cached.and_then(|cached| cached.snapshot.clone()),
                    fetching: cached.is_some_and(|cached| cached.fetching),
                    error: cached
                        .and_then(|cached| cached.error.as_ref().map(|e| e.message.clone())),
                    identity: center
                        .as_ref()
                        .and_then(|center| center.identities.get(&(kind, id.clone())).cloned())
                        .or_else(|| {
                            cached.and_then(|cached| {
                                cached.snapshot.as_ref().and_then(|s| s.identity.clone())
                            })
                        }),
                    local: local_usage(&self.local, kind),
                });
            }
        }
        rows
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let project = self.project.clone();
        let loading = self.loading;
        let refreshing = self.refreshing;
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
                    .child(icon("gauge", 16.).text_color(content(0.7)))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .text_color(content(0.95))
                            .child("Provider Limits"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(2.))
                            .rounded_md()
                            .bg(content(0.06))
                            .text_size(px(11.))
                            .text_color(content(0.6))
                            .child(format!(
                                "{} providers{}",
                                Kind::ALL.len(),
                                if project.is_empty() {
                                    String::new()
                                } else {
                                    format!(" · {}", project_name(&project))
                                }
                            )),
                    ),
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
                                .child("Reading local usage…"),
                        )
                    })
                    .child(
                        div()
                            .id("limits-refresh-all")
                            .role(Role::Button)
                            .aria_label("Refresh all provider limits")
                            .cursor_pointer()
                            .px_3()
                            .py(px(4.))
                            .rounded_md()
                            .bg(content(0.06))
                            .border_1()
                            .border_color(content(0.07))
                            .hover(|s| s.bg(content(0.1)))
                            .text_size(px(11.))
                            .text_color(content(0.8))
                            .child(if refreshing {
                                "Refreshing…"
                            } else {
                                "Refresh all"
                            })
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
                            .hover(|s| s.bg(content(0.08)))
                            .child(icon("close", 14.).text_color(content(0.55)))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            )
    }

    fn render_summary(&self, rows: &[LimitRow], now: i64) -> Div {
        let count = |tone: Tone| rows.iter().filter(|row| row.tone(now) == tone).count();
        let pills = [
            (Tone::Exhausted, count(Tone::Exhausted)),
            (Tone::Low, count(Tone::Low)),
            (Tone::Ready, count(Tone::Ready)),
            (Tone::Unavailable, count(Tone::Unavailable)),
            (Tone::Unsupported, count(Tone::Unsupported)),
        ];
        div()
            .px_6()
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

    fn render_card(&self, row: &LimitRow, now: i64) -> Div {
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
                lines.push(div().text_size(px(9.)).text_color(content(0.3)).child(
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
                    .child(error.clone()),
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
            .w(px(320.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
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
                                    .text_size(px(9.))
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
                            .text_size(px(9.))
                            .text_color(content(0.3))
                            .child(format!("{} local", LOCAL_PERIOD.label())),
                    )
                    .child(
                        div()
                            .text_size(px(9.))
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
                .text_size(px(9.))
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
                .text_size(px(9.))
                .text_color(content(0.32))
                .child(reset)
        }))
}

impl Render for LimitsDashboardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = usage::now_ms();
        let rows = self.rows(cx);
        div()
            .id("limits-dashboard-view")
            .key_context("LimitsDashboard")
            .track_focus(&self.focus_handle)
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .child(self.render_header(cx))
            .child(self.render_summary(&rows, now))
            .child(
                div()
                    .id("limits-dashboard-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p_6()
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .gap_3()
                    .children(rows.iter().map(|row| self.render_card(row, now))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
