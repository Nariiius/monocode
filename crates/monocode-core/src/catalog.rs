//! The same live model catalogs the React model picker queries. No inference.
mod claude;
mod disk;
pub use disk::init_persistent_cache;
pub mod insights;
pub mod online;
pub mod probe;

use crate::{
    process,
    provider::{self, Kind},
};
pub use insights::{
    export_performance_observations, hydrate_observations_from_path, persist_observations_to_path,
    record_local_performance, record_local_performance_with_ttft, LocalPerformanceObservation,
    MeasuredSpeed, ModelCapabilities, ModelLimits, ModelPricing,
};
pub use probe::{
    check_model, check_model_with_cancel, parse_probe_json, run_probe_command, ModelCheckItem,
    ModelCheckResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::{mpsc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

const CATALOG_BYTES: usize = 16 * 1024 * 1024;

/// Installed providers and their project-specific catalogs on a remote host.
/// The host owns discovery, credentials, catalog caching, and model defaults.
pub struct RemoteCatalog {
    pub providers: Vec<Kind>,
    pub models: std::collections::HashMap<Kind, Vec<Model>>,
    pub errors: std::collections::HashMap<Kind, String>,
}

pub fn remote_catalog(cwd: &str) -> Result<RemoteCatalog, String> {
    let remote = crate::remote::parse_remote_path(cwd).ok_or("Invalid remote project")?;
    let connections = crate::remote::default_connections()?;
    let machine = connections.machine_for_environment(&remote.environment_id)?;
    let descriptor = connections.request(&machine.id, "environment.describe", json!({"supportedProviders":Kind::ALL.into_iter().map(|kind|kind.id()).collect::<Vec<_>>()}))?;
    let providers: Vec<Kind> = descriptor["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().and_then(Kind::parse))
        .collect();
    let projects = connections.request(&machine.id, "projects.list", json!({}))?;
    let projects = projects
        .as_array()
        .ok_or("Invalid remote projects response")?;
    let mut project = projects.iter().find(|project| {
        project["cwd"].as_str().is_some_and(|path| {
            crate::files::path_key(path) == crate::files::path_key(&remote.host_path)
        })
    });
    if project.is_none() {
        for candidate in projects {
            let listed = connections.request(
                &machine.id,
                "git.worktrees",
                json!({"projectId":candidate["id"]}),
            );
            if listed
                .ok()
                .as_ref()
                .and_then(|value| value["worktrees"].as_array())
                .is_some_and(|trees| {
                    trees.iter().any(|tree| {
                        tree["missing"] != true
                            && tree["path"].as_str().is_some_and(|path| {
                                crate::files::path_key(path)
                                    == crate::files::path_key(&remote.host_path)
                            })
                    })
                })
            {
                project = Some(candidate);
                break;
            }
        }
    }
    let project = project.ok_or("Remote project is unavailable")?;
    let response = connections.request(
        &machine.id,
        "models.list",
        json!({"projectId":project["id"]}),
    )?;
    remote_catalog_response(&response, providers)
}

pub fn remote_models(cwd: &str, provider: &str) -> Result<Vec<Model>, String> {
    let kind = Kind::parse(provider).ok_or("Unknown remote provider")?;
    let mut catalog = remote_catalog(cwd)?;
    if !catalog.providers.contains(&kind) {
        return Err(format!(
            "{} CLI is not installed on this machine",
            kind.label()
        ));
    }
    if let Some(error) = catalog.errors.remove(&kind) {
        return Err(error);
    }
    catalog
        .models
        .remove(&kind)
        .filter(|models| !models.is_empty())
        .ok_or_else(|| format!("{} returned an empty model catalog", kind.label()))
}

fn remote_catalog_response(value: &Value, providers: Vec<Kind>) -> Result<RemoteCatalog, String> {
    if !value["models"].is_object() || !value["errors"].is_object() {
        return Err("Invalid remote model catalog".into());
    }
    let mut models = std::collections::HashMap::new();
    let mut errors = std::collections::HashMap::new();
    for kind in &providers {
        if let Some(error) = value["errors"][kind.id()].as_str() {
            errors.insert(*kind, error.into());
        }
        if let Some(rows) = value["models"][kind.id()].as_array() {
            let mut seen = std::collections::HashSet::new();
            let entries = rows
                .iter()
                .filter_map(|row| {
                    let id = row["id"].as_str()?;
                    if row["hidden"] == true || !seen.insert(id) {
                        return None;
                    }
                    let mut model = model(id, row["name"].as_str().unwrap_or(id));
                    model.default = row["isDefault"] == true || rows.first() == Some(row);
                    for setting in row["settings"].as_array().into_iter().flatten() {
                        let Some(id) = setting["id"].as_str() else {
                            continue;
                        };
                        let choices: Vec<(String, String)> = setting["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|choice| {
                                let value = choice["value"].as_str()?;
                                Some((
                                    value.into(),
                                    choice["label"].as_str().unwrap_or(value).into(),
                                ))
                            })
                            .collect();
                        let current = setting["value"].as_str().unwrap_or("");
                        match id {
                            "effort" | "reasoningEffort" => {
                                model.efforts =
                                    choices.iter().map(|(value, _)| value.clone()).collect();
                                model.default_effort =
                                    (!current.is_empty()).then(|| current.into());
                            }
                            "serviceTier" => {
                                model.tiers = choices
                                    .into_iter()
                                    .filter(|(value, _)| value != "default")
                                    .collect()
                            }
                            "fast" => model.fast = true,
                            "thinking" if setting["kind"] == "toggle" => model.thinking = true,
                            _ if !choices.is_empty() => model.controls.push(ModelControl {
                                id: id.into(),
                                name: setting["label"].as_str().unwrap_or(id).into(),
                                current: current.into(),
                                choices,
                            }),
                            _ => {}
                        }
                    }
                    model.metadata = insights::parse_catalog_metadata(row, "Remote");
                    Some(model)
                })
                .collect();
            models.insert(*kind, entries);
        }
    }
    Ok(RemoteCatalog {
        providers,
        models,
        errors,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// Concrete id behind a moving provider alias, retained for comparisons.
    #[serde(default)]
    pub alias_target: Option<String>,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub fast: bool,
    pub thinking: bool,
    pub default: bool,
    pub tiers: Vec<(String, String)>,
    #[serde(default)]
    pub controls: Vec<ModelControl>,
    #[serde(default)]
    pub metadata: Option<insights::ModelMetadata>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelControl {
    pub id: String,
    pub name: String,
    pub current: String,
    pub choices: Vec<(String, String)>,
}
impl Model {
    /// Native control availability is separate from online descriptive facts.
    /// Old preferences must not become unsupported parameters on a new model.
    pub fn constrain_settings(&self, settings: &mut crate::agent::Settings) {
        if settings
            .effort
            .as_ref()
            .is_some_and(|value| !self.efforts.contains(value))
        {
            settings.effort = None;
        }
        settings.fast &= self.fast;
        if !self.thinking {
            settings.thinking = None;
        }
        if settings
            .service_tier
            .as_ref()
            .is_some_and(|value| !self.tiers.iter().any(|(id, _)| id == value))
        {
            settings.service_tier = None;
        }
        settings
            .model_settings
            .retain(|key, value| self.supports_setting(key, value));
    }
    pub fn supports_setting(&self, key: &str, value: &str) -> bool {
        if let Some(control) = self.controls.iter().find(|c| c.id == key) {
            return control.choices.iter().any(|(id, _)| id == value);
        }
        match key {
            "effort" | "reasoning" | "reasoningEffort" | "reasoning_effort" | "thinking_level"
            | "thought_level" | "variant" => self.efforts.iter().any(|e| e == value),
            "thinking" => {
                (self.thinking && matches!(value, "true" | "false"))
                    || self.efforts.iter().any(|e| e == value)
            }
            "fast" => self.fast && matches!(value, "true" | "false"),
            "serviceTier" => self.tiers.iter().any(|(id, _)| id == value),
            _ => false,
        }
    }
}
#[derive(Default)]
struct CatalogCache {
    entries: Vec<(Kind, crate::accounts::Profile, Vec<Model>, Instant)>,
    generation: std::collections::HashMap<(Kind, crate::accounts::Profile), u64>,
    persisted: std::collections::HashMap<String, (Vec<Model>, Instant)>,
    path: Option<std::path::PathBuf>,
    probes: std::collections::HashMap<(Kind, crate::accounts::Profile), std::sync::Arc<Mutex<()>>>,
}
fn cache() -> &'static Mutex<CatalogCache> {
    static CACHE: OnceLock<Mutex<CatalogCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}
/// Each Claude probe is a cold CLI start that may refresh the account's OAuth
/// token, so its catalog is kept until a CLI update or sign-in invalidates it.
fn fresh_for(kind: Kind) -> Duration {
    if kind == Kind::Claude {
        Duration::from_secs(6 * 60 * 60)
    } else {
        Duration::from_secs(300)
    }
}
/// A CLI update changes every account's catalog for that provider.
pub fn invalidate_all(kind: Kind) {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    // Bump fetches still in flight too, so none stores a pre-update catalog.
    let accounts: Vec<_> = cache
        .entries
        .iter()
        .map(|(k, profile, ..)| (*k, profile))
        .chain(cache.generation.keys().map(|(k, profile)| (*k, profile)))
        .chain(cache.probes.keys().map(|(k, profile)| (*k, profile)))
        .filter(|(k, _)| *k == kind)
        .map(|(_, profile)| profile.clone())
        .collect();
    for account in accounts {
        *cache.generation.entry((kind, account)).or_default() += 1;
    }
    cache.entries.retain(|(k, ..)| *k != kind);
    cache
        .persisted
        .retain(|key, _| !key.starts_with(&format!("{}:", kind.id())));
    drop(cache);
    disk::schedule_save();
}
pub fn invalidate(kind: Kind, account: &crate::accounts::Profile) {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    *cache.generation.entry((kind, account.clone())).or_default() += 1;
    cache
        .entries
        .retain(|(k, p, _, _)| *k != kind || p != account);
    cache.persisted.remove(&disk::key(kind, account));
    drop(cache);
    disk::schedule_save();
}
/// A model's catalog name from any account's cached catalog, without querying.
pub fn cached_name(kind: Kind, id: &str) -> Option<String> {
    let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entries
        .iter()
        .filter(|(k, ..)| *k == kind)
        .find_map(|(_, _, rows, _)| rows.iter().find(|m| m.id == id).map(|m| m.name.clone()))
}

/// Public model rates from loaded catalogs, without account credentials or I/O.
pub fn cached_api_rates() -> Vec<crate::usage_history::api_pricing::ApiRate> {
    let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entries
        .iter()
        .flat_map(|(kind, _, models, _)| {
            models.iter().filter_map(move |model| {
                let metadata = model.metadata.as_ref()?;
                if metadata.is_unknown_pricing() {
                    return None;
                }
                Some(crate::usage_history::api_pricing::ApiRate {
                    provider: kind.id().into(),
                    model: model.id.clone(),
                    pricing: metadata.pricing.clone()?,
                })
            })
        })
        .collect()
}
/// Account-scoped catalog for immediate display while a refresh runs.
pub fn cached_models_for(kind: Kind, account: &crate::accounts::Profile) -> Option<Vec<Model>> {
    let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entries
        .iter()
        .find(|(k, profile, _, _)| *k == kind && profile == account)
        .map(|(_, _, models, _)| models.clone())
        .or_else(|| {
            cache
                .persisted
                .get(&disk::key(kind, account))
                .map(|(models, _)| models.clone())
        })
}
pub fn models(kind: Kind) -> Result<Vec<Model>, String> {
    models_for(kind, &crate::accounts::Profile::default())
}
pub fn models_for(kind: Kind, account: &crate::accounts::Profile) -> Result<Vec<Model>, String> {
    let cache = cache();
    // One CLI discovery per provider/account, even if a conversation and multiple
    // pickers request it simultaneously. Other accounts/providers stay independent.
    let probe = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .probes
        .entry((kind, account.clone()))
        .or_default()
        .clone();
    let _probe = probe.lock().unwrap_or_else(|e| e.into_inner());
    let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, rows, _)) = guard.entries.iter().find(|(k, profile, _, at)| {
        *k == kind && profile == account && at.elapsed() < fresh_for(kind)
    }) {
        return Ok(rows.clone());
    }
    if let Some((models, at)) = guard.persisted.get(&disk::key(kind, account)) {
        if at.elapsed() < fresh_for(kind) {
            return Ok(models.clone());
        }
    }
    let generation = guard
        .generation
        .get(&(kind, account.clone()))
        .copied()
        .unwrap_or(0);
    drop(guard);
    if kind.is_web() {
        let mut web = model("web-default", kind.label());
        web.default = true;
        return Ok(vec![web]);
    }
    let value = if kind == Kind::Kiro {
        let raw = crate::accounts::login::cli_output(
            kind,
            &[
                "chat",
                "--list-models",
                "--format",
                "json",
                "--agent-engine=v3",
            ],
            account,
        )?;
        // The CLI already returned the complete catalog. Starting an ACP
        // session here used to delay every cold model list a second time.
        serde_json::from_str::<Value>(&raw).map_err(|_| "Kiro model list was not valid JSON")?
    } else if kind == Kind::Fx {
        cli_json(kind, &["models", "--json"])?
    } else if kind.is_acp() || kind.is_pi() {
        provider::catalog_for(kind, account.clone())?
    } else {
        query_provider(kind, "model/list", json!({"limit":100}), account)?
    };
    let rows = if kind == Kind::Codex {
        &value["result"]["data"]
    } else {
        &value["response"]["response"]["models"]
    };
    let mut models: Vec<_> = if kind == Kind::Fx {
        fx_models(&value)
    } else if kind == Kind::Devin {
        provider::devin::catalog_models(&value)
    } else if kind == Kind::Kiro {
        kiro_models(&value)
    } else if kind == Kind::Antigravity {
        antigravity_models(&value)
    } else if kind.is_acp() {
        acp_models(&value)
    } else if kind.is_pi() {
        pi_models(kind, &value)
    } else if kind == Kind::Claude {
        claude::models(rows)
    } else {
        rows.as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                if row["hidden"] == true {
                    return None;
                }
                let id = if kind == Kind::Codex {
                    row["model"].as_str().or(row["id"].as_str())
                } else {
                    row["value"].as_str().or(row["id"].as_str())
                }?;
                let efforts: Vec<String> = if kind == Kind::Codex {
                    row["supportedReasoningEfforts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e["reasoningEffort"].as_str().map(str::to_owned))
                        .collect()
                } else {
                    row["supportedEffortLevels"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e.as_str().map(str::to_owned))
                        .collect()
                };
                let tiers = row["serviceTiers"]
                    .as_array()
                    .filter(|v| !v.is_empty())
                    .or_else(|| row["additionalSpeedTiers"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|t| {
                        let id = t.as_str().or_else(|| t["id"].as_str())?;
                        if id == "default" {
                            return None;
                        }
                        Some((
                            id.to_owned(),
                            t["name"]
                                .as_str()
                                .unwrap_or(if id == "fast" { "Fast" } else { id })
                                .to_owned(),
                        ))
                    })
                    .collect();
                let thinking = row["supportsAdaptiveThinking"] == true;
                Some(Model {
                    id: id.into(),
                    name: row["displayName"].as_str().unwrap_or(id).into(),
                    alias_target: None,
                    default_effort: row["defaultReasoningEffort"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| efforts.iter().find(|e| *e == "high").cloned()),
                    efforts,
                    fast: row["supportsFastMode"] == true,
                    thinking,
                    default: row["isDefault"] == true,
                    tiers,
                    controls: Vec::new(),
                    metadata: insights::parse_catalog_metadata(row, kind.label()),
                })
            })
            .collect()
    };
    if kind == Kind::Fx {
        if let Ok(status) = cli_json(kind, &["status", "--json"]) {
            if let Some(id) = status["model"].as_str() {
                if !models.iter().any(|m| m.id == id) {
                    models.insert(0, model(id, id));
                }
            }
        }
    }
    if models.is_empty() {
        return Err(format!("{} returned an empty model catalog", kind.label()));
    }
    let mut cache = cache.lock().unwrap();
    if cache
        .generation
        .get(&(kind, account.clone()))
        .copied()
        .unwrap_or(0)
        == generation
    {
        cache
            .entries
            .retain(|(k, profile, _, _)| *k != kind || profile != account);
        cache
            .entries
            .push((kind, account.clone(), models.clone(), Instant::now()));
    }
    drop(cache);
    disk::schedule_save();
    Ok(models)
}

fn model(id: &str, name: &str) -> Model {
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
        metadata: None,
    }
}
fn leaves<'a>(values: &'a Value, out: &mut Vec<&'a Value>) {
    for value in values.as_array().into_iter().flatten() {
        if value["options"].is_array() {
            leaves(&value["options"], out);
        } else {
            out.push(value);
        }
    }
}
// ACP session startup can omit models. The CLI's authenticated model list
// supplies the full account catalog; session controls remain server-advertised.
fn kiro_models(value: &Value) -> Vec<Model> {
    if let Some(list) = value["models"]
        .as_array()
        .filter(|rows| rows.iter().any(|r| r["model_id"].is_string()))
    {
        let mut seen = std::collections::HashSet::new();
        return list
            .iter()
            .filter_map(|row| {
                let id = row["model_id"].as_str()?.trim();
                if id.is_empty() || !seen.insert(id) {
                    return None;
                }
                let mut setup = value.clone();
                if let Some(options) = setup["configOptions"].as_array_mut() {
                    // A session's singleton model option must not hide CLI models.
                    options.retain(|o| o["id"] != "model" && o["category"] != "model");
                }
                setup["models"] = json!({"currentModelId":id,"availableModels":[
                    {"modelId":id,"name":row["model_name"].as_str().unwrap_or(id)}
                ]});
                let mut model = acp_models(&setup).into_iter().next()?;
                model.default = value["default_model"].as_str() == Some(id);
                model.controls.retain(|c| c.id != "autopilot"); // Owned by access mode.

                let row_levels: Vec<String> = row["supported_effort_levels"]
                    .as_array()
                    .or_else(|| row["supportedEffortLevels"].as_array())
                    .or_else(|| row["efforts"].as_array())
                    .or_else(|| row["effort_levels"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .collect();
                if !row_levels.is_empty() {
                    model.efforts = row_levels;
                    model.default_effort = row["default_effort_level"]
                        .as_str()
                        .or_else(|| row["defaultEffortLevel"].as_str())
                        .or_else(|| row["default_effort"].as_str())
                        .or_else(|| row["defaultEffort"].as_str())
                        .map(str::to_owned);
                } else if model.efforts.is_empty()
                    && row["supports_effort"].as_bool() != Some(false)
                    && row["supportsEffort"].as_bool() != Some(false)
                {
                    model.efforts = vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ];
                }
                if row["supports_thinking"].as_bool() == Some(true)
                    || row["supportsThinking"].as_bool() == Some(true)
                    || row["thinking"].as_bool() == Some(true)
                    || (row["supports_thinking"].as_bool() != Some(false)
                        && row["supportsThinking"].as_bool() != Some(false)
                        && row["thinking"].as_bool() != Some(false))
                {
                    model.thinking = true;
                }
                model.metadata = Some(insights::ModelMetadata {
                    credit_multiplier: row["rate_multiplier"]
                        .as_f64()
                        .filter(|n| n.is_finite() && *n >= 0.),
                    limits: row["context_window_tokens"].as_u64().map(|context| {
                        insights::ModelLimits {
                            context: Some(context),
                            output: None,
                        }
                    }),
                    // Credits are not token prices; don't label a multiplier as USD/M.
                    pricing_status: Some("unknown".into()),
                    ..Default::default()
                });
                Some(model)
            })
            .collect();
    }
    // Older CLIs may only provide an ACP catalog. Keep compatibility explicit.
    let mut models = acp_models(value);
    if models.is_empty() {
        let mut setup = value.clone();
        setup["models"] = json!({"currentModelId":"default", "availableModels":[
            {"modelId":"default", "name":"Kiro default"}
        ]});
        models = acp_models(&setup);
    }
    for m in &mut models {
        if m.efforts.is_empty() {
            m.efforts = vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
                "max".into(),
            ];
        }
        m.thinking = true;
    }
    models
}
/// Only Gemini ACP effort variants are aliases; dated and legacy IDs stay intact.
pub(crate) fn gemini_effort_variant(id: &str) -> Option<(&str, &str)> {
    let (base, effort) = id.rsplit_once('-')?;
    (base.starts_with("gemini-") && matches!(effort, "low" | "medium" | "high" | "xhigh"))
        .then_some((base, effort))
}

