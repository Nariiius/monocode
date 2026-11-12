//! Model insights: sourced metadata, curated benchmarks, provenance tracking,
//! and account-scoped local generation performance observations.
use crate::accounts::Profile;
use crate::provider::Kind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Model pricing in USD per million tokens.
/// Absent values are `None`; never invented or defaulted to zero.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelPricing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Token limits for context window and generation output.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

/// Modality and capability flags reported by provider or catalog payload.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelCapabilities {
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<String>,
}

/// Sourced benchmark score retaining provenance.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkScore {
    pub metric: String,
    pub score: f64,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// Sourced optional metadata attached to catalog models.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelMetadata {
    /// Provider credit cost relative to its base model; never a token price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_multiplier: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ModelLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapabilities>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub benchmarks: Vec<BenchmarkScore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_status: Option<String>,
}

impl ModelMetadata {
    pub fn is_unknown_pricing(&self) -> bool {
        self.pricing_status.as_deref() == Some("unknown")
    }

    pub fn is_free_pricing(&self) -> bool {
        self.pricing_status.as_deref() == Some("free")
            || (self.pricing_status.is_none()
                && self
                    .pricing
                    .as_ref()
                    .is_some_and(|p| p.input == Some(0.0) && p.output == Some(0.0)))
    }
}
fn serialize_kind<S>(kind: &Kind, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(kind.id())
}

fn deserialize_kind<'de, D>(deserializer: D) -> Result<Kind, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    Kind::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("Unknown provider kind: {s}")))
}

/// A single recorded local generation observation for hydration or persistence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LocalPerformanceObservation {
    #[serde(
        serialize_with = "serialize_kind",
        deserialize_with = "deserialize_kind"
    )]
    pub provider: Kind,
    pub model: String,
    pub account: Profile,
    pub output_tokens: u64,
    pub duration_millis: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_generation_only: Option<bool>,
}

/// Measured generation speed aggregated across local runs on a specific account.
/// Explicitly identified as a local observation rather than a benchmark score.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MeasuredSpeed {
    /// End-to-end tokens per second across total request duration.
    pub tokens_per_second: f64,
    /// Generation rate only when genuine generation timing was reported.
    /// End-to-end duration minus TTFT is not sufficient evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_tokens_per_second: Option<f64>,
    /// Average time-to-first-token in milliseconds, if observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_ttft_millis: Option<u64>,
    pub sample_count: usize,
    pub total_tokens: u64,
    pub total_duration_millis: u64,
    /// Clarifies that this measurement is a local observation, not an external benchmark.
    pub is_local_observation: bool,
}

impl MeasuredSpeed {
    pub fn total_duration(&self) -> Duration {
        Duration::from_millis(self.total_duration_millis)
    }
}

#[derive(Default)]
struct PerformanceAccumulator {
    total_tokens: u64,
    total_duration: Duration,
    total_ttft: Duration,
    ttft_samples: usize,
    samples: usize,
}

#[derive(Default)]
struct InsightsState {
    performance: HashMap<(Kind, String, Profile), PerformanceAccumulator>,
    user_overrides: HashMap<String, Vec<BenchmarkScore>>,
}

fn state() -> &'static Mutex<InsightsState> {
    static STATE: OnceLock<Mutex<InsightsState>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

/// Record a local performance observation from an inference response.
/// Account-scoped; does not query credentials or send inference.
pub fn record_local_performance(
    provider: Kind,
    model: &str,
    account: &Profile,
    output_tokens: u64,
    duration: Duration,
) {
    record_local_performance_with_ttft(provider, model, account, output_tokens, duration, None);
}

/// Record a local performance observation with optional time-to-first-token (TTFT).
pub fn record_local_performance_with_ttft(
    provider: Kind,
    model: &str,
    account: &Profile,
    output_tokens: u64,
    duration: Duration,
    ttft: Option<Duration>,
) {
    if duration.is_zero() || output_tokens == 0 {
        return;
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard
        .performance
        .entry((provider, model.to_lowercase(), account.clone()))
        .or_default();
    entry.total_tokens += output_tokens;
    entry.total_duration += duration;
    entry.samples += 1;
    if let Some(t) = ttft {
        entry.total_ttft += t;
        entry.ttft_samples += 1;
    }
}

/// Hydrate observations from persistent history or data paths.
pub fn hydrate_observations(observations: Vec<LocalPerformanceObservation>) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    for obs in observations {
        let count = obs.sample_count.unwrap_or(1).max(1);
        let entry = guard
            .performance
            .entry((obs.provider, obs.model.to_lowercase(), obs.account))
            .or_default();
        entry.total_tokens += obs.output_tokens;
        entry.total_duration += Duration::from_millis(obs.duration_millis);
        entry.samples += count;
        if let Some(ttft_ms) = obs.ttft_millis {
            entry.total_ttft += Duration::from_millis(ttft_ms * count as u64);
            entry.ttft_samples += count;
        }
    }
}

