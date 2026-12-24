//! Durable private SQLite usage ledger beside the app DB.
//!
//! Tracks idempotent provider-confirmed usage receipts without scraping private
//! transcripts. Preserves local observations across rewind (tokens were already
//! consumed), deduplicates reloads, and aggregates by provider, account, model,
//! session, project, and time range.

use crate::agent::TurnInfo;
#[cfg(test)]
use crate::agent::TurnMetrics;
use chrono::{Local, TimeZone};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// Start with the selective request-id index. Joining provider/account first
// scans every receipt on that account once for every imported item (quadratic).
const CLIENT_REQUEST_EXISTS: &str = "SELECT EXISTS(
    SELECT 1 FROM receipt_provenance p WHERE p.client_request_id = ?1
    AND EXISTS(SELECT 1 FROM usage_receipts r WHERE r.id = p.receipt_id
        AND r.provider = ?2 AND r.account_id IS ?3))";

const CLIENT_REQUEST_EXISTS_EXCLUDING: &str = "SELECT EXISTS(
    SELECT 1 FROM receipt_provenance p WHERE p.client_request_id = ?1
    AND EXISTS(SELECT 1 FROM usage_receipts r WHERE r.id = p.receipt_id
        AND r.provider = ?2 AND r.account_id IS ?3 AND r.id != ?4))";

const SOURCE_TURN_EXISTS_EXCLUDING: &str = "SELECT EXISTS(
    SELECT 1 FROM receipt_provenance p
    JOIN usage_receipts r ON p.receipt_id = r.id
    WHERE r.provider = ?1
      AND (r.account_id = ?2 OR (r.account_id IS NULL AND ?2 IS NULL))
      AND p.source_session_id = ?3
      AND p.source_turn_id = ?4
      AND r.id != ?5)";

mod analytics;
pub mod api_pricing;
pub use analytics::{DailyUsage, MAX_TREND_DAYS, UsageDashboard};

/// Errors encountered while operating the usage ledger.
#[derive(Debug)]
pub enum UsageError {
    Database(rusqlite::Error),
    Io(std::io::Error),
    InvalidCost(f64),
    InvalidRate(f64),
    InvalidTiming { started_at: u64, completed_at: u64 },
    InvalidReceipt(String),
    InvalidOverride(String),
    NoMetrics(String),
}

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(e) => write!(f, "Usage ledger database error: {e}"),
            Self::Io(e) => write!(f, "Usage ledger I/O error: {e}"),
            Self::InvalidCost(c) => {
                write!(f, "Invalid cost (must be finite and non-negative): {c}")
            }
            Self::InvalidRate(r) => {
                write!(
                    f,
                    "Invalid price override rate (must be finite and non-negative): {r}"
                )
            }
            Self::InvalidTiming {
                started_at,
                completed_at,
            } => write!(
                f,
                "Invalid timing: completed_at ({completed_at}) precedes started_at ({started_at})"
            ),
            Self::InvalidReceipt(msg) => write!(f, "Invalid receipt: {msg}"),
            Self::InvalidOverride(msg) => write!(f, "Invalid price override: {msg}"),
            Self::NoMetrics(msg) => write!(f, "No confirmed metrics: {msg}"),
        }
    }
}

impl std::error::Error for UsageError {}

impl From<rusqlite::Error> for UsageError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e)
    }
}

impl From<std::io::Error> for UsageError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A stable, provider-confirmed receipt for consumed model usage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageReceipt {
    /// Stable unique receipt key (e.g. `{session_id}:{turn_id}` or UUID).
    pub id: String,
    /// Parent session identifier, if known.
    pub session_id: Option<String>,
    /// Project root path or project identifier.
    pub project: Option<String>,
    /// Provider kind or identifier (e.g. "anthropic", "openai", "github-copilot").
    pub provider: String,
    /// Account / profile identifier if known.
    pub account_id: Option<String>,
    /// Model name (e.g. "claude-3-5-sonnet-20241022").
    pub model: String,
    /// Model display identifier if distinct from model name.
    pub model_id: Option<String>,
    /// Turn start timestamp (milliseconds since UNIX epoch).
    pub started_at: Option<u64>,
    /// Turn completion timestamp (milliseconds since UNIX epoch).
    pub completed_at: Option<u64>,
    /// Execution duration in milliseconds.
    pub duration_ms: u64,
    /// Uncached input / prompt tokens.
    pub input_tokens: u64,
    /// Output / completion tokens.
    pub output_tokens: u64,
    /// Cache read input tokens.
    pub cache_read_tokens: u64,
    /// Cache write / creation input tokens.
    pub cache_write_tokens: u64,
    /// Reported reasoning or otherwise unclassified tokens, separate from output.
    #[serde(default)]
    pub other_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiro_credits: Option<f64>,
    /// Explicit or pre-calculated USD cost, if known.
    pub cost_usd: Option<f64>,
}

impl UsageReceipt {
    /// Validates receipt fields: rejects nonfinite/negative costs and invalid timing.
    pub fn validate(&self) -> Result<(), UsageError> {
        if self
            .kiro_credits
            .is_some_and(|credits| !credits.is_finite() || credits < 0.0)
        {
            return Err(UsageError::InvalidReceipt(
                "Invalid Kiro credit amount".into(),
            ));
        }
        let total = self
            .input_tokens
            .checked_add(self.output_tokens)
            .and_then(|n| n.checked_add(self.cache_read_tokens))
            .and_then(|n| n.checked_add(self.cache_write_tokens))
            .and_then(|n| n.checked_add(self.other_tokens));
        if total.is_none_or(|n| n > i64::MAX as u64) {
            return Err(UsageError::InvalidReceipt(
                "Token total exceeds SQLite integer range".into(),
            ));
        }
        if self.id.trim().is_empty() {
            return Err(UsageError::InvalidReceipt(
                "Receipt id cannot be empty".into(),
            ));
        }
        if let Some(cost) = self.cost_usd {
            if !cost.is_finite() || cost < 0.0 {
                return Err(UsageError::InvalidCost(cost));
            }
        }
        if let Some(s) = self.started_at {
            if s > i64::MAX as u64 {
                return Err(UsageError::InvalidReceipt(
                    "started_at exceeds SQLite i64 range".into(),
                ));
            }
        }
        if let Some(c) = self.completed_at {
            if c > i64::MAX as u64 {
                return Err(UsageError::InvalidReceipt(
                    "completed_at exceeds SQLite i64 range".into(),
                ));
            }
        }
        if let (Some(s), Some(c)) = (self.started_at, self.completed_at) {
            if c < s {
                return Err(UsageError::InvalidTiming {
                    started_at: s,
                    completed_at: c,
                });
            }
        }
        for (name, val) in [
            ("duration_ms", self.duration_ms),
            ("input_tokens", self.input_tokens),
            ("output_tokens", self.output_tokens),
            ("cache_read_tokens", self.cache_read_tokens),
            ("cache_write_tokens", self.cache_write_tokens),
            ("other_tokens", self.other_tokens),
        ] {
            if val > i64::MAX as u64 {
                return Err(UsageError::InvalidReceipt(format!(
                    "{name} ({val}) exceeds SQLite i64 range"
                )));
            }
        }
        Ok(())
    }

    /// Total tokens recorded on this receipt without double-counting.
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens
            + self.output_tokens
            + self.cache_read_tokens
            + self.cache_write_tokens
            + self.other_tokens
    }

    /// Construct a receipt directly from parent's `TurnInfo` and session context.
    /// Preserves `cost_usd: None`.
    /// Rejects turns without confirmed `TurnMetrics` so absent metrics never produce
    /// misleading measured-zero events.
    pub fn from_turn(
        id: impl Into<String>,
        session_id: Option<impl Into<String>>,
        project: Option<impl Into<String>>,
        account_id: Option<impl Into<String>>,
        turn: &TurnInfo,
    ) -> Result<Self, UsageError> {
        Self::from_turn_with_cost(id, session_id, project, account_id, turn, None)
    }

    /// Construct a receipt from `TurnInfo` with an optional validated explicit cost in USD.
    /// Preserves explicit zero when reported.
    pub fn from_turn_with_cost(
        id: impl Into<String>,
        session_id: Option<impl Into<String>>,
        project: Option<impl Into<String>>,
        account_id: Option<impl Into<String>>,
        turn: &TurnInfo,
        explicit_cost: Option<f64>,
    ) -> Result<Self, UsageError> {
        let Some(m) = turn.metrics else {
            return Err(UsageError::NoMetrics(
                "TurnInfo does not contain confirmed TurnMetrics; absent metrics must not produce measured-zero events".into(),
            ));
        };

        if let Some(cost) = explicit_cost {
            if !cost.is_finite() || cost < 0.0 {
                return Err(UsageError::InvalidCost(cost));
            }
        }

        let receipt = Self {
            id: id.into(),
            session_id: session_id.map(Into::into),
            project: project.map(Into::into),
            provider: turn.provider.clone(),
            account_id: account_id.map(Into::into),
            model: turn.model.clone(),
            model_id: turn.model_id.clone(),
            started_at: turn.started_at,
            completed_at: turn.completed_at,
            duration_ms: turn.duration_ms,
            input_tokens: m.input_tokens,
            output_tokens: m.output_tokens,
            cache_read_tokens: m.cache_read_tokens,
            cache_write_tokens: m.cache_write_tokens,
            other_tokens: m.other_tokens,
            kiro_credits: m.kiro_credits,
            cost_usd: explicit_cost,
        };
        receipt.validate()?;
        Ok(receipt)
    }
}

/// Time period filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsagePeriod {
    #[default]
    Today,
    Last7Days,
    Last30Days,
    AllTime,
}

impl UsagePeriod {
    pub const ALL: [Self; 4] = [
        Self::Today,
        Self::Last7Days,
        Self::Last30Days,
        Self::AllTime,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Last7Days => "7d",
            Self::Last30Days => "30d",
            Self::AllTime => "All",
        }
    }

    /// Starting epoch millisecond for this period given current epoch time.
    pub fn start(self, now_ms: u64) -> u64 {
        match self {
            Self::AllTime => 0,
            _ => analytics::period_start(self, now_ms, &Local),
        }
    }
}

/// Filter criteria for querying the usage ledger.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFilter {
    pub provider: Option<String>,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
    pub period: Option<UsagePeriod>,
}

impl UsageFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    pub fn account(mut self, account_id: impl Into<String>) -> Self {
        self.account_id = Some(account_id.into());
        self
    }

    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn project(mut self, project: impl Into<String>) -> Self {
        self.project = Some(project.into());
        self
    }

    pub fn period(mut self, period: UsagePeriod) -> Self {
        self.period = Some(period);
        self
    }

    pub fn since(mut self, since_ms: u64) -> Self {
        self.since_ms = Some(since_ms);
        self
    }

    pub fn until(mut self, until_ms: u64) -> Self {
        self.until_ms = Some(until_ms);
        self
    }

    pub fn validate(&self) -> Result<(), UsageError> {
        if let Some(s) = self.since_ms {
            if s > i64::MAX as u64 {
                return Err(UsageError::InvalidReceipt(
                    "since_ms exceeds SQLite i64 range".into(),
                ));
            }
        }
        if let Some(u) = self.until_ms {
            if u > i64::MAX as u64 {
                return Err(UsageError::InvalidReceipt(
                    "until_ms exceeds SQLite i64 range".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Aggregated usage statistics over a query slice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageSummary {
    /// Number of receipts matching the query.
    pub receipt_count: u64,
    /// Total duration in milliseconds.
    pub duration_ms: u64,
    /// Uncached prompt tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Tokens read from cache.
    pub cache_read_tokens: u64,
    /// Tokens written to cache.
    pub cache_write_tokens: u64,
    /// Reported reasoning or otherwise unclassified tokens, separate from output.
    #[serde(default)]
    pub other_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiro_credits: Option<f64>,
    /// Total tokens includes reasoning/other without changing named categories.
    pub total_tokens: u64,
    /// Sum of estimated cost in USD for turns where pricing was available.
    pub estimated_cost_usd: Option<f64>,
    /// Number of turns whose model pricing is unknown and had no explicit cost.
    pub unknown_pricing_count: u64,
    /// Number of turns whose cost was known or estimated.
    pub known_pricing_count: u64,
    /// Provider-reported confirmed cost in USD, if distinguished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_cost_usd: Option<f64>,
    /// Total USD cost across recorded and estimated figures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
    /// Total USD cost across recorded and estimated figures (backward compatibility alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl UsageSummary {
    /// Total prompt tokens processed (uncached input + cache reads + cache writes).
    pub fn total_prompt_tokens(&self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_write_tokens
    }

    /// Share of all prompt tokens served from cache, including cache creation.
    /// Returns `None` if no prompt tokens were recorded.
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let total_prompt = self.total_prompt_tokens();
        if total_prompt > 0 {
            Some(self.cache_read_tokens as f64 / total_prompt as f64)
        } else {
            None
        }
    }

    /// Formats estimated or total cost as e.g. "$1.24" or "$0.00", or "—" if completely unknown.
    pub fn formatted_cost(&self) -> String {
        let cost = self
            .total_cost_usd
            .or(self.cost_usd)
            .or(self.estimated_cost_usd)
            .or(self.recorded_cost_usd);
        match cost {
            Some(cost) if cost > 0.0 => format!("${cost:.2}"),
            Some(_) => "$0.00".into(),
            None => "—".into(),
        }
    }

    /// Formats duration as e.g. "1h 24m" or "45s".
    pub fn formatted_duration(&self) -> String {
        let seconds = self.duration_ms / 1000;
        if seconds < 60 {
            format!("{seconds}s")
        } else if seconds < 3600 {
            format!("{}m {}s", seconds / 60, seconds % 60)
        } else {
            let hours = seconds / 3600;
            let mins = (seconds % 3600) / 60;
            format!("{hours}h {mins}m")
        }
    }
}

/// Model breakdown within a query report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelUsage {
    #[serde(default)]
    pub provider: String,
    pub model: String,
    pub receipt_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Reported reasoning or otherwise unclassified tokens, separate from output.
    #[serde(default)]
    pub other_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiro_credits: Option<f64>,
    pub total_tokens: u64,
    pub cost_usd: Option<f64>,
    pub unknown_pricing: bool,
    #[serde(default)]
    pub known_pricing_count: u64,
    #[serde(default)]
    pub unknown_pricing_count: u64,
}

/// Provider breakdown within a query report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsage {
    pub provider: String,
    pub receipt_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Reported reasoning or otherwise unclassified tokens, separate from output.
    #[serde(default)]
    pub other_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiro_credits: Option<f64>,
    pub total_tokens: u64,
    pub cost_usd: Option<f64>,
    pub unknown_pricing_count: u64,
    pub known_pricing_count: u64,
}

/// Account breakdown within a query report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountUsage {
    pub provider: String,
    pub account_id: Option<String>,
    pub receipt_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Reported reasoning or otherwise unclassified tokens, separate from output.
    #[serde(default)]
    pub other_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiro_credits: Option<f64>,
    pub total_tokens: u64,
    pub cost_usd: Option<f64>,
    pub unknown_pricing_count: u64,
    pub known_pricing_count: u64,
}

/// Project breakdown within a query report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectUsage {
    pub project: Option<String>,
    pub receipt_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Reported reasoning or otherwise unclassified tokens, separate from output.
    #[serde(default)]
    pub other_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiro_credits: Option<f64>,
    pub total_tokens: u64,
    pub cost_usd: Option<f64>,
    pub unknown_pricing_count: u64,
    pub known_pricing_count: u64,
}