fn antigravity_models(value: &Value) -> Vec<Model> {
    let mut models: Vec<Model> = Vec::new();
    for mut model in acp_models(value) {
        if let Some((base, effort)) = gemini_effort_variant(&model.id) {
            let base = base.to_owned();
            let effort = effort.to_owned();
            let default = model.default;
            if let Some(existing) = models.iter_mut().find(|m| m.id == base) {
                if !existing.efforts.contains(&effort) {
                    existing.efforts.push(effort.clone());
                }
                if default {
                    existing.default = true;
                    existing.default_effort = Some(effort);
                }
                continue;
            }
            model.id = base;
            model.name = model
                .name
                .split(" (")
                .next()
                .unwrap_or(&model.name)
                .to_owned();
            model.efforts = vec![effort.clone()];
            model.default_effort = default.then_some(effort);
        }
        models.push(model);
    }
    // Combine base config values with the concrete IDs' per-model effort range.
    for model in &mut models {
        let variants: Vec<_> = value["models"]["availableModels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["modelId"].as_str())
            .filter_map(gemini_effort_variant)
            .filter(|(base, _)| *base == model.id)
            .map(|(_, effort)| effort.to_owned())
            .collect();
        if !variants.is_empty() {
            model.efforts = ["low", "medium", "high", "xhigh"]
                .into_iter()
                .filter(|effort| variants.iter().any(|v| v == effort))
                .map(str::to_owned)
                .collect();
            model.default_effort = model
                .default_effort
                .take()
                .filter(|effort| model.efforts.contains(effort))
                .or_else(|| model.efforts.iter().find(|e| *e == "high").cloned())
                .or_else(|| model.efforts.first().cloned());
        }
    }
    models
}

fn acp_models(value: &Value) -> Vec<Model> {
    let configs: Vec<_> = value["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let option = configs.iter().find(|o| o["id"] == "model").or_else(|| {
        configs
            .iter()
            .find(|o| o["category"] == "model" && o["id"] != "provider")
    });
    let mut rows = Vec::new();
    if let Some(option) = option {
        leaves(&option["options"], &mut rows);
    }
    if rows.is_empty() {
        leaves(&value["models"]["availableModels"], &mut rows);
    }
    if rows.is_empty() {
        leaves(&value["models"], &mut rows);
    }
    if rows.is_empty() {
        leaves(&value["availableModels"], &mut rows);
    }
    let effort = configs.iter().find(|o| {
        o["id"] != "thinking"
            && o["type"] != "boolean"
            && (o["category"] == "thought_level"
                || matches!(
                    o["id"].as_str(),
                    Some(
                        "thought_level"
                            | "effortLevel"
                            | "effort"
                            | "reasoning"
                            | "reasoning_effort"
                            | "thinking_level"
                    )
                ))
    });
    let mut choices = Vec::new();
    if let Some(effort) = effort {
        leaves(&effort["options"], &mut choices);
    }
    let efforts: Vec<String> = choices
        .iter()
        .filter_map(|o| o.as_str().or_else(|| o["value"].as_str()))
        .map(str::to_owned)
        .collect();
    let current = option
        .and_then(|o| o["currentValue"].as_str())
        .or_else(|| value["models"]["currentModelId"].as_str());
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter_map(|row| {
            let id = row
                .as_str()
                .or_else(|| row["value"].as_str())
                .or_else(|| row["modelId"].as_str())
                .or_else(|| row["id"].as_str())?;
            if !seen.insert(id.to_owned()) || row["hidden"] == true {
                return None;
            }
            let mut model = model(
                id,
                row["name"]
                    .as_str()
                    .or_else(|| row["label"].as_str())
                    .unwrap_or(id),
            );
            let row_config: Vec<_> = row["configOptions"]
                .as_array()
                .into_iter()
                .flatten()
                .collect();
            let row_effort = row_config.iter().find(|o| {
                o["id"] != "thinking"
                    && o["type"] != "boolean"
                    && (o["category"] == "thought_level"
                        || matches!(
                            o["id"].as_str(),
                            Some("reasoning" | "effort" | "effortLevel" | "reasoning_effort")
                        ))
            });
            let mut row_choices = Vec::new();
            if let Some(option) = row_effort {
                leaves(&option["options"], &mut row_choices);
            }
            model.efforts = if row_effort.is_some() {
                row_choices
                    .iter()
                    .filter_map(|o| o.as_str().or_else(|| o["value"].as_str()))
                    .map(str::to_owned)
                    .collect()
            } else if current == Some(id) {
                efforts.clone()
            } else {
                Vec::new()
            };
            model.default_effort = effort
                .filter(|_| current == Some(id))
                .and_then(|o| o["currentValue"].as_str())
                .map(str::to_owned);
            model.default_effort = row_effort
                .and_then(|o| o["currentValue"].as_str())
                .map(str::to_owned)
                .or(model.default_effort);
            let options: &[&Value] = if !row_config.is_empty() {
                &row_config
            } else if current == Some(id) {
                &configs
            } else {
                &[]
            };
            model.fast = options
                .iter()
                .any(|o| o["id"] == "fast" || o["category"] == "fast");
            model.thinking = options.iter().any(|o| {
                (o["id"] == "thinking" || o["category"] == "thought_level")
                    && o["type"] == "boolean"
            }) || row["supports_thinking"] == true
                || row["supportsThinking"] == true
                || row["thinking"] == true;
            model.controls = options
                .iter()
                .filter_map(|option| {
                    let id = option["id"].as_str()?;
                    if matches!(
                        id,
                        "model"
                            | "provider"
                            | "mode"
                            | "fast"
                            | "effort"
                            | "reasoning"
                            | "reasoning_effort"
                            | "thought_level"
                            | "thinking_level"
                    ) || matches!(option["category"].as_str(), Some("model" | "mode"))
                        || (option["category"] == "thought_level" && id != "thinking")
                    {
                        return None;
                    }
                    let mut choices = Vec::new();
                    leaves(&option["options"], &mut choices);
                    let choices: Vec<_> = if option["type"] == "boolean" {
                        vec![("false".into(), "Off".into()), ("true".into(), "On".into())]
                    } else {
                        choices
                            .into_iter()
                            .filter_map(|choice| {
                                let value = choice.as_str().or_else(|| choice["value"].as_str())?;
                                Some((
                                    value.into(),
                                    choice["name"]
                                        .as_str()
                                        .or_else(|| choice["label"].as_str())
                                        .unwrap_or(value)
                                        .into(),
                                ))
                            })
                            .collect()
                    };
                    if choices.is_empty() {
                        return None;
                    }
                    Some(ModelControl {
                        id: id.into(),
                        name: option["name"]
                            .as_str()
                            .or_else(|| option["label"].as_str())
                            .unwrap_or(id)
                            .into(),
                        current: option["currentValue"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| option["currentValue"].to_string()),
                        choices,
                    })
                })
                .collect();
            model.metadata = insights::parse_catalog_metadata(row, "OpenCode");
            model.default = current == Some(id);
            Some(model)
        })
        .collect()
}
fn fx_models(value: &Value) -> Vec<Model> {
    value
        .as_array()
        .or_else(|| value["models"].as_array())
        .or_else(|| value["ids"].as_array())
        .or_else(|| value["data"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row
                .as_str()
                .or_else(|| row["id"].as_str())
                .or_else(|| row["model"].as_str())?;
            Some(model(
                id,
                row["name"]
                    .as_str()
                    .or_else(|| row["displayName"].as_str())
                    .unwrap_or(id),
            ))
        })
        .collect()
}
/// Read-only CLI catalog probes bound output and clean up their processes,
/// with an absolute deadline even for noisy children.
fn cli_json(kind: Kind, args: &[&str]) -> Result<Value, String> {
    let binary =
        provider::resolve(kind).ok_or_else(|| format!("{} CLI not installed", kind.label()))?;
    let mut command = Command::new(binary);
    crate::scm::shell::apply_gui_env(&mut command);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::isolate(&mut command);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let _registration = process::register(child.id());
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take((CATALOG_BYTES + 1) as u64)
            .read_to_end(&mut bytes);
        let _ = tx.send(result.map(|_| bytes));
    });
    let result = (|| {
        let bytes = rx
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "Model discovery timed out".to_string())?
            .map_err(|e| e.to_string())?;
        if bytes.len() > CATALOG_BYTES {
            return Err("Model catalog exceeded 2 MiB".into());
        }
        let text = String::from_utf8_lossy(&bytes);
        let start = text
            .find(['{', '['])
            .ok_or("Provider returned no JSON model catalog")?;
        serde_json::from_str(&text[start..]).map_err(|e| format!("Invalid model catalog: {e}"))
    })();
    process::terminate(&mut child);
    drop(rx);
    let _ = reader.join();
    result
}
pub(crate) fn pi_models(kind: Kind, value: &Value) -> Vec<Model> {
    let mut seen = std::collections::HashSet::new();
    let rows_val = value
        .get("models")
        .or_else(|| value.get("result").and_then(|r| r.get("models")))
        .or_else(|| value.get("data"))
        .unwrap_or(value);
    let rows_iter: Box<dyn Iterator<Item = &Value>> = if let Some(arr) = rows_val.as_array() {
        Box::new(arr.iter())
    } else if let Some(obj) = rows_val.as_object() {
        Box::new(obj.values())
    } else {
        Box::new(std::iter::empty())
    };

    let mut models: Vec<_> = rows_iter
        .filter_map(|row| {
            if row["hidden"] == true || row["disabled"] == true {
                return None;
            }
            let id = if let Some(selector) = row["selector"].as_str() {
                selector.to_string()
            } else if let Some(id_str) = row["id"].as_str() {
                if let Some(prov) = row["provider"].as_str() {
                    if id_str.starts_with(&format!("{prov}/")) {
                        id_str.to_string()
                    } else {
                        format!("{prov}/{id_str}")
                    }
                } else {
                    id_str.to_string()
                }
            } else {
                return None;
            };
            if !seen.insert(id.clone()) {
                return None;
            }
            let mut model = model(&id, row["name"].as_str().unwrap_or(&id));
            let thinking = &row["thinking"];
            let levels = thinking
                .as_array()
                .or_else(|| thinking["efforts"].as_array())
                .or_else(|| row["supportedEffortLevels"].as_array())
                .or_else(|| row["supportedEfforts"].as_array());
            if thinking["unverified"] != true && row["reasoning"] != false {
                for level in levels.into_iter().flatten().filter_map(Value::as_str) {
                    if matches!(
                        level,
                        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    ) && !model.efforts.iter().any(|e| e == level)
                    {
                        model.efforts.push(level.into());
                    }
                }
                if thinking.is_object()
                    && !model.efforts.is_empty()
                    && (thinking["requiresEffort"] != true
                        || thinking["suppressWhenOff"] == true
                        || thinking["effortRouting"]["off"].is_string())
                    && !model.efforts.iter().any(|e| e == "off")
                {
                    model.efforts.insert(0, "off".into());
                }
            }
            model.default_effort = thinking["defaultLevel"]
                .as_str()
                .or_else(|| row["defaultReasoningEffort"].as_str())
                .or_else(|| row["defaultThinkingLevel"].as_str())
                .filter(|v| model.efforts.iter().any(|e| e == v))
                .map(str::to_owned);
            // A reasoning ladder is not a separate boolean Thinking switch.
            model.thinking = false;
            model.fast = kind == Kind::Omp
                && row["supportsFastMode"]
                    .as_bool()
                    .or_else(|| row["fastModeSupported"].as_bool())
                    .unwrap_or_else(|| {
                        row["serviceTiers"].as_array().is_some_and(|tiers| {
                            tiers.iter().any(|tier| {
                                tier.as_str().or_else(|| tier["id"].as_str()) == Some("priority")
                            })
                        })
                    });
            model.metadata =
                insights::parse_catalog_metadata(row, if kind == Kind::Omp { "OMP" } else { "Pi" });
            Some(model)
        })
        .collect();
    models.sort_by(|a, b| a.name.cmp(&b.name));
    models
}