/// Export all recorded local performance observations for explicit persistence.
pub fn export_performance_observations() -> Vec<LocalPerformanceObservation> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .performance
        .iter()
        .map(
            |((provider, model, account), acc)| LocalPerformanceObservation {
                provider: *provider,
                model: model.clone(),
                account: account.clone(),
                output_tokens: acc.total_tokens,
                duration_millis: acc.total_duration.as_millis() as u64,
                ttft_millis: if acc.ttft_samples > 0 {
                    Some((acc.total_ttft.as_millis() / acc.ttft_samples as u128) as u64)
                } else {
                    None
                },
                sample_count: Some(acc.samples),
                is_generation_only: None,
            },
        )
        .collect()
}

/// Persist local performance observations to an explicit file path as atomic JSON.
pub fn persist_observations_to_path(path: &std::path::Path) -> std::io::Result<()> {
    static WRITES: Mutex<()> = Mutex::new(());
    let _write = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let obs = export_performance_observations();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(&obs)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let temp_path = path.with_extension(format!("tmp.{}", crate::accounts::request_id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    let mut file = options.open(&temp_path)?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(temp_path, path)
}

/// Hydrate local performance observations from an explicit file path.
/// Returns the number of observations hydrated.
pub fn hydrate_observations_from_path(path: &std::path::Path) -> std::io::Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let data = std::fs::read(path)?;
    let obs: Vec<LocalPerformanceObservation> = serde_json::from_slice(&data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let count = obs.len();
    hydrate_observations(obs);
    Ok(count)
}

/// Restore an app's observations once, reattaching the non-persisted account
/// directory to named profiles before the first model picker opens.
pub fn hydrate_observations_once_for_root(
    path: &std::path::Path,
    root: &std::path::Path,
) -> std::io::Result<usize> {
    static LOADED: OnceLock<Mutex<std::collections::HashSet<std::path::PathBuf>>> = OnceLock::new();
    let mut loaded = LOADED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = path.to_path_buf();
    if loaded.contains(&key) || !path.exists() {
        return Ok(0);
    }
    let mut observations: Vec<LocalPerformanceObservation> =
        serde_json::from_slice(&std::fs::read(path)?)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    for observation in &mut observations {
        if observation.account.id != crate::accounts::DEFAULT {
            observation.account.root = Some(root.to_path_buf());
        }
    }
    let count = observations.len();
    hydrate_observations(observations);
    loaded.insert(key);
    Ok(count)
}

/// Look up measured generation speed for a provider, model, and account.
/// Account-scoped. Returns `None` if no local runs have been observed.
pub fn measured_speed_for(provider: Kind, model: &str, account: &Profile) -> Option<MeasuredSpeed> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard
        .performance
        .get(&(provider, model.to_lowercase(), account.clone()))?;
    if entry.total_duration.is_zero() || entry.samples == 0 {
        return None;
    }
    let secs = entry.total_duration.as_secs_f64();
    let tokens_per_second = if secs > 0.0 {
        entry.total_tokens as f64 / secs
    } else {
        0.0
    };
    let average_ttft_millis = if entry.ttft_samples > 0 {
        Some((entry.total_ttft.as_millis() / entry.ttft_samples as u128) as u64)
    } else {
        None
    };
    // Whole-turn time minus first-token latency still contains tools and idle
    // waits. It is not measured model generation time.
    let generation_tokens_per_second = None;
    Some(MeasuredSpeed {
        tokens_per_second,
        generation_tokens_per_second,
        average_ttft_millis,
        sample_count: entry.samples,
        total_tokens: entry.total_tokens,
        total_duration_millis: entry.total_duration.as_millis() as u64,
        is_local_observation: true,
    })
}

/// Clear performance observations (test support).
pub fn clear_performance_observations() {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.performance.clear();
}

/// Register a user override benchmark entry with explicit provenance.
pub fn set_user_override_benchmark(model_id: &str, benchmark: BenchmarkScore) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .user_overrides
        .entry(model_id.to_lowercase())
        .or_default()
        .push(benchmark);
}

