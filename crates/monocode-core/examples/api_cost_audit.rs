//! Audit a copied usage ledger using the live model catalog; sends no inference.
use monocode_core::{
    catalog,
    provider::Kind,
    usage_history::{Ledger, UsageFilter, UsagePeriod},
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Pass the path to a copied usage ledger")?;
    if !std::path::Path::new(&path).is_file() {
        return Err("Ledger must already exist".into());
    }
    let _ = catalog::online::load_cached(std::path::Path::new(
        &std::env::args_os()
            .nth(2)
            .unwrap_or_else(|| "model-metadata.json".into()),
    ));
    let models = catalog::models(Kind::Omp)?;
    let rates = catalog::cached_api_rates();
    println!(
        "Catalog models: {}; priced catalog entries: {}",
        models.len(),
        rates.len()
    );
    let ledger = Ledger::open(path)?;
    let filter = UsageFilter::new().period(UsagePeriod::AllTime);
    let original = ledger.query(&filter)?;
    let api = ledger.query_api_dashboard(&filter, &rates)?;
    println!(
        "Recorded figure: {}; API estimate: {}; priced records: {}; unpriced records: {}",
        original.formatted_cost(),
        api.report.summary.formatted_cost(),
        api.report.summary.known_pricing_count,
        api.report.summary.unknown_pricing_count
    );
    let mut models = api.report.models.iter().collect::<Vec<_>>();
    models.sort_by(|a, b| {
        b.cost_usd
            .unwrap_or(0.)
            .total_cmp(&a.cost_usd.unwrap_or(0.))
    });
    for row in models.iter().take(12) {
        println!(
            "API estimate: {}/{}: ${:.2}",
            row.provider,
            row.model,
            row.cost_usd.unwrap_or(0.)
        );
    }
    let mut missing = api
        .report
        .models
        .iter()
        .filter(|row| row.unknown_pricing_count > 0)
        .collect::<Vec<_>>();
    missing.sort_by_key(|row| std::cmp::Reverse(row.total_tokens));
    for row in missing.iter().take(5) {
        println!(
            "Missing rate/detail: {}/{} ({} records)",
            row.provider, row.model, row.unknown_pricing_count
        );
    }
    Ok(())
}