fn send(out: &mut impl Write, v: Value) -> Result<(), String> {
    writeln!(out, "{v}")
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())
}
/// Read-only account probes use the same bounded, supervised app-server transport.
pub fn codex_request(
    account: &crate::accounts::Profile,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    query_provider(Kind::Codex, method, params, account).map(|value| value["result"].clone())
}
fn query_provider(
    kind: Kind,
    method: &str,
    params: Value,
    account: &crate::accounts::Profile,
) -> Result<Value, String> {
    let binary =
        provider::resolve(kind).ok_or_else(|| format!("{} CLI not installed", kind.label()))?;
    let mut command = Command::new(binary);
    crate::scm::shell::apply_gui_env(&mut command);
    account.apply(kind, &mut command)?;
    if kind == Kind::Codex {
        command.arg("app-server");
    } else {
        command.args([
            "--print",
            "--verbose",
            "--no-session-persistence",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--settings",
            "{\"disableAllHooks\":true}",
        ]);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::isolate(&mut command);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let _registration = process::register(child.id());
    let _account_process = crate::accounts::track(child.id(), kind, account);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::sync_channel(8);
    let reader = thread::spawn(move || loop {
        let mut line = Vec::new();
        match stdout
            .by_ref()
            .take((CATALOG_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(_) if line.len() > CATALOG_BYTES => break,
            Ok(_) => {
                if tx.send(line).is_err() {
                    break;
                }
            }
        }
    });
    let result = (|| {
        if kind == Kind::Codex {
            send(
                &mut stdin,
                json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"monocode_native_catalog","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}}),
            )?;
        } else {
            send(
                &mut stdin,
                json!({"type":"control_request","request_id":"init-models","request":{"subtype":"initialize"}}),
            )?;
        }
        let deadline =
            Instant::now() + Duration::from_secs(if method == "model/list" { 15 } else { 20 });
        let mut request_deadline = Instant::now() + Duration::from_secs(12);
        let operation = if method == "model/list" {
            "model discovery"
        } else {
            "usage request"
        };
        let mut catalog_rows = Vec::new();
        let mut cursors = std::collections::HashSet::new();
        let mut claude_asked = false;
        loop {
            let receive_deadline = if kind == Kind::Codex && method == "model/list" {
                deadline.min(request_deadline)
            } else {
                deadline
            };
            let line = rx
                .recv_timeout(receive_deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| format!("{} {operation} timed out or exited", kind.label()))?;
            let Ok(mut v) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if kind == Kind::Codex {
                if v.get("method").is_some() && v.get("id").is_some() {
                    if v["method"] == "currentTime/read" {
                        send(
                            &mut stdin,
                            json!({"id":v["id"],"result":{"currentTimeAt":crate::time::now_ms()/1000}}),
                        )?;
                    } else {
                        send(
                            &mut stdin,
                            json!({"id":v["id"],"error":{"code":-32601,"message":"Unsupported method"}}),
                        )?;
                    }
                    continue;
                }
                if v["id"] == 1 {
                    if v.get("error").is_some_and(|error| !error.is_null()) {
                        return Err(v["error"]["message"]
                            .as_str()
                            .unwrap_or("Codex initialization failed")
                            .to_owned());
                    }
                    send(&mut stdin, json!({"method":"initialized"}))?;
                    send(&mut stdin, json!({"id":2,"method":method,"params":params}))?;
                    request_deadline = Instant::now() + Duration::from_secs(12);
                }
                if v["id"] == 2 {
                    if v.get("error").is_some_and(|error| !error.is_null()) {
                        return Err(v["error"].to_string());
                    }
                    if method == "model/list" {
                        catalog_rows.extend(
                            v["result"]["data"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .cloned(),
                        );
                        if let Some(cursor) =
                            v["result"]["nextCursor"].as_str().filter(|s| !s.is_empty())
                        {
                            if !cursors.insert(cursor.to_owned()) {
                                return Err("Codex model catalog repeated a page cursor".into());
                            }
                            let mut next = params.clone();
                            next["cursor"] = cursor.into();
                            send(&mut stdin, json!({"id":2,"method":method,"params":next}))?;
                            request_deadline = Instant::now() + Duration::from_secs(12);
                            continue;
                        }
                        v["result"]["data"] = catalog_rows.into();
                    }
                    return Ok(v);
                }
            } else {
                let initialized = v["response"]["request_id"] == "init-models"
                    && v["response"]["subtype"] == "success"
                    || v["type"] == "system"
                        && matches!(v["subtype"].as_str(), Some("init" | "initialized"));
                if initialized && !claude_asked {
                    claude_asked = true;
                    send(
                        &mut stdin,
                        json!({"type":"control_request","request_id":"list-models","request":{"subtype":"list_models"}}),
                    )?;
                }
                if v["response"]["request_id"] == "list-models" {
                    if v["response"]["subtype"] != "success" {
                        return Err(v["response"]["error"]
                            .as_str()
                            .unwrap_or("Claude model discovery failed")
                            .into());
                    }
                    return Ok(v);
                }
            }
        }
    })();
    // A cold Claude probe is often the first process to refresh an expired
    // OAuth token. Let it exit on stdin EOF instead of killing it mid-save;
    // keep its registrations until it exits so account removal and app quit
    // can still find it during this grace period.
    drop(stdin);
    drop(rx);
    process::retire_with(child, move || {
        let _ = reader.join();
        drop((_registration, _account_process));
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_catalog_uses_site_selection_without_claiming_model_or_usage_data() {
        let models = models(Kind::ClaudeWeb).unwrap();
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.id, "web-default");
        assert_eq!(model.name, "Claude Web");
        assert!(model.default);
        assert!(model.efforts.is_empty());
        assert!(model.default_effort.is_none());
        assert!(model.metadata.is_none());
        assert!(model.controls.is_empty());
        assert!(!model.fast);
        assert!(!model.thinking);
        assert!(model.tiers.is_empty());
        assert!(!crate::provider::supports_compact(Kind::ClaudeWeb));
        assert!(!crate::provider::supports_rewind(Kind::ClaudeWeb));
        assert!(!crate::provider::supports_session_fork(Kind::ClaudeWeb));
        assert!(!crate::provider::supports_native_goal(Kind::ClaudeWeb));
    }

    #[test]
    fn cached_catalogs_are_account_scoped_and_invalidated_together() {
        let account = crate::accounts::Profile {
            id: "catalog-cache-test".into(),
            root: None,
        };
        let other = crate::accounts::Profile {
            id: "catalog-cache-other".into(),
            root: None,
        };
        cache().lock().unwrap().entries.push((
            Kind::Claude,
            account.clone(),
            vec![model("opus", "Opus test")],
            Instant::now() - Duration::from_secs(301),
        ));
        assert_eq!(
            cached_models_for(Kind::Claude, &account).unwrap()[0].id,
            "opus"
        );
        assert!(cached_models_for(Kind::Claude, &other).is_none());
        assert!(cached_models_for(Kind::Codex, &account).is_none());
        invalidate(Kind::Claude, &account);
        assert!(cached_models_for(Kind::Claude, &account).is_none());
    }

    #[test]
    fn remote_catalog_keeps_host_ids_defaults_settings_and_provider_errors() {
        let catalog = remote_catalog_response(&json!({"models":{
            "codex":[{"id":"codex:gpt-test","nativeId":"gpt-test","harness":"codex","name":"Host model","settings":[
                {"id":"reasoningEffort","kind":"select","value":"high","options":[{"value":"low","label":"Low"},{"value":"high","label":"High"}]},
                {"id":"serviceTier","kind":"select","value":"default","options":[{"value":"default","label":"Standard"},{"value":"fast","label":"Fast"}]},
                {"id":"context","label":"Context window","kind":"select","value":"1m","options":[{"value":"1m","label":"1M"}]}]},
                {"id":"codex:gpt-test","name":"Duplicate"}],
            "claude":[{"id":"claude:opus","name":"Opus","settings":[{"id":"fast","kind":"toggle"},{"id":"thinking","kind":"toggle"}]}]
        },"errors":{"devin":"Sign in on the host"}}), vec![Kind::Codex,Kind::Claude,Kind::Devin]).unwrap();
        assert_eq!(catalog.models[&Kind::Codex].len(), 1);
        let model = &catalog.models[&Kind::Codex][0];
        assert_eq!(model.id, "codex:gpt-test");
        assert!(model.default);
        assert_eq!(model.efforts, ["low", "high"]);
        assert_eq!(model.default_effort.as_deref(), Some("high"));
        assert_eq!(model.tiers, [("fast".into(), "Fast".into())]);
        assert_eq!(model.controls[0].id, "context");
        assert_eq!(model.controls[0].current, "1m");
        assert!(catalog.models[&Kind::Claude][0].fast);
        assert!(catalog.models[&Kind::Claude][0].thinking);
        assert_eq!(catalog.errors[&Kind::Devin], "Sign in on the host");
        assert!(!catalog.models.contains_key(&Kind::Cursor));
    }
    #[test]
    fn kiro_cli_catalog_preserves_models_context_and_default_without_usd_prices() {
        let rows = kiro_models(&json!({"default_model":"auto","models":[
            {"model_id":"auto","model_name":"Auto","context_window_tokens":1000000,"rate_multiplier":1.0},
            {"model_id":"claude-haiku-4.5","model_name":"Claude Haiku 4.5","context_window_tokens":200000,"rate_multiplier":0.4},
            {"model_id":"auto","model_name":"Duplicate"}
        ],"configOptions":[{"id":"model","category":"model","currentValue":"auto","options":[{"value":"auto","name":"Auto"}]},
            {"id":"autopilot","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}]}));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "auto");
        assert!(rows[0].default);
        assert_eq!(rows[1].id, "claude-haiku-4.5");
        assert!(!rows[1].default);
        assert_eq!(
            rows[1]
                .metadata
                .as_ref()
                .unwrap()
                .limits
                .as_ref()
                .unwrap()
                .context,
            Some(200000)
        );
        assert!(rows[1].metadata.as_ref().unwrap().pricing.is_none());
        assert_eq!(
            rows[1].metadata.as_ref().unwrap().credit_multiplier,
            Some(0.4)
        );
        assert!(!rows[0].controls.iter().any(|c| c.id == "autopilot"));
    }
    #[test]
    fn captured_agy_catalog_combines_base_configs_and_wire_variants() {
        let setup: Value =
            serde_json::from_str(include_str!("provider/fixtures/agy-session-new.json")).unwrap();
        let models = antigravity_models(&setup);
        assert_eq!(models.len(), 5);
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "gemini-4-hydrogen")
                .unwrap()
                .efforts,
            ["low", "medium", "high", "xhigh"]
        );
        let flash = models.iter().find(|m| m.id == "gemini-3.8-flash").unwrap();
        assert_eq!(flash.efforts, ["low", "medium", "high"]);
        assert_eq!(flash.default_effort.as_deref(), Some("high"));
    }

    #[test]
    fn agy_catalog_groups_efforts_and_preserves_legacy_ids() {
        let rows = antigravity_models(&json!({"models":{
            "currentModelId":"gemini-4-hydrogen-high", "availableModels":[
                {"modelId":"gemini-4-hydrogen-low"}, {"modelId":"gemini-4-hydrogen-high"},
                {"modelId":"gemini-3.8-flash-medium"}, {"modelId":"gemini-legacy-preview"},
                {"modelId":"claude-sonnet-4.6"}]}}));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].id, "gemini-4-hydrogen");
        assert_eq!(rows[0].efforts, ["low", "high"]);
        assert_eq!(rows[0].default_effort.as_deref(), Some("high"));
        assert!(rows[0].default);
        assert_eq!(rows[2].id, "gemini-legacy-preview");
    }

    #[test]
    fn kiro_default_catalog_keeps_controls_and_prefers_advertised_models() {
        let rows = kiro_models(&json!({"configOptions":[
            {"id":"autopilot","name":"Autopilot","currentValue":"off",
             "options":[{"value":"off","name":"Off"},{"value":"on","name":"On"}]}
        ]}));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "default");
        assert!(rows[0].default);
        assert_eq!(rows[0].controls[0].id, "autopilot");
        let rows = kiro_models(&json!({"models":{"currentModelId":"a",
            "availableModels":[{"modelId":"a","name":"Model A"}]}}));
        assert_eq!(rows[0].id, "a");
    }
    #[test]
    fn kiro_models_surface_effort_choices_and_thinking_support() {
        // Standard CLI models get Kiro's effort tiers and thinking enabled
        let rows = kiro_models(&json!({"default_model":"auto","models":[
            {"model_id":"auto","model_name":"Auto"}
        ]}));
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert!(rows[0].thinking);

        // Advertised thought_level options from ACP config are preserved
        let rows = kiro_models(&json!({"default_model":"claude-3-7-sonnet","models":[
            {"model_id":"claude-3-7-sonnet","model_name":"Claude 3.7 Sonnet"}
        ],"configOptions":[
            {"id":"thought_level","category":"thought_level","currentValue":"high",
             "options":[{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"}]}
        ]}));
        assert_eq!(rows[0].efforts, vec!["low", "medium", "high"]);
        assert_eq!(rows[0].default_effort.as_deref(), Some("high"));
        assert!(rows[0].thinking);

        // Model-specific effort levels take precedence if provided
        let rows = kiro_models(&json!({"models":[
            {"model_id":"custom","model_name":"Custom","supportedEffortLevels":["low","high"],"defaultEffortLevel":"high"}
        ]}));
        assert_eq!(rows[0].efforts, vec!["low", "high"]);
        assert_eq!(rows[0].default_effort.as_deref(), Some("high"));
    }
    #[test]
    fn acp_catalogs_accept_grouped_options_and_legacy_models() {
        let rows = acp_models(&json!({"configOptions":[
            {"id":"model","category":"model","currentValue":"a","options":[{"group":"Anthropic","options":[{"value":"a","name":"A"},{"value":"b","name":"B"}]}]},
            {"id":"thought_level","currentValue":"high","options":[{"value":"low"},{"value":"high"}]}
        ]}));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "A");
        assert!(rows[0].default);
        assert_eq!(rows[0].efforts, vec!["low", "high"]);
        assert!(
            rows[1].efforts.is_empty(),
            "live model config must not leak into another model"
        );
        let rows = acp_models(
            &json!({"models":{"currentModelId":"x","availableModels":[{"modelId":"x","name":"X"},{"modelId":"x","name":"Duplicate"}]}}),
        );
        assert_eq!(rows.len(), 1);
        assert!(rows[0].default);
    }
    #[test]
    fn pi_catalog_keeps_the_upstream_provider_in_model_ids() {
        let rows = pi_models(
            Kind::Omp,
            &json!({"models":[{"provider":"openai","id":"same","name":"A","reasoning":true},{"provider":"anthropic","id":"same","name":"B"}]}),
        );
        assert_eq!(rows[0].id, "openai/same");
        assert_eq!(rows[1].id, "anthropic/same");
        assert!(rows[0].efforts.is_empty());
        assert!(rows[1].efforts.is_empty());
        assert!(rows.iter().all(|m| !m.fast && !m.thinking));
    }
    #[test]
    fn omp_controls_use_baked_model_capabilities_not_generic_reasoning_flags() {
        let rows = pi_models(
            Kind::Omp,
            &json!({"models":[
                {"provider":"test","id":"a","name":"A","reasoning":true,"thinking":{"efforts":["low","high"],"requiresEffort":true,"defaultLevel":"high"},"serviceTiers":["priority"]},
                {"provider":"test","id":"b","name":"B","reasoning":true,"thinking":{"efforts":["medium","high"],"unverified":true}},
                {"provider":"test","id":"c","name":"C","reasoning":true,"thinking":{"efforts":["low","high"],"defaultLevel":"max"}},
                {"provider":"test","id":"d","name":"D","supportedEfforts":[],"supportsThinkingToggle":true}
            ]}),
        );
        assert_eq!(rows[0].efforts, ["low", "high"]);
        assert_eq!(rows[0].default_effort.as_deref(), Some("high"));
        assert!(rows[0].fast);
        assert!(!rows[0].thinking);
        assert!(rows[1].efforts.is_empty());
        assert!(!rows[1].fast);
        assert_eq!(rows[2].efforts, ["off", "low", "high"]);
        assert!(rows[2].default_effort.is_none());
        assert!(!rows[3].thinking);
        assert!(rows[3].efforts.is_empty());
    }
    #[test]
    fn changing_models_cannot_send_stale_control_values() {
        let mut m = model("limited", "Limited");
        m.efforts = vec!["low".into(), "high".into()];
        m.controls.push(ModelControl {
            id: "context".into(),
            name: "Context".into(),
            current: "small".into(),
            choices: vec![("small".into(), "Small".into())],
        });
        let mut settings = crate::agent::Settings {
            effort: Some("max".into()),
            fast: true,
            thinking: Some(true),
            service_tier: Some("ultrafast".into()),
            ..Default::default()
        };
        settings.model_settings = [
            ("thinking", "max"),
            ("reasoningEffort", "max"),
            ("context", "small"),
            ("unsupported", "true"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        m.constrain_settings(&mut settings);
        assert!(
            settings.effort.is_none()
                && !settings.fast
                && settings.thinking.is_none()
                && settings.service_tier.is_none()
        );
        assert_eq!(settings.model_settings.len(), 1);
        assert_eq!(settings.model_settings["context"], "small");
        settings.effort = Some("high".into());
        m.constrain_settings(&mut settings);
        assert_eq!(settings.effort.as_deref(), Some("high"));
    }
    #[test]
    fn parameterized_cursor_catalog_keeps_thinking_and_context_controls() {
        let rows = acp_models(
            &json!({"models":[{"value":"opus","name":"Opus","configOptions":[
                {"id":"thinking","category":"thought_level","name":"Thinking","currentValue":"false","options":[{"value":"false","name":"Off"},{"value":"true","name":"On"}]},
                {"id":"context","name":"Context window","currentValue":"300k","options":[{"value":"300k","name":"300K"},{"value":"1m","name":"1M"}]}
            ]}]}),
        );
        assert!(rows[0].efforts.is_empty());
        assert_eq!(rows[0].controls.len(), 2);
        assert_eq!(rows[0].controls[0].current, "false");
        assert_eq!(rows[0].controls[1].choices[1], ("1m".into(), "1M".into()));
    }
    #[test]
    fn omp_rpc_v2_catalog_handles_selectors_thinking_pricing_status_and_large_payload() {
        let mut models_json = Vec::new();
        for i in 0..500 {
            models_json.push(json!({
                "provider": "openrouter",
                "id": format!("provider/model-{}", i),
                "selector": format!("openrouter/provider/model-{}", i),
                "name": format!("Model {}", i),
                "thinking": ["low", "medium", "high"],
                "cost": {
                    "input": 1.5,
                    "output": 5.0,
                    "cacheRead": 0.15,
                    "cacheWrite": 1.875
                },
                "pricingStatus": "fixed",
                "contextWindow": 128000,
                "maxTokens": 4096,
                "input": ["text", "image"]
            }));
        }

        let payload = json!({
            "result": {
                "models": models_json
            }
        });

        let rows = pi_models(Kind::Omp, &payload);
        assert_eq!(rows.len(), 500);
        let first = &rows[0];
        assert!(first.id.starts_with("openrouter/"));
        assert_eq!(first.efforts, vec!["low", "medium", "high"]);
        assert_eq!(first.default_effort, None);
        assert!(!first.thinking);
        assert!(!first.fast);

        let meta = first.metadata.as_ref().expect("metadata present");
        let pricing = meta.pricing.as_ref().expect("pricing present");
        assert_eq!(pricing.input, Some(1.5));
        assert_eq!(pricing.output, Some(5.0));
        assert_eq!(meta.pricing_status.as_deref(), Some("fixed"));

        let limits = meta.limits.as_ref().expect("limits present");
        assert_eq!(limits.context, Some(128000));
        assert_eq!(limits.output, Some(4096));

        let caps = meta.capabilities.as_ref().expect("capabilities present");
        assert!(caps.vision);
    }
}