/// Clear user override benchmarks for a model.
pub fn clear_user_override_benchmarks(model_id: &str) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.user_overrides.remove(&model_id.to_lowercase());
}

/// Default curated benchmark list is empty unless verified with exact model ID,
/// source URL, date, and evaluation harness. Retains catalog benchmarks and user overrides.
pub fn curated_benchmarks(_model_id: &str) -> Vec<BenchmarkScore> {
    Vec::new()
}

/// Merge catalog benchmarks, curated benchmarks, and user overrides, retaining provenance.
pub fn resolve_benchmarks(
    model_id: &str,
    alias_target: Option<&str>,
    catalog_benchmarks: &[BenchmarkScore],
) -> Vec<BenchmarkScore> {
    let mut results = catalog_benchmarks.to_vec();
    let curated = curated_benchmarks(model_id);
    let target_curated = alias_target.map(curated_benchmarks).unwrap_or_default();
    for score in curated.into_iter().chain(target_curated) {
        if !results.iter().any(|b| b.metric == score.metric) {
            results.push(score);
        }
    }
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(overrides) = guard.user_overrides.get(&model_id.to_lowercase()) {
        for ov in overrides {
            results.retain(|b| b.metric != ov.metric);
            results.push(ov.clone());
        }
    }
    if let Some(target) = alias_target {
        if let Some(overrides) = guard.user_overrides.get(&target.to_lowercase()) {
            for ov in overrides {
                results.retain(|b| b.metric != ov.metric);
                results.push(ov.clone());
            }
        }
    }
    results
}

/// Parse a finite, non-negative rate value. Accepts explicit reported zero (0.0),
/// preserves tiny positive numbers, and rejects negatives or non-finite values.
fn parse_finite_nonnegative(value: &Value) -> Option<f64> {
    let num = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if num.is_nan() || num.is_infinite() || num < 0.0 {
        return None;
    }
    Some(num)
}

/// Parse USD per million rate directly without magnitude heuristics.
fn parse_per_million_rate(value: &Value) -> Option<f64> {
    parse_finite_nonnegative(value)
}

