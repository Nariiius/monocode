//! Public, credential-free model facts. This cache supplements the picker; it
//! never changes the launch catalogue, account configuration or stored receipts.
use super::{insights::*, Model};
mod omp;
use crate::provider::Kind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const MODELS_DEV_URL: &str = "https://models.dev/catalog.json";
const MAX_BYTES: u64 = 24 * 1024 * 1024;
/// Public prices and context sizes change often, so a cache older than this is
/// refreshed in the background.
const TTL: i64 = 6 * 60 * 60;
const RETRY: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OnlineCatalog {
    version: u32,
    pub fetched_at: i64,
    models: HashMap<String, ModelMetadata>,
    routes: HashMap<String, Route>,
    #[serde(default)]
    aliases: HashMap<String, HashSet<String>>,
    #[serde(default)]
    metrics: HashMap<String, Vec<BenchmarkScore>>,
    #[serde(default)]
    pub metrics_fetched_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Route {
    canonical: Option<String>,
    metadata: ModelMetadata,
    tiered: bool,
}

/// All online prices are published API references, including when a harness
/// uses a subscription or a different host for the same underlying model.
#[derive(Clone, Debug)]
pub struct OnlineMatch {
    pub canonical_id: String,
    pub route: Option<String>,
    pub metadata: ModelMetadata,
    pub tiered: bool,
    pub online_pricing: bool,
    pub fetched_at: i64,
    pub facts: bool,
    pub metrics_fetched_at: Option<i64>,
}

#[derive(Default)]
struct State {
    catalog: Option<Arc<OnlineCatalog>>,
    last_attempt: Option<Instant>,
}
fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

/// Memory only; safe for a render/input handler. Network/file I/O is confined
/// to load_cached and refresh, which must run on a background executor.
pub fn cached() -> Option<Arc<OnlineCatalog>> {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .catalog
        .clone()
}

fn bounded_read(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Public model catalogue exceeded the size limit".into());
    }
    Ok(bytes)
}

