//! The phone's read-only view of the desktop's Usage and Limits screens.
//! Everything here is a pure mapping from the values those screens already
//! compute, so the two never disagree about what a number means.
use crate::limits_dashboard::{LimitRow, Tone};
use monocode_core::usage::{Snapshot, Window};
use monocode_core::usage_history::{
    AccountUsage, ModelUsage, ProjectUsage, ProviderUsage, UsageDashboard, UsageFilterOptions,
    UsageSummary,
};
use serde_json::{Value, json};

/// Rows the phone is willing to receive in one list. `truncated` says so.
const MAX_ROWS: usize = 200;

pub(super) fn summary(summary: &UsageSummary) -> Value {
    json!({
        "receipts": summary.receipt_count,
        "durationMs": summary.duration_ms,
        "inputTokens": summary.input_tokens,
        "outputTokens": summary.output_tokens,
        "cacheReadTokens": summary.cache_read_tokens,
        "cacheWriteTokens": summary.cache_write_tokens,
        "otherTokens": summary.other_tokens,
        "totalTokens": summary.total_tokens,
        "estimatedCostUsd": summary.estimated_cost_usd,
        "recordedCostUsd": summary.recorded_cost_usd,
        "totalCostUsd": summary.total_cost_usd.or(summary.cost_usd),
        "unknownPricingCount": summary.unknown_pricing_count,
        "knownPricingCount": summary.known_pricing_count,
        "cacheHitRatio": summary.cache_hit_ratio(),
    })
}

fn account(account: &AccountUsage) -> Value {
    json!({
        "provider": account.provider,
        "accountId": account.account_id,
        "receipts": account.receipt_count,
        "totalTokens": account.total_tokens,
        "inputTokens": account.input_tokens,
        "outputTokens": account.output_tokens,
        "cacheReadTokens": account.cache_read_tokens,
        "cacheWriteTokens": account.cache_write_tokens,
        "otherTokens": account.other_tokens,
        "costUsd": account.cost_usd,
        "unknownPricingCount": account.unknown_pricing_count,
        "knownPricingCount": account.known_pricing_count,
    })
}

fn provider(provider: &ProviderUsage) -> Value {
    let mut value = account(&AccountUsage {
        kiro_credits: provider.kiro_credits,
        provider: provider.provider.clone(),
        account_id: None,
        receipt_count: provider.receipt_count,
        input_tokens: provider.input_tokens,
        output_tokens: provider.output_tokens,
        cache_read_tokens: provider.cache_read_tokens,
        cache_write_tokens: provider.cache_write_tokens,
        other_tokens: provider.other_tokens,
        total_tokens: provider.total_tokens,
        cost_usd: provider.cost_usd,
        unknown_pricing_count: provider.unknown_pricing_count,
        known_pricing_count: provider.known_pricing_count,
    });
    value.as_object_mut().unwrap().remove("accountId");
    value
}

fn model(model: &ModelUsage) -> Value {
    json!({
        "provider": model.provider,
        "model": model.model,
        "receipts": model.receipt_count,
        "totalTokens": model.total_tokens,
        "inputTokens": model.input_tokens,
        "outputTokens": model.output_tokens,
        "cacheReadTokens": model.cache_read_tokens,
        "cacheWriteTokens": model.cache_write_tokens,
        "otherTokens": model.other_tokens,
        "costUsd": model.cost_usd,
        "unknownPricing": model.unknown_pricing,
        "unknownPricingCount": model.unknown_pricing_count,
        "knownPricingCount": model.known_pricing_count,
    })
}