/// Parse explicitly named per-token rate (*_cost_per_token, OpenRouter pricing.prompt/completion)
/// and normalize to USD per million tokens.
fn parse_per_token_rate(value: &Value) -> Option<f64> {
    let per_token = parse_finite_nonnegative(value)?;
    Some(per_token * 1_000_000.0)
}
fn parse_u64_field(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Parse sourced metadata from provider catalog payloads (Pi/OMP, OpenCode, Codex, etc.).
/// Does not invent prices, capabilities, or benchmark scores, and never labels absent values as zero.
pub fn parse_catalog_metadata(row: &Value, provider_source: &str) -> Option<ModelMetadata> {
    let cost_obj = if row["cost"].is_object() {
        &row["cost"]
    } else if row["pricing"].is_object() {
        &row["pricing"]
    } else if row["prices"].is_object() {
        &row["prices"]
    } else {
        &Value::Null
    };
    let pricing_status = row["pricingStatus"]
        .as_str()
        .or_else(|| row["pricing_status"].as_str())
        .or_else(|| cost_obj["pricingStatus"].as_str())
        .or_else(|| cost_obj["pricing_status"].as_str())
        .map(|s| s.to_ascii_lowercase());

    let pricing = parse_pricing(row, provider_source);
    let limits = parse_limits(row);
    let capabilities = parse_capabilities(row);
    let benchmarks = parse_benchmarks(row, provider_source);

    if pricing.is_none()
        && limits.is_none()
        && capabilities.is_none()
        && benchmarks.is_empty()
        && pricing_status.is_none()
    {
        None
    } else {
        Some(ModelMetadata {
            credit_multiplier: None,
            pricing,
            limits,
            capabilities,
            benchmarks,
            pricing_status,
        })
    }
}

fn parse_pricing(row: &Value, provider_source: &str) -> Option<ModelPricing> {
    let cost_obj = if row["cost"].is_object() {
        &row["cost"]
    } else if row["pricing"].is_object() {
        &row["pricing"]
    } else if row["prices"].is_object() {
        &row["prices"]
    } else {
        &Value::Null
    };

    let is_openrouter = provider_source.eq_ignore_ascii_case("openrouter")
        || row["pricing"].get("prompt").is_some()
        || row["pricing"].get("completion").is_some();

    // Input pricing (USD per million)
    let input = parse_per_token_rate(&row["input_cost_per_token"])
        .or_else(|| parse_per_token_rate(&row["cost_per_input_token"]))
        .or_else(|| parse_per_token_rate(&cost_obj["input_cost_per_token"]))
        .or_else(|| parse_per_token_rate(&cost_obj["cost_per_input_token"]))
        .or_else(|| {
            if is_openrouter {
                parse_per_token_rate(&row["pricing"]["prompt"])
                    .or_else(|| parse_per_token_rate(&cost_obj["prompt"]))
            } else {
                None
            }
        })
        .or_else(|| parse_per_million_rate(&cost_obj["input"]))
        .or_else(|| parse_per_million_rate(&cost_obj["input_per_million"]))
        .or_else(|| {
            if !is_openrouter {
                parse_per_million_rate(&cost_obj["prompt"])
            } else {
                None
            }
        });

    // Output pricing (USD per million)
    let output = parse_per_token_rate(&row["output_cost_per_token"])
        .or_else(|| parse_per_token_rate(&row["cost_per_output_token"]))
        .or_else(|| parse_per_token_rate(&cost_obj["output_cost_per_token"]))
        .or_else(|| parse_per_token_rate(&cost_obj["cost_per_output_token"]))
        .or_else(|| {
            if is_openrouter {
                parse_per_token_rate(&row["pricing"]["completion"])
                    .or_else(|| parse_per_token_rate(&cost_obj["completion"]))
            } else {
                None
            }
        })
        .or_else(|| parse_per_million_rate(&cost_obj["output"]))
        .or_else(|| parse_per_million_rate(&cost_obj["output_per_million"]))
        .or_else(|| {
            if !is_openrouter {
                parse_per_million_rate(&cost_obj["completion"])
            } else {
                None
            }
        });

    // Cache read pricing (USD per million)
    let cache_read = parse_per_token_rate(&row["cache_read_input_token"])
        .or_else(|| parse_per_token_rate(&cost_obj["cache_read_input_token"]))
        .or_else(|| parse_per_token_rate(&row["cache_read_cost_per_token"]))
        .or_else(|| parse_per_million_rate(&cost_obj["cacheRead"]))
        .or_else(|| parse_per_million_rate(&cost_obj["cache_read"]))
        .or_else(|| parse_per_million_rate(&cost_obj["cache_read_per_million"]));

    // Cache write pricing (USD per million)
    let cache_write = parse_per_token_rate(&row["cache_creation_input_token"])
        .or_else(|| parse_per_token_rate(&cost_obj["cache_creation_input_token"]))
        .or_else(|| parse_per_token_rate(&row["cache_write_cost_per_token"]))
        .or_else(|| parse_per_million_rate(&cost_obj["cacheWrite"]))
        .or_else(|| parse_per_million_rate(&cost_obj["cache_write"]))
        .or_else(|| parse_per_million_rate(&cost_obj["cache_write_per_million"]));

    if input.is_none() && output.is_none() && cache_read.is_none() && cache_write.is_none() {
        None
    } else {
        Some(ModelPricing {
            input,
            output,
            cache_read,
            cache_write,
            source: Some(format!("{provider_source} catalog")),
        })
    }
}

fn parse_limits(row: &Value) -> Option<ModelLimits> {
    let limits_obj = if row["limits"].is_object() {
        &row["limits"]
    } else {
        &Value::Null
    };

    let context = parse_u64_field(&limits_obj["context"])
        .or_else(|| parse_u64_field(&row["contextWindow"]))
        .or_else(|| parse_u64_field(&row["context_window"]))
        .or_else(|| parse_u64_field(&row["contextLength"]))
        .or_else(|| parse_u64_field(&row["context_length"]))
        .or_else(|| parse_u64_field(&row["contextLimit"]))
        .or_else(|| parse_u64_field(&row["context_limit"]))
        .or_else(|| parse_u64_field(&row["maxContext"]))
        .or_else(|| parse_u64_field(&row["max_context"]));

    let output = parse_u64_field(&limits_obj["output"])
        .or_else(|| parse_u64_field(&row["maxTokens"]))
        .or_else(|| parse_u64_field(&row["max_tokens"]))
        .or_else(|| parse_u64_field(&row["maxOutputTokens"]))
        .or_else(|| parse_u64_field(&row["max_output_tokens"]))
        .or_else(|| parse_u64_field(&row["outputLimit"]))
        .or_else(|| parse_u64_field(&row["output_limit"]))
        .or_else(|| parse_u64_field(&row["max_completion_tokens"]));

    if context.is_none() && output.is_none() {
        None
    } else {
        Some(ModelLimits { context, output })
    }
}

fn parse_capabilities(row: &Value) -> Option<ModelCapabilities> {
    let cap_val = &row["capabilities"];
    let features_val = &row["features"];
    let modalities_val = &row["modalities"];

    let mut vision = false;
    let mut tools = false;
    let mut reasoning = row["reasoning"] == true;
    let mut custom = Vec::new();

    let check_string = |s: &str,
                        vision: &mut bool,
                        tools: &mut bool,
                        reasoning: &mut bool,
                        custom: &mut Vec<String>| {
        let lower = s.to_lowercase();
        match lower.as_str() {
            "vision" | "image" | "images" | "multimodal" => *vision = true,
            "tools" | "function_calling" | "tool_use" => *tools = true,
            "reasoning" | "thinking" => *reasoning = true,
            other if !other.is_empty() => custom.push(other.to_string()),
            _ => {}
        }
    };

    if let Some(obj) = cap_val.as_object() {
        if obj.get("vision").is_some_and(|v| v == true)
            || obj.get("image").is_some_and(|v| v == true)
        {
            vision = true;
        }
        if obj.get("tools").is_some_and(|v| v == true)
            || obj.get("function_calling").is_some_and(|v| v == true)
        {
            tools = true;
        }
        if obj.get("reasoning").is_some_and(|v| v == true) {
            reasoning = true;
        }
    } else if let Some(arr) = cap_val.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                check_string(s, &mut vision, &mut tools, &mut reasoning, &mut custom);
            }
        }
    }

    if let Some(arr) = features_val
        .as_array()
        .or_else(|| modalities_val.as_array())
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                check_string(s, &mut vision, &mut tools, &mut reasoning, &mut custom);
            }
        }
    }
    if let Some(arr) = row["input"].as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                check_string(s, &mut vision, &mut tools, &mut reasoning, &mut custom);
            }
        }
    }

    if !vision && !tools && !reasoning && custom.is_empty() {
        None
    } else {
        Some(ModelCapabilities {
            vision,
            tools,
            reasoning,
            custom,
        })
    }
}

