//! Bounded, SQL-aggregated calendar days. No transcript or receipt lists enter the UI.
use super::*;
use chrono::{Datelike, Days, NaiveDate};

/// All-time totals are unbounded; charts render at most the latest local year.
pub const MAX_TREND_DAYS: usize = 366;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DailyUsage {
    /// ISO local date, not a UTC date or a rolling 24-hour bucket.
    pub date: String,
    /// Monday = 0, Sunday = 6.
    pub weekday: u32,
    pub summary: UsageSummary,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageDashboard {
    pub report: UsageReport,
    /// Ascending, zero-filled local days shared by the trend and heatmap.
    pub days: Vec<DailyUsage>,
    pub trend_limited: bool,
    pub first_receipt_ms: Option<u64>,
    pub last_receipt_ms: Option<u64>,
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as u64)
}

// Some zones skip midnight or repeat it. Choose the first real instant of the
// day; an entirely skipped civil day has no span and is omitted.
fn day_start<T: TimeZone>(day: NaiveDate, zone: &T) -> Option<i64> {
    (0..1440).find_map(|minute| {
        zone.from_local_datetime(&day.and_hms_opt(minute / 60, minute % 60, 0)?)
            .earliest()
            .map(|t| t.timestamp_millis())
    })
}

pub(super) fn period_start<T: TimeZone>(period: UsagePeriod, now: u64, zone: &T) -> u64 {
    let days = match period {
        UsagePeriod::Today => 0,
        UsagePeriod::Last7Days => 6,
        UsagePeriod::Last30Days => 29,
        UsagePeriod::AllTime => return 0,
    };
    zone.timestamp_millis_opt(now.min(i64::MAX as u64) as i64)
        .single()
        .and_then(|date| date.date_naive().checked_sub_days(Days::new(days)))
        .and_then(|day| day_start(day, zone))
        .map_or(0, |ms| ms.max(0) as u64)
}

struct DaySpan {
    date: NaiveDate,
    start: i64,
    end: i64,
}

fn day_spans<T: TimeZone>(since: u64, until: u64, zone: &T) -> Vec<DaySpan> {
    if since > until {
        return Vec::new();
    }
    let Some(last) = zone.timestamp_millis_opt(until as i64).single() else {
        return Vec::new();
    };
    let mut day = last.date_naive();
    let mut spans = Vec::new();
    for _ in 0..MAX_TREND_DAYS {
        let Some(next) = day.succ_opt() else { break };
        if let (Some(start), Some(end)) = (day_start(day, zone), day_start(next, zone)) {
            if end <= since as i64 {
                break;
            }
            spans.push(DaySpan {
                date: day,
                start,
                end,
            });
        }
        let Some(previous) = day.pred_opt() else {
            break;
        };
        day = previous;
    }
    spans.reverse();
    spans
}

impl Ledger {
    /// Uses one read snapshot and one frozen clock for totals, model rows and days.
    /// Work/output is bounded by calendar days, never by loading raw receipts.
    pub fn query_dashboard(&self, filter: &UsageFilter) -> Result<UsageDashboard, UsageError> {
        self.dashboard_at(filter, now_ms(), &Local)
    }

    /// API-equivalent prices across the same totals, tables and calendar days.
    /// Provider-reported costs in the durable ledger remain unchanged.
    pub fn query_api_dashboard(
        &self,
        filter: &UsageFilter,
        rates: &[api_pricing::ApiRate],
    ) -> Result<UsageDashboard, UsageError> {
        self.dashboard_with_rates(filter, now_ms(), &Local, Some(rates))
    }

    fn dashboard_at<T: TimeZone>(
        &self,
        filter: &UsageFilter,
        now: u64,
        zone: &T,
    ) -> Result<UsageDashboard, UsageError> {
        self.dashboard_with_rates(filter, now, zone, None)
    }

