//! Service connectors (Ghostex Connect dialog parity): the catalog of
//! services agents can reach through official remote MCP servers, the
//! `gh` sign-in, or Composio — with detection in existing provider MCP
//! configs and one-click registration into Codex/Claude MCP config.
//! OAuth itself is completed by the provider CLI on first use (or via
//! Composio); MonoCode registers the server entry and reports status.

use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathKind {
    /// Service's own remote MCP server (Streamable HTTP).
    Server,
    /// Workspace `gh` sign-in (no MCP registration needed).
    Gh,
    /// Third-party aggregator (Composio app).
    Composio,
    /// Per-agent connector or Composio (Slack).
    Slack,
    /// User-supplied remote MCP server.
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Service {
    pub id: &'static str,
    pub name: &'static str,
    pub path: PathKind,
    pub url: Option<&'static str>,
    pub composio_app: Option<&'static str>,
    pub why: &'static str,
}

/// The Connect catalog (official remote MCP endpoints as published by
/// each service; GitHub goes through `gh`, Figma/Vercel through
/// Composio because their MCP servers gate direct sign-ins).
pub const CATALOG: &[Service] = &[
    Service { id: "linear", name: "Linear", path: PathKind::Server, url: Some("https://mcp.linear.app/mcp"), composio_app: Some("linear"), why: "Sign in directly with Linear once to share it with every agent." },
    Service { id: "notion", name: "Notion", path: PathKind::Server, url: Some("https://mcp.notion.com/mcp"), composio_app: Some("notion"), why: "Sign in directly with Notion. Your workspace admin may need to allow it." },
    Service { id: "atlassian", name: "Atlassian (Jira/Confluence)", path: PathKind::Server, url: Some("https://mcp.atlassian.com/v1/mcp"), composio_app: Some("jira"), why: "One sign-in covers Jira and Confluence." },
    Service { id: "sentry", name: "Sentry", path: PathKind::Server, url: Some("https://mcp.sentry.dev/mcp"), composio_app: Some("sentry"), why: "Sign in directly with Sentry once to share it with every agent." },
    Service { id: "supabase", name: "Supabase", path: PathKind::Server, url: Some("https://mcp.supabase.com/mcp"), composio_app: Some("supabase"), why: "Sign in directly with Supabase once to share it with every agent." },
    Service { id: "posthog", name: "PostHog", path: PathKind::Server, url: Some("https://mcp.posthog.com/mcp"), composio_app: Some("posthog"), why: "Sign in directly with PostHog to query analytics from agents." },
    Service { id: "stripe", name: "Stripe", path: PathKind::Server, url: Some("https://mcp.stripe.com"), composio_app: Some("stripe"), why: "Sign in directly with Stripe once to share it with every agent." },
    Service { id: "vercel", name: "Vercel", path: PathKind::Composio, url: Some("https://mcp.vercel.com"), composio_app: Some("vercel"), why: "Via Composio: Vercel limits direct MCP sign-ins to approved apps." },
    Service { id: "github", name: "GitHub", path: PathKind::Gh, url: None, composio_app: Some("github"), why: "Sign in to the GitHub CLI once and every agent's terminal uses it." },
    Service { id: "slack", name: "Slack", path: PathKind::Slack, url: None, composio_app: Some("slack"), why: "Connect Slack in each agent's own settings, or once through Composio if your admin approves." },
    Service { id: "figma", name: "Figma", path: PathKind::Composio, url: None, composio_app: Some("figma"), why: "Via Composio: Figma limits direct MCP sign-ins to catalog apps." },
    Service { id: "gmail", name: "Gmail", path: PathKind::Composio, url: None, composio_app: Some("gmail"), why: "Connect Gmail through Composio to share it with every agent." },
    Service { id: "googlecalendar", name: "Google Calendar", path: PathKind::Composio, url: None, composio_app: Some("googlecalendar"), why: "Connect Google Calendar through Composio." },
    Service { id: "googledrive", name: "Google Drive", path: PathKind::Composio, url: None, composio_app: Some("googledrive"), why: "Connect Google Drive through Composio." },
    Service { id: "outlook", name: "Outlook", path: PathKind::Composio, url: None, composio_app: Some("outlook"), why: "Connect Outlook through Composio." },
    Service { id: "discord", name: "Discord", path: PathKind::Composio, url: None, composio_app: Some("discord"), why: "Connect Discord through Composio." },
    Service { id: "telegram", name: "Telegram", path: PathKind::Composio, url: None, composio_app: Some("telegram"), why: "Connect Telegram through Composio." },
];

pub fn find(id_or_name: &str) -> Option<&'static Service> {
    let key = id_or_name.trim().to_lowercase();
    CATALOG
        .iter()
        .find(|service| service.id == key || service.name.to_lowercase() == key)
}