pub fn load_cached(path: &Path) -> Result<Option<Arc<OnlineCatalog>>, String> {
    if let Some(catalog) = cached() {
        return Ok(Some(catalog));
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let catalog = decode_cache(&bounded_read(file)?)?;
    let catalog = Arc::new(catalog);
    state().lock().unwrap_or_else(|e| e.into_inner()).catalog = Some(catalog.clone());
    Ok(Some(catalog))
}

fn decode_cache(bytes: &[u8]) -> Result<OnlineCatalog, String> {
    let catalog: OnlineCatalog = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if catalog.version != 1
        || (catalog.models.is_empty() && catalog.metrics.is_empty())
        || (catalog.fetched_at <= 0 && catalog.metrics_fetched_at <= 0)
    {
        return Err("Invalid public model cache".into());
    }
    Ok(catalog)
}

fn save(path: &Path, catalog: &OnlineCatalog) -> Result<(), String> {
    let parent = path.parent().ok_or("Public model cache has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, catalog).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

fn fetch(url: &str) -> Result<Value, String> {
    let response = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .get(url)
        .set(
            "User-Agent",
            "Monocode/0.16 (+https://github.com/hardbeat920/monocode)",
        )
        .set("Accept", "application/json")
        .call()
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&bounded_read(response.into_reader())?).map_err(|e| e.to_string())
}

pub struct RefreshResult {
    pub catalog: Option<Arc<OnlineCatalog>>,
    pub error: Option<String>,
}

/// One refresh across concurrent pickers, a 24h persistent cache and a 5m
/// failure backoff. A failed fetch never discards the last valid snapshot.
pub fn refresh(path: &Path, force: bool) -> RefreshResult {
    static REFRESH: Mutex<()> = Mutex::new(());
    let Ok(_refresh) = REFRESH.try_lock() else {
        return RefreshResult {
            catalog: cached(),
            error: None,
        };
    };
    let now = chrono::Utc::now().timestamp();
    {
        let mut state = state().lock().unwrap_or_else(|e| e.into_inner());
        if !force
            && (state.catalog.as_ref().is_some_and(|c| c.is_fresh(now))
                || state.last_attempt.is_some_and(|at| at.elapsed() < RETRY))
        {
            return RefreshResult {
                catalog: state.catalog.clone(),
                error: None,
            };
        }
        state.last_attempt = Some(Instant::now());
    }
    let previous = cached();
    let facts_due = force || previous.as_ref().is_none_or(|c| !fresh(c.fetched_at, now));
    let metrics_due = force
        || previous
            .as_ref()
            .is_none_or(|c| !fresh(c.metrics_fetched_at, now));
    let (facts, metrics) = std::thread::scope(|scope| {
        let facts = scope.spawn(|| {
            facts_due.then(|| fetch(MODELS_DEV_URL).and_then(|v| parse_models_dev(&v, now)))
        });
        let metrics =
            scope.spawn(|| metrics_due.then(|| fetch(omp::URL).and_then(|v| omp::parse(&v))));
        (
            facts
                .join()
                .unwrap_or(Some(Err("Model facts worker failed".into()))),
            metrics
                .join()
                .unwrap_or(Some(Err("Model metrics worker failed".into()))),
        )
    });
    let (catalog, mut errors) = update_sources(previous.as_deref(), facts, metrics, now);
    let catalog = catalog.map(|catalog| {
        if let Err(e) = save(path, &catalog) {
            errors.push(format!("Model cache could not be saved: {e}"));
        }
        let catalog = Arc::new(catalog);
        state().lock().unwrap_or_else(|e| e.into_inner()).catalog = Some(catalog.clone());
        catalog
    });
    RefreshResult {
        catalog,
        error: (!errors.is_empty()).then(|| errors.join("\n")),
    }
}

fn fresh(at: i64, now: i64) -> bool {
    at > 0 && (0..TTL).contains(&now.saturating_sub(at))
}

type Metrics = HashMap<String, Vec<BenchmarkScore>>;
fn update_sources(
    previous: Option<&OnlineCatalog>,
    facts: Option<Result<OnlineCatalog, String>>,
    metrics: Option<Result<Metrics, String>>,
    now: i64,
) -> (Option<OnlineCatalog>, Vec<String>) {
    let mut catalog = previous.cloned().unwrap_or_else(|| OnlineCatalog {
        version: 1,
        ..Default::default()
    });
    let mut errors = Vec::new();
    match facts {
        Some(Ok(facts)) => {
            catalog.models = facts.models;
            catalog.routes = facts.routes;
            catalog.aliases = facts.aliases;
            catalog.fetched_at = now;
        }
        Some(Err(e)) => errors.push(format!("models.dev: {e}")),
        None => {}
    }
    match metrics {
        Some(Ok(metrics)) => {
            catalog.metrics = metrics;
            catalog.metrics_fetched_at = now;
        }
        Some(Err(e)) => errors.push(format!("OMP public catalogue: {e}")),
        None => {}
    }
    let available = !catalog.models.is_empty() || !catalog.metrics.is_empty();
    (available.then_some(catalog), errors)
}

impl OnlineCatalog {
    pub fn is_fresh(&self, now: i64) -> bool {
        fresh(self.fetched_at, now) && fresh(self.metrics_fetched_at, now)
    }

    pub fn model_count(&self) -> usize {
        self.models.len()
    }
    pub fn metrics_count(&self) -> usize {
        self.metrics.len()
    }

    /// Exact provider route first, then an exact canonical ID or an alias
    /// explicitly supplied by the public catalogue. Never fuzzy-match names,
    /// strip dates/reasoning suffixes, or resolve a moving alias ourselves.
    pub fn resolve(&self, kind: Kind, model: &Model) -> Option<OnlineMatch> {
        let id = model.alias_target.as_deref().unwrap_or(&model.id);
        let id = if kind == Kind::Antigravity {
            price_base(id).unwrap_or(id)
        } else {
            id
        };
        if matches!(id, "default" | "auto" | "sonnet" | "opus" | "haiku") {
            return None;
        }
        let native_provider = match kind {
            Kind::Codex => Some("openai-codex"),
            Kind::Claude => Some("anthropic"),
            Kind::Cursor => Some("cursor"),
            Kind::Grok => Some("xai"),
            Kind::Antigravity => Some("google-antigravity"),
            _ => None,
        };
        let implicit = native_provider.map(|provider| format!("{provider}/{id}"));
        let metrics = self.metrics.get_key_value(id).or_else(|| {
            implicit
                .as_ref()
                .and_then(|key| self.metrics.get_key_value(key))
        });
        let facts = self.resolve_facts(kind, id);
        let has_facts = facts.is_some();
        let (canonical, route, tiered, mut metadata) = match facts {
            Some(facts) => facts,
            None => (metrics?.0.clone(), None, false, ModelMetadata::default()),
        };
        if let Some((_, scores)) = metrics {
            // An installed harness's optional int/tps wins. Never borrow the
            // throughput of a different host just because its model is similar.
            let native_scores = model
                .metadata
                .as_ref()
                .map(|m| m.benchmarks.as_slice())
                .unwrap_or_default();
            let mut reported: Vec<_> = scores
                .iter()
                .filter(|score| {
                    !native_scores
                        .iter()
                        .any(|s| s.metric.eq_ignore_ascii_case(&score.metric))
                })
                .cloned()
                .collect();
            reported.append(&mut metadata.benchmarks);
            metadata.benchmarks = reported;
        }
        // An open-weight model has no lab price. Show what hosts typically charge.
        if metadata
            .pricing
            .as_ref()
            .is_none_or(|p| p.input.is_none() && p.output.is_none())
        {
            if let Some(hosted) = self.hosted_reference(&canonical) {
                metadata.pricing = Some(hosted);
            }
        }
        let native = model.metadata.as_ref();
        let online_pricing = metadata.pricing.is_some() && needs_pricing(native);
        if online_pricing {
            if let Some(pricing) = &mut metadata.pricing {
                if pricing.source.is_none() {
                    let route_label = route.as_deref().unwrap_or(&canonical);
                    pricing.source = Some(format!("models.dev API reference ({route_label})"));
                }
            }
        }
        metadata = merge(native, &metadata);
        Some(OnlineMatch {
            canonical_id: canonical,
            route,
            metadata,
            tiered,
            online_pricing,
            fetched_at: self.fetched_at,
            facts: has_facts,
            metrics_fetched_at: metrics.map(|_| self.metrics_fetched_at),
        })
    }

    /// Published API reference rate for a model id as reported in a usage
    /// receipt, whatever host, proxy or subscription served it. Used for
    /// API-equivalent cost, so the lab's list price wins over a reseller's
    /// route price, and `-free`/`:free` variants are priced as the paid model.
    /// Missing cache rates default to the input rate, the usual billing when a
    /// provider publishes no separate cache price.
    pub fn api_pricing(&self, model: &str, model_id: Option<&str>) -> Option<ModelPricing> {
        [Some(model), model_id]
            .into_iter()
            .flatten()
            .find_map(|id| self.api_pricing_for(id))
    }

    fn api_pricing_for(&self, id: &str) -> Option<ModelPricing> {
        let paid = |id: &str| {
            id.strip_suffix(":free")
                .or_else(|| id.strip_suffix("-free"))
                .unwrap_or(id)
                .to_owned()
        };
        // The exact id wins. Only when it is unknown do we price the base model
        // behind a harness's effort or thinking decoration.
        let mut candidates = vec![id.to_owned(), paid(id)];
        let (prefix, last) = match id.rsplit_once('/') {
            Some((prefix, last)) => (Some(prefix), last),
            None => (None, id),
        };
        if let Some(base) = price_base(last) {
            candidates.push(match prefix {
                Some(prefix) => format!("{prefix}/{base}"),
                None => base.to_owned(),
            });
            candidates.push(base.to_owned());
        }
        candidates
            .iter()
            .find_map(|candidate| self.reference_pricing(candidate))
            .map(|mut pricing| {
                pricing.cache_read = pricing.cache_read.or(pricing.input);
                pricing.cache_write = pricing.cache_write.or(pricing.input);
                pricing
            })
    }

    /// The typical hosted API price of an open-weight model whose lab sells no
    /// API of its own: the median input and output rate across the hosts that
    /// list it. A single cheap or expensive host does not set the price.
    fn hosted_reference(&self, canonical: &str) -> Option<ModelPricing> {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for route in self.routes.values() {
            if route.canonical.as_deref() != Some(canonical) {
                continue;
            }
            let Some(pricing) = &route.metadata.pricing else {
                continue;
            };
            if let (Some(input), Some(output)) = (pricing.input, pricing.output) {
                if input > 0. || output > 0. {
                    inputs.push(input);
                    outputs.push(output);
                }
            }
        }
        let median = |values: &mut Vec<f64>| {
            values.sort_by(|a, b| a.total_cmp(b));
            let mid = values.len() / 2;
            if values.len() % 2 == 1 {
                values[mid]
            } else {
                (values[mid - 1] + values[mid]) / 2.
            }
        };
        if inputs.is_empty() {
            return None;
        }
        let hosts = inputs.len();
        Some(ModelPricing {
            input: Some(median(&mut inputs)),
            output: Some(median(&mut outputs)),
            cache_read: None,
            cache_write: None,
            source: Some(format!("median of {hosts} hosted API routes (models.dev)")),
        })
    }

    fn reference_pricing(&self, id: &str) -> Option<ModelPricing> {
        let usable = |pricing: &Option<ModelPricing>| {
            pricing
                .clone()
                .filter(|p| p.input.is_some() && p.output.is_some())
                .filter(|p| p.input != Some(0.) || p.output != Some(0.))
        };
        let route = self.routes.get(id);
        let base = id.rsplit('/').next().unwrap_or(id);
        let canonical = route
            .and_then(|r| r.canonical.clone())
            .or_else(|| {
                id.strip_prefix("openai-codex/")
                    .map(|s| format!("openai/{s}"))
            })
            .filter(|c| self.routes.contains_key(c) || self.models.contains_key(c))
            .or_else(|| {
                (self.routes.contains_key(id) || self.models.contains_key(id))
                    .then(|| id.to_owned())
            })
            .or_else(|| {
                // A lab id is `lab/name`; the harness may add any host prefix.
                let aliases = self.aliases.get(base)?;
                let exact: Vec<_> = aliases
                    .iter()
                    .filter(|c| c.rsplit('/').next() == Some(base))
                    .collect();
                match (exact.len(), aliases.len()) {
                    (1, _) => Some(exact[0].clone()),
                    (0, 1) => aliases.iter().next().cloned(),
                    _ => None,
                }
            });
        canonical
            .as_ref()
            .and_then(|c| {
                usable(&self.routes.get(c).and_then(|r| r.metadata.pricing.clone()))
                    .or_else(|| usable(&self.models.get(c).and_then(|m| m.pricing.clone())))
            })
            .or_else(|| usable(&route.and_then(|r| r.metadata.pricing.clone())))
            .or_else(|| canonical.as_deref().and_then(|c| self.hosted_reference(c)))
    }

    fn unique_alias(&self, id: &str) -> Option<String> {
        let candidates = self.aliases.get(id)?;
        (candidates.len() == 1).then(|| candidates.iter().next().unwrap().clone())
    }

    fn resolve_facts(
        &self,
        kind: Kind,
        id: &str,
    ) -> Option<(String, Option<String>, bool, ModelMetadata)> {
        let provider = match kind {
            Kind::Codex => Some("openai"),
            Kind::Claude => Some("anthropic"),
            Kind::Grok => Some("xai"),
            _ => None,
        };
        let route_key = provider.map(|p| format!("{p}/{id}"));
        let exact_route = self.routes.get_key_value(id).or_else(|| {
            route_key
                .as_ref()
                .and_then(|key| self.routes.get_key_value(key))
        });
        let resolved = if let Some((key, route)) = exact_route {
            let canonical = route.canonical.clone().unwrap_or_else(|| key.clone());
            let lab = self.models.get(&canonical).cloned().unwrap_or_default();
            (
                canonical,
                Some(key.clone()),
                route.tiered,
                merge(Some(&route.metadata), &lab),
            )
        } else {
            // These are OMP's explicit host selectors. They identify the lab
            // model, but do not imply that the host charges the lab's prices.
            let canonical = id
                .strip_prefix("google-antigravity/")
                .and_then(|s| self.unique_alias(s))
                .or_else(|| {
                    id.strip_prefix("openai-codex/")
                        .map(|s| format!("openai/{s}"))
                })
                .or_else(|| self.models.contains_key(id).then(|| id.to_owned()))
                .or_else(|| {
                    route_key
                        .as_ref()
                        .filter(|key| self.models.contains_key(*key))
                        .cloned()
                })
                .or_else(|| {
                    if id.contains('/') {
                        return None;
                    }
                    self.unique_alias(id)
                })?;
            let mut metadata = self.models.get(&canonical)?.clone();
            let lab_route = self.routes.get(&canonical);
            if let Some(lab_route) = lab_route {
                metadata = merge(Some(&lab_route.metadata), &metadata);
            }
            (
                canonical,
                None,
                lab_route.is_some_and(|r| r.tiered),
                metadata,
            )
        };
        Some(resolved)
    }
}

fn needs_pricing(metadata: Option<&ModelMetadata>) -> bool {
    metadata.is_none_or(|m| {
        !m.is_free_pricing()
            && (m.is_unknown_pricing()
                || m.pricing.as_ref().is_none_or(|p| {
                    p.input.is_none()
                        && p.output.is_none()
                        && p.cache_read.is_none()
                        && p.cache_write.is_none()
                }))
    })
}

fn merge(native: Option<&ModelMetadata>, supplemental: &ModelMetadata) -> ModelMetadata {
    let mut merged = native.cloned().unwrap_or_default();
    if needs_pricing(native) && supplemental.pricing.is_some() {
        merged.pricing = supplemental.pricing.clone();
        merged.pricing_status = supplemental.pricing_status.clone();
    }
    if let Some(limits) = &supplemental.limits {
        let target = merged.limits.get_or_insert_with(Default::default);
        target.context = target.context.filter(|n| *n > 0).or(limits.context);
        target.output = target.output.filter(|n| *n > 0).or(limits.output);
    }
    if merged.capabilities.is_none() {
        merged.capabilities = supplemental.capabilities.clone();
    }
    for score in &supplemental.benchmarks {
        if !merged.benchmarks.iter().any(|s| {
            s.metric == score.metric && s.source == score.source && s.method == score.method
        }) {
            merged.benchmarks.push(score.clone());
        }
    }
    merged
}

fn source_metadata(row: &Value) -> ModelMetadata {
    let mut normalized = row.clone();
    if let Some(object) = normalized.as_object_mut() {
        if row["limit"].is_object() {
            object.insert("limits".into(), row["limit"].clone());
        }
        object.insert("input".into(), row["modalities"]["input"].clone());
        object.insert(
            "capabilities".into(),
            serde_json::json!({
                "tools": row["tool_call"] == true, "reasoning": row["reasoning"] == true,
            }),
        );
        object.remove("benchmarks");
    }
    let mut metadata = parse_catalog_metadata(&normalized, "models.dev").unwrap_or_default();
    if let Some(limits) = &mut metadata.limits {
        limits.context = limits.context.filter(|n| *n > 0);
        limits.output = limits.output.filter(|n| *n > 0);
    }
    metadata.benchmarks = row["benchmarks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            let name = b["name"].as_str()?.trim();
            let source = b["source"].as_str()?;
            let url = url::Url::parse(source).ok()?;
            if name.is_empty() || !matches!(url.scheme(), "https" | "http") {
                return None;
            }
            let score = b["score"].as_f64().filter(|n| n.is_finite() && *n >= 0.)?;
            let version = b["version"]
                .as_str()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            let method = ["metric", "harness", "variant", "dataset"]
                .into_iter()
                .filter_map(|key| b[key].as_str().map(|v| format!("{key}: {v}")))
                .collect::<Vec<_>>()
                .join("; ");
            Some(BenchmarkScore {
                metric: format!("{name}{version}"),
                score,
                source: source.into(),
                date: b["date"].as_str().map(str::to_owned),
                method: (!method.is_empty()).then_some(method),
            })
        })
        .collect();
    metadata
}

/// The base model behind a harness's decoration of its id: Antigravity adds an
/// effort level (`gemini-4-hydrogen-high`, `gpt-oss-120b-medium`) or `-thinking`
/// (`claude-opus-4-6-thinking`). The price is the base model's.
pub(crate) fn price_base(id: &str) -> Option<&str> {
    let (base, suffix) = id.rsplit_once('-')?;
    let decorated = match suffix {
        "low" | "medium" | "high" | "xhigh" | "minimal" => {
            base.starts_with("gemini-") || base.starts_with("gpt-oss-")
        }
        "thinking" => base.starts_with("claude-") || base.starts_with("gemini-"),
        _ => false,
    };
    decorated.then_some(base)
}

pub fn parse_models_dev(value: &Value, fetched_at: i64) -> Result<OnlineCatalog, String> {
    let labs = value["models"]
        .as_object()
        .ok_or("Missing models.dev model facts")?;
    let providers = value["providers"]
        .as_object()
        .ok_or("Missing models.dev provider routes")?;
    let mut catalog = OnlineCatalog {
        version: 1,
        fetched_at,
        ..Default::default()
    };
    for (id, row) in labs {
        if id.contains('/') {
            catalog.models.insert(id.to_owned(), source_metadata(row));
        }
    }
    for (provider, rows) in providers {
        for (id, row) in rows["models"].as_object().into_iter().flatten() {
            let key = format!("{provider}/{id}");
            let canonical = row["canonical_model_id"]
                .as_str()
                .map(str::to_owned)
                .filter(|id| catalog.models.contains_key(id));
            if let Some(canonical) = &canonical {
                catalog
                    .aliases
                    .entry(id.to_owned())
                    .or_default()
                    .insert(canonical.clone());
            }
            let tiered = row["cost"]["tiers"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
                || row["cost"]["context_over_200k"].is_object();
            catalog.routes.insert(
                key,
                Route {
                    canonical,
                    metadata: source_metadata(row),
                    tiered,
                },
            );
        }
    }
    if catalog.models.is_empty() || catalog.routes.is_empty() {
        return Err("Public model catalogue was empty; retaining cached facts".into());
    }
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> OnlineCatalog {
        parse_models_dev(&json!({
            "models": {"google/gemini-example": {
                "limit":{"context":1000000,"output":64000}, "tool_call":true,
                "modalities":{"input":["text","image"]},
                "benchmarks":[{"name":"Terminal-Bench","version":"2.1","score":70.1,"metric":"pass@1","harness":"test-agent","variant":"high","source":"https://example.com/eval","date":"2026-11-03"}]
            }},
            "providers": {"google":{"models":{"gemini-example": {
                "canonical_model_id":"google/gemini-example",
                "cost":{"input":0.5,"output":3.0,"cache_read":0.05,"tiers":[{}]},
                "limit":{"context":1000000}, "tool_call":true,"modalities":{"input":["image"]}
            }}}, "github-copilot":{"models":{"gemini-example": {
                "canonical_model_id":"google/gemini-example", "cost":{"input":9,"output":10}
            }}}}
        }), 1000).unwrap()
    }
    #[test]
    fn api_reference_uses_lab_price_for_resellers_and_free_variants() {
        let catalog = fixture();
        let lab = catalog.api_pricing("google/gemini-example", None).unwrap();
        assert_eq!(lab.input, Some(0.5));
        assert_eq!(lab.cache_read, Some(0.05));
        assert_eq!(lab.cache_write, Some(0.5));
        assert_eq!(
            catalog.api_pricing("github-copilot/gemini-example", None),
            Some(lab.clone())
        );
        assert_eq!(catalog.api_pricing("gemini-example-free", None), Some(lab));
        assert!(catalog.api_pricing("unidentified-model", None).is_none());
    }

    fn model(id: &str) -> Model {
        super::super::model(id, id)
    }

    fn open_weight_fixture() -> OnlineCatalog {
        parse_models_dev(&json!({
            "models": {
                "openai/gpt-oss-120b": {"limit":{"context":131072,"output":32768}},
                "google/gemini-4-hydrogen": {"limit":{"context":1000000,"output":64000}},
                "anthropic/claude-opus-4-6": {"limit":{"context":200000,"output":32000}}
            },
            "providers": {
                "google": {"models":{"gemini-4-hydrogen":{
                    "canonical_model_id":"google/gemini-4-hydrogen","cost":{"input":1.5,"output":7.5}}}},
                "anthropic": {"models":{"claude-opus-4-6":{
                    "canonical_model_id":"anthropic/claude-opus-4-6","cost":{"input":5,"output":25,"cache_read":0.5}}}},
                "host-a": {"models":{"gpt-oss-120b":{"canonical_model_id":"openai/gpt-oss-120b","cost":{"input":0.1,"output":0.5}}}},
                "host-b": {"models":{"gpt-oss-120b":{"canonical_model_id":"openai/gpt-oss-120b","cost":{"input":0.15,"output":0.6}}}},
                "host-c": {"models":{"gpt-oss-120b":{"canonical_model_id":"openai/gpt-oss-120b","cost":{"input":0.9,"output":2.0}}}}
            }
        }), 1000).unwrap()
    }

    #[test]
    fn effort_and_thinking_decorations_are_priced_as_their_base_model() {
        let catalog = open_weight_fixture();
        let price = |id: &str| catalog.api_pricing(id, None).map(|p| (p.input, p.output));
        assert_eq!(
            price("gemini-4-hydrogen-high"),
            Some((Some(1.5), Some(7.5)))
        );
        assert_eq!(price("gemini-4-hydrogen-xhigh"), price("gemini-4-hydrogen"));
        assert_eq!(
            price("claude-opus-4-6-thinking"),
            Some((Some(5.), Some(25.)))
        );
        assert_eq!(
            price("google-antigravity/claude-opus-4-6-thinking"),
            Some((Some(5.), Some(25.)))
        );
        // Not every dash-suffix is a decoration.
        assert_eq!(price("claude-opus-4-6-fast"), None);
        assert_eq!(
            price_base("gemini-4-hydrogen-high"),
            Some("gemini-4-hydrogen")
        );
        assert_eq!(price_base("gpt-oss-120b-medium"), Some("gpt-oss-120b"));
        assert_eq!(price_base("some-model-high"), None);
    }

    #[test]
    fn open_weight_models_use_the_median_hosted_price() {
        let catalog = open_weight_fixture();
        let medium = catalog.api_pricing("gpt-oss-120b-medium", None).unwrap();
        assert_eq!((medium.input, medium.output), (Some(0.15), Some(0.6)));
        assert!(medium.source.unwrap().contains("median of 3"));
        let picker = catalog
            .resolve(Kind::Antigravity, &model("gpt-oss-120b-medium"))
            .unwrap();
        assert!(picker.online_pricing);
        assert_eq!(picker.metadata.pricing.unwrap().input, Some(0.15));
        let opus = catalog
            .resolve(Kind::Antigravity, &model("claude-opus-4-6-thinking"))
            .unwrap();
        assert_eq!(opus.metadata.pricing.unwrap().input, Some(5.));
    }

    #[test]
    fn exact_route_and_canonical_mapping_preserve_prices_and_evaluation_conditions() {
        let c = fixture();
        let r = c
            .resolve(Kind::Omp, &model("github-copilot/gemini-example"))
            .unwrap();
        assert_eq!(r.metadata.pricing.unwrap().input, Some(9.));
        assert_eq!(r.canonical_id, "google/gemini-example");
        assert_eq!(r.metadata.benchmarks[0].metric, "Terminal-Bench 2.1");
        assert!(r.metadata.benchmarks[0]
            .method
            .as_ref()
            .unwrap()
            .contains("variant: high"));
        assert_eq!(r.metadata.benchmarks[0].source, "https://example.com/eval");
    }

    #[test]
    fn antigravity_reference_is_not_claimed_as_host_pricing() {
        let r = fixture()
            .resolve(Kind::Omp, &model("google-antigravity/gemini-example"))
            .unwrap();
        assert!(r.route.is_none());
        assert!(r.online_pricing && r.tiered);
        assert_eq!(r.metadata.pricing.unwrap().input, Some(0.5));
        let caps = r.metadata.capabilities.unwrap();
        assert!(caps.tools && caps.vision);
    }

    #[test]
    fn native_facts_are_authoritative_and_unknown_pricing_can_be_supplemented() {
        let mut m = model("google/gemini-example");
        m.metadata = Some(ModelMetadata {
            pricing: Some(ModelPricing {
                input: Some(7.),
                ..Default::default()
            }),
            limits: Some(ModelLimits {
                context: Some(123),
                output: None,
            }),
            ..Default::default()
        });
        let r = fixture().resolve(Kind::Pi, &m).unwrap();
        assert!(!r.online_pricing);
        assert_eq!(r.metadata.pricing.unwrap().input, Some(7.));
        assert_eq!(
            r.metadata.limits.unwrap(),
            ModelLimits {
                context: Some(123),
                output: Some(64000)
            }
        );
        m.metadata.as_mut().unwrap().pricing_status = Some("unknown".into());
        let r = fixture().resolve(Kind::Pi, &m).unwrap();
        assert!(r.online_pricing);
        assert!(!r.metadata.is_unknown_pricing());
        m.metadata.as_mut().unwrap().pricing = None;
        m.metadata.as_mut().unwrap().pricing_status = Some("free".into());
        let r = fixture().resolve(Kind::Pi, &m).unwrap();
        assert!(!r.online_pricing);
        assert!(r.metadata.is_free_pricing());
    }

    #[test]
    fn moving_custom_similar_and_ambiguous_ids_are_not_guessed() {
        let c = fixture();
        for id in [
            "default",
            "sonnet",
            "custom/gemini-example",
            "gemini-example-preview",
            "gemini-example-20261103",
            "google/GEMINI-EXAMPLE",
        ] {
            assert!(c.resolve(Kind::Omp, &model(id)).is_none(), "{id}");
        }
        let mut c = c;
        c.aliases
            .get_mut("gemini-example")
            .unwrap()
            .insert("other/gemini-example".into());
        assert!(c.resolve(Kind::Omp, &model("gemini-example")).is_none());
        let mut alias = model("default");
        alias.alias_target = Some("google/gemini-example".into());
        assert!(c.resolve(Kind::Omp, &alias).is_some());
    }

    #[test]
    fn cache_roundtrip_is_atomic_and_stale_facts_remain_available() {
        let c = fixture();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/models.json");
        save(&path, &c).unwrap();
        let loaded = decode_cache(&std::fs::read(path).unwrap()).unwrap();
        assert!(fresh(loaded.fetched_at, 1100));
        assert!(!loaded.is_fresh(1100)); // OMP still needs its first refresh.
        assert!(!loaded.is_fresh(1000 + TTL));
        assert!(!loaded.is_fresh(999));
        assert!(loaded
            .resolve(Kind::Omp, &model("google/gemini-example"))
            .is_some());
        assert!(decode_cache(b"{}").is_err());
        assert!(parse_models_dev(&json!({"models":{},"providers":{}}), 1000).is_err());
    }

    #[test]
    fn invalid_scores_sources_and_zero_limits_are_omitted() {
        let m = source_metadata(&json!({"limit":{"context":0},"benchmarks":[
            {"name":"bad","score":-1,"source":"https://example.com"},
            {"name":"bad","score":20,"source":"javascript:alert(1)"},
            {"name":"missing source","score":20},
            {"name":"zero is valid","score":0,"source":"https://example.com"}
        ]}));
        assert!(m.limits.unwrap().context.is_none());
        assert_eq!(m.benchmarks.len(), 1);
        assert_eq!(m.benchmarks[0].score, 0.);
    }

    #[test]
    fn independent_source_failures_keep_old_data_and_only_advance_successful_timestamps() {
        let c = fixture();
        let score = BenchmarkScore {
            metric: "Intelligence".into(),
            score: 50.,
            source: "test".into(),
            date: None,
            method: None,
        };
        let metrics = HashMap::from([("google/gemini-example".into(), vec![score])]);
        let (updated, errors) = update_sources(
            Some(&c),
            Some(Err("offline".into())),
            Some(Ok(metrics)),
            2000,
        );
        let updated = updated.unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(updated.fetched_at, 1000);
        assert_eq!(updated.metrics_fetched_at, 2000);
        assert_eq!(updated.model_count(), c.model_count());
        let (kept, _) = update_sources(Some(&updated), None, Some(Err("timeout".into())), 3000);
        assert_eq!(kept.unwrap().metrics_fetched_at, 2000);
        let (empty, errors) = update_sources(
            None,
            Some(Err("offline".into())),
            Some(Err("offline".into())),
            3000,
        );
        assert!(empty.is_none());
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn registry_metrics_are_exact_host_only_and_native_metrics_take_precedence() {
        let mut c = fixture();
        let score = |n| BenchmarkScore {
            metric: "Intelligence".into(),
            score: n,
            source: "OMP test".into(),
            date: None,
            method: None,
        };
        c.metrics
            .insert("cursor/gemini-example".into(), vec![score(60.)]);
        c.metrics
            .insert("google-antigravity/gemini-example".into(), vec![score(40.)]);
        let cursor = c.resolve(Kind::Cursor, &model("gemini-example")).unwrap();
        assert_eq!(cursor.metadata.benchmarks[0].score, 60.);
        let omp = c
            .resolve(Kind::Omp, &model("google-antigravity/gemini-example"))
            .unwrap();
        assert_eq!(omp.metadata.benchmarks[0].score, 40.);
        let other = c
            .resolve(Kind::Pi, &model("google/gemini-example"))
            .unwrap();
        assert!(!other
            .metadata
            .benchmarks
            .iter()
            .any(|s| s.metric == "Intelligence"));
        let mut m = model("google-antigravity/gemini-example");
        m.metadata = Some(ModelMetadata {
            benchmarks: vec![score(45.)],
            ..Default::default()
        });
        let native = c.resolve(Kind::Omp, &m).unwrap();
        assert_eq!(
            native
                .metadata
                .benchmarks
                .iter()
                .filter(|s| s.metric == "Intelligence")
                .count(),
            1
        );
        assert_eq!(native.metadata.benchmarks[0].score, 45.);
    }

    #[test]
    fn metrics_only_cache_can_supply_models_missing_from_models_dev() {
        let score = BenchmarkScore {
            metric: "Intelligence".into(),
            score: 10.,
            source: "test".into(),
            date: None,
            method: None,
        };
        let c = OnlineCatalog {
            version: 1,
            metrics_fetched_at: 1000,
            metrics: HashMap::from([("private-host/new-model".into(), vec![score])]),
            ..Default::default()
        };
        let reloaded = decode_cache(&serde_json::to_vec(&c).unwrap()).unwrap();
        let m = reloaded
            .resolve(Kind::Omp, &model("private-host/new-model"))
            .unwrap();
        assert!(!m.facts);
        assert!(m.metadata.pricing.is_none());
        assert_eq!(m.metadata.benchmarks[0].score, 10.);
    }

    #[test]
    #[ignore = "Explicit, credential-free live public catalogue smoke"]
    fn live_public_catalogue_smoke() {
        let tmp = tempfile::tempdir().unwrap();
        let result = refresh(&tmp.path().join("models.json"), true);
        assert!(result.error.is_none(), "{:?}", result.error);
        let c = result.catalog.unwrap();
        assert!(c.model_count() > 100);
        assert!(c.metrics_count() > 100);
        for (kind, id) in [
            (Kind::Codex, "gpt-6.1-sol"),
            (Kind::Claude, "claude-opus-5-5"),
            (Kind::Omp, "google-antigravity/gemini-3.8-flash"),
            (Kind::Cursor, "gemini-3.8-flash"),
        ] {
            let r = c.resolve(kind, &model(id)).unwrap();
            assert!(r
                .metadata
                .limits
                .as_ref()
                .is_some_and(|l| l.context.is_some()));
            assert!(r
                .metadata
                .benchmarks
                .iter()
                .any(|s| s.metric == "Intelligence"));
            eprintln!(
                "{} {id}: {} benchmarks, pricing={:?}",
                kind.id(),
                r.metadata.benchmarks.len(),
                r.metadata.pricing
            );
        }
        eprintln!(
            "{} model definitions / {} metric entries",
            c.model_count(),
            c.metrics_count()
        );
    }
}