/// Full query report containing summary and breakdown lists.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    pub summary: UsageSummary,
    pub models: Vec<ModelUsage>,
    #[serde(default)]
    pub providers: Vec<ProviderUsage>,
    #[serde(default)]
    pub accounts: Vec<AccountUsage>,
    #[serde(default)]
    pub projects: Vec<ProjectUsage>,
}

/// Persistent custom price override in USD per million tokens.
/// Rates are exact: absent categories are `None`, explicit zero is `Some(0.0)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceOverride {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_per_million: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_per_million: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million: Option<f64>,
    #[serde(default)]
    pub updated_at: u64,
}

impl PriceOverride {
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            account_id: None,
            model: model.into(),
            input_per_million: None,
            output_per_million: None,
            cache_read_per_million: None,
            cache_write_per_million: None,
            updated_at: analytics::now_ms(),
        }
    }

    pub fn with_account(mut self, account_id: impl Into<String>) -> Self {
        self.account_id = Some(account_id.into());
        self
    }

    pub fn with_rates(
        mut self,
        input: Option<f64>,
        output: Option<f64>,
        cache_read: Option<f64>,
        cache_write: Option<f64>,
    ) -> Self {
        self.input_per_million = input;
        self.output_per_million = output;
        self.cache_read_per_million = cache_read;
        self.cache_write_per_million = cache_write;
        self
    }

    pub fn validate(&self) -> Result<(), UsageError> {
        if self.provider.trim().is_empty() {
            return Err(UsageError::InvalidOverride(
                "Provider cannot be empty".into(),
            ));
        }
        if self.model.trim().is_empty() {
            return Err(UsageError::InvalidOverride("Model cannot be empty".into()));
        }
        if self.updated_at > i64::MAX as u64 {
            return Err(UsageError::InvalidOverride(
                "updated_at exceeds SQLite i64 range".into(),
            ));
        }
        for rate in [
            self.input_per_million,
            self.output_per_million,
            self.cache_read_per_million,
            self.cache_write_per_million,
        ]
        .into_iter()
        .flatten()
        {
            if !rate.is_finite() || rate < 0.0 {
                return Err(UsageError::InvalidRate(rate));
            }
        }
        Ok(())
    }

    pub fn to_model_pricing(&self) -> crate::catalog::insights::ModelPricing {
        crate::catalog::insights::ModelPricing {
            input: self.input_per_million,
            output: self.output_per_million,
            cache_read: self.cache_read_per_million,
            cache_write: self.cache_write_per_million,
            source: Some("override".into()),
        }
    }

    pub fn estimate_cost(
        &self,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
    ) -> Option<f64> {
        estimate_cost_with_pricing(
            &self.to_model_pricing(),
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        )
    }
}

/// Cost categorization distinguishing provider-reported actuals from estimated pricing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CostKind {
    /// Amount reported by the provider/harness; not a verified subscription bill.
    Recorded,
    /// Estimated cost derived from model rates or overrides.
    Estimated,
}

impl CostKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::Estimated => "estimated",
        }
    }
}

impl std::str::FromStr for CostKind {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "recorded" => Ok(Self::Recorded),
            "estimated" => Ok(Self::Estimated),
            _ => Err(()),
        }
    }
}

/// Provenance metadata for tracking request origin and preventing double-counting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReceiptProvenance {
    pub receipt_id: String,
    pub source_session_id: Option<String>,
    pub source_turn_id: Option<String>,
    pub provider_turn_id: Option<String>,
    pub client_request_id: Option<String>,
    pub is_copy: bool,
    pub cost_kind: Option<CostKind>,
}

/// Distinct filter options available in the ledger for dashboard dropdowns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFilterOptions {
    pub providers: Vec<String>,
    pub accounts: Vec<String>,
    pub models: Vec<String>,
    pub projects: Vec<String>,
}

/// Collapses cosmetic differences in a model id: stray whitespace and a path
/// segment repeated back to back (`openrouter/openrouter/free`).
pub fn canonical_model(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in trimmed.split('/') {
        if parts.last() != Some(&part) {
            parts.push(part);
        }
    }
    parts.join("/")
}

/// Helper to construct a canonical stable receipt key from session and turn identifiers.
pub fn native_receipt_key(session_id: &str, turn_id: impl std::fmt::Display) -> String {
    format!("{session_id}:{turn_id}")
}

/// Helper to construct a provenance key for imported or provider-confirmed turns.
pub fn provenance_key(provider: &str, session_id: Option<&str>, turn_identifier: &str) -> String {
    if let Some(session) = session_id {
        format!("{provider}:{session}:{turn_identifier}")
    } else {
        format!("{provider}:{turn_identifier}")
    }
}

