//! API-equivalent usage cost calculation.
//!
//! Evaluates usage cost using API catalog rates and explicit user overrides,
//! rather than relying on provider-reported partial figures or arbitrary receipt values.

use super::*;
use crate::catalog::insights::ModelPricing;

/// Catalog pricing rate binding for a specific harness and model.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiRate {
    /// Provider/harness identifier (e.g., "anthropic", "openai").
    pub provider: String,
    /// Model name or model identifier.
    pub model: String,
    /// Pricing rates in USD per million tokens.
    pub pricing: ModelPricing,
}

/// Aggregated API-equivalent usage cost and pricing coverage counts.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiUsageCost {
    /// Estimated total API cost in USD, or `None` if zero records could be priced.
    pub cost_usd: Option<f64>,
    /// Number of usage receipts successfully priced.
    pub priced_records: u64,
    /// Number of usage receipts that could not be priced.
    pub unpriced_records: u64,
    /// Total tokens across all priced receipts.
    pub priced_tokens: u64,
    /// Total tokens across all unpriced receipts.
    pub unpriced_tokens: u64,
}

fn model_basename(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

fn pricing_matches(a: &ModelPricing, b: &ModelPricing) -> bool {
    a.input == b.input
        && a.output == b.output
        && a.cache_read == b.cache_read
        && a.cache_write == b.cache_write
}

fn resolve_pricing(
    conn: &rusqlite::Connection,
    provider: &str,
    account_id: Option<&str>,
    model: &str,
    model_id: Option<&str>,
    rates: &[ApiRate],
) -> Result<Option<ModelPricing>, UsageError> {
    // User overrides have priority over public reference rates and harness
    // prices. Subscription/free-route prices are not API-equivalent rates.
    for id in [Some(model), model_id].into_iter().flatten() {
        if let Some(value) = Ledger::find_override_on(conn, provider, account_id, id)? {
            return Ok(Some(value.to_model_pricing()));
        }
    }
    if let Some(pricing) =
        crate::catalog::online::cached().and_then(|online| online.api_pricing(model, model_id))
    {
        return Ok(Some(pricing));
    }
    resolve_catalog_pricing(conn, provider, account_id, model, model_id, rates)
}

fn resolve_catalog_pricing(
    conn: &rusqlite::Connection,
    provider: &str,
    account_id: Option<&str>,
    model: &str,
    model_id: Option<&str>,
    rates: &[ApiRate],
) -> Result<Option<ModelPricing>, UsageError> {
    // 1. Explicit account/global user PriceOverride wins
    if let Some(price_override) = Ledger::find_override_on(conn, provider, account_id, model)? {
        return Ok(Some(price_override.to_model_pricing()));
    }

    if let Some(mid) = model_id {
        if mid != model {
            if let Some(price_override) = Ledger::find_override_on(conn, provider, account_id, mid)?
            {
                return Ok(Some(price_override.to_model_pricing()));
            }
        }
    }

    // 2. Exact catalog harness/model match
    if let Some(rate) = rates
        .iter()
        .find(|r| r.provider.eq_ignore_ascii_case(provider) && r.model == model)
    {
        return Ok(Some(rate.pricing.clone()));
    }

    // 3. Full model ID exact match on the same provider
    if let Some(mid) = model_id {
        if let Some(rate) = rates
            .iter()
            .find(|r| r.provider.eq_ignore_ascii_case(provider) && r.model == mid)
        {
            return Ok(Some(rate.pricing.clone()));
        }
    }

    // 4. Exact catalog model match across providers if unique or pricing agrees
    let cross_provider_exact: Vec<&ApiRate> = rates.iter().filter(|r| r.model == model).collect();
    if !cross_provider_exact.is_empty() {
        let first = &cross_provider_exact[0].pricing;
        if cross_provider_exact[1..]
            .iter()
            .all(|r| pricing_matches(&r.pricing, first))
        {
            return Ok(Some(first.clone()));
        }
        return Ok(None);
    }

    if let Some(mid) = model_id {
        let cross_provider_mid: Vec<&ApiRate> = rates.iter().filter(|r| r.model == mid).collect();
        if !cross_provider_mid.is_empty() {
            let first = &cross_provider_mid[0].pricing;
            if cross_provider_mid[1..]
                .iter()
                .all(|r| pricing_matches(&r.pricing, first))
            {
                return Ok(Some(first.clone()));
            }
            return Ok(None);
        }
    }

    // 5. Conservative basename lookup across providers only if all matching basenames agree
    let base = model_basename(model);
    let mut candidates: Vec<&ModelPricing> = rates
        .iter()
        .filter(|r| model_basename(&r.model) == base)
        .map(|r| &r.pricing)
        .collect();

    if let Some(mid) = model_id {
        let mid_base = model_basename(mid);
        if mid_base != base {
            for rate in rates
                .iter()
                .filter(|r| model_basename(&r.model) == mid_base)
            {
                candidates.push(&rate.pricing);
            }
        }
    }

    if !candidates.is_empty() {
        let first = candidates[0];
        if candidates[1..].iter().all(|p| pricing_matches(p, first)) {
            return Ok(Some(first.clone()));
        }
    }

    Ok(None)
}

/// Temporary pricing projection, confined to this read connection. No original
/// receipt, provenance, reported cost or override is rewritten.
pub(super) fn install_cost_view(conn: &Connection, rates: &[ApiRate]) -> Result<(), UsageError> {
    let groups = {
        let mut query = conn.prepare(
            "SELECT DISTINCT provider, account_id, model, model_id FROM main.usage_receipts",
        )?;
        let values = query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        values
    };
    conn.execute_batch("PRAGMA temp_store=MEMORY; CREATE TEMP TABLE api_rates (provider TEXT NOT NULL, account TEXT NOT NULL, model TEXT NOT NULL, model_id TEXT NOT NULL, input REAL, output REAL, cache_read REAL, cache_write REAL, PRIMARY KEY(provider,account,model,model_id));")?;
    let mut insert = conn.prepare("INSERT OR REPLACE INTO api_rates VALUES (?,?,?,?,?,?,?,?)")?;
    for (provider, account, model, model_id) in groups {
        let pricing = resolve_pricing(
            conn,
            &provider,
            account.as_deref(),
            &model,
            model_id.as_deref(),
            rates,
        )?
        .unwrap_or_default();
        let valid = |rate: Option<f64>| rate.filter(|value| value.is_finite() && *value >= 0.);
        insert.execute(params![
            provider,
            account.unwrap_or_default(),
            model,
            model_id.unwrap_or_default(),
            valid(pricing.input),
            valid(pricing.output),
            valid(pricing.cache_read),
            valid(pricing.cache_write)
        ])?;
    }
    drop(insert);
    let cost = [
        ("input_tokens", "input"),
        ("output_tokens", "output"),
        ("cache_read_tokens", "cache_read"),
        ("cache_write_tokens", "cache_write"),
    ]
    .into_iter()
    .map(|(tokens, rate)| {
        format!("CASE WHEN r.{tokens}=0 THEN 0.0 ELSE r.{tokens}*p.{rate}/1000000.0 END")
    })
    .collect::<Vec<_>>()
    .join(" + ");
    let computed = format!("CASE WHEN r.other_tokens>0 THEN NULL ELSE ({cost}) END");
    let cost = format!("COALESCE({computed}, r.cost_usd)");
    let kind = format!("CASE WHEN ({computed}) IS NOT NULL THEN 'estimated' ELSE r.cost_kind END");
    let columns = {
        let mut query = conn.prepare("PRAGMA main.table_info(usage_receipts)")?;
        let values = query
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        values
    };
    let projection = columns
        .iter()
        .map(|column| match column.as_str() {
            "cost_usd" => format!("{cost} AS cost_usd"),
            "cost_kind" => format!("{kind} AS cost_kind"),
            _ => format!("r.\"{column}\""),
        })
        .collect::<Vec<_>>()
        .join(",");
    conn.execute_batch(&format!("CREATE TEMP VIEW usage_receipts AS SELECT {projection} FROM main.usage_receipts r LEFT JOIN api_rates p ON p.provider=r.provider AND p.account=COALESCE(r.account_id,'') AND p.model=r.model AND p.model_id=COALESCE(r.model_id,'')"))?;
    Ok(())
}

struct UsageGroup {
    provider: String,
    account_id: Option<String>,
    model: String,
    model_id: Option<String>,
    record_count: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    other_tokens: u64,
}

impl Ledger {
    /// Computes API-equivalent usage cost for receipts matching the filter.
    ///
    /// Groups usage by provider, account_id, model, and model_id.
    /// Explicit user overrides win; otherwise catalog `rates` are resolved.
    /// Unknown rates, invalid rates, or positive `other_tokens` without clear pricing semantics
    /// cause the affected group to remain unpriced.
    pub fn api_usage_cost(
        &self,
        filter: &UsageFilter,
        rates: &[ApiRate],
    ) -> Result<ApiUsageCost, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        let (where_clause, params) = Self::build_filter_clause(filter);

        let sql = format!(
            "SELECT
                provider,
                account_id,
                model,
                model_id,
                COUNT(*),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_tokens), 0),
                COALESCE(SUM(other_tokens), 0)
             FROM usage_receipts
             {where_clause}
             GROUP BY provider, account_id, model, model_id"
        );

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_refs.as_slice())?;

        let mut groups = Vec::new();
        while let Some(row) = rows.next()? {
            let provider: String = row.get(0)?;
            let raw_account: Option<String> = row.get(1)?;
            let account_id = match raw_account {
                Some(acc) if acc.is_empty() => None,
                other => other,
            };
            let model: String = row.get(2)?;
            let model_id: Option<String> = row.get(3)?;
            let count_val: i64 = row.get(4)?;
            let input_val: i64 = row.get(5)?;
            let output_val: i64 = row.get(6)?;
            let cache_read_val: i64 = row.get(7)?;
            let cache_write_val: i64 = row.get(8)?;
            let other_val: i64 = row.get(9)?;

            groups.push(UsageGroup {
                provider,
                account_id,
                model,
                model_id,
                record_count: count_val.max(0) as u64,
                input_tokens: input_val.max(0) as u64,
                output_tokens: output_val.max(0) as u64,
                cache_read_tokens: cache_read_val.max(0) as u64,
                cache_write_tokens: cache_write_val.max(0) as u64,
                other_tokens: other_val.max(0) as u64,
            });
        }

        let mut total_cost: f64 = 0.0;
        let mut any_priced = false;
        let mut priced_records: u64 = 0;
        let mut unpriced_records: u64 = 0;
        let mut priced_tokens: u64 = 0;
        let mut unpriced_tokens: u64 = 0;

        for group in groups {
            let group_tokens = group
                .input_tokens
                .saturating_add(group.output_tokens)
                .saturating_add(group.cache_read_tokens)
                .saturating_add(group.cache_write_tokens)
                .saturating_add(group.other_tokens);

            // If other_tokens > 0 without semantics for output pricing, mark group unpriced
            if group.other_tokens > 0 {
                unpriced_records = unpriced_records.saturating_add(group.record_count);
                unpriced_tokens = unpriced_tokens.saturating_add(group_tokens);
                continue;
            }

            let pricing = resolve_pricing(
                &conn,
                &group.provider,
                group.account_id.as_deref(),
                &group.model,
                group.model_id.as_deref(),
                rates,
            )?;

            let group_cost = pricing.as_ref().and_then(|p| {
                estimate_cost_with_pricing(
                    p,
                    group.input_tokens,
                    group.output_tokens,
                    group.cache_read_tokens,
                    group.cache_write_tokens,
                )
            });

            if let Some(cost) = group_cost {
                total_cost += cost;
                any_priced = true;
                priced_records = priced_records.saturating_add(group.record_count);
                priced_tokens = priced_tokens.saturating_add(group_tokens);
            } else {
                unpriced_records = unpriced_records.saturating_add(group.record_count);
                unpriced_tokens = unpriced_tokens.saturating_add(group_tokens);
            }
        }

        Ok(ApiUsageCost {
            cost_usd: if any_priced { Some(total_cost) } else { None },
            priced_records,
            unpriced_records,
            priced_tokens,
            unpriced_tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_history::tests::test_receipt as base_receipt;
    fn test_receipt(id: &str, provider: &str, model: &str) -> UsageReceipt {
        let mut receipt = base_receipt(id, provider, model);
        receipt.cache_read_tokens = 0;
        receipt.cache_write_tokens = 0;
        receipt
    }

    fn setup_test_ledger() -> (tempfile::TempDir, Ledger) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage_test.sqlite");
        let ledger = Ledger::open(&path).unwrap();
        (dir, ledger)
    }

    #[test]
    fn dashboard_preserves_unknown_recorded_cost_and_never_rewrites_receipts() {
        let (_dir, ledger) = setup_test_ledger();
        let mut receipt = test_receipt("recorded-fallback", "fixture", "unknown-reference");
        receipt.cost_usd = Some(12.5);
        ledger.record(&receipt).unwrap();
        let filter = UsageFilter::default();
        let before = ledger.query(&filter).unwrap();
        let projection = ledger.query_api_dashboard(&filter, &[]).unwrap();
        assert_eq!(projection.report.summary.cost_usd, Some(12.5));
        assert_eq!(ledger.query(&filter).unwrap(), before);
    }

    #[test]
    fn exact_catalog_match_and_recorded_cost_differs_from_api_estimate() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r = test_receipt("r1", "anthropic", "claude-3-5-sonnet-20241022");
        r.input_tokens = 1_000_000;
        r.output_tokens = 500_000;
        r.cache_read_tokens = 0;
        r.cache_write_tokens = 0;
        r.cost_usd = Some(0.01); // tiny provider-reported partial figure
        r.started_at = Some(super::super::analytics::now_ms().saturating_sub(1000));
        r.completed_at = Some(super::super::analytics::now_ms());
        ledger.record(&r).unwrap();

        let rates = vec![ApiRate {
            provider: "anthropic".into(),
            model: "claude-3-5-sonnet-20241022".into(),
            pricing: ModelPricing {
                input: Some(3.0),
                output: Some(15.0),
                cache_read: None,
                cache_write: None,
                source: None,
            },
        }];

        let result = ledger
            .api_usage_cost(&UsageFilter::default(), &rates)
            .unwrap();
        assert_eq!(result.priced_records, 1);
        assert_eq!(result.unpriced_records, 0);
        assert_eq!(result.priced_tokens, 1_500_000);
        // Cost: 1M * 3.0 / 1M + 0.5M * 15.0 / 1M = 3.0 + 7.5 = 10.5
        assert!((result.cost_usd.unwrap() - 10.5).abs() < 1e-6);
        let dashboard = ledger
            .query_api_dashboard(&UsageFilter::default(), &rates)
            .unwrap();
        assert!((dashboard.report.summary.total_cost_usd.unwrap() - 10.5).abs() < 1e-6);
        assert!((dashboard.report.models[0].cost_usd.unwrap() - 10.5).abs() < 1e-6);
        assert!((dashboard.report.providers[0].cost_usd.unwrap() - 10.5).abs() < 1e-6);
        let day_cost: f64 = dashboard
            .days
            .iter()
            .filter_map(|day| day.summary.total_cost_usd)
            .sum();
        assert!((day_cost - 10.5).abs() < 1e-6);
        assert!(
            (ledger
                .query(&UsageFilter::default())
                .unwrap()
                .total_cost_usd
                .unwrap()
                - 0.01)
                .abs()
                < 1e-6,
            "the API view must not replace original recorded costs"
        );
    }

    #[test]
    fn cache_read_and_cache_write_pricing() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r = test_receipt("r2", "anthropic", "claude-3-5-sonnet-20241022");
        r.input_tokens = 1_000_000;
        r.output_tokens = 1_000_000;
        r.cache_read_tokens = 1_000_000;
        r.cache_write_tokens = 1_000_000;
        ledger.record(&r).unwrap();

        let rates = vec![ApiRate {
            provider: "anthropic".into(),
            model: "claude-3-5-sonnet-20241022".into(),
            pricing: ModelPricing {
                input: Some(3.0),
                output: Some(15.0),
                cache_read: Some(0.30),
                cache_write: Some(3.75),
                source: None,
            },
        }];

        let result = ledger
            .api_usage_cost(&UsageFilter::default(), &rates)
            .unwrap();
        assert_eq!(result.priced_records, 1);
        // Cost: 3.0 + 15.0 + 0.30 + 3.75 = 22.05
        assert!((result.cost_usd.unwrap() - 22.05).abs() < 1e-6);
    }

    #[test]
    fn unknown_rate_leaves_group_unpriced() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r = test_receipt("r3", "anthropic", "claude-3-5-sonnet-20241022");
        r.input_tokens = 100_000;
        r.output_tokens = 50_000;
        r.cache_read_tokens = 10_000; // Has cache read tokens but rate is None
        r.cache_write_tokens = 0;
        ledger.record(&r).unwrap();

        let rates = vec![ApiRate {
            provider: "anthropic".into(),
            model: "claude-3-5-sonnet-20241022".into(),
            pricing: ModelPricing {
                input: Some(3.0),
                output: Some(15.0),
                cache_read: None, // Missing cache rate for nonzero tokens
                cache_write: None,
                source: None,
            },
        }];

        let result = ledger
            .api_usage_cost(&UsageFilter::default(), &rates)
            .unwrap();
        assert_eq!(result.priced_records, 0);
        assert_eq!(result.unpriced_records, 1);
        assert_eq!(result.priced_tokens, 0);
        assert_eq!(result.unpriced_tokens, 160_000);
        assert_eq!(result.cost_usd, None);
    }

    #[test]
    fn other_tokens_remain_unpriced() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r = test_receipt("r_other", "anthropic", "claude-3-5-sonnet-20241022");
        r.input_tokens = 100_000;
        r.output_tokens = 50_000;
        r.other_tokens = 1200; // other_tokens > 0 without semantics
        ledger.record(&r).unwrap();

        let rates = vec![ApiRate {
            provider: "anthropic".into(),
            model: "claude-3-5-sonnet-20241022".into(),
            pricing: ModelPricing {
                input: Some(3.0),
                output: Some(15.0),
                cache_read: None,
                cache_write: None,
                source: None,
            },
        }];

        let result = ledger
            .api_usage_cost(&UsageFilter::default(), &rates)
            .unwrap();
        assert_eq!(result.priced_records, 0);
        assert_eq!(result.unpriced_records, 1);
        assert_eq!(result.unpriced_tokens, 151_200);
        assert_eq!(result.cost_usd, None);
    }

    #[test]
    fn override_precedence_including_account_over_catalog() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r1 = test_receipt("r1", "openai", "gpt-4o");
        r1.account_id = Some("acc-1".into());
        r1.input_tokens = 1_000_000;
        r1.output_tokens = 0;
        ledger.record(&r1).unwrap();

        let mut r2 = test_receipt("r2", "openai", "gpt-4o");
        r2.account_id = Some("acc-2".into());
        r2.input_tokens = 1_000_000;
        r2.output_tokens = 0;
        ledger.record(&r2).unwrap();

        // Account override on acc-1: $1.0 / M
        let acc_override = PriceOverride {
            provider: "openai".into(),
            account_id: Some("acc-1".into()),
            model: "gpt-4o".into(),
            input_per_million: Some(1.0),
            output_per_million: Some(2.0),
            cache_read_per_million: None,
            cache_write_per_million: None,
            updated_at: 1000,
        };
        ledger.set_price_override(&acc_override).unwrap();

        // Catalog rate: $5.0 / M
        let rates = vec![ApiRate {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            pricing: ModelPricing {
                input: Some(5.0),
                output: Some(15.0),
                cache_read: None,
                cache_write: None,
                source: None,
            },
        }];

        let result = ledger
            .api_usage_cost(&UsageFilter::default(), &rates)
            .unwrap();
        assert_eq!(result.priced_records, 2);
        // acc-1: 1.0; acc-2: 5.0 (from catalog) -> total 6.0
        assert!((result.cost_usd.unwrap() - 6.0).abs() < 1e-6);

        // Now set a global override: $2.5 / M
        let global_override = PriceOverride {
            provider: "openai".into(),
            account_id: None,
            model: "gpt-4o".into(),
            input_per_million: Some(2.5),
            output_per_million: Some(5.0),
            cache_read_per_million: None,
            cache_write_per_million: None,
            updated_at: 2000,
        };
        ledger.set_price_override(&global_override).unwrap();

        let result_with_global = ledger
            .api_usage_cost(&UsageFilter::default(), &rates)
            .unwrap();
        // acc-1: 1.0 (account wins over global); acc-2: 2.5 (global wins over catalog) -> total 3.5
        assert!((result_with_global.cost_usd.unwrap() - 3.5).abs() < 1e-6);
    }

    #[test]
    fn basename_lookup_and_ambiguous_basename_handling() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r1 = test_receipt("r1", "openrouter", "llama-3-70b-instruct");
        r1.input_tokens = 1_000_000;
        r1.output_tokens = 0;
        ledger.record(&r1).unwrap();

        // Case 1: Basename matches and rates agree across providers
        let agreeing_rates = vec![
            ApiRate {
                provider: "together".into(),
                model: "togethercomputer/llama-3-70b-instruct".into(),
                pricing: ModelPricing {
                    input: Some(0.9),
                    output: Some(0.9),
                    cache_read: None,
                    cache_write: None,
                    source: None,
                },
            },
            ApiRate {
                provider: "deepinfra".into(),
                model: "meta-llama/llama-3-70b-instruct".into(),
                pricing: ModelPricing {
                    input: Some(0.9),
                    output: Some(0.9),
                    cache_read: None,
                    cache_write: None,
                    source: None,
                },
            },
        ];

        let res = ledger
            .api_usage_cost(&UsageFilter::default(), &agreeing_rates)
            .unwrap();
        assert_eq!(res.priced_records, 1);
        assert!((res.cost_usd.unwrap() - 0.9).abs() < 1e-6);

        // Case 2: Basename matches but rates disagree (ambiguous routing prices)
        let conflicting_rates = vec![
            ApiRate {
                provider: "together".into(),
                model: "togethercomputer/llama-3-70b-instruct".into(),
                pricing: ModelPricing {
                    input: Some(0.9),
                    output: Some(0.9),
                    cache_read: None,
                    cache_write: None,
                    source: None,
                },
            },
            ApiRate {
                provider: "deepinfra".into(),
                model: "meta-llama/llama-3-70b-instruct".into(),
                pricing: ModelPricing {
                    input: Some(0.5), // Disagrees!
                    output: Some(0.5),
                    cache_read: None,
                    cache_write: None,
                    source: None,
                },
            },
        ];

        let res_conflict = ledger
            .api_usage_cost(&UsageFilter::default(), &conflicting_rates)
            .unwrap();
        assert_eq!(res_conflict.priced_records, 0);
        assert_eq!(res_conflict.unpriced_records, 1);
        assert_eq!(res_conflict.cost_usd, None);
    }

    #[test]
    fn filters_scope_by_provider_project_time() {
        let (_dir, ledger) = setup_test_ledger();

        let mut r1 = test_receipt("r1", "openai", "gpt-4o");
        r1.project = Some("/workspace/alpha".into());
        r1.completed_at = Some(10_000);
        r1.input_tokens = 1_000_000;
        r1.output_tokens = 0;
        ledger.record(&r1).unwrap();

        let mut r2 = test_receipt("r2", "openai", "gpt-4o");
        r2.project = Some("/workspace/beta".into());
        r2.completed_at = Some(20_000);
        r2.input_tokens = 2_000_000;
        r2.output_tokens = 0;
        ledger.record(&r2).unwrap();

        let rates = vec![ApiRate {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            pricing: ModelPricing {
                input: Some(5.0),
                output: Some(15.0),
                cache_read: None,
                cache_write: None,
                source: None,
            },
        }];

        // Filter by project alpha
        let filter_alpha = UsageFilter {
            project: Some("/workspace/alpha".into()),
            ..Default::default()
        };
        let res = ledger.api_usage_cost(&filter_alpha, &rates).unwrap();
        assert_eq!(res.priced_records, 1);
        assert!((res.cost_usd.unwrap() - 5.0).abs() < 1e-6);

        // Filter by time window (since 15_000)
        let filter_time = UsageFilter {
            since_ms: Some(15_000),
            ..Default::default()
        };
        let res_time = ledger.api_usage_cost(&filter_time, &rates).unwrap();
        assert_eq!(res_time.priced_records, 1);
        assert!((res_time.cost_usd.unwrap() - 10.0).abs() < 1e-6);
    }
}
