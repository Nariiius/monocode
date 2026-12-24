use super::*;
use crate::usage_dashboard::tests::{sample_receipt, test_dir};
use monocode_core::{
    accounts::{Account, Book},
    usage_history::UsageReceipt,
};

fn fixture_options() -> UsageFilterOptions {
    UsageFilterOptions {
        providers: (0..24).map(|ix| format!("provider-{ix:02}")).collect(),
        models: (0..24).map(|ix| format!("model-{ix:02}")).collect(),
        accounts: (0..24).map(|ix| format!("account-{ix:02}")).collect(),
        projects: (0..24)
            .map(|ix| format!("/work/team-{ix:02}/shared-name"))
            .collect(),
    }
}

#[test]
fn all_dimensions_include_every_distinct_value_and_preserve_keys() {
    let options = fixture_options();
    for dimension in FilterDimension::ALL {
        let rows = choices(dimension, &options, None, &Book::default(), &[]);
        // Every provider Monocode knows stays selectable beside the ledger's own.
        let expected = if dimension == FilterDimension::Provider {
            25 + monocode_core::provider::Kind::ALL.len()
        } else {
            25
        };
        assert_eq!(
            rows.len(),
            expected,
            "{dimension:?} must exceed the former chip limit"
        );
        assert_eq!(rows[0].value, None);
        for value in dimension.values(&options) {
            assert_eq!(
                rows.iter()
                    .filter(|row| row.value.as_ref() == Some(value))
                    .count(),
                1
            );
        }
    }
    let projects = choices(
        FilterDimension::Project,
        &options,
        None,
        &Book::default(),
        &[],
    );
    assert_eq!(projects[1].label, projects[24].label);
    assert_ne!(
        projects[1].detail, projects[24].detail,
        "same folder names keep their full paths"
    );
}

#[test]
fn labels_and_search_cover_account_names_source_labels_paths_and_ids() {
    let options = fixture_options();
    let book = Book {
        accounts: vec![Account {
            id: "account-23".into(),
            provider: "codex".into(),
            label: "Research Team".into(),
        }],
        ..Default::default()
    };
    let source = Source {
        harness: "claude".into(),
        root: "/imported".into(),
        account: "account-22".into(),
        label: "Claude / Archived Work".into(),
    };
    let rows = choices(FilterDimension::Account, &options, None, &book, &[source]);
    let named = rows
        .iter()
        .find(|row| row.value.as_deref() == Some("account-23"))
        .unwrap();
    assert_eq!(named.label, "Codex / Research Team");
    assert!(named.matches("research team"));
    assert!(named.matches("account-23"));
    assert!(named.matches("codex research"));
    assert!(!named.matches("missing"));
    assert!(rows.iter().any(|row| row.matches("archived")));
    let projects = choices(FilterDimension::Project, &options, None, &book, &[]);
    assert_eq!(
        projects
            .iter()
            .filter(|row| row.matches("team-23 shared-name"))
            .count(),
        1
    );
    let preserved = choices(
        FilterDimension::Account,
        &options,
        Some("removed-account"),
        &book,
        &[],
    );
    assert!(
        preserved
            .iter()
            .any(|row| row.value.as_deref() == Some("removed-account"))
    );
}

#[gpui::test]
fn picker_search_navigation_selection_and_all_reset(cx: &mut gpui::TestAppContext) {
    let options = fixture_options();
    let rows = choices(
        FilterDimension::Model,
        &options,
        None,
        &Book::default(),
        &[],
    );
    let picker =
        cx.new(|cx| FilterPicker::new(FilterDimension::Model, rows, Some("model-23".into()), cx));
    let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let output = picked.clone();
    let _events = cx.update(|cx| {
        cx.subscribe(&picker, move |_, event: &FilterPickerEvent, _| {
            if let FilterPickerEvent::Picked(value) = event {
                output.borrow_mut().push(value.clone());
            }
        })
    });
    picker.update(cx, |picker, cx| {
        assert_eq!(
            picker.rows[picker.visible[picker.active]].value.as_deref(),
            Some("model-23")
        );
        picker
            .search
            .update(cx, |search, cx| search.set_text("  MODEL-23  ".into(), cx));
    });
    cx.run_until_parked();
    picker.update(cx, |picker, cx| {
        assert_eq!(
            picker.visible.len(),
            2,
            "All stays reachable while searching"
        );
        assert_eq!(picker.active, 1, "Enter picks the matching result");
        picker.pick(picker.active, cx);
        picker.step(-1, cx);
        assert_eq!(picker.active, 0);
        picker.pick(picker.active, cx);
        picker
            .search
            .update(cx, |search, cx| search.set_text("no-such-model".into(), cx));
    });
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), vec![Some("model-23".into()), None]);
    picker.update(cx, |picker, cx| {
        assert_eq!(picker.visible, vec![0]);
        assert_eq!(picker.active, 0);
        picker.step(1, cx);
        assert_eq!(picker.active, 0);
        picker
            .search
            .update(cx, |search, cx| search.set_text(String::new(), cx));
    });
    cx.run_until_parked();
    picker.read_with(cx, |picker, _| {
        assert_eq!(
            picker.visible.len(),
            25,
            "search never mutates the complete option set"
        )
    });
}