/// Computes estimated USD cost given an explicit `catalog::insights::ModelPricing`.
/// All rates in `ModelPricing` are in USD per million tokens.
///
/// Input semantics:
/// - `input_tokens`: Uncached prompt tokens.
/// - `output_tokens`: Output/completion tokens.
/// - `cache_read_tokens`: Tokens read from prompt cache.
/// - `cache_write_tokens`: Tokens written to / created in prompt cache.
///
/// Returns `None` if any token category with a nonzero count has an unknown (`None`) rate,
/// or if any applicable rate is non-finite or negative (< 0.0).
/// Retains explicit zero when reported (e.g. 0.0 USD/million for free or zero-priced models).
pub fn estimate_cost_with_pricing(
    pricing: &crate::catalog::insights::ModelPricing,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> Option<f64> {
    let mut total = 0.0;

    if input_tokens > 0 {
        let rate = pricing.input?;
        if !rate.is_finite() || rate < 0.0 {
            return None;
        }
        total += (input_tokens as f64 * rate) / 1_000_000.0;
    }

    if output_tokens > 0 {
        let rate = pricing.output?;
        if !rate.is_finite() || rate < 0.0 {
            return None;
        }
        total += (output_tokens as f64 * rate) / 1_000_000.0;
    }

    if cache_read_tokens > 0 {
        let rate = pricing.cache_read?;
        if !rate.is_finite() || rate < 0.0 {
            return None;
        }
        total += (cache_read_tokens as f64 * rate) / 1_000_000.0;
    }

    if cache_write_tokens > 0 {
        let rate = pricing.cache_write?;
        if !rate.is_finite() || rate < 0.0 {
            return None;
        }
        total += (cache_write_tokens as f64 * rate) / 1_000_000.0;
    }

    if total.is_finite() && !total.is_sign_negative() {
        Some(total)
    } else {
        None
    }
}

type ReceiptPricing = (Option<f64>, Option<CostKind>, Option<f64>);

/// Durable SQLite usage ledger.
#[derive(Clone, Debug)]
pub struct Ledger {
    path: PathBuf,
}

impl Ledger {
    /// Applies additive database migrations idempotently.
    fn apply_migrations(conn: &Connection) -> Result<(), UsageError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS usage_receipts (
                 id TEXT PRIMARY KEY,
                 session_id TEXT,
                 project TEXT,
                 provider TEXT NOT NULL,
                 account_id TEXT,
                 model TEXT NOT NULL,
                 model_id TEXT,
                 started_at INTEGER,
                 completed_at INTEGER,
                 duration_ms INTEGER NOT NULL,
                 input_tokens INTEGER NOT NULL,
                 output_tokens INTEGER NOT NULL,
                 cache_read_tokens INTEGER NOT NULL,
                 cache_write_tokens INTEGER NOT NULL,
                 other_tokens INTEGER NOT NULL DEFAULT 0,
                 cost_usd REAL,
                 cost_kind TEXT,
                 automatic_cost_usd REAL,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_usage_receipts_time
                 ON usage_receipts(COALESCE(completed_at, started_at, created_at));
             CREATE INDEX IF NOT EXISTS idx_usage_receipts_provider_account
                 ON usage_receipts(provider, account_id);
             CREATE INDEX IF NOT EXISTS idx_usage_receipts_project
                 ON usage_receipts(project);
             CREATE INDEX IF NOT EXISTS idx_usage_receipts_session
                 ON usage_receipts(session_id);
             CREATE TABLE IF NOT EXISTS price_overrides (
                 provider TEXT NOT NULL,
                 account_id TEXT NOT NULL DEFAULT '',
                 model TEXT NOT NULL,
                 input_per_million REAL,
                 output_per_million REAL,
                 cache_read_per_million REAL,
                 cache_write_per_million REAL,
                 updated_at INTEGER NOT NULL,
                 PRIMARY KEY (provider, account_id, model)
             );
             CREATE TABLE IF NOT EXISTS receipt_provenance (
                 receipt_id TEXT PRIMARY KEY,
                 source_session_id TEXT,
                 source_turn_id TEXT,
                 provider_turn_id TEXT,
                 client_request_id TEXT,
                 is_copy INTEGER NOT NULL DEFAULT 0,
                 cost_kind TEXT,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_provenance_source
                 ON receipt_provenance(source_session_id, source_turn_id);
             CREATE INDEX IF NOT EXISTS idx_provenance_provider_turn
                 ON receipt_provenance(provider_turn_id);
             CREATE INDEX IF NOT EXISTS idx_provenance_client_req
                 ON receipt_provenance(client_request_id);",
        )?;

        let has_cost_kind: bool = {
            let mut stmt = conn.prepare("PRAGMA table_info(usage_receipts)")?;
            let mut rows = stmt.query([])?;
            let mut found = false;
            while let Some(row) = rows.next()? {
                let name: String = row.get(1)?;
                if name == "cost_kind" {
                    found = true;
                    break;
                }
            }
            found
        };

        if !has_cost_kind {
            conn.execute("ALTER TABLE usage_receipts ADD COLUMN cost_kind TEXT", [])?;
        }

        let has_automatic:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('usage_receipts') WHERE name='automatic_cost_usd')",[],|row|row.get(0))?;
        if !has_automatic {
            conn.execute(
                "ALTER TABLE usage_receipts ADD COLUMN automatic_cost_usd REAL",
                [],
            )?;
        }
        let has_other: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('usage_receipts') WHERE name='other_tokens')", [], |row| row.get(0))?;
        if !has_other {
            conn.execute(
                "ALTER TABLE usage_receipts ADD COLUMN other_tokens INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        let has_credits: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('usage_receipts') WHERE name='kiro_credits')",
            [],
            |row| row.get(0),
        )?;
        if !has_credits {
            conn.execute(
                "ALTER TABLE usage_receipts ADD COLUMN kiro_credits REAL",
                [],
            )?;
        }
        Ok(())
    }

    /// Opens or creates the SQLite usage ledger at the given path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, UsageError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::apply_migrations(&conn)?;

        Ok(Self { path })
    }

    /// Path to this ledger database.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn open_conn(&self) -> Result<Connection, UsageError> {
        let conn = Connection::open(&self.path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(conn)
    }

    fn open_read_only(&self) -> Result<Connection, UsageError> {
        let conn = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(conn)
    }

    fn find_override_on(
        conn: &Connection,
        provider: &str,
        account_id: Option<&str>,
        model: &str,
    ) -> Result<Option<PriceOverride>, UsageError> {
        let account = account_id.unwrap_or("");
        let mut stmt = conn.prepare(
            "SELECT provider, account_id, model,
                    input_per_million, output_per_million,
                    cache_read_per_million, cache_write_per_million, updated_at
             FROM price_overrides
             WHERE provider = ?1 AND model = ?2 AND (account_id = ?3 OR account_id = '')
             ORDER BY CASE WHEN account_id = ?3 AND account_id != '' THEN 0 ELSE 1 END
             LIMIT 1",
        )?;

        let mut rows = stmt.query(params![provider, model, account])?;
        if let Some(row) = rows.next()? {
            let acc: String = row.get(1)?;
            let account_opt = if acc.is_empty() { None } else { Some(acc) };
            Ok(Some(PriceOverride {
                provider: row.get(0)?,
                account_id: account_opt,
                model: row.get(2)?,
                input_per_million: row.get(3)?,
                output_per_million: row.get(4)?,
                cache_read_per_million: row.get(5)?,
                cache_write_per_million: row.get(6)?,
                updated_at: row.get::<_, i64>(7)?.max(0) as u64,
            }))
        } else {
            Ok(None)
        }
    }

    /// Sets or updates a persistent price override.
    /// Automatically updates unpriced or estimated receipts matching this override.
    pub fn set_price_override(&self, price_override: &PriceOverride) -> Result<(), UsageError> {
        price_override.validate()?;
        let mut conn = self.open_conn()?;
        let tx = conn.transaction()?;

        let account = price_override.account_id.as_deref().unwrap_or("");
        let now = if price_override.updated_at > 0 {
            price_override.updated_at
        } else {
            analytics::now_ms()
        };

        tx.execute(
            "INSERT INTO price_overrides (
                provider, account_id, model,
                input_per_million, output_per_million,
                cache_read_per_million, cache_write_per_million, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(provider, account_id, model) DO UPDATE SET
                input_per_million = excluded.input_per_million,
                output_per_million = excluded.output_per_million,
                cache_read_per_million = excluded.cache_read_per_million,
                cache_write_per_million = excluded.cache_write_per_million,
                updated_at = excluded.updated_at",
            params![
                price_override.provider,
                account,
                price_override.model,
                price_override.input_per_million,
                price_override.output_per_million,
                price_override.cache_read_per_million,
                price_override.cache_write_per_million,
                now as i64,
            ],
        )?;

        let (account_clause, select_params) = if account.is_empty() {
            (
                "provider = ?1 AND model = ?2 AND (account_id IS NULL OR account_id = '' OR account_id NOT IN (SELECT account_id FROM price_overrides WHERE provider = ?1 AND model = ?2 AND account_id != ''))",
                vec![
                    rusqlite::types::Value::Text(price_override.provider.clone()),
                    rusqlite::types::Value::Text(price_override.model.clone()),
                ],
            )
        } else {
            (
                "provider = ?1 AND model = ?2 AND account_id = ?3",
                vec![
                    rusqlite::types::Value::Text(price_override.provider.clone()),
                    rusqlite::types::Value::Text(price_override.model.clone()),
                    rusqlite::types::Value::Text(account.to_string()),
                ],
            )
        };

        let sql = format!(
            "SELECT id, input_tokens, output_tokens + other_tokens, cache_read_tokens, cache_write_tokens
             FROM usage_receipts
             WHERE {account_clause} AND (cost_kind = 'estimated' OR (cost_kind IS NULL AND cost_usd IS NULL))"
        );

        let params_refs: Vec<&dyn rusqlite::ToSql> = select_params
            .iter()
            .map(|p| p as &dyn rusqlite::ToSql)
            .collect();

        let mut matching = Vec::new();
        {
            let mut stmt = tx.prepare(&sql)?;
            let rows = stmt.query_map(params_refs.as_slice(), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                    row.get::<_, i64>(2)?.max(0) as u64,
                    row.get::<_, i64>(3)?.max(0) as u64,
                    row.get::<_, i64>(4)?.max(0) as u64,
                ))
            })?;
            for r in rows {
                matching.push(r?);
            }
        }

        {
            let mut update_stmt = tx
                .prepare("UPDATE usage_receipts SET cost_usd = ?1, cost_kind = ?2 WHERE id = ?3")?;
            for (id, input, output, read, write) in matching {
                let cost = price_override.estimate_cost(input, output, read, write);
                let cost_kind = Some("estimated");
                update_stmt.execute(params![cost, cost_kind, id])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Retrieves the price override applicable to a provider, account, and model.
    pub fn get_price_override(
        &self,
        provider: &str,
        account_id: Option<&str>,
        model: &str,
    ) -> Result<Option<PriceOverride>, UsageError> {
        let conn = self.open_read_only()?;
        Self::find_override_on(&conn, provider, account_id, model)
    }

    /// Lists all persistent price overrides currently configured in the ledger.
    pub fn list_price_overrides(&self) -> Result<Vec<PriceOverride>, UsageError> {
        let conn = self.open_read_only()?;
        let mut stmt = conn.prepare(
            "SELECT provider, account_id, model,
                    input_per_million, output_per_million,
                    cache_read_per_million, cache_write_per_million, updated_at
             FROM price_overrides
             ORDER BY provider, model, account_id",
        )?;

        let rows = stmt.query_map([], |row| {
            let acc: String = row.get(1)?;
            let account_opt = if acc.is_empty() { None } else { Some(acc) };
            Ok(PriceOverride {
                provider: row.get(0)?,
                account_id: account_opt,
                model: row.get(2)?,
                input_per_million: row.get(3)?,
                output_per_million: row.get(4)?,
                cache_read_per_million: row.get(5)?,
                cache_write_per_million: row.get(6)?,
                updated_at: row.get::<_, i64>(7)?.max(0) as u64,
            })
        })?;

        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }

    /// Resets a price override to automatic for the given key.
    /// Reverts estimated receipts back to unpriced.
    pub fn reset_price_override(
        &self,
        provider: &str,
        account_id: Option<&str>,
        model: &str,
    ) -> Result<bool, UsageError> {
        let mut conn = self.open_conn()?;
        let tx = conn.transaction()?;

        let account = account_id.unwrap_or("");
        let deleted = tx.execute(
            "DELETE FROM price_overrides WHERE provider = ?1 AND account_id = ?2 AND model = ?3",
            params![provider, account, model],
        )?;

        if deleted > 0 {
            let fallback = Self::find_override_on(&tx, provider, None, model)?;

            let (account_clause, select_params) = if account.is_empty() {
                (
                    "provider = ?1 AND model = ?2 AND (account_id IS NULL OR account_id = '' OR account_id NOT IN (SELECT account_id FROM price_overrides WHERE provider = ?1 AND model = ?2 AND account_id != ''))",
                    vec![
                        rusqlite::types::Value::Text(provider.to_string()),
                        rusqlite::types::Value::Text(model.to_string()),
                    ],
                )
            } else {
                (
                    "provider = ?1 AND model = ?2 AND account_id = ?3",
                    vec![
                        rusqlite::types::Value::Text(provider.to_string()),
                        rusqlite::types::Value::Text(model.to_string()),
                        rusqlite::types::Value::Text(account.to_string()),
                    ],
                )
            };

            let sql = format!(
                "SELECT id, input_tokens, output_tokens + other_tokens, cache_read_tokens, cache_write_tokens, automatic_cost_usd
                 FROM usage_receipts
                 WHERE {account_clause} AND cost_kind = 'estimated'"
            );

            let params_refs: Vec<&dyn rusqlite::ToSql> = select_params
                .iter()
                .map(|p| p as &dyn rusqlite::ToSql)
                .collect();

            let mut matching = Vec::new();
            {
                let mut stmt = tx.prepare(&sql)?;
                let rows = stmt.query_map(params_refs.as_slice(), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?.max(0) as u64,
                        row.get::<_, i64>(2)?.max(0) as u64,
                        row.get::<_, i64>(3)?.max(0) as u64,
                        row.get::<_, i64>(4)?.max(0) as u64,
                        row.get::<_, Option<f64>>(5)?,
                    ))
                })?;
                for r in rows {
                    matching.push(r?);
                }
            }

            {
                let mut update_stmt = tx.prepare(
                    "UPDATE usage_receipts SET cost_usd = ?1, cost_kind = ?2 WHERE id = ?3",
                )?;
                for (id, input, output, read, write, automatic) in matching {
                    let cost = if let Some(fallback) = &fallback {
                        fallback.estimate_cost(input, output, read, write)
                    } else {
                        automatic
                    };
                    let cost_kind = cost.map(|_| "estimated");
                    update_stmt.execute(params![cost, cost_kind, id])?;
                }
            }
        }

        tx.commit()?;
        Ok(deleted > 0)
    }

    /// Resets all price overrides to automatic and clears all estimated receipt costs.
    pub fn reset_all_price_overrides(&self) -> Result<usize, UsageError> {
        let mut conn = self.open_conn()?;
        let tx = conn.transaction()?;

        let count = tx.execute("DELETE FROM price_overrides", [])?;
        tx.execute(
            "UPDATE usage_receipts SET cost_usd = automatic_cost_usd, cost_kind = CASE WHEN automatic_cost_usd IS NULL THEN NULL ELSE 'estimated' END WHERE cost_kind = 'estimated'",
            [],
        )?;

        tx.commit()?;
        Ok(count)
    }

    fn resolve_receipt_pricing(
        conn: &Connection,
        receipt: &UsageReceipt,
        prov_opt: Option<&ReceiptProvenance>,
    ) -> Result<ReceiptPricing, UsageError> {
        let (mut cost, mut cost_kind) = if let Some(c) = receipt.cost_usd {
            let kind = prov_opt.and_then(|p| p.cost_kind);
            (Some(c), kind)
        } else {
            let override_opt = Self::find_override_on(
                conn,
                &receipt.provider,
                receipt.account_id.as_deref(),
                &receipt.model,
            )?;
            if let Some(price_override) = override_opt {
                let estimated = price_override.estimate_cost(
                    receipt.input_tokens,
                    receipt.output_tokens.saturating_add(receipt.other_tokens),
                    receipt.cache_read_tokens,
                    receipt.cache_write_tokens,
                );
                (estimated, Some(CostKind::Estimated))
            } else {
                (None, None)
            }
        };

        if cost_kind == Some(CostKind::Estimated) {
            if let Some(price) = Self::find_override_on(
                conn,
                &receipt.provider,
                receipt.account_id.as_deref(),
                &receipt.model,
            )? {
                cost = price.estimate_cost(
                    receipt.input_tokens,
                    receipt.output_tokens.saturating_add(receipt.other_tokens),
                    receipt.cache_read_tokens,
                    receipt.cache_write_tokens,
                );
                cost_kind = Some(CostKind::Estimated);
            }
        }

        let automatic_cost_usd = receipt
            .cost_usd
            .filter(|_| prov_opt.is_some_and(|p| p.cost_kind == Some(CostKind::Estimated)));

        Ok((cost, cost_kind, automatic_cost_usd))
    }

    /// Records a usage receipt idempotently with optional provenance metadata.
    ///
    /// Native request copies (`is_copy = true`) and duplicate requests are safely ignored
    /// and return `Ok(false)` without double-counting tokens or creating billing records.
    pub fn record_with_provenance(
        &self,
        receipt: &UsageReceipt,
        provenance: Option<&ReceiptProvenance>,
    ) -> Result<bool, UsageError> {
        receipt.validate()?;

        if let Some(prov) = provenance {
            if prov.is_copy {
                return Ok(false);
            }
        }

        let mut conn = self.open_conn()?;
        let tx = conn.transaction()?;

        if let Some(prov) = provenance {
            if let Some(ref req_id) = prov.client_request_id {
                let exists: bool = tx.query_row(
                    CLIENT_REQUEST_EXISTS,
                    params![req_id, receipt.provider, receipt.account_id],
                    |row| row.get(0),
                )?;
                if exists {
                    return Ok(false);
                }
            }
            if let (Some(ref s_id), Some(ref t_id)) =
                (&prov.source_session_id, &prov.source_turn_id)
            {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM receipt_provenance p
                        JOIN usage_receipts r ON p.receipt_id = r.id
                        WHERE r.provider = ?1
                          AND (r.account_id = ?2 OR (r.account_id IS NULL AND ?2 IS NULL))
                          AND p.source_session_id = ?3
                          AND p.source_turn_id = ?4
                    )",
                    params![receipt.provider, receipt.account_id, s_id, t_id],
                    |row| row.get(0),
                )?;
                if exists {
                    return Ok(false);
                }
            }
        }

        let (cost, cost_kind, automatic_cost_usd) =
            Self::resolve_receipt_pricing(&tx, receipt, provenance)?;
        let now = analytics::now_ms();

        let rows = tx.execute(
            "INSERT INTO usage_receipts (
                id, session_id, project, provider, account_id,
                model, model_id, started_at, completed_at, duration_ms,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                cost_usd, cost_kind, created_at, automatic_cost_usd, other_tokens, kiro_credits
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
             ON CONFLICT(id) DO NOTHING",
            params![
                receipt.id,
                receipt.session_id,
                receipt.project,
                receipt.provider,
                receipt.account_id,
                receipt.model,
                receipt.model_id,
                receipt.started_at.map(|s| s as i64),
                receipt.completed_at.map(|c| c as i64),
                receipt.duration_ms as i64,
                receipt.input_tokens as i64,
                receipt.output_tokens as i64,
                receipt.cache_read_tokens as i64,
                receipt.cache_write_tokens as i64,
                cost,
                cost_kind.map(|k| k.as_str()),
                now as i64,
                automatic_cost_usd,
                receipt.other_tokens as i64,
                receipt.kiro_credits,
            ],
        )?;

        if rows > 0 {
            if let Some(prov) = provenance {
                tx.execute(
                    "INSERT INTO receipt_provenance (
                        receipt_id, source_session_id, source_turn_id, provider_turn_id,
                        client_request_id, is_copy, cost_kind, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(receipt_id) DO NOTHING",
                    params![
                        receipt.id,
                        prov.source_session_id,
                        prov.source_turn_id,
                        prov.provider_turn_id,
                        prov.client_request_id,
                        if prov.is_copy { 1 } else { 0 },
                        cost_kind.map(|k| k.as_str()),
                        now as i64,
                    ],
                )?;
            }
        }

        tx.commit()?;
        Ok(rows > 0)
    }

    /// Records multiple receipts in a single transaction with optional provenance.
    pub fn record_batch_with_provenance(
        &self,
        items: &[(&UsageReceipt, Option<&ReceiptProvenance>)],
    ) -> Result<usize, UsageError> {
        for (r, _) in items {
            r.validate()?;
        }

        let mut conn = self.open_conn()?;
        let tx = conn.transaction()?;
        let mut inserted = 0;
        let now = analytics::now_ms();

        {
            let mut insert_receipt_stmt = tx.prepare(
                "INSERT INTO usage_receipts (
                    id, session_id, project, provider, account_id,
                    model, model_id, started_at, completed_at, duration_ms,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    cost_usd, cost_kind, created_at, automatic_cost_usd, other_tokens, kiro_credits
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                 ON CONFLICT(id) DO NOTHING",
            )?;

            let mut insert_prov_stmt = tx.prepare(
                "INSERT INTO receipt_provenance (
                    receipt_id, source_session_id, source_turn_id, provider_turn_id,
                    client_request_id, is_copy, cost_kind, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(receipt_id) DO NOTHING",
            )?;

            for (receipt, prov_opt) in items {
                if let Some(prov) = prov_opt {
                    if prov.is_copy {
                        continue;
                    }
                    if let Some(ref req_id) = prov.client_request_id {
                        let exists: bool = tx.query_row(
                            CLIENT_REQUEST_EXISTS,
                            params![req_id, receipt.provider, receipt.account_id],
                            |row| row.get(0),
                        )?;
                        if exists {
                            continue;
                        }
                    }
                    if let (Some(s_id), Some(t_id)) =
                        (&prov.source_session_id, &prov.source_turn_id)
                    {
                        let exists: bool = tx.query_row(
                            "SELECT EXISTS(
                                SELECT 1 FROM receipt_provenance p
                                JOIN usage_receipts r ON p.receipt_id = r.id
                                WHERE r.provider = ?1
                                  AND (r.account_id = ?2 OR (r.account_id IS NULL AND ?2 IS NULL))
                                  AND p.source_session_id = ?3
                                  AND p.source_turn_id = ?4
                            )",
                            params![receipt.provider, receipt.account_id, s_id, t_id],
                            |row| row.get(0),
                        )?;
                        if exists {
                            continue;
                        }
                    }
                }

                let (cost, cost_kind, automatic_cost_usd) =
                    Self::resolve_receipt_pricing(&tx, receipt, *prov_opt)?;
                let rows = insert_receipt_stmt.execute(params![
                    receipt.id,
                    receipt.session_id,
                    receipt.project,
                    receipt.provider,
                    receipt.account_id,
                    receipt.model,
                    receipt.model_id,
                    receipt.started_at.map(|s| s as i64),
                    receipt.completed_at.map(|c| c as i64),
                    receipt.duration_ms as i64,
                    receipt.input_tokens as i64,
                    receipt.output_tokens as i64,
                    receipt.cache_read_tokens as i64,
                    receipt.cache_write_tokens as i64,
                    cost,
                    cost_kind.map(|k| k.as_str()),
                    now as i64,
                    automatic_cost_usd,
                    receipt.other_tokens as i64,
                    receipt.kiro_credits,
                ])?;

                if rows > 0 {
                    inserted += 1;
                    if let Some(prov) = prov_opt {
                        insert_prov_stmt.execute(params![
                            receipt.id,
                            prov.source_session_id,
                            prov.source_turn_id,
                            prov.provider_turn_id,
                            prov.client_request_id,
                            if prov.is_copy { 1 } else { 0 },
                            cost_kind.map(|k| k.as_str()),
                            now as i64,
                        ])?;
                    }
                }
            }
        }

        tx.commit()?;
        Ok(inserted)
    }

    /// Atomically refreshes or inserts a batch of native receipts and their provenance.
    ///
    /// Rejects non-`native:` receipt IDs.
    /// Skips copied turns (`is_copy = true`) and provenance aliases to another existing request.
    /// Inserts new native IDs, and updates changed native receipt categories, model, project,
    /// timestamps, automatic baseline, reported/estimated costs, and provenance for the same immutable ID.
    pub fn refresh_native_batch(
        &self,
        items: &[(&UsageReceipt, Option<&ReceiptProvenance>)],
    ) -> Result<usize, UsageError> {
        self.refresh_native_batch_with_aliases(items, &[])
    }

    /// Migrate exact former native keys supplied by the source parser in the
    /// same transaction as corrections. Never renames live or other-account rows.
    pub fn refresh_native_batch_with_aliases(
        &self,
        items: &[(&UsageReceipt, Option<&ReceiptProvenance>)],
        aliases: &[(&str, &str)],
    ) -> Result<usize, UsageError> {
        for (receipt, _) in items {
            receipt.validate()?;
            if !(receipt.id.starts_with("native:")
                || (receipt.provider == "kiro" && receipt.id.starts_with("live:")))
            {
                return Err(UsageError::InvalidReceipt(format!(
                    "Receipt id '{}' is not native (expected prefix 'native:')",
                    receipt.id
                )));
            }
        }

        let mut conn = self.open_conn()?;
        let tx = conn.transaction()?;
        for &(old, new) in aliases {
            let Some((receipt, provenance)) = items.iter().find(|(receipt, _)| receipt.id == new)
            else {
                return Err(UsageError::InvalidReceipt(
                    "Alias target is missing from the native batch".into(),
                ));
            };
            if !old.starts_with("native:") || !new.starts_with("native:") {
                return Err(UsageError::InvalidReceipt(
                    "Only native receipt aliases may be corrected".into(),
                ));
            }
            if old == new || provenance.is_some_and(|p| p.is_copy) {
                continue;
            }
            let owned: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM usage_receipts WHERE id=?1 AND provider=?2 AND account_id IS ?3)",
                params![old, receipt.provider, receipt.account_id], |row|row.get(0),
            )?;
            if !owned {
                continue;
            }
            let canonical: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM usage_receipts WHERE id=?1)",
                [new],
                |row| row.get(0),
            )?;
            if canonical {
                tx.execute("DELETE FROM receipt_provenance WHERE receipt_id=?1", [old])?;
                tx.execute("DELETE FROM usage_receipts WHERE id=?1", [old])?;
            } else {
                tx.execute(
                    "UPDATE usage_receipts SET id=?2 WHERE id=?1",
                    params![old, new],
                )?;
                tx.execute(
                    "UPDATE receipt_provenance SET receipt_id=?2 WHERE receipt_id=?1",
                    params![old, new],
                )?;
            }
        }
        let mut refreshed = 0;
        let now = analytics::now_ms();

        {
            let mut insert_receipt_stmt = tx.prepare(
                "INSERT INTO usage_receipts (
                    id, session_id, project, provider, account_id,
                    model, model_id, started_at, completed_at, duration_ms,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    cost_usd, cost_kind, created_at, automatic_cost_usd, other_tokens, kiro_credits
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                 ON CONFLICT(id) DO UPDATE SET
                    session_id = excluded.session_id,
                    project = excluded.project,
                    provider = excluded.provider,
                    account_id = excluded.account_id,
                    model = excluded.model,
                    model_id = excluded.model_id,
                    started_at = excluded.started_at,
                    completed_at = excluded.completed_at,
                    duration_ms = excluded.duration_ms,
                    input_tokens = excluded.input_tokens,
                    output_tokens = excluded.output_tokens,
                    cache_read_tokens = excluded.cache_read_tokens,
                    cache_write_tokens = excluded.cache_write_tokens,
                    other_tokens = excluded.other_tokens,
                    kiro_credits = excluded.kiro_credits,
                    cost_usd = excluded.cost_usd,
                    cost_kind = excluded.cost_kind,
                    automatic_cost_usd = excluded.automatic_cost_usd
                 WHERE
                    usage_receipts.session_id IS NOT excluded.session_id OR
                    usage_receipts.project IS NOT excluded.project OR
                    usage_receipts.provider IS NOT excluded.provider OR
                    usage_receipts.account_id IS NOT excluded.account_id OR
                    usage_receipts.model IS NOT excluded.model OR
                    usage_receipts.model_id IS NOT excluded.model_id OR
                    usage_receipts.started_at IS NOT excluded.started_at OR
                    usage_receipts.completed_at IS NOT excluded.completed_at OR
                    usage_receipts.duration_ms IS NOT excluded.duration_ms OR
                    usage_receipts.input_tokens IS NOT excluded.input_tokens OR
                    usage_receipts.output_tokens IS NOT excluded.output_tokens OR
                    usage_receipts.cache_read_tokens IS NOT excluded.cache_read_tokens OR
                    usage_receipts.cache_write_tokens IS NOT excluded.cache_write_tokens OR
                    usage_receipts.other_tokens IS NOT excluded.other_tokens OR
                    usage_receipts.kiro_credits IS NOT excluded.kiro_credits OR
                    usage_receipts.cost_usd IS NOT excluded.cost_usd OR
                    usage_receipts.cost_kind IS NOT excluded.cost_kind OR
                    usage_receipts.automatic_cost_usd IS NOT excluded.automatic_cost_usd",
            )?;

            let mut insert_prov_stmt = tx.prepare(
                "INSERT INTO receipt_provenance (
                    receipt_id, source_session_id, source_turn_id, provider_turn_id,
                    client_request_id, is_copy, cost_kind, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(receipt_id) DO UPDATE SET
                    source_session_id = excluded.source_session_id,
                    source_turn_id = excluded.source_turn_id,
                    provider_turn_id = excluded.provider_turn_id,
                    client_request_id = excluded.client_request_id,
                    is_copy = excluded.is_copy,
                    cost_kind = excluded.cost_kind
                 WHERE
                    receipt_provenance.source_session_id IS NOT excluded.source_session_id OR
                    receipt_provenance.source_turn_id IS NOT excluded.source_turn_id OR
                    receipt_provenance.provider_turn_id IS NOT excluded.provider_turn_id OR
                    receipt_provenance.client_request_id IS NOT excluded.client_request_id OR
                    receipt_provenance.is_copy IS NOT excluded.is_copy OR
                    receipt_provenance.cost_kind IS NOT excluded.cost_kind",
            )?;

            let mut client_req_stmt = tx.prepare(CLIENT_REQUEST_EXISTS_EXCLUDING)?;
            let mut source_turn_stmt = tx.prepare(SOURCE_TURN_EXISTS_EXCLUDING)?;

            for (receipt, prov_opt) in items {
                if receipt.provider == "kiro" && receipt.id.starts_with("live:") {
                    refreshed += tx.execute(
                        "UPDATE usage_receipts SET kiro_credits = ?1
                         WHERE id = ?2 AND provider = 'kiro' AND kiro_credits IS NULL
                           AND ?1 IS NOT NULL",
                        params![receipt.kiro_credits, receipt.id],
                    )?;
                    continue;
                }
                if let Some(prov) = prov_opt {
                    if prov.is_copy {
                        continue;
                    }
                    if let Some(req_id) = &prov.client_request_id {
                        let exists: bool = client_req_stmt.query_row(
                            params![req_id, receipt.provider, receipt.account_id, receipt.id],
                            |row| row.get(0),
                        )?;
                        if exists {
                            continue;
                        }
                    }
                    if let (Some(s_id), Some(t_id)) =
                        (&prov.source_session_id, &prov.source_turn_id)
                    {
                        let exists: bool = source_turn_stmt.query_row(
                            params![receipt.provider, receipt.account_id, s_id, t_id, receipt.id],
                            |row| row.get(0),
                        )?;
                        if exists {
                            continue;
                        }
                    }
                }

                let (cost, cost_kind, automatic_cost_usd) =
                    Self::resolve_receipt_pricing(&tx, receipt, *prov_opt)?;

                let receipt_rows = insert_receipt_stmt.execute(params![
                    receipt.id,
                    receipt.session_id,
                    receipt.project,
                    receipt.provider,
                    receipt.account_id,
                    receipt.model,
                    receipt.model_id,
                    receipt.started_at.map(|s| s as i64),
                    receipt.completed_at.map(|c| c as i64),
                    receipt.duration_ms as i64,
                    receipt.input_tokens as i64,
                    receipt.output_tokens as i64,
                    receipt.cache_read_tokens as i64,
                    receipt.cache_write_tokens as i64,
                    cost,
                    cost_kind.map(|k| k.as_str()),
                    now as i64,
                    automatic_cost_usd,
                    receipt.other_tokens as i64,
                    receipt.kiro_credits,
                ])?;

                let mut prov_rows = 0;
                if let Some(prov) = prov_opt {
                    prov_rows = insert_prov_stmt.execute(params![
                        receipt.id,
                        prov.source_session_id,
                        prov.source_turn_id,
                        prov.provider_turn_id,
                        prov.client_request_id,
                        if prov.is_copy { 1 } else { 0 },
                        cost_kind.map(|k| k.as_str()),
                        now as i64,
                    ])?;
                }

                if receipt_rows > 0 || prov_rows > 0 {
                    refreshed += 1;
                }
            }
        }

        tx.commit()?;
        Ok(refreshed)
    }

    /// Retrieves provenance metadata for a receipt, if available.
    pub fn get_provenance(
        &self,
        receipt_id: &str,
    ) -> Result<Option<ReceiptProvenance>, UsageError> {
        let conn = self.open_read_only()?;
        let mut stmt = conn.prepare(
            "SELECT receipt_id, source_session_id, source_turn_id, provider_turn_id,
                    client_request_id, is_copy, cost_kind
             FROM receipt_provenance
             WHERE receipt_id = ?1",
        )?;

        let mut rows = stmt.query(params![receipt_id])?;
        if let Some(row) = rows.next()? {
            let cost_kind_str: Option<String> = row.get(6)?;
            let cost_kind = cost_kind_str.and_then(|s| match s.as_str() {
                "recorded" => Some(CostKind::Recorded),
                "estimated" => Some(CostKind::Estimated),
                _ => None,
            });
            let is_copy_int: i64 = row.get(5)?;
            Ok(Some(ReceiptProvenance {
                receipt_id: row.get(0)?,
                source_session_id: row.get(1)?,
                source_turn_id: row.get(2)?,
                provider_turn_id: row.get(3)?,
                client_request_id: row.get(4)?,
                is_copy: is_copy_int != 0,
                cost_kind,
            }))
        } else {
            Ok(None)
        }
    }

    /// Records a usage receipt idempotently.
    ///
    /// Deduplicates repeats/reloads by primary key `id`.
    /// Preserves existing records across session rewinds.
    /// Returns `Ok(true)` if newly inserted, or `Ok(false)` if already existed.
    pub fn record(&self, receipt: &UsageReceipt) -> Result<bool, UsageError> {
        self.record_with_provenance(receipt, None)
    }

    /// Alias for `record` for backward compatibility.
    pub fn record_receipt(&self, receipt: &UsageReceipt) -> Result<bool, UsageError> {
        self.record(receipt)
    }

    /// Records multiple receipts in a single transaction.
    /// Returns the number of newly inserted receipts.
    pub fn record_batch(&self, receipts: &[UsageReceipt]) -> Result<usize, UsageError> {
        let items: Vec<(&UsageReceipt, Option<&ReceiptProvenance>)> =
            receipts.iter().map(|r| (r, None)).collect();
        self.record_batch_with_provenance(&items)
    }

    fn build_filter_clause(filter: &UsageFilter) -> (String, Vec<rusqlite::types::Value>) {
        let mut where_clause = String::from("WHERE 1=1");
        let mut params = Vec::new();

        if let Some(ref provider) = filter.provider {
            where_clause.push_str(" AND provider = ?");
            params.push(rusqlite::types::Value::Text(provider.clone()));
        }

        if let Some(ref account_id) = filter.account_id {
            where_clause.push_str(" AND account_id = ?");
            params.push(rusqlite::types::Value::Text(account_id.clone()));
        }

        if let Some(ref model) = filter.model {
            where_clause.push_str(" AND model = ?");
            params.push(rusqlite::types::Value::Text(model.clone()));
        }

        if let Some(ref session_id) = filter.session_id {
            where_clause.push_str(" AND session_id = ?");
            params.push(rusqlite::types::Value::Text(session_id.clone()));
        }

        if let Some(ref project) = filter.project {
            where_clause.push_str(" AND project = ?");
            params.push(rusqlite::types::Value::Text(project.clone()));
        }

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let since = match (filter.since_ms, filter.period) {
            (Some(since), _) => Some(since),
            (None, Some(period)) => Some(period.start(now_ms)),
            (None, None) => None,
        };

        if let Some(since) = since {
            where_clause.push_str(" AND COALESCE(completed_at, started_at, created_at) >= ?");
            params.push(rusqlite::types::Value::Integer(since as i64));
        }

        if let Some(until) = filter.until_ms {
            where_clause.push_str(" AND COALESCE(completed_at, started_at, created_at) <= ?");
            params.push(rusqlite::types::Value::Integer(until as i64));
        }

        (where_clause, params)
    }

    /// Queries the usage ledger and returns aggregated summary metrics.
    pub fn query(&self, filter: &UsageFilter) -> Result<UsageSummary, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        Self::query_on(&conn, filter)
    }

    fn query_on(conn: &Connection, filter: &UsageFilter) -> Result<UsageSummary, UsageError> {
        let (where_clause, params) = Self::build_filter_clause(filter);

        let sql = format!(
            "SELECT
                COUNT(*),
                COALESCE(SUM(duration_ms), 0),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_tokens), 0),
                SUM(CASE WHEN cost_kind = 'estimated' OR (cost_kind IS NULL AND cost_usd IS NOT NULL) THEN cost_usd ELSE NULL END),
                COALESCE(SUM(CASE WHEN cost_usd IS NULL THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN cost_usd IS NOT NULL THEN 1 ELSE 0 END), 0),
                SUM(CASE WHEN cost_kind = 'recorded' THEN cost_usd ELSE NULL END),
                SUM(cost_usd), COALESCE(SUM(other_tokens), 0), SUM(kiro_credits)
             FROM usage_receipts {where_clause}"
        );

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        conn.query_row(&sql, params_refs.as_slice(), |row| {
            let count: i64 = row.get(0)?;
            let duration: i64 = row.get(1)?;
            let input: i64 = row.get(2)?;
            let output: i64 = row.get(3)?;
            let cache_read: i64 = row.get(4)?;
            let cache_write: i64 = row.get(5)?;
            let estimated_cost_usd: Option<f64> = row.get(6)?;
            let unknown_count: i64 = row.get(7)?;
            let known_count: i64 = row.get(8)?;
            let recorded_cost_usd: Option<f64> = row.get(9)?;
            let total_cost_usd: Option<f64> = row.get(10)?;

            let input_u64 = input.max(0) as u64;
            let output_u64 = output.max(0) as u64;
            let cache_read_u64 = cache_read.max(0) as u64;
            let cache_write_u64 = cache_write.max(0) as u64;
            let other_tokens = row.get::<_, i64>(11)?.max(0) as u64;
            let total_tokens =
                input_u64 + output_u64 + cache_read_u64 + cache_write_u64 + other_tokens;

            Ok(UsageSummary {
                kiro_credits: row.get(12)?,
                receipt_count: count.max(0) as u64,
                duration_ms: duration.max(0) as u64,
                input_tokens: input_u64,
                output_tokens: output_u64,
                cache_read_tokens: cache_read_u64,
                cache_write_tokens: cache_write_u64,
                other_tokens,
                total_tokens,
                estimated_cost_usd,
                unknown_pricing_count: unknown_count.max(0) as u64,
                known_pricing_count: known_count.max(0) as u64,
                recorded_cost_usd,
                total_cost_usd,
                cost_usd: total_cost_usd,
            })
        })
        .map_err(Into::into)
    }

    /// Queries the usage ledger and returns a full report including breakdowns.
    pub fn query_report(&self, filter: &UsageFilter) -> Result<UsageReport, UsageError> {
        filter.validate()?;
        let mut conn = self.open_read_only()?;
        let tx = conn.transaction()?;
        let mut filter = filter.clone();
        if filter.since_ms.is_none() {
            filter.since_ms = filter.period.map(|p| p.start(analytics::now_ms()));
        }
        Self::report_on(&tx, &filter)
    }

    fn report_on(conn: &Connection, filter: &UsageFilter) -> Result<UsageReport, UsageError> {
        let summary = Self::query_on(conn, filter)?;
        let (where_clause, params) = Self::build_filter_clause(filter);
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        // 1. Models breakdown
        let sql_models = format!(
            "SELECT
                model,
                COUNT(*),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_tokens), 0),
                SUM(cost_usd),
                COALESCE(SUM(CASE WHEN cost_usd IS NULL THEN 1 ELSE 0 END), 0),
                provider, COALESCE(SUM(other_tokens), 0), SUM(kiro_credits)
             FROM usage_receipts {where_clause}
             GROUP BY provider, model
             ORDER BY SUM(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + other_tokens) DESC, provider, model"
        );

        let mut stmt_models = conn.prepare(&sql_models)?;
        let model_rows = stmt_models.query_map(params_refs.as_slice(), |row| {
            let model: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            let input: i64 = row.get(2)?;
            let output: i64 = row.get(3)?;
            let cache_read: i64 = row.get(4)?;
            let cache_write: i64 = row.get(5)?;
            let cost_usd: Option<f64> = row.get(6)?;
            let unknown_count: i64 = row.get(7)?;

            let input_u64 = input.max(0) as u64;
            let output_u64 = output.max(0) as u64;
            let cache_read_u64 = cache_read.max(0) as u64;
            let cache_write_u64 = cache_write.max(0) as u64;
            let other_tokens = row.get::<_, i64>(9)?.max(0) as u64;
            let total_tokens =
                input_u64 + output_u64 + cache_read_u64 + cache_write_u64 + other_tokens;

            Ok(ModelUsage {
                kiro_credits: row.get(10)?,
                provider: row.get(8)?,
                model,
                receipt_count: count.max(0) as u64,
                input_tokens: input_u64,
                output_tokens: output_u64,
                cache_read_tokens: cache_read_u64,
                cache_write_tokens: cache_write_u64,
                other_tokens,
                total_tokens,
                cost_usd,
                unknown_pricing: unknown_count > 0,
                known_pricing_count: (count - unknown_count).max(0) as u64,
                unknown_pricing_count: unknown_count.max(0) as u64,
            })
        })?;

        let mut models: Vec<ModelUsage> = Vec::new();
        for r in model_rows {
            let mut row = r?;
            row.model = canonical_model(&row.model);
            // Spellings of one model (for example a repeated provider prefix)
            // arrive as separate groups. Merge them into one row.
            if let Some(existing) = models
                .iter_mut()
                .find(|m| m.provider == row.provider && m.model == row.model)
            {
                existing.receipt_count += row.receipt_count;
                existing.input_tokens += row.input_tokens;
                existing.output_tokens += row.output_tokens;
                existing.cache_read_tokens += row.cache_read_tokens;
                existing.cache_write_tokens += row.cache_write_tokens;
                existing.other_tokens += row.other_tokens;
                existing.total_tokens += row.total_tokens;
                existing.cost_usd = match (existing.cost_usd, row.cost_usd) {
                    (Some(a), Some(b)) => Some(a + b),
                    (a, b) => a.or(b),
                };
                existing.known_pricing_count += row.known_pricing_count;
                existing.unknown_pricing_count += row.unknown_pricing_count;
                existing.unknown_pricing |= row.unknown_pricing;
            } else {
                models.push(row);
            }
        }
        models.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

        // 2. Providers breakdown
        let sql_prov = format!(
            "SELECT
                provider,
                COUNT(*),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_tokens), 0),
                SUM(cost_usd),
                COALESCE(SUM(CASE WHEN cost_usd IS NULL THEN 1 ELSE 0 END), 0), COALESCE(SUM(other_tokens), 0), SUM(kiro_credits)
             FROM usage_receipts {where_clause}
             GROUP BY provider
             ORDER BY SUM(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + other_tokens) DESC, provider"
        );

        let mut stmt_prov = conn.prepare(&sql_prov)?;
        let prov_rows = stmt_prov.query_map(params_refs.as_slice(), |row| {
            let provider: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            let input: i64 = row.get(2)?;
            let output: i64 = row.get(3)?;
            let cache_read: i64 = row.get(4)?;
            let cache_write: i64 = row.get(5)?;
            let cost_usd: Option<f64> = row.get(6)?;
            let unknown_count: i64 = row.get(7)?;

            let input_u64 = input.max(0) as u64;
            let output_u64 = output.max(0) as u64;
            let cache_read_u64 = cache_read.max(0) as u64;
            let cache_write_u64 = cache_write.max(0) as u64;
            let other_tokens = row.get::<_, i64>(8)?.max(0) as u64;
            let total_tokens =
                input_u64 + output_u64 + cache_read_u64 + cache_write_u64 + other_tokens;

            Ok(ProviderUsage {
                kiro_credits: row.get(9)?,
                provider,
                receipt_count: count.max(0) as u64,
                input_tokens: input_u64,
                output_tokens: output_u64,
                cache_read_tokens: cache_read_u64,
                cache_write_tokens: cache_write_u64,
                other_tokens,
                total_tokens,
                cost_usd,
                unknown_pricing_count: unknown_count.max(0) as u64,
                known_pricing_count: (count - unknown_count).max(0) as u64,
            })
        })?;

        let mut providers = Vec::new();
        for r in prov_rows {
            providers.push(r?);
        }

        // 3. Accounts breakdown
        let sql_acc = format!(
            "SELECT
                provider,
                account_id,
                COUNT(*),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_tokens), 0),
                SUM(cost_usd),
                COALESCE(SUM(CASE WHEN cost_usd IS NULL THEN 1 ELSE 0 END), 0), COALESCE(SUM(other_tokens), 0), SUM(kiro_credits)
             FROM usage_receipts {where_clause}
             GROUP BY provider, account_id
             ORDER BY SUM(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + other_tokens) DESC, provider, account_id"
        );

        let mut stmt_acc = conn.prepare(&sql_acc)?;
        let acc_rows = stmt_acc.query_map(params_refs.as_slice(), |row| {
            let provider: String = row.get(0)?;
            let account_id: Option<String> = row.get(1)?;
            let count: i64 = row.get(2)?;
            let input: i64 = row.get(3)?;
            let output: i64 = row.get(4)?;
            let cache_read: i64 = row.get(5)?;
            let cache_write: i64 = row.get(6)?;
            let cost_usd: Option<f64> = row.get(7)?;
            let unknown_count: i64 = row.get(8)?;

            let input_u64 = input.max(0) as u64;
            let output_u64 = output.max(0) as u64;
            let cache_read_u64 = cache_read.max(0) as u64;
            let cache_write_u64 = cache_write.max(0) as u64;
            let other_tokens = row.get::<_, i64>(9)?.max(0) as u64;
            let total_tokens =
                input_u64 + output_u64 + cache_read_u64 + cache_write_u64 + other_tokens;

            Ok(AccountUsage {
                kiro_credits: row.get(10)?,
                provider,
                account_id,
                receipt_count: count.max(0) as u64,
                input_tokens: input_u64,
                output_tokens: output_u64,
                cache_read_tokens: cache_read_u64,
                cache_write_tokens: cache_write_u64,
                other_tokens,
                total_tokens,
                cost_usd,
                unknown_pricing_count: unknown_count.max(0) as u64,
                known_pricing_count: (count - unknown_count).max(0) as u64,
            })
        })?;

        let mut accounts = Vec::new();
        for r in acc_rows {
            accounts.push(r?);
        }

        // 4. Projects breakdown
        let sql_proj = format!(
            "SELECT
                project,
                COUNT(*),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_write_tokens), 0),
                SUM(cost_usd),
                COALESCE(SUM(CASE WHEN cost_usd IS NULL THEN 1 ELSE 0 END), 0), COALESCE(SUM(other_tokens), 0), SUM(kiro_credits)
             FROM usage_receipts {where_clause}
             GROUP BY project
             ORDER BY SUM(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + other_tokens) DESC, project"
        );

        let mut stmt_proj = conn.prepare(&sql_proj)?;
        let proj_rows = stmt_proj.query_map(params_refs.as_slice(), |row| {
            let project: Option<String> = row.get(0)?;
            let count: i64 = row.get(1)?;
            let input: i64 = row.get(2)?;
            let output: i64 = row.get(3)?;
            let cache_read: i64 = row.get(4)?;
            let cache_write: i64 = row.get(5)?;
            let cost_usd: Option<f64> = row.get(6)?;
            let unknown_count: i64 = row.get(7)?;

            let input_u64 = input.max(0) as u64;
            let output_u64 = output.max(0) as u64;
            let cache_read_u64 = cache_read.max(0) as u64;
            let cache_write_u64 = cache_write.max(0) as u64;
            let other_tokens = row.get::<_, i64>(8)?.max(0) as u64;
            let total_tokens =
                input_u64 + output_u64 + cache_read_u64 + cache_write_u64 + other_tokens;

            Ok(ProjectUsage {
                kiro_credits: row.get(9)?,
                project,
                receipt_count: count.max(0) as u64,
                input_tokens: input_u64,
                output_tokens: output_u64,
                cache_read_tokens: cache_read_u64,
                cache_write_tokens: cache_write_u64,
                other_tokens,
                total_tokens,
                cost_usd,
                unknown_pricing_count: unknown_count.max(0) as u64,
                known_pricing_count: (count - unknown_count).max(0) as u64,
            })
        })?;

        let mut projects = Vec::new();
        for r in proj_rows {
            projects.push(r?);
        }

        Ok(UsageReport {
            summary,
            models,
            providers,
            accounts,
            projects,
        })
    }

    /// Queries model breakdowns matching the filter.
    pub fn query_models(&self, filter: &UsageFilter) -> Result<Vec<ModelUsage>, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        let report = Self::report_on(&conn, filter)?;
        Ok(report.models)
    }

    /// Queries provider breakdowns matching the filter.
    pub fn query_providers(&self, filter: &UsageFilter) -> Result<Vec<ProviderUsage>, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        let report = Self::report_on(&conn, filter)?;
        Ok(report.providers)
    }

    /// Queries account breakdowns matching the filter.
    pub fn query_accounts(&self, filter: &UsageFilter) -> Result<Vec<AccountUsage>, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        let report = Self::report_on(&conn, filter)?;
        Ok(report.accounts)
    }

    /// Queries project breakdowns matching the filter.
    pub fn query_projects(&self, filter: &UsageFilter) -> Result<Vec<ProjectUsage>, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        let report = Self::report_on(&conn, filter)?;
        Ok(report.projects)
    }

    /// Returns distinct filter options (providers, accounts, models, projects) for dashboard dropdowns.
    pub fn filter_options(&self) -> Result<UsageFilterOptions, UsageError> {
        self.filter_options_matching(&UsageFilter::default())
    }

    /// Alias for `filter_options` for backward compatibility.
    pub fn query_filter_options(&self) -> Result<UsageFilterOptions, UsageError> {
        self.filter_options()
    }

    /// Returns distinct filter options matching an existing filter slice.
    pub fn filter_options_matching(
        &self,
        filter: &UsageFilter,
    ) -> Result<UsageFilterOptions, UsageError> {
        filter.validate()?;
        let conn = self.open_read_only()?;
        let (where_clause, params) = Self::build_filter_clause(filter);
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        let mut providers = Vec::new();
        let mut accounts = Vec::new();
        let mut models = Vec::new();
        let mut projects = Vec::new();

        let sql_prov = format!(
            "SELECT DISTINCT provider FROM usage_receipts {where_clause} AND provider != '' ORDER BY provider"
        );
        let mut stmt_prov = conn.prepare(&sql_prov)?;
        let rows_prov =
            stmt_prov.query_map(params_refs.as_slice(), |row| row.get::<_, String>(0))?;
        for r in rows_prov {
            providers.push(r?);
        }

        let sql_acc = format!(
            "SELECT DISTINCT account_id FROM usage_receipts {where_clause} AND account_id IS NOT NULL AND account_id != '' ORDER BY account_id"
        );
        let mut stmt_acc = conn.prepare(&sql_acc)?;
        let rows_acc = stmt_acc.query_map(params_refs.as_slice(), |row| row.get::<_, String>(0))?;
        for r in rows_acc {
            accounts.push(r?);
        }

        let sql_mod = format!(
            "SELECT DISTINCT model FROM usage_receipts {where_clause} AND model != '' ORDER BY model"
        );
        let mut stmt_mod = conn.prepare(&sql_mod)?;
        let rows_mod = stmt_mod.query_map(params_refs.as_slice(), |row| row.get::<_, String>(0))?;
        for r in rows_mod {
            models.push(r?);
        }

        let sql_proj = format!(
            "SELECT DISTINCT project FROM usage_receipts {where_clause} AND project IS NOT NULL AND project != '' ORDER BY project"
        );
        let mut stmt_proj = conn.prepare(&sql_proj)?;
        let rows_proj =
            stmt_proj.query_map(params_refs.as_slice(), |row| row.get::<_, String>(0))?;
        for r in rows_proj {
            projects.push(r?);
        }

        Ok(UsageFilterOptions {
            providers,
            accounts,
            models,
            projects,
        })
    }

    /// Lists individual receipts matching the filter, up to `limit`.
    pub fn list_receipts(
        &self,
        filter: &UsageFilter,
        limit: Option<usize>,
    ) -> Result<Vec<UsageReceipt>, UsageError> {
        filter.validate()?;
        if let Some(limit) = limit {
            if limit > i64::MAX as usize {
                return Err(UsageError::InvalidReceipt(
                    "limit exceeds SQLite i64 range".into(),
                ));
            }
        }
        let conn = self.open_read_only()?;
        let (where_clause, mut params) = Self::build_filter_clause(filter);

        let limit_clause = if let Some(limit) = limit {
            params.push(rusqlite::types::Value::Integer(limit as i64));
            "ORDER BY COALESCE(completed_at, started_at, created_at) DESC LIMIT ?"
        } else {
            "ORDER BY COALESCE(completed_at, started_at, created_at) DESC"
        };

        let sql = format!(
            "SELECT
                id, session_id, project, provider, account_id,
                model, model_id, started_at, completed_at, duration_ms,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                cost_usd, other_tokens, kiro_credits
             FROM usage_receipts {where_clause} {limit_clause}"
        );

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_refs.as_slice(), |row| {
            let id: String = row.get(0)?;
            let session_id: Option<String> = row.get(1)?;
            let project: Option<String> = row.get(2)?;
            let provider: String = row.get(3)?;
            let account_id: Option<String> = row.get(4)?;
            let model: String = row.get(5)?;
            let model_id: Option<String> = row.get(6)?;
            let started_at: Option<i64> = row.get(7)?;
            let completed_at: Option<i64> = row.get(8)?;
            let duration_ms: i64 = row.get(9)?;
            let input_tokens: i64 = row.get(10)?;
            let output_tokens: i64 = row.get(11)?;
            let cache_read_tokens: i64 = row.get(12)?;
            let cache_write_tokens: i64 = row.get(13)?;
            let cost_usd: Option<f64> = row.get(14)?;

            Ok(UsageReceipt {
                id,
                session_id,
                project,
                provider,
                account_id,
                model,
                model_id,
                started_at: started_at.map(|s| s.max(0) as u64),
                completed_at: completed_at.map(|c| c.max(0) as u64),
                duration_ms: duration_ms.max(0) as u64,
                input_tokens: input_tokens.max(0) as u64,
                output_tokens: output_tokens.max(0) as u64,
                cache_read_tokens: cache_read_tokens.max(0) as u64,
                cache_write_tokens: cache_write_tokens.max(0) as u64,
                other_tokens: row.get::<_, i64>(15)?.max(0) as u64,
                kiro_credits: row.get(16)?,
                cost_usd,
            })
        })?;

        let mut receipts = Vec::new();
        for r in rows {
            receipts.push(r?);
        }
        Ok(receipts)
    }

    /// Clears all receipts matching the filter.
    pub fn clear_filter(&self, filter: &UsageFilter) -> Result<usize, UsageError> {
        let conn = self.open_conn()?;
        let (where_clause, params) = Self::build_filter_clause(filter);
        let sql = format!("DELETE FROM usage_receipts {where_clause}");

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        let count = conn.execute(&sql, params_refs.as_slice())?;
        Ok(count)
    }

    /// Clears all receipts in the ledger.
    pub fn clear(&self) -> Result<usize, UsageError> {
        let conn = self.open_conn()?;
        let count = conn.execute("DELETE FROM usage_receipts", [])?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kiro_credits_follow_receipt_filters_without_changing_token_counts() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.sqlite")).unwrap();
        let mut receipt = test_receipt("kiro-credits", "kiro", "auto");
        receipt.kiro_credits = Some(0.375);
        receipt.project = Some("/project".into());
        receipt.session_id = Some("session".into());
        ledger.record(&receipt).unwrap();
        assert!(!ledger.record(&receipt).unwrap());
        let report = ledger
            .query_report(&UsageFilter::new().session("session"))
            .unwrap();
        assert_eq!(report.summary.kiro_credits, Some(0.375));
        assert_eq!(report.projects[0].kiro_credits, Some(0.375));
        assert_eq!(report.summary.total_tokens, receipt.total_tokens());
        assert_eq!(
            ledger
                .query(&UsageFilter::new().session("other"))
                .unwrap()
                .kiro_credits,
            None
        );
    }

    pub(super) fn test_receipt(id: &str, provider: &str, model: &str) -> UsageReceipt {
        UsageReceipt {
            kiro_credits: None,
            other_tokens: 0,
            id: id.into(),
            session_id: Some("session-1".into()),
            project: Some("/workspace/project-a".into()),
            provider: provider.into(),
            account_id: Some("user@example.com".into()),
            model: model.into(),
            model_id: None,
            started_at: Some(1000),
            completed_at: Some(5000),
            duration_ms: 4000,
            input_tokens: 1000,
            output_tokens: 500,
            cache_read_tokens: 200,
            cache_write_tokens: 100,
            cost_usd: None,
        }
    }

    #[test]
    fn legacy_ledger_migration_and_native_repair_keep_other_tokens_out_of_output() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.sqlite");
        let ledger = Ledger::open(&path).unwrap();
        let mut receipt = test_receipt("native:source:entry", "omp", "model");
        receipt.input_tokens = 100;
        receipt.output_tokens = 50;
        receipt.cache_read_tokens = 200;
        receipt.cache_write_tokens = 30;
        receipt.started_at = None;
        receipt.completed_at = Some(analytics::now_ms());
        ledger.record(&receipt).unwrap();
        ledger
            .open_conn()
            .unwrap()
            .execute("ALTER TABLE usage_receipts DROP COLUMN other_tokens", [])
            .unwrap();
        let migrated = Ledger::open(&path).unwrap();
        assert_eq!(
            migrated.list_receipts(&UsageFilter::new(), None).unwrap()[0].other_tokens,
            0
        );
        receipt.other_tokens = 20;
        assert_eq!(
            migrated.refresh_native_batch(&[(&receipt, None)]).unwrap(),
            1
        );
        assert_eq!(
            migrated.refresh_native_batch(&[(&receipt, None)]).unwrap(),
            0
        );
        let dashboard = migrated.query_dashboard(&UsageFilter::new()).unwrap();
        let summary = &dashboard.report.summary;
        assert_eq!(summary.receipt_count, 1);
        assert_eq!(summary.output_tokens, 50);
        assert_eq!(summary.other_tokens, 20);
        assert_eq!(summary.total_tokens, 400);
        assert_eq!(dashboard.report.models[0].total_tokens, 400);
        assert_eq!(dashboard.report.providers[0].total_tokens, 400);
        assert_eq!(dashboard.report.accounts[0].total_tokens, 400);
        assert_eq!(dashboard.report.projects[0].total_tokens, 400);
        assert_eq!(
            dashboard
                .days
                .iter()
                .map(|day| day.summary.total_tokens)
                .sum::<u64>(),
            400
        );
        assert_eq!(
            migrated.list_receipts(&UsageFilter::new(), None).unwrap()[0].total_tokens(),
            400
        );
    }

    #[test]
    fn import_request_deduplication_uses_selective_index_before_account_lookup() {
        let directory = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(directory.path().join("usage.db")).unwrap();
        let connection = ledger.open_conn().unwrap();
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {CLIENT_REQUEST_EXISTS}"))
            .unwrap();
        let steps: Vec<String> = statement
            .query_map(params!["request", "omp", "default"], |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            steps
                .iter()
                .any(|s| s.contains("idx_provenance_client_req")),
            "{steps:?}"
        );
        assert!(
            !steps
                .iter()
                .any(|s| s.contains("idx_usage_receipts_provider_account")),
            "must not fan out over the whole account: {steps:?}"
        );
    }

    #[test]
    fn idempotency_and_reload_deduplication() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("usage.db");
        let ledger = Ledger::open(&db_path).unwrap();

        let receipt = test_receipt("rec-1", "anthropic", "claude-3-5-sonnet-20241022");

        // First insert must succeed and return true.
        let first = ledger.record(&receipt).unwrap();
        assert!(first, "Initial record must be inserted");

        // Duplicate insert with same id must succeed idempotently and return false.
        let second = ledger.record(&receipt).unwrap();
        assert!(!second, "Duplicate record must be deduplicated");

        let summary = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(summary.receipt_count, 1);
        assert_eq!(summary.input_tokens, 1000);
        assert_eq!(summary.output_tokens, 500);
        assert_eq!(summary.cache_read_tokens, 200);
        assert_eq!(summary.cache_write_tokens, 100);
    }

    #[test]
    fn time_account_and_project_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        let mut r1 = test_receipt("r1", "anthropic", "claude-3-5-sonnet-20241022");
        r1.account_id = Some("account-1".into());
        r1.project = Some("/work/project-1".into());
        r1.completed_at = Some(10_000);

        let mut r2 = test_receipt("r2", "openai", "gpt-4o");
        r2.account_id = Some("account-2".into());
        r2.project = Some("/work/project-2".into());
        r2.completed_at = Some(20_000);

        ledger.record(&r1).unwrap();
        ledger.record(&r2).unwrap();

        // Account filter
        let res_a1 = ledger
            .query(&UsageFilter::new().account("account-1"))
            .unwrap();
        assert_eq!(res_a1.receipt_count, 1);
        assert_eq!(res_a1.input_tokens, 1000);

        let res_a2 = ledger
            .query(&UsageFilter::new().account("account-2"))
            .unwrap();
        assert_eq!(res_a2.receipt_count, 1);

        // Project filter
        let res_p1 = ledger
            .query(&UsageFilter::new().project("/work/project-1"))
            .unwrap();
        assert_eq!(res_p1.receipt_count, 1);

        let res_p_none = ledger
            .query(&UsageFilter::new().project("/other/project"))
            .unwrap();
        assert_eq!(res_p_none.receipt_count, 0);

        // Provider filter
        let res_anthropic = ledger
            .query(&UsageFilter::new().provider("anthropic"))
            .unwrap();
        assert_eq!(res_anthropic.receipt_count, 1);

        // Time range filter
        let res_time = ledger
            .query(&UsageFilter::new().since(15_000).until(25_000))
            .unwrap();
        assert_eq!(res_time.receipt_count, 1);
        assert_eq!(res_time.output_tokens, 500);
    }

    #[test]
    fn modern_model_names_remain_unknown_without_hardcoded_tables() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // Modern aliases such as claude-opus and claude-3-7-sonnet must NOT be guessed
        let r_opus = test_receipt("r-opus", "anthropic", "claude-opus");
        let r_sonnet = test_receipt("r-sonnet", "anthropic", "claude-3-7-sonnet-20250219");

        ledger.record(&r_opus).unwrap();
        ledger.record(&r_sonnet).unwrap();

        let summary = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(summary.receipt_count, 2);
        assert_eq!(summary.known_pricing_count, 0);
        assert_eq!(summary.unknown_pricing_count, 2);
        assert_eq!(summary.estimated_cost_usd, None);

        // An explicit price is retained exactly
        let mut r_priced = test_receipt("r-priced", "anthropic", "claude-opus");
        r_priced.cost_usd = Some(0.045);
        ledger.record(&r_priced).unwrap();

        let summary2 = ledger
            .query(&UsageFilter::new().session("session-1"))
            .unwrap();
        assert_eq!(summary2.known_pricing_count, 1);
        assert_eq!(summary2.estimated_cost_usd, Some(0.045));
    }

    #[test]
    fn explicit_rate_estimation_with_catalog_pricing() {
        let pricing = crate::catalog::insights::ModelPricing {
            input: Some(3.0),        // $3/M
            output: Some(15.0),      // $15/M
            cache_read: Some(0.30),  // $0.30/M
            cache_write: Some(3.75), // $3.75/M
            source: Some("catalog".into()),
        };

        // 1000 input ($0.003), 500 output ($0.0075), 200 read ($0.00006), 100 write ($0.000375)
        let cost = estimate_cost_with_pricing(&pricing, 1000, 500, 200, 100).unwrap();
        let expected = (1000.0 * 3.0 + 500.0 * 15.0 + 200.0 * 0.30 + 100.0 * 3.75) / 1_000_000.0;
        assert!((cost - expected).abs() < 1e-9);

        // Unknown rate for nonzero token category returns None
        let mut missing_read = pricing.clone();
        missing_read.cache_read = None;
        assert_eq!(
            estimate_cost_with_pricing(&missing_read, 1000, 500, 200, 100),
            None
        );
        // But if cache_read_tokens is 0, missing cache_read rate is fine
        assert!(estimate_cost_with_pricing(&missing_read, 1000, 500, 0, 100).is_some());

        // Zero-priced models retain explicit zero
        let zero_pricing = crate::catalog::insights::ModelPricing {
            input: Some(0.0),
            output: Some(0.0),
            cache_read: Some(0.0),
            cache_write: Some(0.0),
            source: Some("free-tier".into()),
        };
        assert_eq!(
            estimate_cost_with_pricing(&zero_pricing, 5000, 2000, 1000, 500),
            Some(0.0)
        );

        // Negative rate rejected
        let mut negative_pricing = pricing.clone();
        negative_pricing.input = Some(-1.0);
        assert_eq!(
            estimate_cost_with_pricing(&negative_pricing, 1000, 500, 200, 100),
            None
        );
    }

    #[test]
    fn absent_metrics_rejected_vs_valid_zero_tokens() {
        // Absent metrics: must reject and not produce misleading measured-zero events
        let turn_no_metrics = TurnInfo {
            provider: "anthropic".into(),
            model: "claude-opus".into(),
            metrics: None,
            ..Default::default()
        };
        assert!(matches!(
            UsageReceipt::from_turn(
                "rec-none",
                None::<&str>,
                None::<&str>,
                None::<&str>,
                &turn_no_metrics
            ),
            Err(UsageError::NoMetrics(_))
        ));

        // Valid confirmed zero-token turn: must accept
        let turn_zero_metrics = TurnInfo {
            provider: "anthropic".into(),
            model: "claude-opus".into(),
            metrics: Some(TurnMetrics {
                other_tokens: 0,
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                kiro_credits: None,
                cache_hit_percent: None,
            }),
            ..Default::default()
        };
        let receipt = UsageReceipt::from_turn(
            "rec-zero",
            None::<&str>,
            None::<&str>,
            None::<&str>,
            &turn_zero_metrics,
        )
        .unwrap();
        assert_eq!(receipt.total_tokens(), 0);
        assert_eq!(receipt.cost_usd, None);
    }

    #[test]
    fn cache_ratio_and_accounting_without_double_counting() {
        let mut summary = UsageSummary {
            other_tokens: 0,
            receipt_count: 1,
            duration_ms: 1000,
            input_tokens: 800,
            output_tokens: 200,
            cache_read_tokens: 200,
            cache_write_tokens: 0,
            total_tokens: 1200,
            kiro_credits: None,
            estimated_cost_usd: None,
            unknown_pricing_count: 0,
            known_pricing_count: 1,
            recorded_cost_usd: None,
            total_cost_usd: None,
            cost_usd: None,
        };

        // Cache hit ratio: 200 / (200 + 800) = 0.20 (20%)
        let ratio = summary.cache_hit_ratio().unwrap();
        assert!((ratio - 0.20).abs() < 1e-6);

        // Total prompt tokens without double counting: 800 input + 200 cache_read = 1000
        assert_eq!(summary.total_prompt_tokens(), 1000);

        // Empty prompt tokens ratio returns None
        summary.input_tokens = 0;
        summary.cache_read_tokens = 0;
        assert_eq!(summary.cache_hit_ratio(), None);
    }

    #[test]
    fn relaunch_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("usage.db");

        {
            let ledger = Ledger::open(&db_path).unwrap();
            let receipt = test_receipt("persist-1", "openai", "gpt-4o");
            ledger.record(&receipt).unwrap();
        }

        // Simulate relaunch: drop earlier connection and reopen fresh
        {
            let reopened = Ledger::open(&db_path).unwrap();
            let summary = reopened.query(&UsageFilter::new()).unwrap();
            assert_eq!(summary.receipt_count, 1);
            assert_eq!(summary.input_tokens, 1000);
            assert_eq!(summary.output_tokens, 500);
        }
    }

    #[test]
    fn validation_rejects_negative_cost_and_invalid_timing() {
        let mut bad_cost = test_receipt("bad-cost", "anthropic", "claude-3-5-sonnet");
        bad_cost.cost_usd = Some(-1.5);
        assert!(bad_cost.validate().is_err());

        let mut nan_cost = test_receipt("nan-cost", "anthropic", "claude-3-5-sonnet");
        nan_cost.cost_usd = Some(f64::NAN);
        assert!(nan_cost.validate().is_err());

        let mut bad_timing = test_receipt("bad-timing", "anthropic", "claude-3-5-sonnet");
        bad_timing.started_at = Some(10_000);
        bad_timing.completed_at = Some(5_000);
        assert!(bad_timing.validate().is_err());
    }

    #[test]
    fn turn_info_conversion() {
        let turn = TurnInfo {
            stopped: false,
            joined_turn: None,
            provider_turn_id: Some("turn-123".into()),
            provider: "anthropic".into(),
            model: "claude-3-5-sonnet-20241022".into(),
            model_id: None,
            duration_ms: 2500,
            duration_known: true,
            started_at: Some(1000),
            completed_at: Some(3500),
            first_token_ms: None,
            metrics: Some(TurnMetrics {
                other_tokens: 0,
                input_tokens: 500,
                output_tokens: 150,
                cache_read_tokens: 50,
                cache_write_tokens: 25,
                kiro_credits: None,
                cache_hit_percent: None,
            }),
        };

        let receipt = UsageReceipt::from_turn(
            "receipt-turn-1",
            Some("session-xyz"),
            Some("/work/mono"),
            Some("acc-1"),
            &turn,
        )
        .unwrap();

        assert_eq!(receipt.id, "receipt-turn-1");
        assert_eq!(receipt.input_tokens, 500);
        assert_eq!(receipt.output_tokens, 150);
        assert_eq!(receipt.cache_read_tokens, 50);
        assert_eq!(receipt.cache_write_tokens, 25);
        assert_eq!(
            receipt.cost_usd, None,
            "from_turn preserves cost None without explicit pricing"
        );

        let receipt_with_cost = UsageReceipt::from_turn_with_cost(
            "receipt-turn-2",
            Some("session-xyz"),
            Some("/work/mono"),
            Some("acc-1"),
            &turn,
            Some(0.012),
        )
        .unwrap();
        assert_eq!(receipt_with_cost.cost_usd, Some(0.012));
    }

    #[test]
    fn migrations_from_legacy_schema_preserve_data_and_add_columns() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_usage.db");

        // 1. Manually create legacy schema without cost_kind, price_overrides, or receipt_provenance
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE usage_receipts (
                    id TEXT PRIMARY KEY,
                    session_id TEXT,
                    project TEXT,
                    provider TEXT NOT NULL,
                    account_id TEXT,
                    model TEXT NOT NULL,
                    model_id TEXT,
                    started_at INTEGER,
                    completed_at INTEGER,
                    duration_ms INTEGER NOT NULL,
                    input_tokens INTEGER NOT NULL,
                    output_tokens INTEGER NOT NULL,
                    cache_read_tokens INTEGER NOT NULL,
                    cache_write_tokens INTEGER NOT NULL,
                    cost_usd REAL,
                    created_at INTEGER NOT NULL
                );",
            )
            .unwrap();

            // Insert a legacy row
            conn.execute(
                "INSERT INTO usage_receipts VALUES (
                    'legacy-1', 's1', '/p1', 'anthropic', 'acc1',
                    'claude-3-5-sonnet', NULL, 1000, 2000, 1000,
                    500, 200, 100, 50, 0.05, 1000
                )",
                [],
            )
            .unwrap();
        }

        // 2. Open via Ledger::open, triggering additive migration
        let ledger = Ledger::open(&db_path).unwrap();

        // 3. Verify legacy row is preserved intact
        let summary = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(summary.receipt_count, 1);
        assert_eq!(summary.input_tokens, 500);
        assert_eq!(summary.output_tokens, 200);
        assert_eq!(summary.cache_read_tokens, 100);
        assert_eq!(summary.cache_write_tokens, 50);
        assert_eq!(summary.total_tokens, 850);
        assert_eq!(summary.estimated_cost_usd, Some(0.05));
        assert_eq!(summary.known_pricing_count, 1);

        // 4. Verify new tables and columns exist and work
        let r2 = test_receipt("new-1", "anthropic", "claude-3-5-sonnet");
        assert!(ledger.record(&r2).unwrap());

        let prov = ReceiptProvenance {
            receipt_id: "new-2".into(),
            source_session_id: Some("s2".into()),
            source_turn_id: Some("t2".into()),
            provider_turn_id: Some("pt2".into()),
            client_request_id: Some("req-1".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Recorded),
        };
        let mut r3 = test_receipt("new-2", "anthropic", "claude-3-5-sonnet");
        r3.cost_usd = Some(0.02);
        assert!(ledger.record_with_provenance(&r3, Some(&prov)).unwrap());

        let retrieved_prov = ledger.get_provenance("new-2").unwrap().unwrap();
        assert_eq!(retrieved_prov.client_request_id, Some("req-1".into()));
        assert_eq!(retrieved_prov.cost_kind, Some(CostKind::Recorded));
    }

    #[test]
    fn persistent_price_overrides_crud_and_automatic_reset() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // Initially no overrides
        assert!(ledger.list_price_overrides().unwrap().is_empty());

        // Validate bad override rejection (empty model/provider, negative or non-finite rates)
        let mut bad_override = PriceOverride::new("", "claude-opus");
        assert!(bad_override.validate().is_err());
        bad_override.provider = "anthropic".into();
        bad_override.input_per_million = Some(-1.0);
        assert!(bad_override.validate().is_err());
        bad_override.input_per_million = Some(f64::NAN);
        assert!(bad_override.validate().is_err());

        // Record an unpriced receipt prior to setting an override
        let mut r1 = test_receipt("r1", "anthropic", "claude-custom");
        r1.input_tokens = 1_000_000;
        r1.output_tokens = 500_000;
        r1.cache_read_tokens = 0;
        r1.cache_write_tokens = 0;
        r1.cost_usd = None;
        assert!(ledger.record(&r1).unwrap());

        let pre_summary = ledger
            .query(&UsageFilter::new().model("claude-custom"))
            .unwrap();
        assert_eq!(pre_summary.receipt_count, 1);
        assert_eq!(pre_summary.unknown_pricing_count, 1);
        assert_eq!(pre_summary.known_pricing_count, 0);
        assert_eq!(pre_summary.estimated_cost_usd, None);

        // Set persistent override: $3/M input, $15/M output
        let price_override = PriceOverride::new("anthropic", "claude-custom").with_rates(
            Some(3.0),
            Some(15.0),
            Some(0.30),
            Some(3.75),
        );
        ledger.set_price_override(&price_override).unwrap();

        // Verify override is returned in get and list
        let fetched = ledger
            .get_price_override("anthropic", None, "claude-custom")
            .unwrap()
            .unwrap();
        assert_eq!(fetched.input_per_million, Some(3.0));
        assert_eq!(fetched.output_per_million, Some(15.0));

        let list = ledger.list_price_overrides().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].model, "claude-custom");

        // Existing unpriced receipt must now be automatically estimated:
        // 1M * $3 + 0.5M * $15 = $3 + $7.50 = $10.50
        let post_summary = ledger
            .query(&UsageFilter::new().model("claude-custom"))
            .unwrap();
        assert_eq!(post_summary.known_pricing_count, 1);
        assert_eq!(post_summary.unknown_pricing_count, 0);
        assert_eq!(post_summary.estimated_cost_usd, Some(10.50));
        assert_eq!(post_summary.formatted_cost(), "$10.50");

        // Record a new receipt after override is set: it is automatically priced on insert
        let mut r2 = test_receipt("r2", "anthropic", "claude-custom");
        r2.input_tokens = 500_000;
        r2.output_tokens = 100_000;
        r2.cache_read_tokens = 0;
        r2.cache_write_tokens = 0;
        r2.cost_usd = None;
        r2.completed_at = Some(6000);
        assert!(ledger.record(&r2).unwrap());

        // 500k * 3/M ($1.50) + 100k * 15/M ($1.50) = $3.00
        let r2_summary = ledger
            .query(&UsageFilter::new().since(r2.completed_at.unwrap()))
            .unwrap();
        assert_eq!(r2_summary.estimated_cost_usd, Some(3.00));

        // Account-specific override wins over generic model override
        let acct_override = PriceOverride::new("anthropic", "claude-custom")
            .with_account("vip-account")
            .with_rates(Some(1.0), Some(5.0), Some(0.10), Some(1.0));
        ledger.set_price_override(&acct_override).unwrap();

        let mut r_vip = test_receipt("r-vip", "anthropic", "claude-custom");
        r_vip.account_id = Some("vip-account".into());
        r_vip.input_tokens = 1_000_000;
        r_vip.output_tokens = 1_000_000;
        r_vip.cache_read_tokens = 0;
        r_vip.cache_write_tokens = 0;
        r_vip.cost_usd = None;
        assert!(ledger.record(&r_vip).unwrap());

        // 1M * 1 + 1M * 5 = $6.00
        let vip_summary = ledger
            .query(&UsageFilter::new().account("vip-account"))
            .unwrap();
        assert_eq!(vip_summary.estimated_cost_usd, Some(6.00));

        // Reset account override: reverts to generic override or unpriced
        assert!(
            ledger
                .reset_price_override("anthropic", Some("vip-account"), "claude-custom")
                .unwrap()
        );
        let vip_reverted = ledger
            .query(&UsageFilter::new().account("vip-account"))
            .unwrap();
        assert_eq!(vip_reverted.estimated_cost_usd, Some(18.00));

        // Reset all overrides: all estimated costs revert to unpriced
        assert_eq!(ledger.reset_all_price_overrides().unwrap(), 1);
        assert!(ledger.list_price_overrides().unwrap().is_empty());
        let all_reverted = ledger
            .query(&UsageFilter::new().model("claude-custom"))
            .unwrap();
        assert_eq!(all_reverted.known_pricing_count, 0);
        assert_eq!(all_reverted.unknown_pricing_count, 3);
        assert_eq!(all_reverted.estimated_cost_usd, None);
    }

    #[test]
    fn overrides_never_overwrite_recorded_provider_costs() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // Record a receipt with confirmed provider cost
        let mut r_recorded = test_receipt("rec-actual", "openai", "gpt-4o");
        r_recorded.input_tokens = 1_000_000;
        r_recorded.output_tokens = 1_000_000;
        r_recorded.cost_usd = Some(42.50);
        let prov = ReceiptProvenance {
            receipt_id: "rec-actual".into(),
            cost_kind: Some(CostKind::Recorded),
            ..Default::default()
        };
        assert!(
            ledger
                .record_with_provenance(&r_recorded, Some(&prov))
                .unwrap()
        );

        // Set a price override for gpt-4o with different rates ($1/M and $2/M = $3 total)
        let override_pricing =
            PriceOverride::new("openai", "gpt-4o").with_rates(Some(1.0), Some(2.0), None, None);
        ledger.set_price_override(&override_pricing).unwrap();

        // The recorded receipt's cost must remain exactly $42.50, NOT changed to $3.00
        let summary = ledger.query(&UsageFilter::new().model("gpt-4o")).unwrap();
        assert_eq!(summary.recorded_cost_usd, Some(42.50));
        assert_eq!(summary.total_cost_usd, Some(42.50));

        // Resetting overrides must not wipe recorded provider cost
        ledger.reset_all_price_overrides().unwrap();
        let post_reset = ledger.query(&UsageFilter::new().model("gpt-4o")).unwrap();
        assert_eq!(post_reset.recorded_cost_usd, Some(42.50));
        assert_eq!(post_reset.total_cost_usd, Some(42.50));
    }

    #[test]
    fn unknown_and_explicit_zero_pricing_distinguished() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // 1. Explicit zero price override for free model
        let free_override = PriceOverride::new("local", "llama-free").with_rates(
            Some(0.0),
            Some(0.0),
            Some(0.0),
            Some(0.0),
        );
        ledger.set_price_override(&free_override).unwrap();

        let mut r_free = test_receipt("r-free", "local", "llama-free");
        r_free.input_tokens = 50_000;
        r_free.output_tokens = 10_000;
        r_free.cost_usd = None;
        assert!(ledger.record(&r_free).unwrap());

        let free_summary = ledger
            .query(&UsageFilter::new().model("llama-free"))
            .unwrap();
        assert_eq!(free_summary.known_pricing_count, 1);
        assert_eq!(free_summary.unknown_pricing_count, 0);
        assert_eq!(free_summary.estimated_cost_usd, Some(0.0));
        assert_eq!(free_summary.formatted_cost(), "$0.00");

        // 2. Partial override missing output rate when output tokens > 0:
        let partial_override =
            PriceOverride::new("custom", "partial-model").with_rates(Some(1.0), None, None, None);
        ledger.set_price_override(&partial_override).unwrap();

        let mut r_partial = test_receipt("r-partial", "custom", "partial-model");
        r_partial.input_tokens = 1000;
        r_partial.output_tokens = 500;
        r_partial.cost_usd = None;
        assert!(ledger.record(&r_partial).unwrap());

        let partial_summary = ledger
            .query(&UsageFilter::new().model("partial-model"))
            .unwrap();
        assert_eq!(partial_summary.known_pricing_count, 0);
        assert_eq!(partial_summary.unknown_pricing_count, 1);
        assert_eq!(partial_summary.estimated_cost_usd, None);
        assert_eq!(partial_summary.formatted_cost(), "—");
    }

    #[test]
    fn filter_combinations_and_distinct_filter_options() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        let mut r1 = test_receipt("r1", "anthropic", "claude-3-5-sonnet");
        r1.account_id = Some("work-acc".into());
        r1.project = Some("/code/alpha".into());
        r1.completed_at = Some(10_000);

        let mut r2 = test_receipt("r2", "anthropic", "claude-opus");
        r2.account_id = Some("work-acc".into());
        r2.project = Some("/code/beta".into());
        r2.completed_at = Some(20_000);

        let mut r3 = test_receipt("r3", "openai", "gpt-4o");
        r3.account_id = Some("personal-acc".into());
        r3.project = Some("/code/alpha".into());
        r3.completed_at = Some(30_000);

        ledger.record_batch(&[r1, r2, r3]).unwrap();

        // Test distinct filter options
        let opts = ledger.filter_options().unwrap();
        assert_eq!(
            opts.providers,
            vec!["anthropic".to_string(), "openai".to_string()]
        );
        assert_eq!(
            opts.accounts,
            vec!["personal-acc".to_string(), "work-acc".to_string()]
        );
        assert_eq!(
            opts.models,
            vec![
                "claude-3-5-sonnet".to_string(),
                "claude-opus".to_string(),
                "gpt-4o".to_string()
            ]
        );
        assert_eq!(
            opts.projects,
            vec!["/code/alpha".to_string(), "/code/beta".to_string()]
        );

        // Filter options matching provider
        let matching_opts = ledger
            .filter_options_matching(&UsageFilter::new().provider("anthropic"))
            .unwrap();
        assert_eq!(
            matching_opts.models,
            vec!["claude-3-5-sonnet".to_string(), "claude-opus".to_string()]
        );
        assert_eq!(matching_opts.accounts, vec!["work-acc".to_string()]);

        // Multi-field combined filter
        let filter = UsageFilter::new()
            .provider("anthropic")
            .account("work-acc")
            .project("/code/alpha")
            .since(5_000)
            .until(15_000);
        let res = ledger.query(&filter).unwrap();
        assert_eq!(res.receipt_count, 1);
        assert_eq!(res.input_tokens, 1000);

        // Breakdowns in query_report
        let report = ledger.query_report(&UsageFilter::new()).unwrap();
        assert_eq!(report.summary.receipt_count, 3);
        assert_eq!(report.models.len(), 3);
        assert_eq!(report.providers.len(), 2);
        assert_eq!(report.accounts.len(), 2);
        assert_eq!(report.projects.len(), 2);

        // Separate query breakdown helpers
        let models = ledger.query_models(&UsageFilter::new()).unwrap();
        assert_eq!(models.len(), 3);
        let providers = ledger.query_providers(&UsageFilter::new()).unwrap();
        assert_eq!(providers.len(), 2);
        let accounts = ledger.query_accounts(&UsageFilter::new()).unwrap();
        assert_eq!(accounts.len(), 2);
        let projects = ledger.query_projects(&UsageFilter::new()).unwrap();
        assert_eq!(projects.len(), 2);
    }

    #[test]
    fn provenance_and_native_copies_deduplication() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // Canonical key helpers
        assert_eq!(native_receipt_key("sess-1", 42), "sess-1:42");
        assert_eq!(
            provenance_key("anthropic", Some("sess-1"), "turn-7"),
            "anthropic:sess-1:turn-7"
        );
        assert_eq!(provenance_key("openai", None, "req-xyz"), "openai:req-xyz");

        // 1. Record original turn with provenance
        let prov1 = ReceiptProvenance {
            receipt_id: "rec-orig-1".into(),
            source_session_id: Some("session-a".into()),
            source_turn_id: Some("turn-1".into()),
            provider_turn_id: Some("prov-turn-100".into()),
            client_request_id: Some("client-req-abc".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Recorded),
        };
        let mut r1 = test_receipt("rec-orig-1", "anthropic", "claude-3-5-sonnet");
        r1.cost_usd = Some(0.015);
        assert!(ledger.record_with_provenance(&r1, Some(&prov1)).unwrap());

        // 2. Attempt to record native request copy (is_copy: true):
        let prov_copy = ReceiptProvenance {
            receipt_id: "rec-copied-1".into(),
            source_session_id: Some("session-a".into()),
            source_turn_id: Some("turn-1".into()),
            provider_turn_id: Some("prov-turn-100".into()),
            client_request_id: Some("client-req-copy".into()),
            is_copy: true,
            cost_kind: Some(CostKind::Recorded),
        };
        let mut r_copy = test_receipt("rec-copied-1", "anthropic", "claude-3-5-sonnet");
        r_copy.cost_usd = Some(0.015);
        assert!(
            !ledger
                .record_with_provenance(&r_copy, Some(&prov_copy))
                .unwrap(),
            "Copy must return false"
        );

        // 3. Attempt to record an import with the same client_request_id:
        let prov_dup_client = ReceiptProvenance {
            receipt_id: "rec-import-dup".into(),
            source_session_id: None,
            source_turn_id: None,
            provider_turn_id: None,
            client_request_id: Some("client-req-abc".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Recorded),
        };
        let r_dup = test_receipt("rec-import-dup", "anthropic", "claude-3-5-sonnet");
        assert!(
            !ledger
                .record_with_provenance(&r_dup, Some(&prov_dup_client))
                .unwrap(),
            "Duplicate client request id must return false"
        );

        // 4. Attempt to record turn with same source_session_id and source_turn_id:
        let prov_dup_turn = ReceiptProvenance {
            receipt_id: "rec-fork-dup".into(),
            source_session_id: Some("session-a".into()),
            source_turn_id: Some("turn-1".into()),
            provider_turn_id: None,
            client_request_id: None,
            is_copy: false,
            cost_kind: None,
        };
        let r_fork = test_receipt("rec-fork-dup", "anthropic", "claude-3-5-sonnet");
        assert!(
            !ledger
                .record_with_provenance(&r_fork, Some(&prov_dup_turn))
                .unwrap(),
            "Duplicate source turn must return false"
        );

        // Verify total receipts is still exactly 1, no duplicate tokens counted
        let summary = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(summary.receipt_count, 1);
        assert_eq!(summary.input_tokens, 1000);
        assert_eq!(summary.output_tokens, 500);

        // Batch recording idempotence with provenance
        let batch_items = vec![(&r1, Some(&prov1)), (&r_copy, Some(&prov_copy))];
        let inserted = ledger.record_batch_with_provenance(&batch_items).unwrap();
        assert_eq!(
            inserted, 0,
            "Repeated batch insert must insert 0 new receipts"
        );
    }
    #[test]
    fn catalog_estimates_obey_overrides_and_reset_restores_their_baseline() {
        let temp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(temp.path().join("usage.db")).unwrap();
        let mut first = test_receipt("catalog-1", "omp", "exact-model");
        first.input_tokens = 1_000_000;
        first.output_tokens = 0;
        first.cache_read_tokens = 0;
        first.cache_write_tokens = 0;
        first.cost_usd = Some(3.0);
        let provenance = ReceiptProvenance {
            cost_kind: Some(CostKind::Estimated),
            ..Default::default()
        };
        ledger
            .record_with_provenance(&first, Some(&provenance))
            .unwrap();
        let price =
            PriceOverride::new("omp", "exact-model").with_rates(Some(1.0), Some(2.0), None, None);
        ledger.set_price_override(&price).unwrap();
        let mut second = first.clone();
        second.id = "catalog-2".into();
        second.cost_usd = Some(4.0);
        ledger
            .record_with_provenance(&second, Some(&provenance))
            .unwrap();
        assert_eq!(
            ledger
                .query(&UsageFilter::new())
                .unwrap()
                .estimated_cost_usd,
            Some(2.0)
        );
        ledger
            .reset_price_override("omp", None, "exact-model")
            .unwrap();
        assert_eq!(
            ledger
                .query(&UsageFilter::new())
                .unwrap()
                .estimated_cost_usd,
            Some(7.0)
        );
    }
    #[test]
    fn provider_turn_is_not_a_billing_request_identity() {
        let temp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(temp.path().join("usage.db")).unwrap();
        for (id, request) in [("first", "request-1"), ("second", "request-2")] {
            let receipt = test_receipt(id, "codex", "model");
            let provenance = ReceiptProvenance {
                source_session_id: Some("account/thread".into()),
                source_turn_id: Some(request.into()),
                provider_turn_id: Some("same-turn-with-two-requests".into()),
                ..Default::default()
            };
            assert!(
                ledger
                    .record_with_provenance(&receipt, Some(&provenance))
                    .unwrap()
            );
        }
        assert_eq!(ledger.query(&UsageFilter::new()).unwrap().receipt_count, 2);
    }

    #[test]
    fn refresh_native_batch_corrects_old_row_without_incrementing_count() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        let mut old_receipt = test_receipt("native:ant:turn-1", "anthropic", "claude-3-5-sonnet");
        old_receipt.input_tokens = 1000;
        old_receipt.output_tokens = 500;
        old_receipt.cache_read_tokens = 0;
        old_receipt.cache_write_tokens = 0;
        old_receipt.cost_usd = Some(0.015);
        let old_prov = ReceiptProvenance {
            receipt_id: "native:ant:turn-1".into(),
            source_session_id: Some("sess-1".into()),
            source_turn_id: Some("turn-1".into()),
            client_request_id: Some("req-1".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Estimated),
            ..Default::default()
        };
        assert!(
            ledger
                .record_with_provenance(&old_receipt, Some(&old_prov))
                .unwrap()
        );

        let initial_query = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(initial_query.receipt_count, 1);
        assert_eq!(initial_query.total_tokens, 1500);
        assert_eq!(initial_query.total_cost_usd, Some(0.015));

        // Reparser sends corrected tokens and cost for same native ID
        let mut corrected_receipt =
            test_receipt("native:ant:turn-1", "anthropic", "claude-3-5-sonnet");
        corrected_receipt.input_tokens = 2000;
        corrected_receipt.output_tokens = 1000;
        corrected_receipt.cache_read_tokens = 0;
        corrected_receipt.cache_write_tokens = 0;
        corrected_receipt.cost_usd = Some(0.030);
        let corrected_prov = ReceiptProvenance {
            receipt_id: "native:ant:turn-1".into(),
            source_session_id: Some("sess-1".into()),
            source_turn_id: Some("turn-1".into()),
            client_request_id: Some("req-1".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Estimated),
            ..Default::default()
        };

        let refreshed = ledger
            .refresh_native_batch(&[(&corrected_receipt, Some(&corrected_prov))])
            .unwrap();
        assert_eq!(refreshed, 1);

        let updated_query = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(
            updated_query.receipt_count, 1,
            "receipt count must not increment on update"
        );
        assert_eq!(updated_query.total_tokens, 3000);
        assert_eq!(updated_query.total_cost_usd, Some(0.030));
    }

    #[test]
    fn refresh_native_batch_preserves_live_rows_and_rejects_non_native() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // 1. Live row (does not start with native:)
        let mut live_receipt = test_receipt("live:turn-1", "anthropic", "claude-3-5-sonnet");
        live_receipt.input_tokens = 500;
        live_receipt.output_tokens = 250;
        live_receipt.cost_usd = Some(0.05);
        let live_prov = ReceiptProvenance {
            receipt_id: "live:turn-1".into(),
            source_session_id: Some("sess-live".into()),
            source_turn_id: Some("turn-live".into()),
            client_request_id: Some("req-live-1".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Recorded),
            ..Default::default()
        };
        assert!(
            ledger
                .record_with_provenance(&live_receipt, Some(&live_prov))
                .unwrap()
        );

        // 2. Refresh batch must reject non-native receipt IDs
        let mut invalid_receipt =
            test_receipt("non-native:turn-2", "anthropic", "claude-3-5-sonnet");
        invalid_receipt.cost_usd = Some(0.01);
        let err = ledger
            .refresh_native_batch(&[(&invalid_receipt, None)])
            .unwrap_err();
        match err {
            UsageError::InvalidReceipt(msg) => assert!(msg.contains("native:")),
            other => panic!("expected InvalidReceipt, got {other:?}"),
        }

        // 3. Native receipt attempting to alias existing live request is skipped
        let mut aliasing_native =
            test_receipt("native:ant:turn-2", "anthropic", "claude-3-5-sonnet");
        aliasing_native.cost_usd = Some(0.02);
        let aliasing_prov = ReceiptProvenance {
            receipt_id: "native:ant:turn-2".into(),
            source_session_id: Some("sess-live".into()),
            source_turn_id: Some("turn-live".into()),
            client_request_id: Some("req-live-1".into()),
            is_copy: false,
            cost_kind: Some(CostKind::Recorded),
            ..Default::default()
        };
        let refreshed = ledger
            .refresh_native_batch(&[(&aliasing_native, Some(&aliasing_prov))])
            .unwrap();
        assert_eq!(refreshed, 0, "aliased turn must be skipped");

        // Verify live receipt remains completely unchanged
        let live_check = ledger
            .list_receipts(&UsageFilter::new().session("session-1"), None)
            .unwrap();
        assert_eq!(live_check.len(), 1);
        assert_eq!(live_check[0].id, "live:turn-1");
        assert_eq!(live_check[0].input_tokens, 500);
        assert_eq!(live_check[0].cost_usd, Some(0.05));
    }

    #[test]
    fn refresh_native_batch_preserves_overrides_and_restores_corrected_automatic_on_reset() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // 1. Initial native receipt: 1M input, 1M output, automatic baseline = $1.00
        let mut receipt = test_receipt("native:gpt:1", "openai", "gpt-4o");
        receipt.account_id = None;
        receipt.input_tokens = 1_000_000;
        receipt.output_tokens = 1_000_000;
        receipt.cache_read_tokens = 0;
        receipt.cache_write_tokens = 0;
        receipt.cost_usd = Some(1.00);
        let prov = ReceiptProvenance {
            cost_kind: Some(CostKind::Estimated),
            ..Default::default()
        };
        assert!(
            ledger
                .record_with_provenance(&receipt, Some(&prov))
                .unwrap()
        );

        // 2. Set price override for openai / gpt-4o: $2/M input, $3/M output = $5 total
        let price =
            PriceOverride::new("openai", "gpt-4o").with_rates(Some(2.0), Some(3.0), None, None);
        ledger.set_price_override(&price).unwrap();
        assert_eq!(
            ledger.query(&UsageFilter::new()).unwrap().total_cost_usd,
            Some(5.0)
        );

        // 3. Importer reparses corrected tokens: 2M input, 2M output, new automatic baseline = $2.00
        receipt.input_tokens = 2_000_000;
        receipt.output_tokens = 2_000_000;
        receipt.cost_usd = Some(2.00);

        let refreshed = ledger
            .refresh_native_batch(&[(&receipt, Some(&prov))])
            .unwrap();
        assert_eq!(refreshed, 1);

        // Custom override still effective on updated tokens: 2M * 2 + 2M * 3 = $10 total
        let query_with_override = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(query_with_override.receipt_count, 1);
        assert_eq!(query_with_override.total_tokens, 4_000_000);
        assert_eq!(query_with_override.total_cost_usd, Some(10.0));

        // 4. Resetting price override restores the CORRECTED automatic cost ($2.00, not old $1.00)
        ledger.reset_all_price_overrides().unwrap();
        let query_after_reset = ledger.query(&UsageFilter::new()).unwrap();
        assert_eq!(query_after_reset.total_cost_usd, Some(2.0));
    }

    #[test]
    fn refresh_native_batch_idempotent_on_repeated_runs() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        let mut r = test_receipt("native:idem:1", "anthropic", "claude-3-5-sonnet");
        r.cost_usd = Some(0.01);
        let prov = ReceiptProvenance {
            receipt_id: "native:idem:1".into(),
            source_session_id: Some("sess-idem".into()),
            source_turn_id: Some("turn-idem".into()),
            cost_kind: Some(CostKind::Recorded),
            ..Default::default()
        };

        // First run: newly inserted -> 1
        assert_eq!(
            ledger.refresh_native_batch(&[(&r, Some(&prov))]).unwrap(),
            1
        );
        assert_eq!(ledger.query(&UsageFilter::new()).unwrap().receipt_count, 1);

        // Second run: duplicate unchanged -> 0
        assert_eq!(
            ledger.refresh_native_batch(&[(&r, Some(&prov))]).unwrap(),
            0
        );
        assert_eq!(ledger.query(&UsageFilter::new()).unwrap().receipt_count, 1);
    }

    #[test]
    fn refresh_native_batch_atomic_failure_leaves_previous_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        let mut initial = test_receipt("native:safe:1", "anthropic", "claude-3-5-sonnet");
        initial.input_tokens = 500;
        initial.cost_usd = Some(0.05);
        assert!(ledger.record(&initial).unwrap());

        // Batch contains:
        // 1. Updated version of native:safe:1 (which would change tokens to 9999)
        // 2. An invalid receipt (negative cost)
        let mut update_valid = test_receipt("native:safe:1", "anthropic", "claude-3-5-sonnet");
        update_valid.input_tokens = 9999;
        let mut bad_receipt = test_receipt("native:bad:2", "anthropic", "claude-3-5-sonnet");
        bad_receipt.cost_usd = Some(-5.0);

        let err = ledger
            .refresh_native_batch(&[(&update_valid, None), (&bad_receipt, None)])
            .unwrap_err();
        match err {
            UsageError::InvalidCost(_) => {}
            other => panic!("expected InvalidCost, got {other:?}"),
        }

        // Old receipt unchanged: tokens still 500, cost still 0.05
        let list = ledger.list_receipts(&UsageFilter::new(), None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "native:safe:1");
        assert_eq!(list[0].input_tokens, 500);
        assert_eq!(list[0].cost_usd, Some(0.05));
    }

    #[test]
    fn refresh_native_batch_copied_turn_never_creates_or_overwrites_bill() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(dir.path().join("usage.db")).unwrap();

        // 1. Existing bill
        let mut orig = test_receipt("native:bill:1", "anthropic", "claude-3-5-sonnet");
        orig.input_tokens = 1000;
        orig.cost_usd = Some(0.01);
        assert!(ledger.record(&orig).unwrap());

        // 2. Refresh with is_copy = true for existing ID
        let mut copy_attempt = test_receipt("native:bill:1", "anthropic", "claude-3-5-sonnet");
        copy_attempt.input_tokens = 99999;
        copy_attempt.cost_usd = Some(99.0);
        let copy_prov = ReceiptProvenance {
            receipt_id: "native:bill:1".into(),
            is_copy: true,
            cost_kind: Some(CostKind::Recorded),
            ..Default::default()
        };
        let count = ledger
            .refresh_native_batch(&[(&copy_attempt, Some(&copy_prov))])
            .unwrap();
        assert_eq!(count, 0);

        // Verify bill was NOT overwritten
        let bill = &ledger.list_receipts(&UsageFilter::new(), None).unwrap()[0];
        assert_eq!(bill.input_tokens, 1000);
        assert_eq!(bill.cost_usd, Some(0.01));

        // 3. Refresh with is_copy = true for non-existent ID
        let new_copy = test_receipt("native:new-copy:2", "anthropic", "claude-3-5-sonnet");
        let count2 = ledger
            .refresh_native_batch(&[(&new_copy, Some(&copy_prov))])
            .unwrap();
        assert_eq!(count2, 0);

        // Verify bill was NOT created
        assert_eq!(ledger.query(&UsageFilter::new()).unwrap().receipt_count, 1);
    }
}

#[cfg(test)]
mod canonical_model_tests {
    use super::canonical_model;

    #[test]
    fn repeated_path_segments_and_blanks_collapse() {
        assert_eq!(
            canonical_model("openrouter/openrouter/free"),
            "openrouter/free"
        );
        assert_eq!(canonical_model("  openrouter/free "), "openrouter/free");
        assert_eq!(
            canonical_model("openai-codex/gpt-6-astra"),
            "openai-codex/gpt-6-astra"
        );
        assert_eq!(canonical_model(""), "unknown");
    }
}