fn parse_benchmarks(row: &Value, provider_source: &str) -> Vec<BenchmarkScore> {
    let mut scores: Vec<BenchmarkScore> = row["benchmarks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let metric = item["metric"].as_str()?.to_string();
            let score = item["score"].as_f64().filter(|score| score.is_finite())?;
            let source = item["source"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("{provider_source} catalog"));
            let date = item["date"].as_str().map(str::to_string);
            let method = item["method"].as_str().map(str::to_string);
            Some(BenchmarkScore {
                metric,
                score,
                source,
                date,
                method,
            })
        })
        .collect();
    // OMP's model registry exposes these exact optional catalog fields. Keep
    // their provenance rather than guessing scores from model names or
    // treating estimated throughput as a local measurement.
    for (field, metric, method) in [
        (
            "int",
            "Intelligence",
            "Harness-reported index; benchmark method not supplied",
        ),
        (
            "tps",
            "Estimated speed (tok/s)",
            "Catalog estimate, not a local measurement",
        ),
    ] {
        if let Some(score) = row[field]
            .as_f64()
            .filter(|score| score.is_finite() && *score >= 0.0 && (field != "tps" || *score > 0.0))
        {
            if !scores
                .iter()
                .any(|existing| existing.metric.eq_ignore_ascii_case(metric))
            {
                scores.push(BenchmarkScore {
                    metric: metric.into(),
                    score,
                    source: format!("{provider_source} catalog"),
                    date: None,
                    method: Some(method.into()),
                });
            }
        }
    }
    scores
}