fn project(project: &ProjectUsage, known: &[(String, String, String)]) -> Value {
    let path = project.project.clone().unwrap_or_default();
    let found = known
        .iter()
        .find(|(key, _, _)| key == &monocode_core::files::path_key(&path));
    json!({
        // The desktop's dashboard labels a project by its cwd; the phone keeps
        // that string for unknown projects and never invents a path.
        "path": path,
        "label": found.map_or_else(
            || path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned(),
            |(_, label, _)| label.clone(),
        ),
        "projectId": found.map(|(_, _, id)| id.clone()),
        "receipts": project.receipt_count,
        "totalTokens": project.total_tokens,
        "inputTokens": project.input_tokens,
        "outputTokens": project.output_tokens,
        "cacheReadTokens": project.cache_read_tokens,
        "cacheWriteTokens": project.cache_write_tokens,
        "otherTokens": project.other_tokens,
        "costUsd": project.cost_usd,
        "unknownPricingCount": project.unknown_pricing_count,
        "knownPricingCount": project.known_pricing_count,
    })
}

/// Options carry the raw filter values the ledger stored; projects become
/// `{label, projectId}` so the phone can name them without knowing paths.
fn options(options: &UsageFilterOptions, known: &[(String, String, String)]) -> Value {
    let projects: Vec<Value> = options
        .projects
        .iter()
        .take(MAX_ROWS)
        .map(|path| {
            let found = known
                .iter()
                .find(|(key, _, _)| key == &monocode_core::files::path_key(path));
            json!({
                "path": path,
                "label": found.map_or_else(
                    || path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
                    |(_, label, _)| label.clone(),
                ),
                "projectId": found.map(|(_, _, id)| id.clone()),
            })
        })
        .collect();
    json!({
        "providers": options.providers.iter().take(MAX_ROWS).collect::<Vec<_>>(),
        "accounts": options.accounts.iter().take(MAX_ROWS).collect::<Vec<_>>(),
        "models": options.models.iter().take(MAX_ROWS).collect::<Vec<_>>(),
        "projects": projects,
    })
}

pub(super) struct ReportContext<'a> {
    pub imported_at: Option<u64>,
    pub scanning: bool,
    pub period: &'a str,
    pub since: Option<u64>,
    pub until: Option<u64>,
}

/// `known` is `(path key, display name, phone project id)` per catalog project.
pub(super) fn report(
    dashboard: &UsageDashboard,
    filter_options: &UsageFilterOptions,
    context: ReportContext<'_>,
    known: &[(String, String, String)],
) -> Value {
    let ReportContext {
        imported_at,
        scanning,
        period,
        since,
        until,
    } = context;
    let days: Vec<Value> = dashboard
        .days
        .iter()
        .map(|day| {
            json!({
                "date": day.date,
                "weekday": day.weekday,
                "summary": summary(&day.summary),
            })
        })
        .collect();
    let models_truncated = dashboard.report.models.len() > MAX_ROWS;
    let projects_truncated = dashboard.report.projects.len() > MAX_ROWS;
    json!({
        "generatedAt": monocode_core::usage::now_ms(),
        "period": period,
        "filter": {
            "period": period,
            "since": since,
            "until": until,
        },
        "summary": summary(&dashboard.report.summary),
        "days": days,
        "trendLimited": dashboard.trend_limited,
        "firstReceiptMs": dashboard.first_receipt_ms,
        "lastReceiptMs": dashboard.last_receipt_ms,
        "providers": dashboard.report.providers.iter().take(MAX_ROWS).map(provider).collect::<Vec<_>>(),
        "accounts": dashboard.report.accounts.iter().take(MAX_ROWS).map(account).collect::<Vec<_>>(),
        "models": dashboard.report.models.iter().take(MAX_ROWS).map(model).collect::<Vec<_>>(),
        "projects": dashboard.report.projects.iter().take(MAX_ROWS).map(|row| project(row, known)).collect::<Vec<_>>(),
        "truncated": models_truncated || projects_truncated,
        "options": options(filter_options, known),
        // Estimated costs are API equivalents; a subscription bill is not this.
        "cost": {
            "kind": "api-equivalent-estimate",
            "note": "API estimates. Subscription bills are separate.",
        },
        "freshness": { "importedAt": imported_at, "scanning": scanning },
    })
}

