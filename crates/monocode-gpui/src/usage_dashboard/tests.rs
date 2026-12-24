use super::*;
use monocode_core::usage_history::{Ledger, UsagePeriod, UsageReceipt};
use std::path::PathBuf;

pub(super) fn test_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "monocode-test-usage-{}-{}",
        std::process::id(),
        monocode_core::mono::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn cached_coverage_is_reused_until_stale_or_a_new_source_is_added() {
    let source = Source {
        harness: "omp".into(),
        root: "/fixture/omp".into(),
        account: "default".into(),
        label: "OMP".into(),
    };
    let mut report = ImportReport {
        sources: vec![monocode_core::usage_import::SourceReport {
            source: source.clone(),
            coverage: SourceCoverage::Full,
            files_scanned: 2,
            receipts_imported: 1,
            receipts_duplicate: 0,
            receipts_ambiguous: 0,
            errors: vec![],
            last_scan_ms: 10_000,
            notes: vec![],
        }],
        total_scanned: 2,
        total_imported: 1,
        total_duplicate: 0,
        total_ambiguous: 0,
        total_errors: 0,
        started_at_ms: 10_000,
        completed_at_ms: 10_000,
        cancelled: false,
    };
    assert!(!source_refresh_due(
        Some(&report),
        std::slice::from_ref(&source),
        129_999
    ));
    assert!(source_refresh_due(
        Some(&report),
        std::slice::from_ref(&source),
        130_000
    ));
    report.sources.clear();
    assert!(source_refresh_due(Some(&report), &[source], 10_001));
    assert!(source_refresh_due(None, &[], 10_001));
}

#[gpui::test]
fn scan_cancellation_refreshes_partial_results_and_rejects_old_completions(
    cx: &mut gpui::TestAppContext,
) {
    let dir = test_dir();
    let path = dir.join("usage-history.sqlite");
    let ledger = Ledger::open(&path).unwrap();
    ledger
        .record(&sample_receipt("partial", "omp", "model", 10, 2))
        .unwrap();
    let view = cx.new(|cx| UsageDashboardView::new(Some(path), String::new(), cx));
    cx.run_until_parked();
    let report = ImportReport {
        sources: vec![],
        total_scanned: 10,
        total_imported: 1,
        total_duplicate: 0,
        total_ambiguous: 0,
        total_errors: 0,
        started_at_ms: 1,
        completed_at_ms: 2,
        cancelled: true,
    };
    view.update(cx, |view, cx| {
        view.scan_generation = 7;
        view.is_scanning = true;
        let cancel = Arc::new(AtomicBool::new(false));
        view.scan_cancel = Some(cancel.clone());
        view.scan_progress = Some(ImportProgress {
            phase: ImportPhase::Writing,
            harness: Some("omp".into()),
            account: Some("default".into()),
            files_scanned: 10,
            files_total: 10,
            receipts_imported: 1,
            receipts_duplicate: 0,
        });
        view.scan_elapsed_secs = 3;
        assert!(view.format_scan_progress_summary().contains("1 imported"));
        assert!(view.format_scan_progress_detail().contains("3s"));
        view.cancel_scan(cx);
        assert!(cancel.load(Ordering::Acquire));
        assert!(!view.is_scanning);
        assert!(view.scan_progress.is_none());
        view.finish_scan(7, report.clone(), cx);
        assert!(view.last_import_report.as_ref().unwrap().cancelled);
        // A restarted scan owns a new generation; an older completion cannot
        // clear its spinner, cancellation handle or progress.
        view.scan_generation = 8;
        view.is_scanning = true;
        view.scan_progress = Some(ImportProgress::new(ImportPhase::Parsing));
        view.finish_scan(7, report, cx);
        assert!(view.is_scanning);
        assert_eq!(
            view.scan_progress.as_ref().unwrap().phase,
            ImportPhase::Parsing
        );
        view.is_scanning = false;
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            1
        )
    });
    std::fs::remove_dir_all(dir).unwrap();
}

pub(super) fn sample_receipt(
    id: &str,
    provider: &str,
    model: &str,
    input: u64,
    output: u64,
) -> UsageReceipt {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    UsageReceipt {
        kiro_credits: None,
        other_tokens: 0,
        id: id.into(),
        session_id: Some("session-1".into()),
        project: Some("/work/project-a".into()),
        provider: provider.into(),
        account_id: Some("acc-123".into()),
        model: model.into(),
        model_id: None,
        started_at: Some(now - 1000),
        completed_at: Some(now),
        duration_ms: 1000,
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: 500,
        cache_write_tokens: 250,
        cost_usd: Some(0.05),
    }
}

