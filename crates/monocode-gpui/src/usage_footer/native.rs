use super::*;

fn timestamp(at: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(at).map(|date| {
        date.with_timezone(&chrono::Local)
            .format("%d %b %Y, %H:%M %Z")
            .to_string()
    })
}

fn row(label: &str, value: impl Into<String>) -> gpui::Div {
    let value = value.into();
    let tooltip = value.clone();
    div()
        .flex()
        .items_start()
        .gap_2()
        .text_size(px(10.))
        .line_height(px(16.))
        .child(
            div()
                .w(px(64.))
                .flex_shrink_0()
                .text_color(content(0.4))
                .child(label.to_owned()),
        )
        .child(
            div()
                .id(gpui::SharedString::from(label.to_owned()))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(content(0.7))
                .child(value)
                .tooltip(move |_, cx| cx.new(|_| FooterTooltip(tooltip.clone())).into()),
        )
}

fn badge(label: String) -> gpui::Div {
    div()
        .rounded_md()
        .border_1()
        .border_color(content(0.1))
        .bg(content(0.04))
        .px(px(5.))
        .py(px(1.))
        .text_size(px(9.))
        .text_color(content(0.55))
        .child(label)
}

fn amount(value: f64, unit: &str) -> String {
    match unit {
        "usd" => format!("${value}"),
        "percent" => format!("{value}%"),
        "minutes" => usage::duration((value.max(0.) * 60_000.) as i64),
        "unknown" | "" => format!("{value} (unit not reported)"),
        _ => format!("{value} {unit}"),
    }
}

fn reset_text(meter: &usage::QuotaMeter, now: i64) -> Option<(String, String)> {
    let at = meter.resets_at?;
    let verb = match meter.reset_label.as_deref() {
        None | Some("resets") => "Resets",
        Some("regen") => "Regenerates",
        Some("tick") => "Next increment",
        Some(verb) => verb,
    };
    let relative = if at > now {
        format!("{verb} in {}", usage::duration(at.saturating_sub(now)))
    } else {
        format!("{verb} due; refresh to check")
    };
    Some((relative, timestamp(at)?))
}

fn meter_card(meter: &usage::QuotaMeter, show_remaining: bool, now: i64) -> impl IntoElement {
    let selector = format!("native-quota-meter-{}", meter.id);
    let used = meter.window.as_ref().map(|window| window.used_percent);
    let badges = meter
        .window_label
        .iter()
        .chain(meter.tier.iter())
        .cloned()
        .chain(meter.shared.then(|| "Shared pool".to_owned()));
    let headline = used.map(|used| {
        format!(
            "{:.1}% {}",
            if show_remaining { 100. - used } else { used },
            if show_remaining { "remaining" } else { "used" }
        )
    });
    div()
        .id(gpui::SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .rounded_lg()
        .bg(content(0.045))
        .border_1()
        .border_color(content(0.06))
        .px_3()
        .py(px(10.))
        .child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(0.8))
                        .child(meter.label.clone()),
                )
                .children(headline.map(|headline| {
                    div()
                        .flex_shrink_0()
                        .font_weight(FontWeight::MEDIUM)
                        .child(headline)
                })),
        )
        .child(
            div()
                .mt_1()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(badges.map(badge)),
        )
        .children(used.map(|used| {
            let shown = if show_remaining { 100. - used } else { used };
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
                        .w(gpui::relative((shown / 100.).clamp(0., 1.) as f32))
                        .rounded_full()
                        .bg(usage_color(used)),
                )
        }))
        .child(
            div()
                .mt_2()
                .flex()
                .flex_col()
                .children(used.map(|used| {
                    row(
                        "Usage",
                        format!("{used:.1}% used, {:.1}% left", 100. - used),
                    )
                }))
                .when(meter.unit != "percent", |d| {
                    d.children(
                        meter
                            .used
                            .map(|value| row("Used", amount(value, &meter.unit))),
                    )
                    .children(
                        meter
                            .remaining
                            .map(|value| row("Remaining", amount(value, &meter.unit))),
                    )
                    .children(
                        meter
                            .limit
                            .map(|value| row("Allowance", amount(value, &meter.unit))),
                    )
                })
                .children(reset_text(meter, now).map(|(relative, absolute)| {
                    div()
                        .child(row("Next change", relative))
                        .child(row("Local time", absolute))
                }))
                .children(
                    meter
                        .model_id
                        .as_ref()
                        .map(|model| row("Model", model.clone())),
                )
                .when(!meter.id.is_empty(), |d| {
                    d.child(row("Pool ID", meter.id.clone()))
                })
                .children(meter.status.as_ref().map(|status| {
                    row(
                        "Status",
                        match status.as_str() {
                            "ok" => "Available",
                            "warning" => "Low quota",
                            "exhausted" => "Exhausted",
                            _ => status,
                        },
                    )
                })),
        )
        .children(
            meter
                .description
                .iter()
                .chain(meter.notes.iter())
                .map(|note| {
                    div()
                        .mt_1()
                        .text_size(px(10.))
                        .line_height(px(15.))
                        .text_color(content(0.5))
                        .child(note.clone())
                }),
        )
}

