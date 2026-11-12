use super::*;

struct LimitsWindow {
    footer: gpui::Entity<UsageFooter>,
    _observation: gpui::Subscription,
    origin: (
        Kind,
        monocode_core::accounts::Profile,
        Option<String>,
        usage::Source,
        Option<i64>,
    ),
}

impl UsageFooter {
    pub(super) fn open_limits_window(&self, cx: &mut Context<Self>) {
        let kind = self.kind;
        let profile = self.key.profile.clone();
        let model = self.model.clone();
        let source = self.source.clone();
        let location = (self.project.clone(), self.session);
        let history = self.history_path.clone();
        let snapshot = self.cache[index(kind)].clone();
        let bounds = gpui::Bounds::centered(None, gpui::size(px(620.), px(720.)), cx);
        let result = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Provider usage limits".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|cx| {
                    let origin = (
                        kind,
                        profile.clone(),
                        model.clone(),
                        source.clone(),
                        location.1,
                    );
                    let footer = cx.new(|cx| {
                        let mut footer = UsageFooter::new(kind, cx);
                        footer.context_with_source(
                            kind,
                            profile,
                            model.as_deref(),
                            source.clone(),
                            location,
                            cx,
                        );
                        footer.model = model;
                        footer.source = source;
                        footer.history_path = history;
                        footer.cache[index(kind)] = snapshot;
                        footer.open = true;
                        footer.refresh_history(cx);
                        footer
                    });
                    let observation = cx.observe(&footer, |_, _, cx| cx.notify());
                    LimitsWindow {
                        footer,
                        _observation: observation,
                        origin,
                    }
                })
            },
        );
        if let Err(error) = result {
            eprintln!("Could not open provider usage limits: {error}");
        }
    }
}

impl Render for LimitsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.footer.read(cx).kind;
        let providers = Kind::ALL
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
                            let (profile, model, source, session) = if kind == origin.0 {
                                (origin.1, origin.2, origin.3, origin.4)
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
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(crate::theme::pane_fill())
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
    fn standalone_limits_keep_account_context_and_switch_without_changing_chat(
        cx: &mut gpui::TestAppContext,
    ) {
        let parent = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| UsageFooter::new(Kind::Kiro, cx))
            })
            .unwrap()
        });
        parent
            .update(cx, |footer, _, cx| {
                footer.model = Some("claude-haiku-4.5".into());
                footer.open_limits_window(cx);
            })
            .unwrap();
        let limits = cx.update(|cx| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<LimitsWindow>())
                .unwrap()
        });
        limits
            .update(cx, |view, _, cx| {
                let footer = view.footer.read(cx);
                assert_eq!(footer.kind, Kind::Kiro);
                assert_eq!(footer.model.as_deref(), Some("claude-haiku-4.5"));
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(limits.into(), cx);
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
