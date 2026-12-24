// The pickers that open as flyouts beside a menu row: ModelPicker.tsx's
// ModelFlyout and SearchableProjectPicker.tsx's ProjectPickerPopover. Each
// owns a search field; arrows and Enter in it move and pick in the list.
use crate::{input, theme::*, workspace::project_name};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, Role, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use monocode_core::catalog::{self, Model};
use monocode_core::provider::{self, Kind};

/// Friendly names used before a provider's live catalog arrives.
pub(crate) const CLAUDE_MODELS: &[(&str, &str)] = &[
    ("claude-sonnet-5", "Claude Sonnet 5"),
    ("claude-opus-5", "Claude Opus 5"),
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-fable-5", "Claude Fable 5"),
    ("claude-opus-4-6", "Opus 4.6"),
    ("claude-sonnet-4-6", "Sonnet 4.6"),
    ("claude-haiku-4-5", "Haiku 4.5"),
    ("claude-opus-4-5", "Opus 4.5"),
];

/// The display name for a model id; `None` is the provider's default.
pub(crate) fn model_name(kind: Kind, model: Option<&str>) -> SharedString {
    if model.is_some_and(contains_account_id) {
        return kind.label().into();
    }
    match model {
        None => kind.label().into(),
        Some("sonnet") => "Sonnet".into(),
        Some("opus") => "Opus".into(),
        Some("haiku") => "Haiku".into(),
        Some(id) => CLAUDE_MODELS
            .iter()
            .find(|(model, _)| *model == id)
            .map_or_else(
                || {
                    if let Some(name) = id.strip_prefix("gpt-") {
                        let parts = name
                            .split('-')
                            .map(|part| match part {
                                "codex" => "Codex".into(),
                                "sol" => "Sol".into(),
                                "astra" => "Astra".into(),
                                "mini" => "Mini".into(),
                                "max" => "Max".into(),
                                other => other.to_owned(),
                            })
                            .collect::<Vec<String>>()
                            .join("-");
                        format!("GPT-{parts}").into()
                    } else {
                        id.to_owned().into()
                    }
                },
                |(_, name)| (*name).into(),
            ),
    }
}

/// Account metadata is never a model label, including stale fixture responses.
pub(crate) fn model_display_name(kind: Kind, id: &str, name: &str) -> SharedString {
    if name.trim().is_empty() || contains_account_id(name) {
        model_name(kind, Some(id))
    } else if kind == Kind::Omp && id.contains('/') {
        id.to_owned().into()
    } else if name.contains('\n') || name.contains('\r') {
        name.split_whitespace().collect::<Vec<_>>().join(" ").into()
    } else {
        name.to_owned().into()
    }
}
/// A model's name from a cached catalog, else its friendly fallback.
pub(crate) fn cached_model_name(kind: Kind, id: Option<&str>) -> SharedString {
    id.and_then(|id| catalog::cached_name(kind, id).map(|name| model_display_name(kind, id, &name)))
        .unwrap_or_else(|| model_name(kind, id))
}
/// saveRecentModelChoice: the pick moves to the front of the six recents.
pub(crate) fn remember_model(kind: Kind, model: Option<String>, cx: &mut gpui::App) {
    if cx.has_global::<crate::settings::Preferences>() {
        cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
            let choice = crate::settings::ModelChoice {
                provider: kind.id().into(),
                model,
            };
            prefs.recent_models.retain(|old| old != &choice);
            prefs.recent_models.insert(0, choice);
            prefs.recent_models.truncate(6);
        });
    }
}
/// The accessible name of a row's favorite star.
fn favorite_label(starred: bool, name: &str) -> String {
    if starred {
        format!("Remove {name} from favorites")
    } else {
        format!("Add {name} to favorites")
    }
}
fn contains_account_id(value: &str) -> bool {
    value.match_indices("account-").any(|(offset, _)| {
        let tail = &value[offset + "account-".len()..];
        let end = tail
            .find(|c: char| !c.is_ascii_hexdigit() && c != '-')
            .unwrap_or(tail.len());
        let token = tail[..end].trim_end_matches('-');
        let canonical = token.len() == 36
            && token.bytes().enumerate().all(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        (token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())) || canonical
    })
}

#[cfg(test)]
mod model_label_tests {
    use super::*;