#[gpui::test]
fn native_popovers_search_pick_clear_and_dismiss(cx: &mut gpui::TestAppContext) {
    let options = fixture_options();
    let window = cx.update(|cx| {
        input::bind(cx);
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let mut view = UsageDashboardView::new(None, String::new(), cx);
                view.filter_options = options.clone();
                view
            })
        })
        .unwrap()
    });
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    // GPUI debug selectors are static strings.
    for (dimension, trigger, clear) in [
        (
            FilterDimension::Provider,
            "usage-filter-provider",
            "usage-filter-clear-provider",
        ),
        (
            FilterDimension::Model,
            "usage-filter-model",
            "usage-filter-clear-model",
        ),
        (
            FilterDimension::Account,
            "usage-filter-account",
            "usage-filter-clear-account",
        ),
        (
            FilterDimension::Project,
            "usage-filter-project",
            "usage-filter-clear-project",
        ),
    ] {
        visual.refresh().unwrap();
        let bounds = visual.debug_bounds(trigger).unwrap();
        visual.simulate_click(bounds.center(), Default::default());
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("usage-filter-picker").is_some());
        let value = dimension.values(&options)[23].clone();
        visual.simulate_input(&value.to_uppercase());
        visual.refresh().unwrap();
        window
            .update(visual, |view, window, cx| {
                let picker = view.filter_picker.as_ref().unwrap().view.read(cx);
                assert_eq!(picker.visible.len(), 2);
                assert!(picker.search.focus_handle(cx).is_focused(window));
            })
            .unwrap();
        visual.simulate_keystrokes("enter");
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| {
                assert_eq!(view.selected_filter(dimension), Some(value.as_str()));
                assert!(view.filter_picker.is_none());
            })
            .unwrap();
        let bounds = visual.debug_bounds(clear).unwrap();
        visual.simulate_click(bounds.center(), Default::default());
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| {
                assert_eq!(view.selected_filter(dimension), None)
            })
            .unwrap();

        let bounds = visual.debug_bounds(trigger).unwrap();
        visual.simulate_click(bounds.center(), Default::default());
        visual.refresh().unwrap();
        visual.simulate_keystrokes("escape");
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, _| assert!(view.filter_picker.is_none()))
            .unwrap();
    }
}

#[gpui::test]
fn applying_and_clearing_facets_preserves_global_options_and_date_bounds(
    cx: &mut gpui::TestAppContext,
) {
    let dir = test_dir();
    let path = dir.join("usage-history.sqlite");
    let ledger = Ledger::open(&path).unwrap();
    for ix in 0..24 {
        let mut receipt: UsageReceipt = sample_receipt(
            &format!("r-{ix}"),
            &format!("provider-{ix:02}"),
            &format!("model-{ix:02}"),
            100 + ix,
            20,
        );
        receipt.account_id = Some(format!("account-{ix:02}"));
        receipt.project = Some(format!("/work/team-{ix:02}/shared-name"));
        if ix < 23 {
            receipt.started_at = Some(1_000);
            receipt.completed_at = Some(2_000);
        }
        ledger.record(&receipt).unwrap();
    }
    let view =
        cx.new(|cx| UsageDashboardView::new(Some(path.clone()), "/other-project".into(), cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            1
        );
        for dimension in FilterDimension::ALL {
            let expected = if dimension == FilterDimension::Provider {
                25 + monocode_core::provider::Kind::ALL.len()
            } else {
                25
            };
            assert_eq!(
                view.filter_choices(dimension, cx).len(),
                expected,
                "old receipts outside this date range remain selectable"
            );
            view.apply_filter(
                dimension,
                Some(dimension.values(&view.filter_options)[23].clone()),
                cx,
            );
        }
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            1
        );
        let filter = view.build_filter(cx).unwrap();
        assert_eq!(filter.provider.as_deref(), Some("provider-23"));
        assert_eq!(filter.model.as_deref(), Some("model-23"));
        assert_eq!(filter.account_id.as_deref(), Some("account-23"));
        assert_eq!(filter.project.as_deref(), Some("/work/team-23/shared-name"));
        view.set_provider(Some("provider-00".into()), cx);
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            0
        );
        for dimension in FilterDimension::ALL {
            let expected = if dimension == FilterDimension::Provider {
                25 + monocode_core::provider::Kind::ALL.len()
            } else {
                25
            };
            assert_eq!(
                view.filter_choices(dimension, cx).len(),
                expected,
                "an empty intersection never hides options"
            );
            view.apply_filter(dimension, None, cx);
        }
        view.set_period(UsagePeriod::AllTime, cx);
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            24
        );
        view.custom_since
            .update(cx, |search, cx| search.set_text("1970-01-01".into(), cx));
        view.custom_until
            .update(cx, |search, cx| search.set_text("1970-01-02".into(), cx));
        view.set_custom_period(cx);
        let before = view.build_filter(cx).unwrap();
        view.apply_filter(FilterDimension::Model, Some("model-00".into()), cx);
        view.apply_filter(FilterDimension::Model, None, cx);
        let after = view.build_filter(cx).unwrap();
        assert_eq!(before.since_ms, after.since_ms);
        assert_eq!(before.until_ms, after.until_ms);
        assert_eq!(after.period, None);
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            23
        );
        view.clear_filters(cx);
        assert!(!view.is_custom_period);
        assert_eq!(view.period, UsagePeriod::Last30Days);
        for dimension in FilterDimension::ALL {
            assert_eq!(view.selected_filter(dimension), None);
        }
    });
    cx.run_until_parked();
    drop(ledger);
    std::fs::remove_dir_all(dir).unwrap();
}