fn tone_id(tone: Tone) -> &'static str {
    match tone {
        Tone::Ready => "ready",
        Tone::Low => "low",
        Tone::Exhausted => "exhausted",
        Tone::Checking => "checking",
        Tone::Unavailable => "unavailable",
        Tone::Unsupported => "unsupported",
    }
}

fn meter(index: usize, window: &Window, snapshot: &Snapshot, now: i64) -> Value {
    let detail = snapshot.window_details.get(index);
    let label = detail
        .map(|d| d.label.clone())
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| window.label());
    let used = window.used_percent.clamp(0., 100.);
    let tier = detail
        .map(|_| Value::from(label.clone()))
        .unwrap_or(Value::Null);
    json!({
        "id": format!("{index}"),
        "label": label,
        "windowLabel": window.label(),
        "unit": "%",
        "used": used,
        "limit": 100.0,
        "remaining": 100.0 - used,
        "usedPercent": used,
        "remainingPercent": 100.0 - used,
        "resetsAt": window.resets_at,
        "resetLabel": window
            .resets_at
            .map(|at| window.reset_label(at.max(now).min(now)))
            .unwrap_or_else(|| detail.and_then(|d| d.reset_label.clone()).unwrap_or_default()),
        "shared": false,
        "tier": tier,
    })
}

/// One Limits card: the desktop's own row, with every quota window kept.
pub(super) fn limit(row: &LimitRow, show_remaining: bool, now: i64) -> Value {
    let tone = row.tone(now);
    let meters: Vec<Value> = row
        .snapshot
        .as_ref()
        .map(|snapshot| {
            snapshot
                .windows
                .iter()
                .enumerate()
                .map(|(index, window)| meter(index, window, snapshot, now))
                .collect()
        })
        .unwrap_or_default();
    let identity = row.identity.as_ref();
    let local = row.local;
    json!({
        "provider": row.kind.id(),
        "providerLabel": row.kind.label(),
        "accountId": row.account_id,
        "accountLabel": row.account,
        "tone": tone_id(tone),
        "statusLabel": tone.label(),
        "detail": match tone {
            Tone::Unavailable => row.error.clone(),
            _ => None,
        },
        "fetching": row.fetching,
        "error": row.error,
        "updatedAt": row.snapshot.as_ref().map_or(0, |s| s.updated_at),
        "identity": {
            "email": identity.and_then(|i| i.email.clone()),
            "plan": identity.and_then(|i| i.plan.clone()),
        },
        "showRemaining": show_remaining,
        "meters": meters,
        "local": {
            "tokens": local.tokens,
            "requests": local.requests,
            "costUsd": local.cost,
            "periodDays": 7,
        },
    })
}