    #[gpui::test]
    fn remote_model_availability_comes_from_the_host(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let list = cx.new(|cx| {
                ModelList::new_for(
                    Kind::Codex,
                    None,
                    "remote://env/home/code",
                    Default::default(),
                    cx,
                )
                .hide_providers(vec!["claude".into()])
            });
            list.update(cx, |list, cx| {
                list.remote_providers = Some(vec![Kind::Claude]);
                list.missing = vec![Kind::Codex];
                list.tab = ModelTab::Harness(Kind::Claude);
                assert!(list.hidden.is_empty());
                assert!(list.enabled(Kind::Claude));
                assert!(!list.enabled(Kind::Codex));
                assert!(!list.enabled(Kind::Cursor));
                // Until its host catalog arrives, no local Claude aliases
                // are advertised as available remote models.
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id, None);
            });
        });
    }

    #[test]
    fn account_metadata_never_becomes_a_model_label() {
        for id in [
            "account-de37caea9106642f26b59835a2e9aa4f",
            "fixture-account-de37caea-9106-642f-26b5-9835a2e9aa4f",
        ] {
            let label = format!("{id} model");
            assert_eq!(model_name(Kind::Codex, Some(id)).as_ref(), "Codex");
            assert_eq!(
                model_display_name(Kind::Codex, id, &label).as_ref(),
                "Codex"
            );
            assert_eq!(
                model_display_name(Kind::Codex, "gpt-6.1-sol", &label).as_ref(),
                "GPT-6.1-Sol"
            );
        }
        assert_eq!(
            model_display_name(Kind::Codex, "custom-model", "My custom model").as_ref(),
            "My custom model"
        );
        assert_eq!(
            model_name(Kind::Codex, Some("custom-model")).as_ref(),
            "custom-model"
        );
        assert_eq!(
            model_display_name(Kind::ClaudeWeb, "claude-3-7-sonnet", "Sonnet 3.7\nThinking")
                .as_ref(),
            "Sonnet 3.7 Thinking"
        );
    }

    #[gpui::test]
    fn remembered_favorites_and_recents_keep_provider_identity_and_busy_rules(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let prefs = crate::settings::Preferences {
                model_picker_tab: Some("favorites".into()),
                favorite_models: vec![
                    crate::settings::ModelChoice {
                        provider: "codex".into(),
                        model: Some("gpt-saved".into()),
                    },
                    crate::settings::ModelChoice {
                        provider: "claude".into(),
                        model: Some("opus".into()),
                    },
                ],
                recent_models: vec![crate::settings::ModelChoice {
                    provider: "codex".into(),
                    model: Some("gpt-recent".into()),
                }],
                ..Default::default()
            };
            cx.set_global(prefs);
            let list = cx.new(|cx| {
                ModelList::new_for(
                    Kind::Codex,
                    Some("gpt-saved".into()),
                    "/work",
                    Default::default(),
                    cx,
                )
                .allow_provider_switch(false)
            });
            let favorites = list.read(cx).entries(cx);
            assert_eq!(favorites.len(), 2);
            assert_eq!(favorites[0].kind, Kind::Codex);
            assert!(favorites[0].enabled);
            assert_eq!(favorites[1].kind, Kind::Claude);
            assert!(!favorites[1].enabled);
            list.update(cx, |list, _| list.tab = ModelTab::Harness(Kind::Codex));
            let rows = list.read(cx).entries(cx);
            assert_eq!(rows[1].id.as_deref(), Some("gpt-recent"));
            assert_eq!(rows[2].id.as_deref(), Some("gpt-saved"));
            assert_eq!(list.read(cx).current_index(cx), 2);
        });
    }

    type Picks = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, Option<String>)>>>;

    /// A rendered picker over `project`, with `models` as `kind`'s live catalog.
    fn rendered_picker(
        cx: &mut gpui::TestAppContext,
        kind: Kind,
        project: &str,
        models: &[&str],
    ) -> (gpui::WindowHandle<ModelList>, Picks, Subscription) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| ModelList::new_for(kind, None, project, Default::default(), cx))
            })
            .unwrap()
        });
        let picks = Picks::default();
        let output = picks.clone();
        let events = window
            .update(cx, |list, _, cx| {
                list.catalogs = vec![(
                    kind,
                    models
                        .iter()
                        .map(|id| Model {
                            id: (*id).into(),
                            name: (*id).into(),
                            alias_target: None,
                            efforts: Vec::new(),
                            default_effort: None,
                            fast: false,
                            thinking: false,
                            default: false,
                            tiers: Vec::new(),
                            controls: Vec::new(),
                            metadata: None,
                        })
                        .collect(),
                )];
                list.remote_providers = list.remote_project.is_some().then(|| vec![kind]);
                cx.notify();
                cx.subscribe(&cx.entity(), move |_, _, picked: &ModelPicked, _| {
                    output.borrow_mut().push((picked.0.id(), picked.1.clone()))
                })
            })
            .unwrap();
        (window, picks, events)
    }
    /// Debug selectors are `'static`; leaking a few test strings is fine.
    fn star(ix: usize) -> &'static str {
        Box::leak(format!("model-star-{ix}").into_boxed_str())
    }
    fn click_star(visual: &mut gpui::VisualTestContext, ix: usize) {
        visual.refresh().unwrap();
        let bounds = visual
            .debug_bounds(star(ix))
            .unwrap_or_else(|| panic!("{} is rendered", star(ix)));
        visual.simulate_click(bounds.center(), Default::default());
        visual.refresh().unwrap();
    }
    fn favorites(cx: &gpui::App) -> Vec<(String, Option<String>)> {
        cx.global::<crate::settings::Preferences>()
            .favorite_models
            .iter()
            .map(|choice| (choice.provider.clone(), choice.model.clone()))
            .collect()
    }

    #[test]
    fn favorite_star_names_say_what_the_click_does() {
        assert_eq!(favorite_label(false, "Fast"), "Add Fast to favorites");
        assert_eq!(favorite_label(true, "Fast"), "Remove Fast from favorites");
    }

    #[gpui::test]
    fn star_toggles_a_favorite_without_picking_the_row(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["example-model"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // Default (0) and the catalog's model (1) both get a star.
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("model-star-0").is_some());
        click_star(visual, 1);
        visual.update(|_, cx| {
            assert_eq!(
                favorites(cx),
                vec![("codex".into(), Some("example-model".into()))]
            )
        });
        assert!(picks.borrow().is_empty(), "the star never picks the row");
        window
            .update(visual, |list, _, cx| {
                assert_eq!(list.current, None);
                assert!(list.favorite(Kind::Codex, Some("example-model"), cx));
                assert!(
                    !cx.global::<crate::settings::Preferences>()
                        .recent_models
                        .iter()
                        .any(|c| c.model.is_some())
                );
                // The Favorites tab now lists it.
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id.as_deref(), Some("example-model"));
                assert_eq!(entries[0].kind, Kind::Codex);
                cx.notify();
            })
            .unwrap();
        // Un-starring from the Favorites tab removes it again.
        click_star(visual, 0);
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
        assert!(picks.borrow().is_empty());
        window
            .update(visual, |list, _, cx| assert!(list.entries(cx).is_empty()))
            .unwrap();
    }

    #[gpui::test]
    fn picking_the_option_still_picks_and_leaves_favorites_alone(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["example-model"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        // The option sits left of its star, so aim at the row's left edge.
        let star = visual.debug_bounds("model-star-1").unwrap();
        visual.simulate_click(
            gpui::point(star.left() - gpui::px(80.), star.center().y),
            Default::default(),
        );
        assert_eq!(
            *picks.borrow(),
            vec![("codex", Some("example-model".to_owned()))]
        );
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
    }
    #[gpui::test]
    fn details_disclosure_toggles_and_preserves_picking_and_favorites(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["example-model"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        // 1. Toggling disclosure
        window
            .update(visual, |list, _, cx| {
                let model_key = "codex:example-model".to_string();
                assert_eq!(list.expanded_model, None);
                list.expanded_model = Some(model_key);
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        window
            .update(visual, |list, _, _| {
                assert_eq!(list.expanded_model.as_deref(), Some("codex:example-model"));
            })
            .unwrap();

        // 2. Picking the option still works
        let star = visual.debug_bounds("model-star-1").unwrap();
        visual.simulate_click(
            gpui::point(star.left() - gpui::px(80.), star.center().y),
            Default::default(),
        );
        assert_eq!(
            *picks.borrow(),
            vec![("codex", Some("example-model".to_owned()))]
        );

        // 3. Star favorite still toggles correctly
        click_star(visual, 1);
        visual.update(|_, cx| {
            assert_eq!(
                favorites(cx),
                vec![("codex".into(), Some("example-model".into()))]
            );
        });
    }
    #[gpui::test]
    fn omp_model_details_shows_check_status_and_preserves_search_and_pick(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) = rendered_picker(cx, Kind::Omp, "/work", &["openai/gpt-4o"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        // Expand model details
        window
            .update(visual, |list, _, cx| {
                list.expanded_model = Some("omp:openai/gpt-4o".to_string());
                // Set mock check status
                list.model_checks.insert(
                    "openai/gpt-4o".to_string(),
                    ModelCheckStatus::Success { latency_ms: 420 },
                );
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();

        window
            .update(visual, |list, _, _| {
                assert_eq!(
                    list.model_checks.get("openai/gpt-4o"),
                    Some(&ModelCheckStatus::Success { latency_ms: 420 })
                );
            })
            .unwrap();

        // Picking the model still succeeds
        let star = visual.debug_bounds("model-star-1").unwrap();
        visual.simulate_click(
            gpui::point(star.left() - gpui::px(80.), star.center().y),
            Default::default(),
        );
        assert_eq!(
            *picks.borrow(),
            vec![("omp", Some("openai/gpt-4o".to_owned()))]
        );
    }

    #[gpui::test]
    fn every_favorite_row_has_a_star(cx: &mut gpui::TestAppContext) {
        let prefs = crate::settings::Preferences {
            favorite_models: vec![
                crate::settings::ModelChoice {
                    provider: "codex".into(),
                    model: Some("example-model".into()),
                },
                crate::settings::ModelChoice {
                    provider: "claude".into(),
                    model: None,
                },
            ],
            ..Default::default()
        };
        cx.update(|cx| cx.set_global(prefs));
        let (window, _picks, _events) = rendered_picker(cx, Kind::Codex, "/work", &[]);
        window
            .update(cx, |list, _, cx| {
                list.tab = ModelTab::Favorites;
                assert_eq!(list.entries(cx).len(), 2);
                cx.notify();
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        assert!(visual.debug_bounds(star(0)).is_some());
        assert!(visual.debug_bounds(star(1)).is_some());
        assert!(visual.debug_bounds(star(2)).is_none());
    }

    #[gpui::test]
    fn remote_prefixed_model_is_favorited_and_picked_by_its_full_id(cx: &mut gpui::TestAppContext) {
        const REMOTE: &str = "hermes:example-vendor:example-model";
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Hermes, "remote://env/home/code", &[REMOTE]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // Default (0), then the host's model (1).
        click_star(visual, 1);
        visual.update(|_, cx| {
            assert_eq!(favorites(cx), vec![("hermes".into(), Some(REMOTE.into()))])
        });
        window
            .update(visual, |list, _, cx| {
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].kind, Kind::Hermes);
                assert_eq!(entries[0].id.as_deref(), Some(REMOTE));
                assert!(entries[0].enabled);
                list.pick(0, cx);
                cx.notify();
            })
            .unwrap();
        assert_eq!(*picks.borrow(), vec![("hermes", Some(REMOTE.to_owned()))]);
        // Toggling again from the Favorites row removes it.
        click_star(visual, 0);
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
        window
            .update(visual, |list, _, cx| {
                assert!(list.entries(cx).is_empty());
                assert!(!list.favorite(Kind::Hermes, Some(REMOTE), cx));
            })
            .unwrap();
    }

    fn sample_model_with_metadata(id: &str, name: &str) -> Model {
        Model {
            id: id.into(),
            name: name.into(),
            alias_target: None,
            efforts: Vec::new(),
            default_effort: None,
            fast: false,
            thinking: false,
            default: false,
            tiers: Vec::new(),
            controls: Vec::new(),
            metadata: Some(monocode_core::catalog::insights::ModelMetadata {
                credit_multiplier: None,
                pricing: Some(monocode_core::catalog::insights::ModelPricing {
                    input: Some(2.5),
                    output: Some(10.0),
                    cache_read: None,
                    cache_write: None,
                    source: Some("catalog".into()),
                }),
                limits: Some(monocode_core::catalog::insights::ModelLimits {
                    context: Some(128_000),
                    output: Some(4096),
                }),
                capabilities: Some(monocode_core::catalog::insights::ModelCapabilities {
                    vision: true,
                    tools: true,
                    reasoning: false,
                    custom: Vec::new(),
                }),
                benchmarks: Vec::new(),
                pricing_status: None,
            }),
        }
    }

    #[gpui::test]
    fn online_model_facts_supplement_both_pickers_without_changing_launch_catalogue(
        cx: &mut gpui::TestAppContext,
    ) {
        let value = serde_json::json!({
            "models":{"openai/exact-model":{
                "limit":{"context":1000000,"output":64000},
                "benchmarks":[
                    {"name":"Intelligence","score":50,"source":"https://example.com/index","variant":"high"},
                    {"name":"Estimated speed (tok/s)","score":100,"source":"https://example.com/speed"}
                ]
            }},
            "providers":{"openai":{"models":{"exact-model":{
                "canonical_model_id":"openai/exact-model","cost":{"input":1,"output":5}
            }}}}
        });
        let online = std::sync::Arc::new(catalog::online::parse_models_dev(&value, 1000).unwrap());
        for quick in [false, true] {
            let mut model = sample_model_with_metadata("exact-model", "Exact model");
            model.metadata = None;
            let (window, _picks, _events) = rendered_picker_with_catalog_and_size(
                cx,
                Kind::Codex,
                "/work",
                vec![model],
                quick,
                gpui::size(gpui::px(320.), gpui::px(400.)),
            );
            let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            window
                .update(visual, |list, _, cx| {
                    list.online = Some(online.clone());
                    list.online_error = Some("offline; keeping cache".into());
                    let row = list.row_metadata(Kind::Codex, Some("exact-model"));
                    assert_eq!(row.context, Some(1000000));
                    assert_eq!(row.input_price, Some(1.));
                    let native = list
                        .catalog_model(Kind::Codex, Some("exact-model"))
                        .unwrap();
                    assert!(native.metadata.is_none());
                    assert_eq!(native.id, "exact-model");
                    let resolved = list.online_match(Kind::Codex, native).unwrap();
                    assert!(resolved.online_pricing);
                    assert_eq!(resolved.metadata.benchmarks.len(), 2);
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let identity = visual
                .debug_bounds(if quick {
                    "quick-model-identity-1"
                } else {
                    "model-identity-1"
                })
                .unwrap();
            let context = visual
                .debug_bounds(if quick {
                    "quick-model-context-1"
                } else {
                    "model-context-1"
                })
                .unwrap();
            assert!(identity.right() <= context.left());
            assert!(identity.size.height <= px(32.));
        }
    }

    #[gpui::test]
    fn kiro_picker_keeps_real_models_context_and_compact_modality_column(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut model = sample_model_with_metadata("claude-haiku-4.5", "Claude Haiku 4.5");
        model.metadata = Some(catalog::insights::ModelMetadata {
            limits: Some(catalog::ModelLimits {
                context: Some(200000),
                output: None,
            }),
            pricing_status: Some("unknown".into()),
            ..Default::default()
        });
        let (window, _, _) = rendered_picker_with_catalog_and_size(
            cx,
            Kind::Kiro,
            "/work",
            vec![model],
            false,
            gpui::size(px(700.), px(400.)),
        );
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |list, _, cx| {
                let entries = list.entries(cx);
                assert!(
                    entries
                        .iter()
                        .any(|row| row.id.as_deref() == Some("claude-haiku-4.5"))
                );
                let metadata = list.row_metadata(Kind::Kiro, Some("claude-haiku-4.5"));
                assert_eq!(metadata.context, Some(200000));
                assert!(metadata.input_price.is_none());
                assert!(metadata.output_price.is_none());
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("model-modality-1").unwrap().size.width >= px(20.));
    }
    fn rendered_picker_with_catalog_and_size(
        cx: &mut gpui::TestAppContext,
        kind: Kind,
        project: &str,
        catalog_models: Vec<Model>,
        quick: bool,
        size: gpui::Size<gpui::Pixels>,
    ) -> (gpui::WindowHandle<ModelList>, Picks, Subscription) {
        let window = cx.update(|cx| {
            cx.open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                        origin: gpui::Point::default(),
                        size,
                    })),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut list =
                            ModelList::new_for(kind, None, project, Default::default(), cx);
                        if quick {
                            list = list.quick(cx);
                        }
                        list
                    })
                },
            )
            .unwrap()
        });
        let picks = Picks::default();
        let output = picks.clone();
        let events = window
            .update(cx, |list, _, cx| {
                list.catalogs = vec![(kind, catalog_models)];
                list.remote_providers = list.remote_project.is_some().then(|| vec![kind]);
                cx.notify();
                cx.subscribe(&cx.entity(), move |_, _, picked: &ModelPicked, _| {
                    output.borrow_mut().push((picked.0.id(), picked.1.clone()))
                })
            })
            .unwrap();
        (window, picks, events)
    }

    #[gpui::test]
    fn normal_picker_layout_narrow_width_shows_columns_without_disclosure_and_no_overlap(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let model = sample_model_with_metadata("openai/gpt-4o", "GPT-4o");
        let (window, _picks, _events) = rendered_picker_with_catalog_and_size(
            cx,
            Kind::Omp,
            "/work",
            vec![model],
            false,
            gpui::size(gpui::px(320.), gpui::px(400.)),
        );
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        window
            .update(visual, |list, _, cx| {
                assert_eq!(list.expanded_model, None);
                let entries = list.entries(cx);
                assert!(entries.len() >= 2);
                assert_eq!(entries[1].name, "openai/gpt-4o");
            })
            .unwrap();

        let id_bounds = visual
            .debug_bounds("model-identity-1")
            .expect("identity visible");
        let ctx_bounds = visual
            .debug_bounds("model-context-1")
            .expect("context visible");
        let mod_bounds = visual
            .debug_bounds("model-modality-1")
            .expect("modality visible");
        let in_bounds = visual
            .debug_bounds("model-price-in-1")
            .expect("price in visible");
        let current_price = visual.debug_bounds("model-price-out-0").unwrap();
        let other_price = visual.debug_bounds("model-price-out-1").unwrap();
        assert_eq!(
            current_price.right(),
            other_price.right(),
            "columns align across selected and unselected rows"
        );
        let out_bounds = visual
            .debug_bounds("model-price-out-1")
            .expect("price out visible");
        let toggle_bounds = visual
            .debug_bounds("model-details-toggle-1")
            .expect("toggle visible");

        assert!(
            id_bounds.right() <= ctx_bounds.left(),
            "identity overlaps context"
        );
        assert!(
            ctx_bounds.right() <= mod_bounds.left(),
            "context overlaps modality"
        );
        assert!(
            mod_bounds.right() <= in_bounds.left(),
            "modality overlaps price in"
        );
        assert!(
            in_bounds.right() <= out_bounds.left(),
            "price in overlaps price out"
        );
        assert!(
            out_bounds.right() <= toggle_bounds.left(),
            "price out overlaps toggle"
        );
        assert!(
            out_bounds.right() <= gpui::px(320.),
            "price out clipped outside window"
        );
    }

    #[gpui::test]
    fn normal_picker_layout_wide_width_shows_columns_without_disclosure_and_expands_identity(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let model = sample_model_with_metadata("openai/gpt-4o", "GPT-4o");
        let (window, _picks, _events) = rendered_picker_with_catalog_and_size(
            cx,
            Kind::Omp,
            "/work",
            vec![model],
            false,
            gpui::size(gpui::px(560.), gpui::px(400.)),
        );
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        window
            .update(visual, |list, _, _| {
                assert_eq!(list.expanded_model, None);
            })
            .unwrap();

        let id_bounds = visual
            .debug_bounds("model-identity-1")
            .expect("identity visible");
        let ctx_bounds = visual
            .debug_bounds("model-context-1")
            .expect("context visible");
        let mod_bounds = visual
            .debug_bounds("model-modality-1")
            .expect("modality visible");
        let in_bounds = visual
            .debug_bounds("model-price-in-1")
            .expect("price in visible");
        let current_price = visual.debug_bounds("model-price-out-0").unwrap();
        let other_price = visual.debug_bounds("model-price-out-1").unwrap();
        assert_eq!(
            current_price.right(),
            other_price.right(),
            "columns align across selected and unselected rows"
        );
        let out_bounds = visual
            .debug_bounds("model-price-out-1")
            .expect("price out visible");

        assert!(
            id_bounds.right() <= ctx_bounds.left(),
            "identity overlaps context"
        );
        assert!(
            ctx_bounds.right() <= mod_bounds.left(),
            "context overlaps modality"
        );
        assert!(
            mod_bounds.right() <= in_bounds.left(),
            "modality overlaps price in"
        );
        assert!(
            in_bounds.right() <= out_bounds.left(),
            "price in overlaps price out"
        );

        assert!(
            id_bounds.size.width > gpui::px(150.),
            "identity did not expand at wide width"
        );
        assert!(
            out_bounds.right() <= gpui::px(560.),
            "price out clipped outside window"
        );
    }

    #[gpui::test]
    fn quick_picker_layout_narrow_width_shows_columns_without_disclosure_and_no_overlap(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let model = sample_model_with_metadata("openai/gpt-4o", "GPT-4o");
        let (window, _picks, _events) = rendered_picker_with_catalog_and_size(
            cx,
            Kind::Omp,
            "/work",
            vec![model],
            true,
            gpui::size(gpui::px(320.), gpui::px(400.)),
        );
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        window
            .update(visual, |list, _, _| {
                assert_eq!(list.expanded_model, None);
            })
            .unwrap();

        let id_bounds = visual
            .debug_bounds("quick-model-identity-1")
            .expect("quick identity visible");
        let ctx_bounds = visual
            .debug_bounds("quick-model-context-1")
            .expect("quick context visible");
        let mod_bounds = visual
            .debug_bounds("quick-model-modality-1")
            .expect("quick modality visible");
        let in_bounds = visual
            .debug_bounds("quick-model-price-in-1")
            .expect("quick price in visible");
        let current_price = visual.debug_bounds("quick-model-price-out-0").unwrap();
        let other_price = visual.debug_bounds("quick-model-price-out-1").unwrap();
        assert_eq!(
            current_price.right(),
            other_price.right(),
            "columns align across selected and unselected rows"
        );
        let out_bounds = visual
            .debug_bounds("quick-model-price-out-1")
            .expect("quick price out visible");

        assert!(
            id_bounds.right() <= ctx_bounds.left(),
            "quick identity overlaps context"
        );
        assert!(
            ctx_bounds.right() <= mod_bounds.left(),
            "quick context overlaps modality"
        );
        assert!(
            mod_bounds.right() <= in_bounds.left(),
            "quick modality overlaps price in"
        );
        assert!(
            in_bounds.right() <= out_bounds.left(),
            "quick price in overlaps price out"
        );
        assert!(
            out_bounds.right() <= gpui::px(320.),
            "quick price out clipped outside window"
        );
    }

    #[gpui::test]
    fn quick_picker_layout_wide_width_shows_columns_without_disclosure_and_no_overlap(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let model = sample_model_with_metadata("openai/gpt-4o", "GPT-4o");
        let (window, _picks, _events) = rendered_picker_with_catalog_and_size(
            cx,
            Kind::Omp,
            "/work",
            vec![model],
            true,
            gpui::size(gpui::px(560.), gpui::px(400.)),
        );
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        window
            .update(visual, |list, _, _| {
                assert_eq!(list.expanded_model, None);
            })
            .unwrap();

        let id_bounds = visual
            .debug_bounds("quick-model-identity-1")
            .expect("quick identity visible");
        let ctx_bounds = visual
            .debug_bounds("quick-model-context-1")
            .expect("quick context visible");
        let mod_bounds = visual
            .debug_bounds("quick-model-modality-1")
            .expect("quick modality visible");
        let in_bounds = visual
            .debug_bounds("quick-model-price-in-1")
            .expect("quick price in visible");
        let current_price = visual.debug_bounds("quick-model-price-out-0").unwrap();
        let other_price = visual.debug_bounds("quick-model-price-out-1").unwrap();
        assert_eq!(
            current_price.right(),
            other_price.right(),
            "columns align across selected and unselected rows"
        );
        let out_bounds = visual
            .debug_bounds("quick-model-price-out-1")
            .expect("quick price out visible");

        assert!(
            id_bounds.right() <= ctx_bounds.left(),
            "quick identity overlaps context"
        );
        assert!(
            ctx_bounds.right() <= mod_bounds.left(),
            "quick context overlaps modality"
        );
        assert!(
            mod_bounds.right() <= in_bounds.left(),
            "quick modality overlaps price in"
        );
        assert!(
            in_bounds.right() <= out_bounds.left(),
            "quick price in overlaps price out"
        );
        assert!(
            id_bounds.size.width > gpui::px(150.),
            "quick identity did not expand at wide width"
        );
        assert!(
            out_bounds.right() <= gpui::px(560.),
            "quick price out clipped outside window"
        );
    }

    #[test]
    fn unknown_metadata_stays_unknown_and_never_guesses_prices() {
        assert_eq!(format_context(None), "-");
        assert_eq!(format_price(None, false, false), "-");
        assert_eq!(format_price(Some(0.0), false, true), "-");
        assert_eq!(format_price(Some(2.5), false, false), "$2.50");
        assert_eq!(format_price(Some(0.0), true, false), "$0");
        assert_eq!(format_price(Some(0.0), false, false), "$0");
    }
}

fn search_field<T: 'static>(
    label: &'static str,
    placeholder: &'static str,
    placeholder_alpha: f32,
    cx: &mut Context<T>,
) -> Entity<input::Input> {
    cx.new(|cx| input::Input::field(label, placeholder, content(placeholder_alpha), cx))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelTab {
    Favorites,
    Harness(Kind),
}

struct ModelEntry {
    kind: Kind,
    id: Option<String>,
    name: SharedString,
    enabled: bool,
}

struct ModelRowMetadata {
    context: Option<u64>,
    vision: bool,
    input_price: Option<f64>,
    output_price: Option<f64>,
    is_free: bool,
    is_unknown: bool,
}

struct ModelTooltip(String);
impl Render for ModelTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(480.))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(floating_fill())
            .border_1()
            .border_color(content(0.12))
            .text_size(px(11.))
            .text_color(content(0.85))
            .child(self.0.clone())
    }
}