    fn dashboard_with_rates<T: TimeZone>(
        &self,
        filter: &UsageFilter,
        now: u64,
        zone: &T,
        rates: Option<&[api_pricing::ApiRate]>,
    ) -> Result<UsageDashboard, UsageError> {
        filter.validate()?;
        let mut filter = filter.clone();
        filter.since_ms = Some(
            filter
                .since_ms
                .unwrap_or_else(|| {
                    period_start(filter.period.unwrap_or(UsagePeriod::AllTime), now, zone)
                })
                .min(i64::MAX as u64),
        );
        filter.until_ms = Some(filter.until_ms.unwrap_or(now).min(i64::MAX as u64));
        let spans = day_spans(filter.since_ms.unwrap(), filter.until_ms.unwrap(), zone);
        let mut conn = self.open_read_only()?;
        if let Some(rates) = rates {
            api_pricing::install_cost_view(&conn, rates)?;
        }
        let tx = conn.transaction()?;
        let report = Self::report_on(&tx, &filter)?;
        let (clause, values) = Self::build_filter_clause(&filter);
        let (first, last): (Option<i64>, Option<i64>) = tx.query_row(
            &format!(
                "SELECT MIN(COALESCE(completed_at, started_at, created_at)),
                MAX(COALESCE(completed_at, started_at, created_at)) FROM usage_receipts {clause}"
            ),
            rusqlite::params_from_iter(values.iter()),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let trend_limited = first
            .zip(spans.first())
            .is_some_and(|(first, day)| first < day.start);
        let mut days = Vec::with_capacity(spans.len());
        if !spans.is_empty() {
            // A VALUES table supplies exact local boundaries, so SQLite does not
            // depend on its own timezone conversion or assume DST days are 24h.
            let placeholders = vec!["(?, ?, ?)"; spans.len()].join(",");
            let mut params = Vec::with_capacity(spans.len() * 3 + values.len());
            for span in &spans {
                params.extend([
                    rusqlite::types::Value::Text(span.date.to_string()),
                    rusqlite::types::Value::Integer(span.start),
                    rusqlite::types::Value::Integer(span.end),
                ]);
            }
            params.extend(values);
            let predicates = clause.strip_prefix("WHERE 1=1").unwrap();
            let sql = format!(
                "WITH days(day, start_ms, end_ms) AS (VALUES {placeholders})
                 SELECT days.day, COUNT(id), COALESCE(SUM(duration_ms), 0),
                    COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0), COALESCE(SUM(cache_write_tokens), 0),
                    SUM(CASE WHEN cost_kind = 'estimated' OR (cost_kind IS NULL AND cost_usd IS NOT NULL) THEN cost_usd ELSE NULL END),
                    COALESCE(SUM(CASE WHEN id IS NOT NULL AND cost_usd IS NULL THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN cost_usd IS NOT NULL THEN 1 ELSE 0 END), 0),
                    SUM(CASE WHEN cost_kind = 'recorded' THEN cost_usd ELSE NULL END),
                    SUM(cost_usd), COALESCE(SUM(other_tokens), 0), SUM(kiro_credits)
                 FROM days LEFT JOIN usage_receipts
                    ON COALESCE(completed_at, started_at, created_at) >= days.start_ms
                    AND COALESCE(completed_at, started_at, created_at) < days.end_ms
                    {predicates}
                 GROUP BY days.day ORDER BY days.day"
            );
            let mut stmt = tx.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                let input = row.get::<_, i64>(3)?.max(0) as u64;
                let output = row.get::<_, i64>(4)?.max(0) as u64;
                let read = row.get::<_, i64>(5)?.max(0) as u64;
                let write = row.get::<_, i64>(6)?.max(0) as u64;
                let other = row.get::<_, i64>(12)?.max(0) as u64;
                Ok(UsageSummary {
                    kiro_credits: row.get(13)?,
                    receipt_count: row.get::<_, i64>(1)?.max(0) as u64,
                    duration_ms: row.get::<_, i64>(2)?.max(0) as u64,
                    input_tokens: input,
                    output_tokens: output,
                    cache_read_tokens: read,
                    cache_write_tokens: write,
                    other_tokens: other,
                    total_tokens: input + output + read + write + other,
                    estimated_cost_usd: row.get(7)?,
                    unknown_pricing_count: row.get::<_, i64>(8)?.max(0) as u64,
                    known_pricing_count: row.get::<_, i64>(9)?.max(0) as u64,
                    recorded_cost_usd: row.get(10)?,
                    total_cost_usd: row.get(11)?,
                    cost_usd: row.get(11)?,
                })
            })?;
            for (span, summary) in spans.iter().zip(rows) {
                days.push(DailyUsage {
                    date: span.date.to_string(),
                    weekday: span.date.weekday().num_days_from_monday(),
                    summary: summary?,
                });
            }
        }
        Ok(UsageDashboard {
            report,
            days,
            trend_limited,
            first_receipt_ms: first.map(|t| t.max(0) as u64),
            last_receipt_ms: last.map(|t| t.max(0) as u64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    fn ms(zone: &impl TimeZone, y: i32, m: u32, d: u32, hour: u32) -> u64 {
        zone.with_ymd_and_hms(y, m, d, hour, 0, 0)
            .earliest()
            .unwrap()
            .timestamp_millis() as u64
    }

    #[test]
    fn local_calendar_periods_include_today_and_cross_months() {
        let zone = FixedOffset::east_opt(11 * 3600).unwrap();
        let now = ms(&zone, 2026, 11, 3, 15);
        assert_eq!(
            period_start(UsagePeriod::Today, now, &zone),
            ms(&zone, 2026, 11, 3, 0)
        );
        assert_eq!(
            period_start(UsagePeriod::Last7Days, now, &zone),
            ms(&zone, 2026, 10, 28, 0)
        );
        assert_eq!(
            period_start(UsagePeriod::Last30Days, now, &zone),
            ms(&zone, 2026, 10, 5, 0)
        );
        assert_ne!(
            period_start(UsagePeriod::Today, now, &zone),
            ms(&Utc, 2026, 11, 3, 0)
        );
    }

    #[test]
    fn dashboard_accounts_models_costs_and_local_midnight_agree() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();
        let zone = FixedOffset::east_opt(11 * 3600).unwrap();
        let now = ms(&zone, 2026, 11, 3, 15);
        let midnight = ms(&zone, 2026, 11, 3, 0);
        let mut receipt = super::super::tests::test_receipt("before", "claude", "shared-model");
        receipt.started_at = None;
        receipt.completed_at = Some(midnight - 1);
        receipt.account_id = Some("a".into());
        receipt.project = Some("/a".into());
        receipt.cost_usd = Some(0.0);
        ledger.record(&receipt).unwrap();
        receipt.id = "at-midnight".into();
        receipt.completed_at = Some(midnight);
        receipt.cost_usd = None;
        receipt.input_tokens = 0;
        receipt.output_tokens = 0; // Cache-only unknown cost still counts.
        ledger.record(&receipt).unwrap();
        receipt.id = "another-provider".into();
        receipt.provider = "codex".into();
        ledger.record(&receipt).unwrap();
        receipt.id = "another-account".into();
        receipt.account_id = Some("b".into());
        ledger.record(&receipt).unwrap();
        receipt.id = "another-project".into();
        receipt.project = Some("/b".into());
        receipt.cost_usd = Some(0.25);
        ledger.record(&receipt).unwrap();
        let all = ledger
            .dashboard_at(
                &UsageFilter::new().period(UsagePeriod::Last7Days),
                now,
                &zone,
            )
            .unwrap();
        assert_eq!(all.days.len(), 7);
        assert_eq!(all.report.models.len(), 2); // Same model on distinct providers stays separate.
        assert_eq!(all.report.summary.receipt_count, 5);
        assert_eq!(all.report.summary.known_pricing_count, 2);
        assert_eq!(all.report.summary.unknown_pricing_count, 3);
        assert_eq!(all.report.summary.estimated_cost_usd, Some(0.25));
        assert_eq!(all.days[5].summary.receipt_count, 1);
        assert_eq!(all.days[6].summary.receipt_count, 4);
        assert_eq!(all.days[0].summary.receipt_count, 0);
        assert_eq!(all.days[0].summary.estimated_cost_usd, None);
        assert_eq!(
            all.days.iter().map(|d| d.summary.total_tokens).sum::<u64>(),
            all.report.summary.total_tokens
        );
        let selected = UsageFilter::new()
            .provider("claude")
            .account("a")
            .project("/a")
            .model("shared-model")
            .period(UsagePeriod::Last7Days);
        let selected = ledger.dashboard_at(&selected, now, &zone).unwrap();
        assert_eq!(selected.report.summary.receipt_count, 2);
        assert_eq!(selected.report.summary.estimated_cost_usd, Some(0.0));
        assert_eq!(selected.report.summary.unknown_pricing_count, 1);
        assert_eq!(selected.days[6].summary.cache_read_tokens, 200);
        assert_eq!(selected.days[6].summary.cache_write_tokens, 100);
        let today = ledger
            .dashboard_at(
                &UsageFilter::new()
                    .provider("claude")
                    .period(UsagePeriod::Today),
                now,
                &zone,
            )
            .unwrap();
        assert_eq!(today.report.summary.receipt_count, 1);
        assert_eq!(today.report.summary.estimated_cost_usd, None);
    }

    #[test]
    fn all_time_totals_survive_bounded_charts_and_empty_or_reversed_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();
        let now = ms(&Utc, 2026, 11, 3, 15);
        let receipt = super::super::tests::test_receipt("old", "claude", "m");
        ledger.record(&receipt).unwrap();
        let all = ledger.dashboard_at(&UsageFilter::new(), now, &Utc).unwrap();
        assert_eq!(all.report.summary.receipt_count, 1);
        assert_eq!(all.days.len(), MAX_TREND_DAYS);
        assert!(all.trend_limited);
        assert!(all.days.iter().all(|d| d.summary.receipt_count == 0));
        let empty = ledger
            .dashboard_at(
                &UsageFilter::new()
                    .provider("absent")
                    .period(UsagePeriod::Today),
                now,
                &Utc,
            )
            .unwrap();
        assert_eq!(empty.report.summary, UsageSummary::default());
        assert_eq!(empty.days.len(), 1);
        let reversed = ledger
            .dashboard_at(&UsageFilter::new().since(now).until(now - 1), now, &Utc)
            .unwrap();
        assert!(reversed.days.is_empty());
        assert_eq!(reversed.report.summary.receipt_count, 0);
    }
}
