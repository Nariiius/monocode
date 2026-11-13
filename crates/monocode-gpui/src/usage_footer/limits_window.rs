//! Provider usage limits as a title tab, like the usage dashboard. It lists only
//! providers the user has signed in to or has recorded usage for.
use super::*;
use crate::limits_dashboard::local_usage;
use monocode_core::usage_history::{Ledger, ProviderUsage, UsageFilter, UsagePeriod};

/// Asks the shell to open the provider limits tab for this footer's provider.
pub(crate) struct OpenProviderLimits;

impl gpui::EventEmitter<OpenProviderLimits> for UsageFooter {}

/// The provider, account and model the tab starts on.
#[derive(Clone)]
pub(crate) struct Origin {
    kind: Kind,
    profile: monocode_core::accounts::Profile,
    model: Option<String>,
    source: usage::Source,
    project: String,
    session: Option<i64>,
    history: Option<std::path::PathBuf>,
    snapshot: CachedUsage,
}

impl UsageFooter {
    pub(crate) fn limits_origin(&self) -> Origin {
        Origin {
            kind: self.kind,
            profile: self.key.profile.clone(),
            model: self.model.clone(),
            source: self.source.clone(),
            project: self.project.clone(),
            session: self.session,
            history: self.history_path.clone(),
            snapshot: self.cache[index(self.kind)].clone(),
        }
    }
}

pub(crate) struct ProviderLimitsView {
    footer: gpui::Entity<UsageFooter>,
    focus: FocusHandle,
    origin: Origin,
    ledger: Vec<ProviderUsage>,
    generation: u64,
    _footer_observation: gpui::Subscription,
    _accounts_observation: Option<gpui::Subscription>,
}

impl gpui::Focusable for ProviderLimitsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn build_footer(origin: &Origin, cx: &mut Context<UsageFooter>) -> UsageFooter {
    let mut footer = UsageFooter::new(origin.kind, cx);
    footer.context_with_source(
        origin.kind,
        origin.profile.clone(),
        origin.model.as_deref(),
        origin.source.clone(),
        (origin.project.clone(), origin.session),
        cx,
    );
    footer.model = origin.model.clone();
    footer.source = origin.source.clone();
    footer.history_path = origin.history.clone();
    footer.cache[index(origin.kind)] = origin.snapshot.clone();
    footer.open = true;
    footer.refresh_history(cx);
    footer
}

impl ProviderLimitsView {
    pub(crate) fn new(origin: Origin, cx: &mut Context<Self>) -> Self {
        let footer = cx.new(|cx| build_footer(&origin, cx));
        let observation = cx.observe(&footer, |_, _, cx| cx.notify());
        let accounts =
            crate::accounts::get(cx).map(|center| cx.observe(&center, |_, _, cx| cx.notify()));
        let mut this = Self {
            footer,
            focus: cx.focus_handle(),
            origin,
            ledger: Vec::new(),
            generation: 0,
            _footer_observation: observation,
            _accounts_observation: accounts,
        };
        this.load_ledger(cx);
        this
    }

    /// Reopening from another chat keeps the tab and moves it to that provider.
    pub(crate) fn set_origin(&mut self, origin: Origin, cx: &mut Context<Self>) {
        self.footer = cx.new(|cx| build_footer(&origin, cx));
        self._footer_observation = cx.observe(&self.footer, |_, _, cx| cx.notify());
        self.origin = origin;
        self.load_ledger(cx);
        cx.notify();
    }