fn format_context(context: Option<u64>) -> SharedString {
    match context {
        None => "-".into(),
        Some(ctx) if ctx >= 1_048_576 && ctx % 1_048_576 == 0 => {
            format!("{}M", ctx / 1_048_576).into()
        }
        Some(ctx) if ctx >= 1_000_000 && ctx % 1_000_000 == 0 => {
            format!("{}M", ctx / 1_000_000).into()
        }
        Some(ctx) if ctx >= 1024 && ctx % 1024 == 0 => format!("{}k", ctx / 1024).into(),
        Some(ctx) if ctx >= 1000 && ctx % 1000 == 0 => format!("{}k", ctx / 1000).into(),
        Some(ctx) if ctx >= 1_000_000 => {
            let m = ctx as f64 / 1_000_000.0;
            let s = format!("{m:.1}");
            format!("{}M", s.trim_end_matches(".0")).into()
        }
        Some(ctx) if ctx >= 1000 => {
            let k = ctx as f64 / 1000.0;
            let s = format!("{k:.1}");
            format!("{}k", s.trim_end_matches(".0")).into()
        }
        Some(ctx) => format!("{ctx}").into(),
    }
}

fn format_price(rate: Option<f64>, is_free: bool, is_unknown: bool) -> SharedString {
    if is_unknown {
        return "-".into();
    }
    if is_free {
        return "$0".into();
    }
    match rate {
        Some(0.0) => "$0".into(),
        Some(r) if r < 0.01 => format!("${r:.4}").into(),
        Some(r) => format!("${r:.2}").into(),
        None => "-".into(),
    }
}

/// The model the next turn uses; `None` is the provider's default.
pub(crate) struct ModelPicked(pub Kind, pub Option<String>);

/// ModelFlyout: providers down a rail on the left, a search field over the
/// selected provider's models on the right. Switching providers is available
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ModelCheckStatus {
    Checking,
    Success { latency_ms: u64 },
    Failed { error: String },
}