#[cfg(test)]
mod tests {
    use super::*;
    static TEST_STATE: Mutex<()> = Mutex::new(());
    use serde_json::json;

    #[test]
    fn omp_intelligence_and_estimated_speed_survive_catalog_conversion() {
        let payload = json!({"id":"provider/variant","int":62.5,"tps":145.0});
        let metadata = parse_catalog_metadata(&payload, "OMP").unwrap();
        assert!(metadata
            .benchmarks
            .iter()
            .any(|score| score.metric == "Intelligence"
                && score.score == 62.5
                && score.source == "OMP catalog"));
        assert!(metadata
            .benchmarks
            .iter()
            .any(|score| score.metric == "Estimated speed (tok/s)"
                && score.score == 145.0
                && score.method.as_deref() == Some("Catalog estimate, not a local measurement")));
        assert!(
            parse_catalog_metadata(&json!({"id":"provider/variant","int":-1,"tps":0}), "OMP")
                .is_none()
        );
    }

    #[test]
    fn test_pi_omp_pricing_and_limits_parsing() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let payload = json!({
            "id": "claude-3-5-sonnet",
            "provider": "anthropic",
            "name": "Claude 3.5 Sonnet",
            "contextWindow": 200000,
            "maxTokens": 8192,
            "cost": {
                "input": 3.0,
                "output": 15.0,
                "cacheRead": 0.3,
                "cacheWrite": 3.75
            },
            "capabilities": ["vision", "tools"],
            "reasoning": false
        });

        let metadata = parse_catalog_metadata(&payload, "Pi").expect("metadata parsed");
        let pricing = metadata.pricing.expect("pricing present");
        assert_eq!(pricing.input, Some(3.0));
        assert_eq!(pricing.output, Some(15.0));
        assert_eq!(pricing.cache_read, Some(0.3));
        assert_eq!(pricing.cache_write, Some(3.75));
        assert_eq!(pricing.source.as_deref(), Some("Pi catalog"));

        let limits = metadata.limits.expect("limits present");
        assert_eq!(limits.context, Some(200000));
        assert_eq!(limits.output, Some(8192));