/// A user-added custom remote MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomService {
    pub id: String,
    pub name: String,
    pub url: String,
}
impl Default for CustomService {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            url: String::new(),
        }
    }
}

pub fn customs_path(root: &Path) -> PathBuf {
    root.join("connectors-custom.json")
}

pub fn load_customs(root: &Path) -> Vec<CustomService> {
    match std::fs::read(customs_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub fn save_customs(root: &Path, customs: &[CustomService]) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = customs_path(root);
    let bytes = serde_json::to_vec_pretty(customs).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}

/// Registration/detection state for one catalog service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub registered_in: Vec<String>,
    /// `gh auth status` succeeded (GitHub path only).
    pub gh_signed_in: bool,
}

fn config_contains(home: &Path, relative: &str, needles: &[&str]) -> bool {
    let Ok(text) = std::fs::read_to_string(home.join(relative)) else {
        return false;
    };
    needles.iter().any(|needle| text.contains(needle))
}

/// Which provider configs mention this id/URL (Codex, Claude).
pub fn registered_locations(home: &Path, id: &str, url: Option<&str>) -> Vec<String> {
    let mut needles: Vec<&str> = vec![id];
    if let Some(url) = url {
        needles.push(url);
    }
    let mut found = Vec::new();
    if config_contains(home, ".codex/config.toml", &needles) {
        found.push("Codex".to_string());
    }
    if config_contains(home, ".claude.json", &needles) {
        found.push("Claude".to_string());
    }
    found
}

/// Detect registration across Codex (`~/.codex/config.toml`) and Claude
/// (`~/.claude.json`) MCP configs by service id/URL presence.
pub fn detect(home: &Path, service: &Service) -> Status {
    let mut registered_in = Vec::new();
    let mut needles: Vec<&str> = vec![service.id];
    if let Some(url) = service.url {
        needles.push(url);
    }
    if config_contains(home, ".codex/config.toml", &needles) {
        registered_in.push("Codex".to_string());
    }
    if config_contains(home, ".claude.json", &needles) {
        registered_in.push("Claude".to_string());
    }
    let gh_signed_in = service.path == PathKind::Gh && gh_auth_ok();
    Status {
        registered_in,
        gh_signed_in,
    }
}