pub(super) fn limits(rows: &[LimitRow], show_remaining: bool, now: i64) -> Value {
    json!({
        "generatedAt": now,
        "rows": rows.iter().map(|row| limit(row, show_remaining, now)).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::provider::Kind;
    use monocode_core::usage_history::{DailyUsage, UsageReport};

    fn summary_of(tokens: u64) -> UsageSummary {
        UsageSummary {
            receipt_count: 2,
            input_tokens: tokens,
            output_tokens: 10,
            total_tokens: tokens + 10,
            estimated_cost_usd: Some(0.25),
            ..Default::default()
        }
    }

    #[test]
    fn a_report_keeps_the_desktops_field_meanings_in_camel_case() {
        let dashboard = UsageDashboard {
            report: UsageReport {
                summary: summary_of(100),
                models: vec![ModelUsage {
                    provider: "claude".into(),
                    model: "opus".into(),
                    total_tokens: 110,
                    ..Default::default()
                }],
                providers: vec![ProviderUsage {
                    provider: "claude".into(),
                    total_tokens: 110,
                    ..Default::default()
                }],
                ..Default::default()
            },
            days: vec![DailyUsage {
                date: "2026-01-01".into(),
                weekday: 3,
                summary: summary_of(100),
            }],
            first_receipt_ms: Some(1),
            last_receipt_ms: Some(2),
            trend_limited: true,
        };
        let known = vec![(
            monocode_core::files::path_key("/repo"),
            "Monocode".to_owned(),
            "p1".to_owned(),
        )];
        let value = report(
            &dashboard,
            &UsageFilterOptions::default(),
            ReportContext {
                imported_at: Some(9),
                scanning: false,
                period: "7d",
                since: None,
                until: None,
            },
            &known,
        );
        assert_eq!(value["summary"]["receipts"], 2);
        assert_eq!(value["summary"]["totalTokens"], 110);
        assert_eq!(value["summary"]["estimatedCostUsd"], 0.25);
        assert_eq!(value["summary"]["recordedCostUsd"], Value::Null);
        assert_eq!(value["days"][0]["weekday"], 3);
        assert_eq!(value["days"][0]["summary"]["totalTokens"], 110);
        assert_eq!(value["providers"][0]["provider"], "claude");
        assert!(value["providers"][0].get("accountId").is_none());
        assert_eq!(value["models"][0]["model"], "opus");
        assert_eq!(value["firstReceiptMs"], 1);
        assert_eq!(value["trendLimited"], true);
        assert_eq!(value["freshness"]["importedAt"], 9);
        assert_eq!(value["cost"]["kind"], "api-equivalent-estimate");
        assert!(value["options"]["projects"].is_array());
    }

    #[test]
    fn long_model_lists_are_capped_and_say_so() {
        let models = (0..MAX_ROWS + 5)
            .map(|i| ModelUsage {
                model: format!("m{i}"),
                ..Default::default()
            })
            .collect();
        let dashboard = UsageDashboard {
            report: UsageReport {
                models,
                ..Default::default()
            },
            ..Default::default()
        };
        let value = report(
            &dashboard,
            &UsageFilterOptions::default(),
            ReportContext {
                imported_at: None,
                scanning: false,
                period: "all",
                since: None,
                until: None,
            },
            &[],
        );
        assert_eq!(value["models"].as_array().unwrap().len(), MAX_ROWS);
        assert_eq!(value["truncated"], true);
        assert!(serde_json::to_vec(&value).unwrap().len() < 4_000_000);
    }

    #[test]
    fn an_error_row_is_not_rendered_as_zero_use() {
        let row = LimitRow::preview(
            Kind::Codex,
            "Default account",
            None,
            false,
            Some("Probe failed"),
        );
        let value = limit(&row, false, 1_000);
        assert_eq!(value["tone"], "unavailable");
        assert_eq!(value["detail"], "Probe failed");
        assert!(value["meters"].as_array().unwrap().is_empty());
    }

    #[test]
    fn quota_windows_become_meters_and_low_use_reads_low() {
        let snapshot = Snapshot {
            windows: vec![
                Window {
                    used_percent: 92.,
                    minutes: 300,
                    resets_at: Some(1_000 + 60_000),
                },
                Window {
                    used_percent: 10.,
                    minutes: 10_080,
                    resets_at: None,
                },
            ],
            updated_at: 5,
            ..Default::default()
        };
        let row = LimitRow::preview(Kind::Claude, "Default account", Some(snapshot), false, None);
        let value = limit(&row, false, 1_000);
        assert_eq!(value["tone"], "low");
        assert_eq!(value["meters"].as_array().unwrap().len(), 2);
        assert_eq!(value["meters"][0]["windowLabel"], "5h");
        assert_eq!(value["meters"][0]["usedPercent"], 92.);
        assert_eq!(value["updatedAt"], 5);
        assert_eq!(value["local"]["periodDays"], 7);
    }

    #[test]
    fn a_provider_without_a_quota_keeps_local_usage_only() {
        let row = LimitRow::preview(Kind::Pi, "CLI login", None, false, None);
        let value = limit(&row, true, 1_000);
        assert_eq!(value["tone"], "unsupported");
        assert!(value["meters"].as_array().unwrap().is_empty());
        assert_eq!(value["showRemaining"], true);
    }
}