        let capabilities = metadata.capabilities.expect("capabilities present");
        assert!(capabilities.vision);
        assert!(capabilities.tools);
        assert!(!capabilities.reasoning);
    }

    #[test]
    fn test_explicit_fields_per_token_scaling() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let payload = json!({
            "id": "gpt-4o",
            "cost_per_input_token": 0.0000025,
            "cost_per_output_token": 0.000010,
            "context_window": 128000,
            "max_output_tokens": 16384
        });
        let metadata = parse_catalog_metadata(&payload, "Codex").expect("metadata");
        let pricing = metadata.pricing.expect("pricing");
        assert_eq!(pricing.input, Some(2.5));
        assert_eq!(pricing.output, Some(10.0));
        assert_eq!(pricing.cache_read, None);

        // OpenRouter schema pricing.prompt / pricing.completion
        let openrouter_payload = json!({
            "id": "meta-llama/llama-3-70b",
            "pricing": {
                "prompt": "0.0000009",
                "completion": "0.0000009"
            }
        });
        let or_meta = parse_catalog_metadata(&openrouter_payload, "OpenRouter").expect("metadata");
        let or_pricing = or_meta.pricing.expect("pricing");
        assert!((or_pricing.input.unwrap() - 0.9).abs() < 1e-6);
        assert!((or_pricing.output.unwrap() - 0.9).abs() < 1e-6);
    }

    #[test]
    fn test_explicit_zero_and_tiny_rate_units_preserved() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        // Free model with explicit 0.0 rate
        let free_payload = json!({
            "id": "free-model",
            "cost": {
                "input": 0.0,
                "output": 0.0
            }
        });
        let free_meta = parse_catalog_metadata(&free_payload, "Local").expect("metadata");
        let free_pricing = free_meta.pricing.expect("pricing");
        assert_eq!(free_pricing.input, Some(0.0));
        assert_eq!(free_pricing.output, Some(0.0));

        // Tiny valid rate in USD per million: MUST NOT be scaled up or guessed by magnitude
        let tiny_payload = json!({
            "id": "tiny-rate-model",
            "cost": {
                "input": 0.00004,
                "output": 0.00008
            }
        });
        let tiny_meta = parse_catalog_metadata(&tiny_payload, "Pi").expect("metadata");
        let tiny_pricing = tiny_meta.pricing.expect("pricing");
        assert_eq!(tiny_pricing.input, Some(0.00004));
        assert_eq!(tiny_pricing.output, Some(0.00008));

        // Negative or non-finite values must be rejected
        let invalid_payload = json!({
            "id": "invalid-model",
            "cost": {
                "input": -1.0,
                "output": "NaN"
            }
        });
        let invalid_meta = parse_catalog_metadata(&invalid_payload, "Pi");
        assert!(invalid_meta.is_none());
    }

    #[test]
    fn test_absent_pricing_not_zero() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let payload = json!({
            "id": "local-model",
            "contextWindow": 32768
        });
        let metadata = parse_catalog_metadata(&payload, "Local").expect("metadata");
        assert!(metadata.pricing.is_none());
    }

    #[test]
    fn test_account_isolated_performance() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        clear_performance_observations();
        let profile_a = Profile {
            id: "account-alpha".into(),
            root: None,
        };
        let profile_b = Profile {
            id: "account-beta".into(),
            root: None,
        };

        record_local_performance(
            Kind::Claude,
            "claude-3-5-sonnet",
            &profile_a,
            100,
            Duration::from_secs(2),
        );

        let speed_a = measured_speed_for(Kind::Claude, "claude-3-5-sonnet", &profile_a);
        assert!(speed_a.is_some());
        let speed_a = speed_a.unwrap();
        assert_eq!(speed_a.sample_count, 1);
        assert_eq!(speed_a.total_tokens, 100);
        assert!((speed_a.tokens_per_second - 50.0).abs() < 0.001);
        assert!(speed_a.is_local_observation);

        // Account B must be isolated and return None
        let speed_b = measured_speed_for(Kind::Claude, "claude-3-5-sonnet", &profile_b);
        assert!(speed_b.is_none());

        // Hydration check
        hydrate_observations(vec![LocalPerformanceObservation {
            provider: Kind::Claude,
            model: "claude-3-5-sonnet".into(),
            account: profile_b.clone(),
            output_tokens: 300,
            duration_millis: 3000,
            ttft_millis: None,
            sample_count: None,
            is_generation_only: None,
        }]);

        let speed_b2 = measured_speed_for(Kind::Claude, "claude-3-5-sonnet", &profile_b);
        assert!(speed_b2.is_some());
        let speed_b2 = speed_b2.unwrap();
        assert_eq!(speed_b2.sample_count, 1);
        assert_eq!(speed_b2.total_tokens, 300);
        assert!((speed_b2.tokens_per_second - 100.0).abs() < 0.001);

        // Account A remains unchanged
        let speed_a2 = measured_speed_for(Kind::Claude, "claude-3-5-sonnet", &profile_a).unwrap();
        assert_eq!(speed_a2.sample_count, 1);
        assert_eq!(speed_a2.total_tokens, 100);
    }

    #[test]
    fn test_unknown_benchmark_stays_unknown_and_user_overrides_retain_provenance() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let model_id = "claude-3-5-sonnet-20241022";
        // Unknown benchmark stays unknown: no hardcoded or fabricated scores
        let empty_benchmarks = resolve_benchmarks(model_id, None, &[]);
        assert!(
            empty_benchmarks.is_empty(),
            "Curated benchmark list must be empty by default without verified sources"
        );

        let catalog_benchmarks = vec![BenchmarkScore {
            metric: "Custom Eval".into(),
            score: 91.5,
            source: "Provider Catalog".into(),
            date: Some("2024-11".into()),
            method: Some("custom-run".into()),
        }];

        let combined = resolve_benchmarks(model_id, Some("claude-3-5-sonnet"), &catalog_benchmarks);
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].metric, "Custom Eval");
        assert_eq!(combined[0].source, "Provider Catalog");

        // User override retains "User Override" provenance
        set_user_override_benchmark(
            model_id,
            BenchmarkScore {
                metric: "Custom Eval".into(),
                score: 95.0,
                source: "User Override".into(),
                date: Some("2025-01".into()),
                method: Some("override".into()),
            },
        );

        let overridden =
            resolve_benchmarks(model_id, Some("claude-3-5-sonnet"), &catalog_benchmarks);
        let custom_score = overridden
            .iter()
            .find(|b| b.metric == "Custom Eval")
            .unwrap();
        assert_eq!(custom_score.score, 95.0);
        assert_eq!(custom_score.source, "User Override");
        clear_user_override_benchmarks(model_id);
    }

    #[test]
    fn test_serde_backward_compatibility() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let json_without_metadata = json!({
            "id": "model-1",
            "name": "Model 1",
            "efforts": [],
            "default_effort": null,
            "fast": false,
            "thinking": false,
            "default": false,
            "tiers": []
        });

        let deserialized: crate::catalog::Model = serde_json::from_value(json_without_metadata)
            .expect("deserialization backward compatible");
        assert_eq!(deserialized.id, "model-1");
        assert!(deserialized.metadata.is_none());
    }

    #[test]
    fn test_pricing_status_preserved_and_unknown_not_labeled_free() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let payload = json!({
            "id": "uncovered-model",
            "cost": {
                "input": 0.0,
                "output": 0.0,
                "cacheRead": 0.0,
                "cacheWrite": 0.0
            },
            "pricingStatus": "unknown"
        });
        let meta = parse_catalog_metadata(&payload, "OMP").expect("meta");
        assert_eq!(meta.pricing_status.as_deref(), Some("unknown"));
        assert!(meta.is_unknown_pricing());
        assert!(
            !meta.is_free_pricing(),
            "Unknown pricingStatus must not be treated as free"
        );

        let free_payload = json!({
            "id": "free-tier-model",
            "pricingStatus": "free"
        });
        let free_meta = parse_catalog_metadata(&free_payload, "OMP").expect("meta");
        assert_eq!(free_meta.pricing_status.as_deref(), Some("free"));
        assert!(free_meta.is_free_pricing());
    }

    #[test]
    fn test_ttft_and_generation_vs_end_to_end_speed() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        clear_performance_observations();
        let profile = Profile {
            id: "ttft-test-account".into(),
            root: None,
        };

        // Whole-turn time may include tools: TTFT cannot establish pure generation speed.
        record_local_performance_with_ttft(
            Kind::Omp,
            "anthropic/claude-3-5-sonnet",
            &profile,
            100,
            Duration::from_millis(2500),
            Some(Duration::from_millis(500)),
        );

        let speed =
            measured_speed_for(Kind::Omp, "anthropic/claude-3-5-sonnet", &profile).expect("speed");
        assert_eq!(speed.sample_count, 1);
        assert_eq!(speed.average_ttft_millis, Some(500));
        assert!(
            (speed.tokens_per_second - 40.0).abs() < 0.01,
            "end to end speed"
        );
        assert!(speed.generation_tokens_per_second.is_none());
    }

    #[test]
    fn test_explicit_file_persistence_and_account_isolation() {
        let _state = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        clear_performance_observations();
        let profile_a = Profile {
            id: "persist-account-a".into(),
            root: None,
        };
        let profile_b = Profile {
            id: "persist-account-b".into(),
            root: None,
        };

        record_local_performance_with_ttft(
            Kind::Omp,
            "openai/gpt-4o",
            &profile_a,
            200,
            Duration::from_secs(2),
            Some(Duration::from_millis(200)),
        );

        let temp_dir = tempfile::tempdir().unwrap();
        let store_path = temp_dir.path().join("sub").join("performance.json");

        persist_observations_to_path(&store_path).expect("persisted");
        assert!(store_path.exists());

        clear_performance_observations();
        assert!(measured_speed_for(Kind::Omp, "openai/gpt-4o", &profile_a).is_none());

        let loaded_count = hydrate_observations_from_path(&store_path).expect("hydrated");
        assert_eq!(loaded_count, 1);

        let speed_a = measured_speed_for(Kind::Omp, "openai/gpt-4o", &profile_a).expect("speed a");
        assert_eq!(speed_a.total_tokens, 200);
        assert_eq!(speed_a.average_ttft_millis, Some(200));

        // Profile B remains isolated
        assert!(measured_speed_for(Kind::Omp, "openai/gpt-4o", &profile_b).is_none());
    }
}