    fn load_ledger(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.origin.history.clone() else {
            self.ledger.clear();
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let work = cx.background_executor().spawn(async move {
            Ledger::open(path)
                .ok()?
                .query_providers(&UsageFilter::new().period(UsagePeriod::AllTime))
                .ok()
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.ledger = result.unwrap_or_default();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Providers with a connected account, a reported quota or recorded usage.
    /// The provider being shown always stays listed.
    fn used(&self, selected: Kind, cx: &App) -> Vec<Kind> {
        let center = crate::accounts::get(cx);
        let center = center.as_ref().map(|center| center.read(cx));
        Kind::ALL
            .into_iter()
            .filter(|&kind| {
                if kind == selected || kind == self.origin.kind {
                    return true;
                }
                let local = local_usage(&self.ledger, kind);
                local.requests > 0
                    || local.tokens > 0
                    || center.is_some_and(|center| {
                        !center.book.list(kind).is_empty()
                            || center.identities.keys().any(|(known, _)| *known == kind)
                            || center
                                .usage
                                .iter()
                                .any(|(key, cached)| key.kind == kind && cached.snapshot.is_some())
                    })
            })
            .collect()
    }
}

impl Render for ProviderLimitsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.footer.read(cx).kind;
        let providers = self
            .used(selected, cx)
            .into_iter()
            .map(|kind| {
                div()
                    .id(gpui::SharedString::from(format!("limits-{}", kind.id())))
                    .role(Role::Button)
                    .aria_label(format!("Show {} usage limits", kind.label()))
                    .debug_selector(move || format!("limits-{}", kind.id()))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(content(if selected == kind { 0.15 } else { 0.04 }))
                    .child(kind.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let origin = this.origin.clone();
                        this.footer.update(cx, |footer, cx| {
                            let profile = crate::accounts::get(cx)
                                .map(|center| center.read(cx).selected(kind, &footer.project))
                                .unwrap_or_default();
                            let (profile, model, source, session) = if kind == origin.kind {
                                (origin.profile, origin.model, origin.source, origin.session)
                            } else {
                                (profile, None, usage::Source::default(), None)
                            };
                            footer.context_with_source(
                                kind,
                                profile,
                                model.as_deref(),
                                source,
                                (footer.project.clone(), session),
                                cx,
                            );
                            footer.open = true;
                            footer.refresh_history(cx);
                            cx.notify();
                        });
                    }))
            })
            .collect::<Vec<_>>();
        let details = self.footer.update(cx, |footer, cx| footer.details(cx));
        div()
            .id("provider-limits-view")
            .key_context("ProviderLimits")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(background_base())
            .text_color(content(1.))
            .text_size(px(12.))
            .child(div().flex().flex_wrap().gap_2().children(providers))
            .child(
                div()
                    .id("refresh-provider-limits")
                    .role(Role::Button)
                    .aria_label("Refresh provider limits")
                    .cursor_pointer()
                    .child("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.footer.update(cx, |footer, cx| {
                            footer.refresh(true, cx);
                            footer.refresh_history(cx);
                        });
                        this.load_ledger(cx);
                    })),
            )
            .child(
                div()
                    .id("provider-limits-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(details),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn limits_tab_lists_only_used_providers_and_switches_without_changing_chat(
        cx: &mut gpui::TestAppContext,
    ) {
        let parent = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Kiro, cx))
            })
            .unwrap()
        });
        let origin = parent
            .update(cx, |footer, _, _| {
                footer.model = Some("claude-haiku-4.5".into());
                footer.limits_origin()
            })
            .unwrap();
        let limits = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| ProviderLimitsView::new(origin, cx))
            })
            .unwrap()
        });
        limits
            .update(cx, |view, _, cx| {
                let footer = view.footer.read(cx);
                assert_eq!(footer.kind, Kind::Kiro);
                assert_eq!(footer.model.as_deref(), Some("claude-haiku-4.5"));
                assert_eq!(view.used(Kind::Kiro, cx), vec![Kind::Kiro]);
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(limits.into(), cx);
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("limits-kiro").is_some());
        assert!(visual.debug_bounds("limits-codex").is_none());
        limits
            .update(visual, |view, _, cx| {
                view.ledger = vec![ProviderUsage {
                    provider: "codex".into(),
                    total_tokens: 5,
                    receipt_count: 1,
                    ..Default::default()
                }];
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        let target = visual.debug_bounds("limits-codex").unwrap();
        visual.simulate_click(target.center(), gpui::Modifiers::none());
        limits
            .update(visual, |view, _, cx| {
                assert_eq!(view.footer.read(cx).kind, Kind::Codex);
            })
            .unwrap();
        parent
            .update(visual, |footer, _, _| assert_eq!(footer.kind, Kind::Kiro))
            .unwrap();
        visual.refresh().unwrap();
        let target = visual.debug_bounds("limits-kiro").unwrap();
        visual.simulate_click(target.center(), gpui::Modifiers::none());
        limits
            .update(visual, |view, _, cx| {
                assert_eq!(
                    view.footer.read(cx).model.as_deref(),
                    Some("claude-haiku-4.5")
                );
            })
            .unwrap();
    }
}