impl UsageFooter {
    pub(super) fn native_quota_details(
        &self,
        snapshot: &usage::Snapshot,
        now: i64,
    ) -> gpui::AnyElement {
        let Some(quota) = snapshot.native.as_ref() else {
            return div().into_any_element();
        };
        let identity = snapshot.identity.as_ref();
        let account =
            identity.and_then(|identity| identity.email.as_ref().or(identity.name.as_ref()));
        div()
            .debug_selector(|| "native-quota-details".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .debug_selector(|| "native-quota-identity".into())
                    .rounded_lg()
                    .border_1()
                    .border_color(content(0.06))
                    .bg(content(0.025))
                    .px_3()
                    .py_2()
                    .child(row("Provider", monocode_core::provider::Kind::parse(&quota.provider).map(|kind|kind.label().to_owned()).unwrap_or_else(||quota.provider.clone())))
                    .when(!quota.model_id.is_empty(), |d|d.child(row("Model", quota.model_id.clone())))
                    .children(account.map(|account| row("Account", account.clone())))
                    .children(identity.and_then(|identity| identity.plan.as_ref()).map(|plan| row("Plan", plan.clone())))
                    .children(identity.and_then(|identity| identity.organization.as_ref()).map(|org| row("Organization", org.clone())))
                    .children(timestamp(snapshot.updated_at).map(|time| row("Checked", time))),
            )
            .children([true, false].into_iter().filter_map(|selected| {
                let meters: Vec<_> = quota.meters.iter().filter(|meter| meter.applies_to_current_model == selected).collect();
                if meters.is_empty() {
                    return None;
                }
                Some(
                    div()
                        .debug_selector(move || if selected { "native-current-quotas" } else { "native-other-quotas" }.into())
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.45))
                                .child(if matches!(quota.provider.as_str(), "kiro" | "cursor") { "Account allowances" } else if selected { "Applies to selected model" } else { "Other pools on this account" }),
                        )
                        .children(meters.into_iter().map(|meter| meter_card(meter, self.show_remaining, now)))
                )
            }))
            .when(quota.meters.iter().any(|meter| meter.unit == "percent"), |d| {
                d.child(div().text_size(px(10.)).line_height(px(15.)).text_color(content(0.4)).child("Percentage-only pools have no reported absolute token or request allowance."))
            })
            .children(quota.notes.iter().map(|note| div().text_size(px(10.)).line_height(px(15.)).text_color(content(0.5)).child(note.clone())))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_details_preserve_native_units_and_distinguish_regeneration_from_reset() {
        assert_eq!(amount(1200., "tokens"), "1200 tokens");
        assert_eq!(amount(3.5, "usd"), "$3.5");
        assert_eq!(amount(42., "unknown"), "42 (unit not reported)");
        let mut meter = usage::QuotaMeter {
            resets_at: Some(1_800_000_600_000),
            reset_label: Some("regen".into()),
            ..Default::default()
        };
        let (relative, absolute) = reset_text(&meter, 1_800_000_000_000).unwrap();
        assert_eq!(relative, "Regenerates in 10m");
        assert!(absolute.contains("2027"));
        meter.reset_label = Some("tick".into());
        assert_eq!(
            reset_text(&meter, 1_800_000_000_000).unwrap().0,
            "Next increment in 10m"
        );
        meter.reset_label = None;
        assert_eq!(
            reset_text(&meter, 1_800_000_600_001).unwrap().0,
            "Resets due; refresh to check"
        );
        meter.resets_at = None;
        assert!(reset_text(&meter, 1_800_000_000_000).is_none());
    }

    #[gpui::test]
    fn native_quota_popup_includes_unscoped_pools_and_scrolls_at_narrow_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        struct FooterWindow(gpui::Entity<UsageFooter>);
        impl Render for FooterWindow {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().flex().items_end().child(self.0.clone())
            }
        }
        cx.update(|cx| cx.set_reduce_motion(true));
        let (root, visual) =
            cx.add_window_view(|_, cx| FooterWindow(cx.new(|cx| UsageFooter::new(Kind::Omp, cx))));
        let footer = root.read_with(visual, |root, _| root.0.clone());
        visual.simulate_resize(gpui::size(px(600.), px(600.)));
        visual.update(|window, cx| {
            footer.update(cx, |footer, cx| {
                let current = usage::Window {
                    used_percent: 54.,
                    minutes: 1440,
                    resets_at: Some(usage::now_ms() + 3600000),
                };
                footer.cache[index(Kind::Omp)].complete(Ok(usage::Snapshot {
                    windows: vec![current.clone()],
                    updated_at: usage::now_ms(),
                    identity: Some(monocode_core::accounts::Identity {
                        email: Some("fixture@example.invalid".into()),
                        plan: Some("Fixture plan".into()),
                        ..Default::default()
                    }),
                    native: Some(usage::NativeQuota {
                        provider: "google-antigravity".into(),
                        model_id: "gemini-3.8-flash".into(),
                        meters: vec![
                            usage::QuotaMeter {
                                id: "gemini-daily".into(),
                                label: "Gemini daily allowance".into(),
                                window_label: Some("Daily".into()),
                                resets_at: current.resets_at,
                                window: Some(current),
                                applies_to_current_model: true,
                                unit: "percent".into(),
                                ..Default::default()
                            },
                            usage::QuotaMeter {
                                id: "shared-credits".into(),
                                label: "Claude & GPT credits".into(),
                                shared: true,
                                unit: "credits".into(),
                                remaining: Some(32.),
                                description: Some(
                                    "Shared account pool with no reported percentage or total."
                                        .into(),
                                ),
                                ..Default::default()
                            },
                        ],
                        notes: vec!["Provider-reported quotas for this account.".into()],
                    }),
                    ..Default::default()
                }));
                footer.toggle(window, cx);
            });
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("native-quota-identity").is_some());
        assert!(visual.debug_bounds("native-current-quotas").is_some());
        assert!(visual.debug_bounds("native-other-quotas").is_some());
        assert!(
            visual
                .debug_bounds("native-quota-meter-shared-credits")
                .is_some()
        );
        footer.read_with(visual, |footer, _| {
            assert_eq!(
                footer.cache[index(Kind::Omp)]
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .windows
                    .len(),
                1
            );
        });
        for width in [600., 320.] {
            visual.simulate_resize(gpui::size(px(width), px(420.)));
            visual.run_until_parked();
            let popup = visual.debug_bounds("usage-details-scroll").unwrap();
            assert!(popup.left() >= px(0.) && popup.right() <= px(width));
            assert!(popup.top() >= px(0.) && popup.bottom() <= px(420.));
            footer.read_with(visual, |footer, _| {
                assert!(footer.details_scroll.max_offset().y > px(0.));
            });
        }
    }
}