pub(crate) struct ModelList {
    provider: Kind,
    remote_project: Option<String>,
    remote_providers: Option<Vec<Kind>>,
    current: Option<String>,
    profiles: std::collections::HashMap<Kind, monocode_core::accounts::Profile>,
    catalogs: Vec<(Kind, Vec<Model>)>,
    errors: Vec<(Kind, String)>,
    loading: Vec<Kind>,
    missing: Vec<Kind>,
    switch_allowed: bool,
    hidden: Vec<String>,
    /// QuickModelSelector.tsx: providers as tabs above the search and list.
    quick: bool,
    tab: ModelTab,
    highlighted: usize,
    expanded_model: Option<String>,
    online: Option<std::sync::Arc<catalog::online::OnlineCatalog>>,
    online_loading: bool,
    online_error: Option<String>,
    model_checks: std::collections::HashMap<String, ModelCheckStatus>,
    model_check_times: std::collections::HashMap<String, u64>,
    model_check_cancellations:
        std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    search: Entity<input::Input>,
    _changed: Subscription,
}
impl EventEmitter<ModelPicked> for ModelList {}
impl Drop for ModelList {
    fn drop(&mut self) {
        for cancel in self.model_check_cancellations.values() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
impl ModelList {
    pub(crate) fn new_for(
        provider: Kind,
        current: Option<String>,
        project: &str,
        profile: monocode_core::accounts::Profile,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut profiles = crate::accounts::get(cx)
            .map(|center| {
                Kind::ALL
                    .into_iter()
                    .map(|kind| (kind, center.read(cx).selected(kind, project)))
                    .collect::<std::collections::HashMap<_, _>>()
            })
            .unwrap_or_default();
        profiles.insert(provider, profile);
        let search = search_field("Search models", "Search models", 0.4, cx);
        let changed = cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
            this.highlighted = this.current_index(cx);
            cx.notify();
        });
        let mut list = Self {
            provider,
            remote_project: monocode_core::remote::parse_remote_path(project)
                .map(|_| project.to_owned()),
            remote_providers: None,
            current,
            profiles,
            catalogs: Vec::new(),
            errors: Vec::new(),
            loading: Vec::new(),
            missing: Vec::new(),
            switch_allowed: true,
            hidden: Vec::new(),
            quick: false,
            tab: cx
                .try_global::<crate::settings::Preferences>()
                .and_then(|prefs| prefs.model_picker_tab.as_deref())
                .map(|tab| {
                    if tab == "favorites" {
                        ModelTab::Favorites
                    } else {
                        ModelTab::Harness(Kind::parse(tab).unwrap_or(provider))
                    }
                })
                .unwrap_or(ModelTab::Harness(provider)),
            highlighted: 0,
            expanded_model: None,
            online: catalog::online::cached(),
            online_loading: false,
            online_error: None,
            model_checks: std::collections::HashMap::new(),
            model_check_times: std::collections::HashMap::new(),
            model_check_cancellations: std::collections::HashMap::new(),
            search,
            _changed: changed,
        };
        if list.remote_project.is_none() {
            for (&kind, profile) in &list.profiles {
                if let Some(models) = catalog::cached_models_for(kind, profile) {
                    list.catalogs.push((kind, models));
                }
            }
        }
        list.highlighted = list.current_index(cx);
        list.load_online(cx);
        list.probe_installed(cx);
        list.discover(
            match list.tab {
                ModelTab::Harness(kind) => kind,
                ModelTab::Favorites => provider,
            },
            cx,
        );
        list
    }
    pub(crate) fn hide_providers(mut self, hidden: Vec<String>) -> Self {
        if self.remote_project.is_some() {
            return self;
        }
        if let ModelTab::Harness(kind) = self.tab
            && kind != self.provider
            && hidden.iter().any(|id| id == kind.id())
        {
            self.tab = ModelTab::Favorites;
        }
        self.hidden = hidden;
        self
    }
    /// The quick composer's inline selector: providers in a row of tabs,
    /// a favorite star on every model, and no hover-to-switch.
    pub(crate) fn quick(mut self, cx: &mut Context<Self>) -> Self {
        self.quick = true;
        self.search.update(cx, |search, cx| {
            search.set_placeholder("Search models…", cx)
        });
        self
    }
    /// Follow a pick made through this list, keeping it open.
    pub(crate) fn set_current(
        &mut self,
        kind: Kind,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.provider = kind;
        self.current = model;
        cx.notify();
    }
    /// The live catalog entry behind a choice, once discovery has run.
    pub(crate) fn catalog_model(&self, kind: Kind, id: Option<&str>) -> Option<&Model> {
        let models = &self.catalogs.iter().find(|(k, _)| *k == kind)?.1;
        match id {
            Some(id) => models
                .iter()
                .find(|m| m.id == id || m.alias_target.as_deref() == Some(id)),
            None => models.iter().find(|m| m.default || m.id == "default"),
        }
    }
    fn load_online(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let work = cx.background_executor().spawn(async {
            catalog::online::load_cached(&crate::data_dir().join("model-metadata.json"))
        });
        cx.spawn(async move |this, cx| {
            let cached = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Some(catalog)) = cached {
                    this.online = Some(catalog);
                }
                this.refresh_online(false, cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn refresh_online(&mut self, force: bool, cx: &mut Context<Self>) {
        if cfg!(test) || self.online_loading {
            return;
        }
        self.online_loading = true;
        self.online_error = None;
        let work = cx.background_executor().spawn(async move {
            catalog::online::refresh(&crate::data_dir().join("model-metadata.json"), force)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.online = result.catalog;
                this.online_loading = false;
                this.online_error = result.error;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn online_match(&self, kind: Kind, model: &Model) -> Option<catalog::online::OnlineMatch> {
        self.online.as_ref()?.resolve(kind, model)
    }
    fn metadata(&self, kind: Kind, model: &Model) -> Option<catalog::insights::ModelMetadata> {
        self.online_match(kind, model)
            .map(|m| m.metadata)
            .or_else(|| model.metadata.clone())
    }
    fn online_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = if self.online_loading {
            "Updating model info".to_owned()
        } else if let Some(catalog) = &self.online {
            if self.online_error.is_some() || !catalog.is_fresh(chrono::Utc::now().timestamp()) {
                "Cached model info".into()
            } else {
                "Online model info".into()
            }
        } else if self.online_error.is_some() {
            "Model info unavailable".into()
        } else {
            "Online model info".into()
        };
        let mut detail = "Public model facts from models.dev and intelligence/speed estimates from OMP's public catalogue. Published API prices are references, not subscription charges. Exact model IDs only. Each source is cached for 24 hours; previous data remains available offline.".to_owned();
        if let Some(catalog) = &self.online {
            detail.push_str(&format!(
                "\n{} model definitions. models.dev fetched: {}",
                catalog.model_count(),
                chrono::DateTime::from_timestamp(catalog.fetched_at, 0)
                    .map(|d| d
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M %Z")
                        .to_string())
                    .unwrap_or_else(|| "unknown".into())
            ));
            detail.push_str(&format!(
                "\n{} provider/model metric entries. OMP fetched: {}",
                catalog.metrics_count(),
                chrono::DateTime::from_timestamp(catalog.metrics_fetched_at, 0)
                    .filter(|_| catalog.metrics_fetched_at > 0)
                    .map(|d| d
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M %Z")
                        .to_string())
                    .unwrap_or_else(|| "not available".into())
            ));
        }
        if let Some(error) = &self.online_error {
            detail.push_str(&format!("\nLast refresh: {error}"));
        }
        div()
            .flex_shrink_0()
            .h(px(24.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .border_t_1()
            .border_color(content(0.06))
            .text_size(px(10.))
            .text_color(content(0.5))
            .child(
                div()
                    .id("online-model-info")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(label)
                    .tooltip(move |_, cx| cx.new(|_| ModelTooltip(detail.clone())).into()),
            )
            .child(
                div()
                    .id("refresh-online-model-info")
                    .role(Role::Button)
                    .aria_label("Refresh online model information")
                    .cursor_pointer()
                    .rounded_md()
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(content(0.1)))
                    .child(
                        icon("refresh-cw", 12.).text_color(content(if self.online_loading {
                            0.25
                        } else {
                            0.65
                        })),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_online(true, cx))),
            )
            .into_any_element()
    }
    fn model_identity(
        &self,
        kind: Kind,
        id: Option<&str>,
        name: SharedString,
        ix: usize,
        quick: bool,
    ) -> AnyElement {
        let metadata = self
            .catalog_model(kind, id)
            .and_then(|m| self.metadata(kind, m));
        let scores = metadata
            .as_ref()
            .map(|m| m.benchmarks.as_slice())
            .unwrap_or_default();
        let index = scores
            .iter()
            .find(|s| s.metric.to_lowercase().contains("intelligence"));
        let speed = scores
            .iter()
            .find(|s| s.metric.to_lowercase().contains("tok/s"));
        let mut parts = Vec::new();
        if let Some(multiplier) = metadata.as_ref().and_then(|m| m.credit_multiplier) {
            parts.push(format!("{multiplier}× Kiro credits"));
        }
        if let Some(index) = index {
            parts.push(format!("Index {:.1}", index.score));
        }
        if let Some(speed) = speed {
            parts.push(format!("{:.0} tok/s est.", speed.score));
        }
        let summary = parts.join("  ");
        let details = index
            .into_iter()
            .chain(speed)
            .map(|s| {
                format!(
                    "{}: {:.1}\n{}{}{}",
                    s.metric,
                    s.score,
                    s.source,
                    s.date
                        .as_ref()
                        .map(|d| format!("\n{d}"))
                        .unwrap_or_default(),
                    s.method
                        .as_ref()
                        .map(|m| format!("\n{m}"))
                        .unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let prefix = if quick { "quick-model" } else { "model" };
        div()
            .id(SharedString::from(format!("{prefix}-identity-{ix}")))
            .debug_selector(move || format!("{prefix}-identity-{ix}"))
            .flex_1()
            .min_w_0()
            .px(px(if quick { 0. } else { 6. }))
            .flex_col()
            .justify_center()
            .child(div().truncate().child(name))
            .when(!summary.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(9.))
                        .line_height(px(11.))
                        .text_color(content(0.5))
                        .truncate()
                        .child(summary),
                )
            })
            .when(!details.is_empty(), |d| {
                d.tooltip(move |_, cx| cx.new(|_| ModelTooltip(details.clone())).into())
            })
            .into_any_element()
    }
    fn row_metadata(&self, kind: Kind, model_id: Option<&str>) -> ModelRowMetadata {
        let catalog_model = self.catalog_model(kind, model_id);
        let resolved = catalog_model.and_then(|m| self.metadata(kind, m));
        let metadata = resolved.as_ref();
        let limits = metadata.and_then(|meta| meta.limits.as_ref());
        let capabilities = metadata.and_then(|meta| meta.capabilities.as_ref());
        let pricing = metadata.and_then(|meta| meta.pricing.as_ref());
        let is_free = metadata.is_some_and(|m| m.is_free_pricing());
        let is_unknown = metadata.is_some_and(|m| m.is_unknown_pricing());

        ModelRowMetadata {
            context: limits.and_then(|l| l.context),
            vision: capabilities.is_some_and(|c| c.vision),
            input_price: if is_free {
                Some(0.0)
            } else {
                pricing.and_then(|p| p.input)
            },
            output_price: if is_free {
                Some(0.0)
            } else {
                pricing.and_then(|p| p.output)
            },
            is_free,
            is_unknown,
        }
    }
    fn column_header(&self, quick: bool) -> AnyElement {
        div()
            .h(px(20.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .when(quick, |d| d.px_2())
            .when(!quick, |d| d.px_1())
            .text_size(px(10.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(content(0.45))
            .border_b_1()
            .border_color(content(0.06))
            .child(div().flex_1().min_w_0().px(px(6.)).child("Model"))
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_align(gpui::TextAlign::Right)
                    .child("Context"),
            )
            .child(
                div()
                    .w(px(20.))
                    .flex_shrink_0()
                    .text_align(gpui::TextAlign::Center)
                    .id("model-vision-header")
                    .aria_label("Vision support")
                    .child(icon("eye", 12.).text_color(content(0.45))),
            )
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_align(gpui::TextAlign::Right)
                    .child("In $/M"),
            )
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_align(gpui::TextAlign::Right)
                    .child("Out $/M"),
            )
            .child(div().w(px(if quick { 92. } else { 76. })).flex_shrink_0())
            .into_any_element()
    }
    fn row_columns(&self, ix: usize, quick: bool, kind: Kind, id: Option<&str>) -> AnyElement {
        let metadata = self.row_metadata(kind, id);
        let prefix = if quick { "quick-model" } else { "model" };
        let cell = |name: &str, width: f32, value: SharedString| {
            let selector = format!("{prefix}-{name}-{ix}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .w(px(width))
                .flex_shrink_0()
                .overflow_hidden()
                .text_size(px(11.))
                .text_color(content(0.6))
                .text_align(gpui::TextAlign::Right)
                .aria_label(value.clone())
                .child(value)
        };
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(cell("context", 48., format_context(metadata.context)))
            .child(
                div()
                    .id(SharedString::from(format!("{prefix}-modality-{ix}")))
                    .debug_selector(move || format!("{prefix}-modality-{ix}"))
                    .w(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .aria_label(if metadata.vision {
                        "Vision supported"
                    } else {
                        "Vision not reported"
                    })
                    .when(metadata.vision, |d| {
                        d.child(icon("eye", 12.).text_color(content(0.5)))
                    }),
            )
            .child(cell(
                "price-in",
                48.,
                format_price(metadata.input_price, metadata.is_free, metadata.is_unknown),
            ))
            .child(cell(
                "price-out",
                48.,
                format_price(metadata.output_price, metadata.is_free, metadata.is_unknown),
            ))
            .into_any_element()
    }
    fn favorite(&self, kind: Kind, id: Option<&str>, cx: &gpui::App) -> bool {
        cx.try_global::<crate::settings::Preferences>()
            .is_some_and(|prefs| {
                prefs
                    .favorite_models
                    .iter()
                    .any(|c| c.provider == kind.id() && c.model.as_deref() == id)
            })
    }
    fn toggle_favorite(&mut self, kind: Kind, id: Option<String>, cx: &mut Context<Self>) {
        if !cx.has_global::<crate::settings::Preferences>() {
            return;
        }
        cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
            let before = prefs.favorite_models.len();
            prefs
                .favorite_models
                .retain(|c| !(c.provider == kind.id() && c.model == id));
            if prefs.favorite_models.len() == before {
                prefs.favorite_models.push(crate::settings::ModelChoice {
                    provider: kind.id().into(),
                    model: id,
                });
            }
        });
        cx.notify();
    }
    pub(crate) fn allow_provider_switch(mut self, allowed: bool) -> Self {
        self.switch_allowed = allowed;
        self
    }
    pub(crate) fn run_model_check(
        &mut self,
        kind: Kind,
        model_selector: String,
        cx: &mut Context<Self>,
    ) {
        if kind != Kind::Omp
            || self.remote_project.is_some()
            || self.model_checks.get(&model_selector) == Some(&ModelCheckStatus::Checking)
        {
            return;
        }
        self.model_checks
            .insert(model_selector.clone(), ModelCheckStatus::Checking);
        cx.notify();
        let profile = self.profiles.get(&kind).cloned().unwrap_or_default();
        let selector = model_selector.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.model_check_cancellations
            .insert(selector.clone(), cancel.clone());
        let work = cx.background_executor().spawn(async move {
            monocode_core::catalog::check_model_with_cancel(
                kind,
                &selector,
                &profile,
                std::time::Duration::from_secs(20),
                Some(cancel),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let status = match result {
                    Ok(resp) => {
                        if let Some(working) = resp.working.into_iter().next() {
                            ModelCheckStatus::Success {
                                latency_ms: working.latency_ms,
                            }
                        } else if let Some(failed) = resp.failed.into_iter().next() {
                            ModelCheckStatus::Failed {
                                error: failed
                                    .error
                                    .unwrap_or_else(|| "Probe request failed".into()),
                            }
                        } else {
                            ModelCheckStatus::Failed {
                                error: "No response from model probe".into(),
                            }
                        }
                    }
                    Err(err) => ModelCheckStatus::Failed { error: err },
                };
                this.model_check_cancellations.remove(&model_selector);
                this.model_check_times.insert(
                    model_selector.clone(),
                    chrono::Utc::now().timestamp_millis().max(0) as u64,
                );
                this.model_checks.insert(model_selector, status);
                cx.notify();
            });
        })
        .detach();
    }
    /// Like the Tauri picker, hide providers whose CLI isn't installed once the
    /// probe settles. The session's own provider always stays.
    fn probe_installed(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.remote_project.is_some() {
            return;
        }
        let work = cx.background_executor().spawn(async move {
            Kind::ALL
                .into_iter()
                .filter(|kind| monocode_core::provider::resolve(*kind).is_none())
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let missing = work.await;
            let _ = this.update(cx, |this, cx| {
                for kind in missing {
                    if !this.missing.contains(&kind) {
                        this.missing.push(kind);
                    }
                }
                // Warm installed providers while the picker is open, so changing
                // tabs does not begin discovery only after the user's click.
                for kind in Kind::ALL {
                    if !this.missing.contains(&kind)
                        && !this.catalogs.iter().any(|(k, _)| *k == kind)
                    {
                        this.discover(kind, cx);
                    }
                }
                if let ModelTab::Harness(selected) = this.tab
                    && selected != this.provider
                    && this.missing.contains(&selected)
                {
                    this.tab = ModelTab::Harness(this.provider);
                }
                if this.query(cx).is_empty() {
                    this.highlighted = this.current_index(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn discover(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if cfg!(test) || self.loading.contains(&kind) {
            return;
        }
        if let Some(project) = self.remote_project.clone() {
            self.loading = Kind::ALL.to_vec();
            let work = cx
                .background_executor()
                .spawn(async move { catalog::remote_catalog(&project) });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    this.loading.clear();
                    match result {
                        Ok(catalog) => {
                            this.missing = Kind::ALL
                                .into_iter()
                                .filter(|kind| !catalog.providers.contains(kind))
                                .collect();
                            this.remote_providers = Some(catalog.providers);
                            this.catalogs = catalog.models.into_iter().collect();
                            this.errors = catalog.errors.into_iter().collect();
                            if let ModelTab::Harness(selected) = this.tab
                                && this.missing.contains(&selected)
                                && selected != this.provider
                            {
                                this.tab = ModelTab::Harness(this.provider);
                            }
                        }
                        Err(error) => {
                            this.errors = Kind::ALL
                                .into_iter()
                                .map(|kind| (kind, error.clone()))
                                .collect();
                        }
                    }
                    this.highlighted = this.current_index(cx);
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let profile = self.profiles.get(&kind).cloned().unwrap_or_default();
        if let Some(models) = catalog::cached_models_for(kind, &profile) {
            self.catalogs.retain(|(k, _)| *k != kind);
            self.catalogs.push((kind, models));
        }
        self.loading.push(kind);
        self.errors.retain(|(k, _)| *k != kind);
        let work = cx.background_executor().spawn({
            let profile = self.profiles.get(&kind).cloned().unwrap_or_default();
            async move {
                let result = catalog::models_for(kind, &profile);
                // Missing is a fact about the binary, not about the message it
                // produced. Resolve on the worker so the UI never probes paths.
                let missing = result.is_err() && provider::resolve(kind).is_none();
                (result, missing)
            }
        });
        cx.spawn(async move |this, cx| {
            let (result, missing) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.loading.retain(|k| *k != kind);
                match result {
                    Ok(models) => {
                        this.catalogs.retain(|(k, _)| *k != kind);
                        this.catalogs.push((kind, models));
                    }
                    Err(error) => this.errors.push((kind, error)),
                }
                this.missing.retain(|k| *k != kind);
                if missing {
                    this.missing.push(kind);
                }
                if this.query(cx).is_empty() {
                    this.highlighted = this.current_index(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn search_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
    fn query(&self, cx: &gpui::App) -> String {
        self.search.read(cx).content.to_lowercase()
    }
    fn entries(&self, cx: &gpui::App) -> Vec<ModelEntry> {
        let ModelTab::Harness(kind) = self.tab else {
            let query = self.query(cx);
            return cx
                .try_global::<crate::settings::Preferences>()
                .into_iter()
                .flat_map(|prefs| &prefs.favorite_models)
                .filter_map(|choice| {
                    let kind = Kind::parse(&choice.provider)?;
                    if kind != self.provider && self.hidden.iter().any(|id| id == kind.id()) {
                        return None;
                    }
                    let name = self.saved_model_name(kind, choice.model.as_deref());
                    let name: SharedString = format!("{} · {}", kind.label(), name).into();
                    if !query.is_empty() && !name.to_lowercase().contains(&query) {
                        return None;
                    }
                    Some(ModelEntry {
                        kind,
                        id: choice.model.clone(),
                        name,
                        enabled: self.enabled(kind),
                    })
                })
                .collect();
        };
        let enabled = self.enabled(kind);
        let mut entries = vec![ModelEntry {
            kind,
            id: None,
            name: "Default".into(),
            enabled,
        }];
        if let Some(prefs) = cx.try_global::<crate::settings::Preferences>() {
            for choice in &prefs.recent_models {
                if choice.provider == kind.id()
                    && choice.model.is_some()
                    && !entries.iter().any(|entry| entry.id == choice.model)
                {
                    entries.push(ModelEntry {
                        kind,
                        id: choice.model.clone(),
                        name: self.saved_model_name(kind, choice.model.as_deref()),
                        enabled,
                    });
                }
            }
        }
        if let Some((_, catalog)) = self.catalogs.iter().find(|(k, _)| *k == kind) {
            let additional: Vec<_> = catalog
                .iter()
                .filter(|model| {
                    model.id != "default"
                        && !entries
                            .iter()
                            .any(|entry| entry.id.as_deref() == Some(model.id.as_str()))
                })
                .map(|model| ModelEntry {
                    kind,
                    id: Some(model.id.clone()),
                    name: model_display_name(kind, &model.id, &model.name),
                    enabled,
                })
                .collect();
            entries.extend(additional);
        } else if kind == Kind::Claude && self.remote_project.is_none() {
            // Stable CLI aliases remain usable while discovery is loading.
            let additional: Vec<_> = [("sonnet", "Sonnet"), ("opus", "Opus"), ("haiku", "Haiku")]
                .into_iter()
                .filter(|(id, _)| !entries.iter().any(|entry| entry.id.as_deref() == Some(*id)))
                .map(|(id, name)| ModelEntry {
                    kind,
                    id: Some(id.into()),
                    name: name.into(),
                    enabled,
                })
                .collect();
            entries.extend(additional);
        }
        // An override from the environment that the catalog doesn't name.
        if kind == self.provider
            && let Some(id) = &self.current
            && !entries.iter().any(|e| e.id.as_ref() == Some(id))
        {
            entries.push(ModelEntry {
                kind,
                id: Some(id.clone()),
                name: model_name(kind, Some(id)),
                enabled,
            });
        }
        let query = self.query(cx);
        entries
            .into_iter()
            .filter(|e| {
                query.is_empty()
                    || format!("{} {}", e.name, kind.label())
                        .to_lowercase()
                        .contains(&query)
            })
            .collect()
    }
    fn enabled(&self, kind: Kind) -> bool {
        (kind == self.provider || self.switch_allowed)
            && !self.missing.contains(&kind)
            && (self.remote_project.is_none()
                || self
                    .remote_providers
                    .as_ref()
                    .is_some_and(|providers| providers.contains(&kind)))
    }
    fn saved_model_name(&self, kind: Kind, id: Option<&str>) -> SharedString {
        self.catalogs
            .iter()
            .find(|(provider, _)| *provider == kind)
            .and_then(|(_, models)| models.iter().find(|model| Some(model.id.as_str()) == id))
            .map(|model| model_display_name(kind, &model.id, &model.name))
            .unwrap_or_else(|| model_name(kind, id))
    }
    fn current_index(&self, cx: &gpui::App) -> usize {
        self.entries(cx)
            .iter()
            .position(|entry| entry.kind == self.provider && entry.id == self.current)
            .unwrap_or(0)
    }
    fn select_tab(&mut self, tab: ModelTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        if cx.has_global::<crate::settings::Preferences>() {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.model_picker_tab = Some(
                    match tab {
                        ModelTab::Favorites => "favorites",
                        ModelTab::Harness(kind) => kind.id(),
                    }
                    .into(),
                );
            });
        }
        if let ModelTab::Harness(kind) = tab
            && !self.catalogs.iter().any(|(k, _)| *k == kind)
            && !self.errors.iter().any(|(k, _)| *k == kind)
        {
            self.discover(kind, cx);
        }
        self.search.update(cx, |search, cx| {
            search.take(cx);
        });
        self.highlighted = self.current_index(cx);
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }
    fn step(&mut self, direction: isize, cx: &mut Context<Self>) {
        let count = self.entries(cx).len();
        if count > 0 {
            self.highlighted =
                (self.highlighted as isize + direction).clamp(0, count as isize - 1) as usize;
            cx.notify();
        }
    }
    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries(cx).into_iter().nth(ix)
            && entry.enabled
        {
            remember_model(entry.kind, entry.id.clone(), cx);
            cx.emit(ModelPicked(entry.kind, entry.id));
        }
    }
    fn tab(&self, tab: ModelTab, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.tab == tab;
        let (id, label): (&'static str, SharedString) = match tab {
            ModelTab::Favorites => ("model-tab-favorites", "Favorites".into()),
            ModelTab::Harness(kind) => (
                if kind == Kind::Claude {
                    "model-tab-claude"
                } else if kind == Kind::Codex {
                    "model-tab-codex"
                } else {
                    kind.id()
                },
                kind.label().into(),
            ),
        };
        div()
            .id(id)
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(selected)
            .group(id)
            .cursor_pointer()
            .flex_shrink_0()
            .size(px(32.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |d| d.bg(content(0.12)))
            .when(!selected, |d| d.hover(|s| s.bg(content(0.08))))
            .child(match tab {
                ModelTab::Favorites => icon(if selected { "star-filled" } else { "star" }, 16.)
                    .text_color(content(if selected { 1. } else { 0.45 }))
                    .group_hover(id, |s| s.text_color(content(1.)))
                    .into_any_element(),
                ModelTab::Harness(kind) => provider_icon(kind.id(), 16.).into_any_element(),
            })
            // Hovering an unselected provider selects it, as in the rail.
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered && !this.quick {
                    this.select_tab(tab, window, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.select_tab(tab, window, cx)))
            .into_any()
    }
    fn render_model_details(
        &self,
        kind: Kind,
        model_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_str = model_id.unwrap_or("default");
        let catalog_model =
            self.catalogs
                .iter()
                .find(|(k, _)| *k == kind)
                .and_then(|(_, models)| {
                    models.iter().find(|m| {
                        if let Some(id) = model_id {
                            m.id == id || m.alias_target.as_deref() == Some(id)
                        } else {
                            m.default || m.id == "default"
                        }
                    })
                });

        let alias_target = catalog_model.and_then(|m| m.alias_target.as_deref());
        let resolved = catalog_model.and_then(|m| self.metadata(kind, m));
        let empty_benchmarks = Vec::new();
        let catalog_benchmarks = resolved
            .as_ref()
            .map(|meta| meta.benchmarks.as_slice())
            .unwrap_or(&empty_benchmarks);

        let benchmarks =
            catalog::insights::resolve_benchmarks(id_str, alias_target, catalog_benchmarks);

        let profile = self.profiles.get(&kind).cloned().unwrap_or_default();
        let measured_speed =
            catalog::insights::measured_speed_for(kind, id_str, &profile).or_else(|| {
                alias_target.and_then(|target| {
                    catalog::insights::measured_speed_for(kind, target, &profile)
                })
            });

        let metadata = resolved.as_ref();
        let pricing = metadata.and_then(|meta| meta.pricing.as_ref());
        let limits = metadata.and_then(|meta| meta.limits.as_ref());
        let capabilities = metadata.and_then(|meta| meta.capabilities.as_ref());
        let is_unknown = metadata.is_some_and(|m| m.is_unknown_pricing());
        let is_free = metadata.is_some_and(|m| m.is_free_pricing());

        let mut card = div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex_col()
            .gap_1()
            .p_2()
            .mt_1()
            .mb_1()
            .rounded(px(6.))
            .bg(content(0.04))
            .text_size(px(11.))
            .text_color(content(0.85));

        if let Some(online) = catalog_model.and_then(|m| self.online_match(kind, m)) {
            let fetched = chrono::DateTime::from_timestamp(online.fetched_at, 0)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| "unknown".into());
            let mut description = if online.facts {
                format!("models.dev · {} · fetched {fetched}", online.canonical_id)
            } else {
                online.canonical_id.clone()
            };
            if let Some(at) = online.metrics_fetched_at {
                let fetched = chrono::DateTime::from_timestamp(at, 0)
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_else(|| "unknown".into());
                description.push_str(&format!("\nOMP public catalogue · fetched {fetched}"));
            }
            if online.online_pricing {
                description.push_str(
                    "\nPublished text API reference prices; subscription charges may differ.",
                );
                if online.route.is_none() {
                    description.push_str(" Price is for the model's original API, not this host.");
                }
                if online.tiered {
                    description
                        .push_str(" Base tier shown; long-context or service tiers can cost more.");
                }
            }
            card = card.child(
                div()
                    .text_size(px(10.))
                    .text_color(content(0.5))
                    .child(description),
            );
        }

        if let Some(multiplier) = metadata.and_then(|m| m.credit_multiplier) {
            card = card.child(format!(
                "Kiro credits: {multiplier}× · reported by Kiro CLI"
            ));
        }

        // 1. Pricing row
        if is_unknown {
            let source_label = pricing
                .and_then(|p| p.source.as_deref())
                .unwrap_or("catalog");
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.65))
                            .child("Pricing: unknown"),
                    )
                    .child(
                        div()
                            .text_color(content(0.45))
                            .text_size(px(10.))
                            .child(source_label.to_string()),
                    ),
            );
        } else if is_free {
            let source_label = pricing
                .and_then(|p| p.source.as_deref())
                .unwrap_or("catalog");
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(accent_color())
                            .child("Free"),
                    )
                    .child(
                        div()
                            .text_color(content(0.45))
                            .text_size(px(10.))
                            .child(source_label.to_string()),
                    ),
            );
        } else if let Some(p) = pricing {
            let fmt_rate = |rate: f64| {
                if rate == 0.0 {
                    "$0".to_string()
                } else if rate < 0.01 {
                    format!("${rate:.4}")
                } else {
                    format!("${rate:.2}")
                }
            };
            let mut price_parts = Vec::new();
            if let Some(inp) = p.input {
                price_parts.push(format!("{}/M in", fmt_rate(inp)));
            }
            if let Some(out) = p.output {
                price_parts.push(format!("{}/M out", fmt_rate(out)));
            }
            if let Some(cr) = p.cache_read {
                price_parts.push(format!("{}/M cache read", fmt_rate(cr)));
            }
            if let Some(cw) = p.cache_write {
                price_parts.push(format!("{}/M cache write", fmt_rate(cw)));
            }
            if !price_parts.is_empty() {
                let source_label = p.source.as_deref().unwrap_or("catalog");
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(price_parts.join(" · ")),
                        )
                        .child(
                            div()
                                .text_color(content(0.45))
                                .text_size(px(10.))
                                .child(source_label.to_string()),
                        ),
                );
            }
        }

        // 2. Limits & Capabilities row
        let mut limit_parts = Vec::new();
        if let Some(l) = limits {
            if let Some(ctx) = l.context {
                if ctx >= 1_000_000 {
                    limit_parts.push(format!("{}M context", ctx / 1_000_000));
                } else if ctx >= 1_000 {
                    limit_parts.push(format!("{}k context", ctx / 1_000));
                } else {
                    limit_parts.push(format!("{ctx} context"));
                }
            }
            if let Some(out) = l.output {
                if out >= 1_000 {
                    limit_parts.push(format!("{}k max output", out / 1_000));
                } else {
                    limit_parts.push(format!("{out} max output"));
                }
            }
        }

        let mut badges = Vec::new();
        if let Some(c) = capabilities {
            if c.vision {
                badges.push("Vision");
            }
            if c.tools {
                badges.push("Tools");
            }
            if c.reasoning {
                badges.push("Reasoning");
            }
            for custom in &c.custom {
                badges.push(custom.as_str());
            }
        }

        if !limit_parts.is_empty() || !badges.is_empty() {
            let mut row = div().flex().items_center().flex_wrap().gap_2();
            if !limit_parts.is_empty() {
                row = row.child(
                    div()
                        .text_color(content(0.7))
                        .child(limit_parts.join(" · ")),
                );
            }
            for badge in badges {
                row = row.child(
                    div()
                        .px_1()
                        .rounded(px(3.))
                        .bg(content(0.08))
                        .text_color(content(0.9))
                        .text_size(px(10.))
                        .child(badge.to_string()),
                );
            }
            card = card.child(row);
        }

        // 3. Benchmarks
        if !benchmarks.is_empty() {
            let mut bench_list = div().flex_col().gap_0p5();
            for b in &benchmarks {
                let mut prov = b.source.clone();
                if let Some(d) = &b.date {
                    prov.push_str(&format!(", {d}"));
                }
                if let Some(m) = &b.method {
                    prov.push_str(&format!(", {m}"));
                }
                bench_list = bench_list.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(div().child(format!("{}: {:.1}", b.metric, b.score)))
                        .child(
                            div()
                                .text_color(content(0.45))
                                .text_size(px(10.))
                                .child(prov),
                        ),
                );
            }
            card = card.child(bench_list);
        }

        // 4. Measured Generation Speed (Clearly Local Observation)
        let speed_row =
            if let Some(speed) = measured_speed {
                let speed_text = if let (Some(gen_tps), Some(ttft)) = (
                    speed.generation_tokens_per_second,
                    speed.average_ttft_millis,
                ) {
                    format!(
                        "{:.1} tok/s gen (TTFT {}ms) · {:.1} tok/s end-to-end",
                        gen_tps, ttft, speed.tokens_per_second
                    )
                } else {
                    let ttft = speed
                        .average_ttft_millis
                        .map(|ms| format!(" · first token {ms}ms"))
                        .unwrap_or_default();
                    format!("{:.1} tok/s end to end{ttft}", speed.tokens_per_second)
                };
                div()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(accent_color())
                                    .child(speed_text),
                            )
                            .child(div().text_color(content(0.45)).text_size(px(10.)).child(
                                format!(
                                    "{} runs · {} tokens",
                                    speed.sample_count, speed.total_tokens
                                ),
                            )),
                    )
                    .child(
                        div()
                            .text_color(content(0.4))
                            .text_size(px(9.5))
                            .child("Account-scoped local observation (not an external benchmark)"),
                    )
            } else {
                div()
                    .text_color(content(0.45))
                    .text_size(px(10.))
                    .child("Local speed: No runs recorded yet on this account")
            };
        card = card.child(speed_row);

        // 5. Explicit Model Check (OMP configured binary probe JSON mode)
        if kind == Kind::Omp && self.remote_project.is_none() {
            let check_status = self.model_checks.get(id_str);
            let selector = id_str.to_string();
            let check_row = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .pt_1()
                .mt_0p5()
                .border_t_1()
                .border_color(content(0.06));

            let (status_elem, action_btn) = match check_status {
                Some(ModelCheckStatus::Checking) => (
                    div()
                        .text_color(content(0.6))
                        .text_size(px(10.5))
                        .child("Checking model connectivity…"),
                    Some("Cancel"),
                ),
                Some(ModelCheckStatus::Success { latency_ms }) => (
                    div()
                        .text_color(accent_color())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_size(px(10.5))
                        .child(format!("✓ Probe OK ({latency_ms}ms)")),
                    Some("Re-check"),
                ),
                Some(ModelCheckStatus::Failed { error }) => (
                    div()
                        .text_color(content(0.6))
                        .text_size(px(10.5))
                        .child(format!("✗ Probe failed: {error}")),
                    Some("Retry"),
                ),
                None => (
                    div()
                        .text_color(content(0.5))
                        .text_size(px(10.5))
                        .child("Check with OMP · sends a small model request"),
                    Some("Check model"),
                ),
            };

            let mut row = check_row.child(status_elem);
            if let Some(btn_label) = action_btn {
                let sel = selector.clone();
                row = row.child(
                    div()
                        .id(gpui::ElementId::Name(
                            format!("model-check-btn-{selector}").into(),
                        ))
                        .role(Role::Button)
                        .cursor_pointer()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(content(0.08))
                        .hover(|s| s.bg(content(0.14)))
                        .text_size(px(10.5))
                        .text_color(content(0.9))
                        .child(btn_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(cancel) = this.model_check_cancellations.get(&sel) {
                                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            } else {
                                this.run_model_check(kind, sel.clone(), cx);
                            }
                        })),
                );
            }
            card = card.child(row);
            if let Some(at) = self
                .model_check_times
                .get(id_str)
                .and_then(|at| chrono::DateTime::from_timestamp_millis(*at as i64))
            {
                card = card.child(div().text_size(px(9.5)).text_color(content(0.45)).child(
                    format!(
                        "Checked {}",
                        at.with_timezone(&chrono::Local).format("%d %b %H:%M:%S")
                    ),
                ));
            }
        }

        card.into_any_element()
    }
}
impl Render for ModelList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.quick {
            return self.render_quick(cx);
        }
        let entries = self.entries(cx);
        let kind = match self.tab {
            ModelTab::Harness(kind) => Some(kind),
            _ => None,
        };
        let loading = kind.is_some_and(|kind| self.loading.contains(&kind));
        let error = kind.and_then(|kind| {
            self.errors
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, error)| error.clone())
        });
        let empty = match (self.tab, self.query(cx).is_empty()) {
            (ModelTab::Favorites, true) if entries.is_empty() => Some("No favorite models"),
            _ if entries.is_empty() => Some("No matching models"),
            _ => None,
        };
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(ix, entry)| {
                let highlighted = self.highlighted == ix && entry.enabled;
                let current = entry.kind == self.provider && entry.id == self.current;
                let starred = self.favorite(entry.kind, entry.id.as_deref(), cx);
                let (star_kind, star_id) = (entry.kind, entry.id.clone());
                let row_group: SharedString = format!("model-row-{ix}").into();
                let model_key = format!("{}:{}", entry.kind.id(), entry.id.as_deref().unwrap_or("default"));
                let is_expanded = self.expanded_model.as_deref() == Some(&model_key);
                let mut row = div()
                    .id(("model-row", ix))
                    .group(row_group.clone())
                    .flex_shrink_0()
                    .flex_col()
                    .rounded(px(8.))
                    .text_size(px(13.))
                    .text_color(content(if entry.enabled { 1. } else { 0.3 }))
                    .when(highlighted, |d| d.bg(content(0.1)))
                    .when(!highlighted && entry.enabled, |d| {
                        d.hover(|s| s.bg(content(0.05)))
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.highlighted = ix;
                            cx.notify();
                        }
                    }));

                let header = div()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(("model-option", ix))
                            .role(Role::ListBoxOption)
                            .aria_label(entry.name.clone())
                            .aria_selected(current)
                            .when(!entry.enabled, |d| {
                                d.aria_description(if self.missing.contains(&entry.kind) {
                                    if self.remote_project.is_some() { "This provider is not installed on the connected machine. Install it there, then retry model discovery" } else { "This provider is not installed. Install it, then retry model discovery" }
                                } else {
                                    "Wait for the current turn to finish before switching providers"
                                })
                            })
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px_1()
                            .flex()
                            .items_center()
                            .child(self.model_identity(entry.kind, entry.id.as_deref(), entry.name.clone(), ix, false))
                            .child(self.row_columns(ix, false, entry.kind, entry.id.as_deref())
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx))),
                    )
                    .child(
                        div()
                            .id(("model-details-toggle", ix))
                            .debug_selector(move || format!("model-details-toggle-{ix}"))
                            .role(Role::Button)
                            .aria_label(if is_expanded { "Collapse model details" } else { "Expand model details" })
                            .cursor_pointer()
                            .size(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(if is_expanded { "chevron-down" } else { "chevron-right" }, 12.)
                                    .text_color(content(if is_expanded { 0.85 } else { 0.4 })),
                            )
                            .on_click(cx.listener({
                                let model_key = model_key.clone();
                                move |this, _, _, cx| {
                                    this.expanded_model = if this.expanded_model.as_deref() == Some(&model_key) {
                                        None
                                    } else {
                                        Some(model_key.clone())
                                    };
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .id(("model-star", ix))
                            .debug_selector(move || format!("model-star-{ix}"))
                            .role(Role::Button)
                            .aria_label(favorite_label(starred, &entry.name))
                            .cursor_pointer()
                            .size(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            // Revealed by hovering the row until it is a favorite.
                            .when(!starred, |d| {
                                d.opacity(0.)
                                    .group_hover(row_group.clone(), |s| s.opacity(1.))
                            })
                            .child(
                                icon(if starred { "star-filled" } else { "star" }, 14.)
                                    .text_color(content(if starred { 0.6 } else { 0.35 })),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_favorite(star_kind, star_id.clone(), cx)
                            })),
                    )
                    .child(
                        div().size(px(24.)).flex_shrink_0().flex().items_center().justify_center()
                            .when(current, |d| d.child(icon("check-2", 14.).text_color(content(0.55)))));

                row = row.child(header);
                if is_expanded {
                    row = row.child(self.render_model_details(entry.kind, entry.id.as_deref(), cx));
                }
                row.into_any()
            })
            .collect();
        div()
            .id("model-flyout")
            .role(Role::Dialog)
            .aria_label("Models")
            .size_full()
            .min_h_0()
            .flex()
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.highlighted, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("model-providers")
                    .role(Role::TabList)
                    .aria_label("Providers")
                    .w(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .items_center()
                    .gap_1()
                    .p(px(6.))
                    .border_r_1()
                    .border_color(content(0.07))
                    .child(self.tab(ModelTab::Favorites, cx))
                    .children(
                        Kind::ALL
                            .into_iter()
                            .filter(|kind| {
                                if self.remote_project.is_some() {
                                    *kind == self.provider
                                        || self
                                            .remote_providers
                                            .as_ref()
                                            .is_some_and(|providers| providers.contains(kind))
                                } else {
                                    *kind == self.provider
                                        || (!self.hidden.iter().any(|id| id == kind.id())
                                            && !self.missing.contains(kind))
                                }
                            })
                            .map(|kind| self.tab(ModelTab::Harness(kind), cx)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py(px(10.))
                            .border_b_1()
                            .border_color(content(0.07))
                            .text_color(content(1.))
                            .child(icon("search", 14.).text_color(content(0.5)))
                            .child(div().flex_1().min_w_0().child(self.search.clone())),
                    )
                    .child(self.column_header(false))
                    .child(
                        div()
                            .id("model-list")
                            .role(Role::ListBox)
                            .aria_label("Models")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_1()
                            .flex()
                            .flex_col()
                            .when_some(empty, |d, text| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_3()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child(text),
                                )
                            })
                            .children(rows)
                            .when(loading, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child("Loading models…"),
                                )
                            })
                            .when_some(error, |d, error| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child(error)
                                        .child(
                                            chip_button(
                                                "retry-models",
                                                Some("refresh-cw"),
                                                "Retry",
                                                Chip::Quiet,
                                            )
                                            .aria_label("Retry model discovery")
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(kind) = kind {
                                                        this.discover(kind, cx);
                                                        cx.notify();
                                                    }
                                                }),
                                            ),
                                        ),
                                )
                            }),
                    )
                    .child(self.online_footer(cx)),
            )
            .into_any_element()
    }
}
impl ModelList {
    fn render_quick(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.entries(cx);
        let kind = match self.tab {
            ModelTab::Harness(kind) => Some(kind),
            _ => None,
        };
        let loading = kind.is_some_and(|kind| self.loading.contains(&kind));
        let query = !self.query(cx).is_empty();
        let empty = entries.is_empty().then(|| {
            if query {
                "No matching models"
            } else if kind.is_none() {
                "No favorite models"
            } else if loading {
                "Loading models…"
            } else {
                "No models"
            }
        });
        let favorites = kind.is_none();
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(ix, entry)| {
                let highlighted = self.highlighted == ix;
                let current = entry.kind == self.provider && entry.id == self.current;
                let starred = self.favorite(entry.kind, entry.id.as_deref(), cx);
                let (star_kind, star_id) = (entry.kind, entry.id.clone());
                let model_key = format!(
                    "{}:{}",
                    entry.kind.id(),
                    entry.id.as_deref().unwrap_or("default")
                );
                let is_expanded = self.expanded_model.as_deref() == Some(&model_key);
                let mut row = div()
                    .id(("quick-model", ix))
                    .group("quick-model-row")
                    .flex_shrink_0()
                    .flex_col()
                    .rounded(px(8.))
                    .when(highlighted, |d| d.bg(content(0.1)))
                    .when(!highlighted, |d| d.hover(|s| s.bg(content(0.06))))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.highlighted = ix;
                            cx.notify();
                        }
                    }));

                let header = div()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(("quick-model-option", ix))
                            .role(Role::ListBoxOption)
                            .aria_label(entry.name.clone())
                            .aria_selected(current)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(13.))
                            .text_color(content(1.))
                            .when(!entry.enabled, |d| d.opacity(0.35))
                            .when(entry.enabled, |d| d.cursor_pointer())
                            .when(favorites, |d| d.child(provider_icon(entry.kind.id(), 14.)))
                            .child(self.model_identity(
                                entry.kind,
                                entry.id.as_deref(),
                                entry.name.clone(),
                                ix,
                                true,
                            ))
                            .child(self.row_columns(ix, true, entry.kind, entry.id.as_deref()))
                            .child(div().w(px(20.)).flex_shrink_0().when(current, |d| {
                                d.child(icon("check-2", 14.).text_color(accent_color()))
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx))),
                    )
                    .child(
                        div()
                            .id(("quick-model-details-toggle", ix))
                            .role(Role::Button)
                            .aria_label(if is_expanded {
                                "Collapse model details"
                            } else {
                                "Expand model details"
                            })
                            .cursor_pointer()
                            .size(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(
                                    if is_expanded {
                                        "chevron-down"
                                    } else {
                                        "chevron-right"
                                    },
                                    12.,
                                )
                                .text_color(content(if is_expanded { 0.85 } else { 0.4 })),
                            )
                            .on_click(cx.listener({
                                let model_key = model_key.clone();
                                move |this, _, _, cx| {
                                    this.expanded_model =
                                        if this.expanded_model.as_deref() == Some(&model_key) {
                                            None
                                        } else {
                                            Some(model_key.clone())
                                        };
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .id(("quick-model-star", ix))
                            .role(Role::Button)
                            .aria_label(favorite_label(starred, &entry.name))
                            .group("quick-model-star")
                            .cursor_pointer()
                            .size(px(32.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(if starred { "star-filled" } else { "star" }, 14.)
                                    .text_color(content(0.35))
                                    .group_hover("quick-model-star", |s| s.text_color(content(1.))),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_favorite(star_kind, star_id.clone(), cx)
                            })),
                    );

                row = row.child(header);
                if is_expanded {
                    row = row.child(self.render_model_details(entry.kind, entry.id.as_deref(), cx));
                }
                row.into_any_element()
            })
            .collect();
        let tabs: Vec<ModelTab> = std::iter::once(ModelTab::Favorites)
            .chain(
                Kind::ALL
                    .into_iter()
                    .filter(|kind| {
                        *kind == self.provider
                            || (!self.hidden.iter().any(|id| id == kind.id())
                                && !self.missing.contains(kind))
                    })
                    .map(ModelTab::Harness),
            )
            .collect();
        div()
            .id("quick-model-selector")
            .role(Role::Group)
            .aria_label("Model selector")
            .w_full()
            .flex()
            .flex_col()
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.highlighted, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("quick-model-providers")
                    .role(Role::TabList)
                    .aria_label("Providers")
                    .h(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(content(0.08))
                    .children(tabs.into_iter().map(|tab| {
                        let selected = self.tab == tab;
                        let id: SharedString = match tab {
                            ModelTab::Favorites => "quick-tab-favorites".into(),
                            ModelTab::Harness(kind) => format!("quick-tab-{}", kind.id()).into(),
                        };
                        let label = match tab {
                            ModelTab::Favorites => "Favorites",
                            ModelTab::Harness(kind) => kind.label(),
                        };
                        div()
                            .id(id.clone())
                            .role(Role::Tab)
                            .aria_label(label)
                            .aria_selected(selected)
                            .group(id.clone())
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |d| d.bg(content(0.1)))
                            .when(!selected, |d| {
                                d.opacity(0.4).hover(|s| s.opacity(1.).bg(content(0.06)))
                            })
                            .child(match tab {
                                ModelTab::Favorites => {
                                    icon(if selected { "star-filled" } else { "star" }, 16.)
                                        .text_color(content(1.))
                                        .into_any_element()
                                }
                                ModelTab::Harness(kind) => {
                                    provider_icon(kind.id(), 16.).into_any_element()
                                }
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_tab(tab, window, cx)
                            }))
                    })),
            )
            .child(
                div()
                    .h(px(40.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .border_b_1()
                    .border_color(content(0.08))
                    .text_size(px(13.))
                    .text_color(content(1.))
                    .child(icon("search", 14.).text_color(content(0.4)))
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            .child(self.column_header(true))
            .child(
                div()
                    .id("quick-model-list")
                    .role(Role::ListBox)
                    .aria_label("Models")
                    .h(px(240.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .when_some(empty, |d, text| {
                        d.child(
                            div()
                                .px_2()
                                .py_6()
                                .flex()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(content(0.45))
                                .child(text),
                        )
                    })
                    .children(rows),
            )
            .child(self.online_footer(cx))
            .into_any_element()
    }
}

pub(crate) enum ProjectPicked {
    Project(String),
    Mono(String),
    New,
    Remote,
}

pub(crate) struct PickerMono {
    pub id: String,
    pub name: String,
    pub mascot: String,
    pub color: u32,
}

/// ProjectPickerPopover: a search field over the projects, the current one
/// first and checked, and "New project" at the foot.
pub(crate) struct ProjectPicker {
    appearance:
        std::collections::HashMap<String, monocode_core::project_appearance::ProjectAppearance>,
    projects: Vec<String>,
    monos: Vec<PickerMono>,
    active_mono: Option<String>,
    current: String,
    active: usize,
    allow_remote: bool,
    search: Entity<input::Input>,
    _changed: Subscription,
}
impl EventEmitter<ProjectPicked> for ProjectPicker {}
impl ProjectPicker {
    pub(crate) fn new(projects: &[String], current: &str, cx: &mut Context<Self>) -> Self {
        let search = search_field("Search projects", "Search projects...", 0.35, cx);
        let changed = cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
            this.active = 0;
            cx.notify();
        });
        let mut projects: Vec<String> = projects.to_vec();
        if let Some(ix) = projects.iter().position(|p| p == current) {
            let first = projects.remove(ix);
            projects.insert(0, first);
        }
        Self {
            appearance: Default::default(),
            projects,
            monos: Vec::new(),
            active_mono: None,
            current: current.into(),
            active: 0,
            allow_remote: false,
            search,
            _changed: changed,
        }
    }
    pub(crate) fn search_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
    pub(crate) fn allow_remote(mut self) -> Self {
        self.allow_remote = true;
        self
    }
    pub(crate) fn appearance(
        mut self,
        appearance: std::collections::HashMap<
            String,
            monocode_core::project_appearance::ProjectAppearance,
        >,
    ) -> Self {
        self.appearance = appearance;
        self
    }
    pub(crate) fn monos(
        mut self,
        monos: Vec<PickerMono>,
        active: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        self.active_mono = active.filter(|id| monos.iter().any(|mono| &mono.id == id));
        if !monos.is_empty() {
            self.search.update(cx, |search, cx| {
                search.set_placeholder("Search monos and projects...", cx)
            });
        }
        self.monos = monos;
        self
    }
    fn matching_monos(&self, cx: &gpui::App) -> Vec<&PickerMono> {
        let query = self.search.read(cx).content.trim().to_lowercase();
        self.monos
            .iter()
            .filter(|mono| mono.name.to_lowercase().contains(&query))
            .collect()
    }
    fn label(&self, path: &str) -> String {
        self.appearance
            .get(path)
            .map_or_else(|| project_name(path), |a| a.label(path))
    }
    fn matches(&self, cx: &gpui::App) -> Vec<String> {
        let query = self.search.read(cx).content.to_lowercase();
        self.projects
            .iter()
            .filter(|path| {
                query.is_empty()
                    || format!("{}\n{}", self.label(path), path)
                        .to_lowercase()
                        .contains(&query)
            })
            .cloned()
            .collect()
    }
    fn step(&mut self, direction: isize, cx: &mut Context<Self>) {
        let count = self.matching_monos(cx).len() + self.matches(cx).len();
        if count > 0 {
            self.active = (self.active as isize + direction).clamp(0, count as isize - 1) as usize;
            cx.notify();
        }
    }
    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let monos = self.matching_monos(cx);
        if let Some(mono) = monos.get(ix) {
            cx.emit(ProjectPicked::Mono(mono.id.clone()));
        } else if let Some(path) = self
            .matches(cx)
            .into_iter()
            .nth(ix.saturating_sub(monos.len()))
        {
            cx.emit(ProjectPicked::Project(path));
        }
    }
}
/// `prettyParent`: the folder holding a project, with the home folder as `~`.
pub(crate) fn pretty_parent(path: &str) -> String {
    let parent = std::path::Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && parent.starts_with(&home) => {
            format!("~{}", &parent[home.len()..])
        }
        _ => parent,
    }
}
impl Render for ProjectPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let matches = self.matches(cx);
        let focused = self.search.focus_handle(cx).is_focused(window);
        let matching_monos = self.matching_monos(cx);
        let mono_count = matching_monos.len();
        let mut rows: Vec<AnyElement> = matching_monos
            .into_iter()
            .enumerate()
            .map(|(ix, mono)| {
                let active = self.active == ix;
                let current = self.active_mono.as_ref() == Some(&mono.id);
                div()
                    .id(("project-picker-mono", ix))
                    .debug_selector({
                        let id = mono.id.clone();
                        move || format!("project-picker-mono-{id}")
                    })
                    .role(Role::ListBoxOption)
                    .aria_label(format!("{}, Mono", mono.name))
                    .aria_selected(current)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(36.))
                    .px(px(10.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .text_color(content(if active { 1. } else { 0.75 }))
                    .when(active, |d| d.bg(content(0.1)))
                    .when(!active, |d| {
                        d.hover(|s| s.bg(content(0.05)).text_color(content(1.)))
                    })
                    .child(
                        div()
                            .size(px(16.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if current {
                                icon("check-2", 14.)
                                    .text_color(content(1.))
                                    .into_any_element()
                            } else {
                                crate::monos::avatar::avatar(
                                    &mono.mascot,
                                    mono.color,
                                    "idle",
                                    16.,
                                    true,
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(mono.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child("Mono"),
                    )
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.active = ix;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
                    .into_any_element()
            })
            .collect();
        rows.extend(matches.into_iter().enumerate().map(|(project_ix, path)| {
            let ix = mono_count + project_ix;
            let active = self.active == ix;
            let current = self.active_mono.is_none() && path == self.current;
            div()
                .id(("project-option", ix))
                .debug_selector(move || format!("project-picker-project-{project_ix}"))
                .role(Role::ListBoxOption)
                .aria_label(self.label(&path))
                .aria_description(path.clone())
                .aria_selected(current)
                .cursor_pointer()
                .flex_shrink_0()
                .h(px(36.))
                .px(px(10.))
                .gap(px(10.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .text_color(content(if active { 1. } else { 0.75 }))
                .when(active, |d| d.bg(content(0.1)))
                .when(!active, |d| {
                    d.hover(|s| s.bg(content(0.05)).text_color(content(1.)))
                })
                .child(
                    div()
                        .size(px(16.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if current {
                            icon("check-2", 14.)
                                .text_color(content(1.))
                                .into_any_element()
                        } else {
                            if path.starts_with("remote://") {
                                icon("globe", 14.)
                                    .text_color(content(0.6))
                                    .into_any_element()
                            } else {
                                crate::project_settings::project_icon(
                                    &self.appearance.get(&path).cloned().unwrap_or_default(),
                                    &path,
                                    14.,
                                )
                            }
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink_0()
                        .max_w(px(286. - 12. - 20. - 36.))
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(self.label(&path)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .max_w(px(112.))
                        .truncate()
                        .font_family("Menlo")
                        .text_size(px(11.))
                        .text_color(content(0.4))
                        .child(pretty_parent(&path)),
                )
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.active = ix;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
                .into_any()
        }));
        let empty = rows.is_empty();
        div()
            .id("project-picker")
            .debug_selector(|| "project-picker".into())
            .role(Role::Dialog)
            .aria_label("Project picker")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.active, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px_3()
                    .border_b_1()
                    .border_color(content(0.07))
                    .text_color(content(1.))
                    .child(icon("search", 16.).text_color(content(if focused {
                        0.7
                    } else {
                        0.45
                    })))
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            .child(
                div()
                    .id("project-list")
                    .role(Role::ListBox)
                    .aria_label(if self.monos.is_empty() {
                        "Projects"
                    } else {
                        "Monos and projects"
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px(px(10.))
                                .py(px(20.))
                                .flex()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(content(0.45))
                                .child(if self.monos.is_empty() {
                                    "No projects found"
                                } else {
                                    "No monos or projects found"
                                }),
                        )
                    })
                    .children(rows),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(content(0.07))
                    .p(px(6.))
                    .child(
                        div()
                            .id("project-new")
                            .role(Role::Button)
                            .aria_label("New project")
                            .group("project-new")
                            .cursor_pointer()
                            .h(px(36.))
                            .px(px(10.))
                            .gap(px(10.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .text_size(px(13.))
                            .text_color(content(0.75))
                            .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                            .child(
                                icon("plus", 16.)
                                    .text_color(content(0.75))
                                    .group_hover("project-new", |s| s.text_color(content(1.))),
                            )
                            .child("New project")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProjectPicked::New))),
                    )
                    .when(self.allow_remote, |d| {
                        d.child(
                            div()
                                .id("project-remote")
                                .role(Role::Button)
                                .aria_label("Open folder on a machine")
                                .cursor_pointer()
                                .h(px(36.))
                                .px(px(10.))
                                .gap(px(10.))
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .text_size(px(13.))
                                .text_color(content(0.75))
                                .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                                .child(icon("globe", 16.).text_color(content(0.75)))
                                .child("Open folder on a machine…")
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(ProjectPicked::Remote)),
                                ),
                        )
                    }),
            )
    }
}