#[test]
fn test_default_filters() {
    let filter = UsageFilter::new().period(UsagePeriod::Last30Days);
    assert_eq!(filter.period, Some(UsagePeriod::Last30Days));
    assert_eq!(filter.provider, None);
    assert_eq!(filter.account_id, None);
    assert_eq!(filter.model, None);
    assert_eq!(filter.project, None);
    assert_eq!(filter.since_ms, None);
    assert_eq!(filter.until_ms, None);
}

#[test]
fn test_data_consistency_in_fixture_ledger() {
    let dir = test_dir();
    let db_path = dir.join("usage-history.sqlite");
    let ledger = Ledger::open(&db_path).unwrap();

    let r1 = sample_receipt("r1", "anthropic", "claude-3-5-sonnet", 1000, 200);
    let r2 = sample_receipt("r2", "openai", "gpt-4o", 2000, 400);

    ledger.record(&r1).unwrap();
    ledger.record(&r2).unwrap();

    let filter = UsageFilter::new().period(UsagePeriod::AllTime);
    let dashboard = ledger.query_dashboard(&filter).unwrap();

    // Consistency check on report summary
    let summary = &dashboard.report.summary;
    assert_eq!(summary.receipt_count, 2);
    assert_eq!(summary.input_tokens, 3000);
    assert_eq!(summary.output_tokens, 600);
    assert_eq!(summary.cache_read_tokens, 1000);
    assert_eq!(summary.cache_write_tokens, 500);
    assert_eq!(summary.total_tokens, 5100);

    // Cache hit ratio: 1000 / (1000 + 3000) = 25%
    let total_input = summary.cache_read_tokens + summary.input_tokens;
    let hit_ratio = (summary.cache_read_tokens as f64 / total_input as f64) * 100.0;
    assert!((hit_ratio - 25.0).abs() < 0.001);

    // Estimated costs
    assert_eq!(summary.known_pricing_count, 2);
    assert_eq!(summary.unknown_pricing_count, 0);
    let cost = summary
        .total_cost_usd
        .or(summary.estimated_cost_usd)
        .unwrap();
    assert!((cost - 0.10).abs() < 0.001);

    // Check distinct filter options
    let opts = ledger.filter_options().unwrap();
    assert_eq!(opts.providers, vec!["anthropic", "openai"]);
    assert_eq!(opts.models, vec!["claude-3-5-sonnet", "gpt-4o"]);
    assert_eq!(opts.accounts, vec!["acc-123"]);
    assert_eq!(opts.projects, vec!["/work/project-a"]);
}

#[test]
fn test_empty_ledger_state() {
    let dir = test_dir();
    let db_path = dir.join("empty-usage.sqlite");
    let ledger = Ledger::open(&db_path).unwrap();

    let filter = UsageFilter::new().period(UsagePeriod::Last30Days);
    let dashboard = ledger.query_dashboard(&filter).unwrap();

    assert_eq!(dashboard.report.summary.receipt_count, 0);
    assert_eq!(dashboard.report.summary.total_tokens, 0);
    assert_eq!(dashboard.report.summary.estimated_cost_usd, None);
    assert_eq!(dashboard.report.summary.total_cost_usd, None);
    assert!(dashboard.report.models.is_empty());
    assert!(dashboard.report.providers.is_empty());

    let opts = ledger.filter_options().unwrap();
    assert!(opts.providers.is_empty());
    assert!(opts.models.is_empty());
}