pub fn gh_auth_ok() -> bool {
    Command::new("gh")
        .args(["auth", "status"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Append a remote-MCP entry to Codex's config if absent.
/// Returns true when the config changed.
/// Connector MCP servers an ACP session should receive: catalog HTTP
/// services the user has registered (in Codex or Claude config), plus
/// custom services, minus harness-disabled ids.
pub fn acp_servers(root: &Path, home: &Path, disabled: &[String]) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for service in CATALOG {
        let Some(url) = service.url else { continue };
        if disabled.iter().any(|id| id == service.id) {
            continue;
        }
        if registered_locations(home, service.id, Some(url)).is_empty() {
            continue;
        }
        out.push(serde_json::json!({"name": service.id, "type": "http", "url": url}));
    }
    for custom in load_customs(root) {
        if custom.id.is_empty() || custom.url.is_empty() {
            continue;
        }
        if disabled.iter().any(|id| id == &custom.id) {
            continue;
        }
        out.push(serde_json::json!({"name": custom.id, "type": "http", "url": custom.url}));
    }
    out
}

pub fn register_codex(home: &Path, id: &str, url: &str) -> Result<bool, String> {
    let dir = home.join(".codex");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("config.toml");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let marker = format!("[mcp_servers.{id}]");
    if existing.contains(&marker) {
        return Ok(false);
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        writeln!(file).map_err(|e| e.to_string())?;
    }
    writeln!(file, "\n{marker}\nurl = \"{url}\"\n").map_err(|e| e.to_string())?;
    Ok(true)
}

/// Register with Claude via its CLI (`claude mcp add --transport http`).
/// Returns Err with guidance when the CLI is unavailable/fails.
pub fn register_claude(home: &Path, id: &str, url: &str) -> Result<bool, String> {
    let claude = crate::provider::resolve(crate::provider::Kind::Claude)
        .ok_or("Claude CLI not found; Codex registration still applied")?;
    let _ = home;
    let output = Command::new(&claude)
        .args(["mcp", "add", "--transport", "http", id, url])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Could not run claude mcp add: {e}"))?;
    if output.status.success() {
        Ok(true)
    } else {
        Err(format!(
            "claude mcp add failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Register a server-path service into whichever provider configs are
/// available; returns human-readable outcome lines.
pub fn register(home: &Path, service: &Service) -> Vec<String> {
    let mut outcomes = Vec::new();
    let Some(url) = service.url else {
        return vec![format!(
            "{} connects via {}, not direct MCP registration",
            service.name,
            match service.path {
                PathKind::Gh => "the gh CLI sign-in",
                PathKind::Composio => "Composio",
                PathKind::Slack => "per-agent connectors or Composio",
                _ => "its own sign-in",
            }
        )];
    };
    match register_codex(home, service.id, url) {
        Ok(true) => outcomes.push(format!("Registered {} in Codex", service.name)),
        Ok(false) => outcomes.push(format!("{} already registered in Codex", service.name)),
        Err(error) => outcomes.push(format!("Codex registration failed: {error}")),
    }
    match register_claude(home, service.id, url) {
        Ok(_) => outcomes.push(format!("Registered {} in Claude", service.name)),
        Err(error) => outcomes.push(format!("Claude: {error}")),
    }
    outcomes
}

/// A scaffolded user plugin under `<root>/plugins/<slug>/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginInfo {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}
impl Default for PluginInfo {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            path: PathBuf::new(),
        }
    }
}

pub fn plugins_dir(root: &Path) -> PathBuf {
    root.join("plugins")
}

/// Scaffold a starter plugin (manifest + skill + readme) for the
/// "Build your own" flow. Refuses to overwrite an existing plugin.
pub fn scaffold_plugin(root: &Path, name: &str) -> Result<PathBuf, String> {
    let slug = name
        .trim()
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric(), "-");
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return Err("plugin name is empty".into());
    }
    let dir = plugins_dir(root).join(slug);
    if dir.exists() {
        return Err(format!(
            "plugin {} already exists at {}",
            slug,
            dir.display()
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let manifest = serde_json::json!({
        "name": slug,
        "description": format!("{name} plugin (scaffolded by MonoCode)"),
        "version": "0.1.0",
    });
    std::fs::write(
        dir.join("plugin.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {slug}\ndescription: {name} plugin guidance for agents\n---\n\n# {name}\n\nDescribe what this plugin lets agents do, which tools/servers it needs, and its safety rules. Agents that load this skill will follow it.\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("README.md"),
        format!("# {name}\n\nScaffolded by MonoCode. Edit `plugin.json`, write your `SKILL.md`, and register any MCP servers under Connectors.\n"),
    )
    .map_err(|e| e.to_string())?;
    Ok(dir)
}

pub fn list_plugins(root: &Path) -> Vec<PluginInfo> {
    let base = plugins_dir(root);
    let Ok(entries) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut plugins: Vec<PluginInfo> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(bytes) = std::fs::read(path.join("plugin.json")) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        plugins.push(PluginInfo {
            name: value["name"].as_str().unwrap_or("plugin").to_string(),
            description: value["description"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            path,
        });
    }
    plugins.sort_by(|a, b| a.name.cmp(&b.name));
    plugins
}

/// CLI: `connectors list`, `connectors connect <id>`, `connectors add-custom <name> <url>`.
pub fn cli(args: &[String], home: &Path, root: &Path) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("list") | None => {
            for service in CATALOG {
                let status = detect(home, service);
                let state = if service.path == PathKind::Gh {
                    if status.gh_signed_in {
                        "gh signed in".to_string()
                    } else {
                        "gh not signed in".to_string()
                    }
                } else if status.registered_in.is_empty() {
                    "not registered".to_string()
                } else {
                    format!("registered in {}", status.registered_in.join(", "))
                };
                println!("{} ({}) — {state}", service.name, service.id);
            }
            for custom in load_customs(root) {
                println!("{} ({}) — custom {}", custom.name, custom.id, custom.url);
            }
        }
        Some("connect") => {
            let id = args.get(1).ok_or("usage: connectors connect <id>")?;
            let service = find(id).ok_or_else(|| format!("unknown connector '{id}'"))?;
            for line in register(home, service) {
                println!("{line}");
            }
        }
        Some("add-custom") => {
            let name = args
                .get(1)
                .ok_or("usage: connectors add-custom <name> <url>")?;
            let url = args
                .get(2)
                .ok_or("usage: connectors add-custom <name> <url>")?;
            if !url.contains("://") {
                return Err("custom MCP url must include a scheme".into());
            }
            let id = format!(
                "custom-{}",
                name.to_lowercase()
                    .replace(|c: char| !c.is_alphanumeric(), "-")
            );
            let mut customs = load_customs(root);
            customs.retain(|existing| existing.id != id);
            customs.push(CustomService {
                id: id.clone(),
                name: name.clone(),
                url: url.clone(),
            });
            save_customs(root, &customs)?;
            match register_codex(home, &id, url) {
                Ok(_) => println!("added custom connector {id} (registered in Codex)"),
                Err(error) => {
                    println!("added custom connector {id}; Codex registration failed: {error}")
                }
            }
        }
        Some(other) => return Err(format!("unknown connectors action: {other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_expected_services() {
        assert!(find("linear").is_some());
        assert!(find("GitHub").is_some());
        assert!(find("sentry").is_some_and(|s| s.path == PathKind::Server));
        assert!(find("figma").is_some_and(|s| s.path == PathKind::Composio));
        assert!(find("nope").is_none());
        assert!(CATALOG
            .iter()
            .all(|s| !s.id.is_empty() && !s.name.is_empty()));
    }

    #[test]
    fn codex_registration_is_idempotent_and_detectable() {
        let home = tempfile::tempdir().unwrap();
        let service = find("sentry").unwrap();
        let outcomes = register_codex(home.path(), service.id, service.url.unwrap()).unwrap();
        assert!(outcomes);
        let again = register_codex(home.path(), service.id, service.url.unwrap()).unwrap();
        assert!(!again, "second registration is a no-op");
        let status = detect(home.path(), service);
        assert_eq!(status.registered_in, vec!["Codex".to_string()]);
        let text = std::fs::read_to_string(home.path().join(".codex/config.toml")).unwrap();
        assert!(text.contains("[mcp_servers.sentry]"));
        assert!(text.contains("https://mcp.sentry.dev/mcp"));
    }

    #[test]
    fn scaffold_and_list_plugins() {
        let root = tempfile::tempdir().unwrap();
        let dir = scaffold_plugin(root.path(), "My Cool Tool").unwrap();
        assert!(dir.join("plugin.json").is_file());
        assert!(dir.join("SKILL.md").is_file());
        assert!(
            scaffold_plugin(root.path(), "My Cool Tool").is_err(),
            "refuses overwrite"
        );
        let plugins = list_plugins(root.path());
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].name, "my-cool-tool");
    }

    #[test]
    fn customs_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let customs = vec![CustomService {
            id: "custom-x".into(),
            name: "X".into(),
            url: "https://example.com/mcp".into(),
        }];
        save_customs(root.path(), &customs).unwrap();
        assert_eq!(load_customs(root.path()), customs);
    }
}