#[gpui::test]
fn filters_and_invalid_dates_discard_pending_dashboard_results(cx: &mut gpui::TestAppContext) {
    let dir = test_dir();
    let path = dir.join("usage-history.sqlite");
    let ledger = Ledger::open(&path).unwrap();
    ledger
        .record(&sample_receipt("a", "omp", "provider/model-a", 100, 20))
        .unwrap();
    ledger
        .record(&sample_receipt("b", "codex", "model-b", 300, 40))
        .unwrap();
    let view = cx.new(|cx| UsageDashboardView::new(Some(path), "/unrelated-project".into(), cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_eq!(
            view.dashboard_data
                .as_ref()
                .unwrap()
                .report
                .summary
                .receipt_count,
            2,
            "opening from a project still defaults to all projects/providers"
        );
        view.set_provider(Some("omp".into()), cx);
        view.set_provider(Some("codex".into()), cx);
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        let data = &view.dashboard_data.as_ref().unwrap().report;
        assert_eq!(data.summary.receipt_count, 1);
        assert_eq!(data.summary.input_tokens, 300);
        view.clear_filters(cx); // Leave a valid query pending.
        view.custom_since
            .update(cx, |input, cx| input.set_text("invalid-date".into(), cx));
        view.set_custom_period(cx);
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert!(view.custom_date_error.is_some());
        assert!(
            view.dashboard_data.is_none(),
            "an earlier query must not overwrite the invalid-date state"
        );
        view.custom_since
            .update(cx, |input, cx| input.set_text("2026-11-01".into(), cx));
        view.custom_until
            .update(cx, |input, cx| input.set_text("2026-11-03".into(), cx));
        let (_, until) = view.parse_custom_dates(cx).unwrap();
        assert_eq!(
            until.unwrap() % 1000,
            999,
            "include the final fractional second of the end date"
        );
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn invalid_rate_text_never_mutates_the_ledger(cx: &mut gpui::TestAppContext) {
    let dir = test_dir();
    let path = dir.join("usage-history.sqlite");
    let view = cx.new(|cx| UsageDashboardView::new(Some(path.clone()), String::new(), cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.override_provider
            .update(cx, |f, cx| f.set_text("omp".into(), cx));
        view.override_model
            .update(cx, |f, cx| f.set_text("provider/model".into(), cx));
        view.override_output_rate
            .update(cx, |f, cx| f.set_text("15".into(), cx));
        for invalid in ["three", "NaN", "-2", "inf"] {
            view.override_input_rate
                .update(cx, |f, cx| f.set_text(invalid.into(), cx));
            view.save_price_override(cx);
            assert!(view.override_error.is_some(), "invalid input: {invalid}");
        }
    });
    cx.run_until_parked();
    assert!(
        Ledger::open(&path)
            .unwrap()
            .list_price_overrides()
            .unwrap()
            .is_empty()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_price_overrides_application() {
    let dir = test_dir();
    let db_path = dir.join("overrides-usage.sqlite");
    let ledger = Ledger::open(&db_path).unwrap();

    let override_rule = PriceOverride::new("anthropic", "claude-custom").with_rates(
        Some(3.0),
        Some(15.0),
        Some(0.3),
        Some(3.75),
    );

    ledger.set_price_override(&override_rule).unwrap();

    let overrides = ledger.list_price_overrides().unwrap();
    assert_eq!(overrides.len(), 1);
    assert_eq!(overrides[0].model, "claude-custom");
    assert_eq!(overrides[0].input_per_million, Some(3.0));

    // Reset override
    let reset = ledger
        .reset_price_override("anthropic", None, "claude-custom")
        .unwrap();
    assert!(reset);

    let overrides_after = ledger.list_price_overrides().unwrap();
    assert!(overrides_after.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "opt-in offscreen Metal snapshots"]
fn capture_usage_layout() {
    use gpui::AppContext;
    let dir = test_dir();
    let path = dir.join("usage-history.sqlite");
    let ledger = Ledger::open(&path).unwrap();
    let models = [
        ("codex", "openai-codex/gpt-6-astra"),
        ("codex", "openai-codex/gpt-6.1-terra"),
        ("claude", "claude-sonnet-5.5"),
        ("kiro", "kiro/claude-haiku-5-5"),
        ("antigravity", "gemini-4-hydrogen-high"),
        ("omp", "openrouter/free"),
        ("omp", "openrouter/openrouter/free"),
    ];
    for (i, (provider, model)) in models.iter().cycle().take(70).enumerate() {
        let mut receipt = sample_receipt(
            &format!("r{i}"),
            provider,
            model,
            4_000 + i as u64 * 311,
            900 + i as u64 * 17,
        );
        if *provider == "kiro" {
            receipt.kiro_credits = Some(1.4 + (i % 4) as f64 * 0.2);
        }
        let day = (i as u64 % 20) * 86_400_000;
        receipt.started_at = receipt.started_at.map(|t| t - day);
        receipt.completed_at = receipt.completed_at.map(|t| t - day);
        ledger.record(&receipt).unwrap();
    }
    // A long history, to see how the calendar grows.
    let long_path = dir.join("long-history.sqlite");
    let long = Ledger::open(&long_path).unwrap();
    for i in 0..400u64 {
        let mut receipt = sample_receipt(
            &format!("l{i}"),
            "codex",
            "openai-codex/gpt-6-astra",
            2_000 + (i % 13) * 700,
            300 + (i % 7) * 90,
        );
        let day = (i % 330) * 86_400_000;
        receipt.started_at = receipt.started_at.map(|t| t - day);
        receipt.completed_at = receipt.completed_at.map(|t| t - day);
        long.record(&receipt).unwrap();
    }
    for (width, light, name, ledger_path, all_time, calendar, page) in [
        (
            1100.,
            false,
            "usage-wide",
            path.clone(),
            false,
            false,
            UsagePage::History,
        ),
        (
            320.,
            true,
            "usage-narrow-light",
            path.clone(),
            false,
            false,
            UsagePage::History,
        ),
        (
            480.,
            false,
            "usage-long",
            long_path.clone(),
            true,
            false,
            UsagePage::History,
        ),
        (
            480.,
            true,
            "usage-calendar-light",
            long_path,
            true,
            true,
            UsagePage::History,
        ),
        (
            320.,
            false,
            "usage-pricing",
            path.clone(),
            false,
            false,
            UsagePage::Pricing,
        ),
        (
            390.,
            false,
            "usage-sources",
            path,
            false,
            false,
            UsagePage::Sources,
        ),
    ] {
        let mut cx = crate::ui_test::context_with_appearance(light);
        let window = cx
            .open_window(gpui::size(px(width), px(900.)), |_, cx| {
                cx.new(|cx| {
                    let mut view = UsageDashboardView::new(
                        Some(ledger_path.clone()),
                        "/work/project-a".into(),
                        cx,
                    );
                    view.page = page;
                    view.show_calendar = calendar;
                    if all_time {
                        view.set_period(UsagePeriod::AllTime, cx);
                    }
                    if page == UsagePage::Pricing {
                        view.price_overrides_open = true;
                    }
                    if page == UsagePage::Sources {
                        view.sources = [
                            ("codex", "Codex · Personal"),
                            (
                                "claude",
                                "Claude Code · A very long organization and account name",
                            ),
                            ("kiro", "Kiro"),
                        ]
                        .into_iter()
                        .map(|(harness, label)| Source {
                            harness: harness.into(),
                            root: format!("/fixture/{harness}").into(),
                            account: "fixture".into(),
                            label: label.into(),
                        })
                        .collect();
                    }
                    view
                })
            })
            .unwrap();
        cx.run_until_parked();
        crate::ui_test::capture(&mut cx, window.into(), name);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn history_tabs_and_rate_editor_preserve_filters_at_compact_width(cx: &mut gpui::TestAppContext) {
    let dir = test_dir();
    let path = dir.join("usage-history.sqlite");
    Ledger::open(&path)
        .unwrap()
        .record(&sample_receipt("fixture", "kiro", "sample-model", 1100, 20))
        .unwrap();
    let window = cx.add_window(|_, cx| UsageDashboardView::new(Some(path), String::new(), cx));
    cx.simulate_window_resize(window.into(), gpui::size(px(320.), px(900.)));
    cx.run_until_parked();
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    for _ in 0..3 {
        visual.refresh().unwrap();
        visual.run_until_parked();
    }
    for selector in [
        "usage-history-filters",
        "usage-metrics-grid",
        "usage-trend-plot",
        "usage-breakdown-scroll",
    ] {
        let bounds = visual.debug_bounds(selector).unwrap();
        assert!(
            bounds.size.width > px(0.) && bounds.right() <= px(320.),
            "{selector} {bounds:?}"
        );
    }
    window
        .update(visual, |view, _, cx| {
            view.selected_provider = Some("kiro".into());
            view.start_rate_override("kiro", "sample-model", cx);
            assert!(view.page == UsagePage::Pricing && view.price_overrides_open);
            assert_eq!(
                view.override_model.read(cx).content.as_ref(),
                "sample-model"
            );
        })
        .unwrap();
    visual.refresh().unwrap();
    let history = visual.debug_bounds("usage-history").unwrap();
    visual.simulate_click(history.center(), gpui::Modifiers::default());
    visual.refresh().unwrap();
    window
        .read_with(visual, |view, _| {
            assert!(view.page == UsagePage::History);
            assert_eq!(view.selected_provider.as_deref(), Some("kiro"));
        })
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
