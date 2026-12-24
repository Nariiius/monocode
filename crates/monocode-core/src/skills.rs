//! Skill discovery ported from the retired Tauri backend. No UI or transport dependencies.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::scm::shell::dirs_home;
fn expand_home(path: &str) -> PathBuf {
    crate::scm::expand_home(Path::new(path))
}

const MAX_SKILLS: usize = 5_000;
const MAX_FRONTMATTER_BYTES: usize = 16 * 1024;
const LIBRARY_AVAILABILITY_FILE: &str = ".monocode-availability.json";

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSkill {
    pub name: String,
    pub description: String,
    pub path: String,
    pub scope: String,
    pub source: String,
}

pub const GLOBAL_SCOPE: &str = "global";

/// Monocode's allowlists for one installed file. An absent list permits every
/// project or provider. A present list permits only its members.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Availability {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<String>>,
}

impl Availability {
    pub fn valid(&self) -> bool {
        self.projects.as_ref().is_none_or(|paths| !paths.is_empty())
            && self.providers.as_ref().is_none_or(|ids| !ids.is_empty())
    }

    fn allows(&self, project: &str, provider: Option<crate::provider::Kind>) -> bool {
        self.projects.as_ref().is_none_or(|projects| {
            !project.is_empty()
                && project != "~"
                && projects
                    .iter()
                    .any(|path| crate::files::is_equal_or_inside(project, path))
        }) && self.providers.as_ref().is_none_or(|providers| {
            provider.is_some_and(|kind| providers.iter().any(|id| id == kind.id()))
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub global_root: Option<PathBuf>,
    pub disabled_paths: Vec<String>,
    pub availability: HashMap<String, Availability>,
    /// The project associated with a conversation, even when its execution
    /// directory is a linked worktree outside the project.
    pub project: Option<String>,
}

impl Catalog {
    pub fn list_for(
        &self,
        cwd: &str,
        provider: Option<crate::provider::Kind>,
    ) -> Vec<DiscoveredSkill> {
        self.resolve(cwd, provider).0
    }

    pub(crate) fn resolve(
        &self,
        cwd: &str,
        provider: Option<crate::provider::Kind>,
    ) -> (Vec<DiscoveredSkill>, HashSet<String>) {
        let project = self.project.as_deref().unwrap_or(cwd);
        let mut excluded = self.disabled_paths.clone();
        excluded.extend(
            self.availability
                .iter()
                .filter(|(_, rule)| !rule.allows(project, provider))
                .map(|(path, _)| path.clone()),
        );
        let restricted_names: HashSet<_> = self
            .global_root
            .as_deref()
            .into_iter()
            .flat_map(|root| scan_root(root, GLOBAL_SCOPE, "monocode"))
            .filter(|skill| {
                !library_availability(Path::new(&skill.path))
                    .is_ok_and(|rule| rule.allows(project, provider))
            })
            .map(|skill| skill.name)
            .collect();
        let mut skills = discover_skills(cwd, Some(&excluded), false, self.global_root.as_deref());
        // A project or provider copy with the same slash name cannot bypass a
        // restriction on the library entry that normally owns that invocation.
        skills.retain(|skill| !restricted_names.contains(&skill.name));
        (skills, restricted_names)
    }
}

struct DisabledFilter {
    normalized: HashSet<String>,
    canonical: HashSet<PathBuf>,
}

impl DisabledFilter {
    fn new(paths: Option<&[String]>) -> Option<Self> {
        let paths = paths?;
        if paths.is_empty() {
            return None;
        }
        let normalized = paths
            .iter()
            .map(|p| normalize_path_for_compare(p))
            .collect();
        let canonical = paths
            .iter()
            .filter_map(|p| std::fs::canonicalize(expand_home(p)).ok())
            .collect();
        Some(Self {
            normalized,
            canonical,
        })
    }

    fn is_disabled(&self, path: &str) -> bool {
        let normalized = normalize_path_for_compare(path);
        if self.normalized.contains(&normalized) {
            return true;
        }
        if !self.canonical.is_empty() {
            if let Ok(canon) = std::fs::canonicalize(path) {
                if self.canonical.contains(&canon) {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(windows)]
fn normalize_path_for_compare(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = stripped.to_string();
    }
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    s.to_lowercase()
}

#[cfg(not(windows))]
fn normalize_path_for_compare(path: &str) -> String {
    path.to_string()
}

/// Skills visible for the open project: `.agents/skills` first, then native
/// harness folders. Same name: earlier roots win.
/// Excludes disabled paths before deduplication so lower-priority enabled
/// same-name files can fall through.
pub fn list_skills(
    cwd: String,
    disabled_paths: Option<Vec<String>>,
) -> Result<Vec<DiscoveredSkill>, String> {
    Ok(discover_skills(
        &cwd,
        disabled_paths.as_deref(),
        false,
        None,
    ))
}

pub fn list_managed_skills(
    cwd: &str,
    codex: &crate::accounts::Profile,
    claude: &crate::accounts::Profile,
    global_root: &Path,
) -> Vec<DiscoveredSkill> {
    use crate::provider::Kind;
    let mut skills = discover_skills(cwd, None, true, Some(global_root));
    let mut paths: HashSet<_> = skills.iter().map(|skill| skill.path.clone()).collect();
    for (kind, profile) in [(Kind::Codex, codex), (Kind::Claude, claude)] {
        if let Ok(home) = profile.home(kind) {
            for skill in scan_root(&home.join("skills"), "user", kind.id()) {
                if skills.len() >= MAX_SKILLS {
                    break;
                }
                if paths.insert(skill.path.clone()) {
                    skills.push(skill);
                }
            }
        }
    }
    skills.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    skills
}

fn skill_key(skill: &DiscoveredSkill, all_files: bool) -> String {
    if all_files {
        skill.path.clone()
    } else {
        skill.name.clone()
    }
}

fn discover_skills(
    cwd: &str,
    disabled_paths: Option<&[String]>,
    all_files: bool,
    global_root: Option<&Path>,
) -> Vec<DiscoveredSkill> {
    let project = expand_home(cwd);
    let home = dirs_home().map(PathBuf::from);
    let mut skills = scan_skill_sources(
        &project,
        home.as_deref(),
        disabled_paths,
        all_files,
        global_root,
    );
    let disabled = DisabledFilter::new(disabled_paths);
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".codex")));
    if let Some(codex_home) = codex_home {
        let mut seen: HashSet<_> = skills
            .iter()
            .map(|skill| skill_key(skill, all_files))
            .collect();
        for root in [codex_home.join("skills"), codex_home.join("skills/.system")] {
            for skill in scan_root(&root, "user", "codex") {
                if skills.len() >= MAX_SKILLS {
                    break;
                }
                if !disabled
                    .as_ref()
                    .is_some_and(|f| f.is_disabled(&skill.path))
                    && seen.insert(skill_key(&skill, all_files))
                {
                    skills.push(skill);
                }
            }
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
    }
    skills
}

pub(crate) fn list_skills_from(
    project: &Path,
    home: Option<&Path>,
    disabled_paths: Option<&[String]>,
) -> Vec<DiscoveredSkill> {
    scan_skill_sources(project, home, disabled_paths, false, None)
}

fn scan_skill_sources(
    project: &Path,
    home: Option<&Path>,
    disabled_paths: Option<&[String]>,
    all_files: bool,
    global_root: Option<&Path>,
) -> Vec<DiscoveredSkill> {
    let disabled_filter = DisabledFilter::new(disabled_paths);
    let mut by_name: HashMap<String, DiscoveredSkill> = HashMap::new();
    let mut seen_roots: HashSet<PathBuf> = HashSet::new();

    let mut add_root = |root: PathBuf, scope: &str, source: &str| {
        if by_name.len() >= MAX_SKILLS {
            return;
        }
        let key = std::fs::canonicalize(&root).unwrap_or(root.clone());
        if !seen_roots.insert(key) {
            return;
        }
        for skill in scan_root(&root, scope, source) {
            if disabled_filter
                .as_ref()
                .is_some_and(|f| f.is_disabled(&skill.path))
            {
                continue;
            }
            if by_name.len() >= MAX_SKILLS {
                break;
            }
            by_name.entry(skill_key(&skill, all_files)).or_insert(skill);
        }
    };

    // Highest priority first so later roots cannot replace a name.
    if let Some(root) = global_root {
        add_root(root.to_path_buf(), GLOBAL_SCOPE, "monocode");
    }
    add_root(project.join(".agents/skills"), "project", "agents");
    if let Some(home) = home {
        add_root(home.join(".agents/skills"), "user", "agents");
    }

    for (dir, source) in [
        (".claude/skills", "claude"),
        (".cursor/skills", "cursor"),
        (".codex/skills", "codex"),
        (".opencode/skills", "opencode"),
        (".pi/skills", "pi"),
        (".omp/skills", "omp"),
        (".fx/skills", "fx"),
        (".grok/skills", "grok"),
        (".hermes/skills", "hermes"),
        (".kiro/skills", "kiro"),
    ] {
        add_root(project.join(dir), "project", source);
        if let Some(home) = home {
            add_root(home.join(dir), "user", source);
        }
    }
    add_root(project.join(".devin/skills"), "project", "devin");
    if let Some(home) = home {
        add_root(home.join(".config/opencode/skills"), "user", "opencode");
        add_root(home.join(".gemini/config/skills"), "user", "antigravity");
        for provider in ["pi", "omp"] {
            let root = pi_agent_home(home, provider)
                .unwrap_or_else(|| home.join(format!(".{provider}/agent")));
            add_root(root.join("skills"), "user", provider);
        }
        add_root(hermes_home(home).join("skills"), "user", "hermes");
        add_root(kiro_home(home).join("skills"), "user", "kiro");
        // New-provider roots come after every pre-existing root so an
        // identically named skill can never shadow an established provider.
        let root = home.join(".gemini/antigravity/skills");
        if root.is_dir() {
            add_root(root, "user", "antigravity");
        }
        add_root(devin_config_home(home).join("skills"), "user", "devin");
        for (root, scope, namespace) in claude_plugin_skill_roots(home, project) {
            add_namespaced_root(
                &mut by_name,
                root,
                scope,
                "claude",
                &namespace,
                disabled_filter.as_ref(),
                all_files,
            );
        }
    }

    let mut out: Vec<DiscoveredSkill> = by_name.into_values().collect();
    out.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    out
}

fn add_namespaced_root(
    by_name: &mut HashMap<String, DiscoveredSkill>,
    root: PathBuf,
    scope: &str,
    source: &str,
    namespace: &str,
    disabled_filter: Option<&DisabledFilter>,
    all_files: bool,
) {
    if by_name.len() >= MAX_SKILLS {
        return;
    }
    for mut skill in scan_root(&root, scope, source) {
        if disabled_filter.is_some_and(|f| f.is_disabled(&skill.path)) {
            continue;
        }
        if by_name.len() >= MAX_SKILLS {
            break;
        }
        skill.name = format!("{namespace}:{}", skill.name);
        by_name.entry(skill_key(&skill, all_files)).or_insert(skill);
    }
}

fn claude_plugin_skill_roots(home: &Path, project: &Path) -> Vec<(PathBuf, &'static str, String)> {
    let registry = home.join(".claude/plugins/installed_plugins.json");
    let Ok(raw) = std::fs::read_to_string(registry) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let Some(plugins) = value.get("plugins").and_then(|value| value.as_object()) else {
        return Vec::new();
    };

    let mut roots = Vec::new();
    for (plugin_id, installed) in plugins {
        if !claude_plugin_enabled(home, project, plugin_id) {
            continue;
        }
        let namespace = plugin_id
            .rsplit_once('@')
            .map(|(name, _)| name)
            .unwrap_or(plugin_id);
        if !is_valid_skill_name(namespace) {
            continue;
        }
        let entries: Vec<&serde_json::Value> = match installed.as_array() {
            Some(entries) => entries.iter().collect(),
            None if installed.is_object() => vec![installed],
            None => continue,
        };
        for entry in entries {
            let Some(install_path) = entry.get("installPath").and_then(|value| value.as_str())
            else {
                continue;
            };
            let scope = match entry.get("scope").and_then(|value| value.as_str()) {
                Some("project" | "local") => {
                    let Some(project_path) =
                        entry.get("projectPath").and_then(|value| value.as_str())
                    else {
                        continue;
                    };
                    if !path_is_within(project, &resolve_home_path(project_path, home)) {
                        continue;
                    }
                    "project"
                }
                Some("user") | None => "user",
                Some(_) => continue,
            };
            roots.push((
                resolve_home_path(install_path, home).join("skills"),
                scope,
                namespace.to_string(),
            ));
        }
    }
    roots.sort_by_key(|(_, scope, _)| if *scope == "project" { 0 } else { 1 });
    roots
}

fn resolve_home_path(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        home.join(path)
    }
}

fn claude_plugin_enabled(home: &Path, project: &Path, plugin_id: &str) -> bool {
    if let Some(enabled) = managed_plugin_setting(plugin_id) {
        return enabled;
    }
    let project_root = claude_settings_project_root(project);
    for settings in [
        project_root.join(".claude/settings.local.json"),
        project_root.join(".claude/settings.json"),
        home.join(".claude/settings.json"),
    ] {
        if let Some(enabled) = plugin_setting(&settings, plugin_id) {
            return enabled;
        }
    }
    true
}

fn claude_settings_project_root(project: &Path) -> PathBuf {
    for candidate in project.ancestors() {
        let claude = candidate.join(".claude");
        if claude.join("settings.local.json").is_file() || claude.join("settings.json").is_file() {
            return candidate.to_path_buf();
        }
    }
    project.to_path_buf()
}

fn plugin_setting(path: &Path, plugin_id: &str) -> Option<bool> {
    let raw = std::fs::read_to_string(path).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    value.get("enabledPlugins")?.get(plugin_id)?.as_bool()
}

fn managed_plugin_setting(plugin_id: &str) -> Option<bool> {
    let root = managed_settings_root()?;
    managed_plugin_setting_from_root(&root, plugin_id)
}

fn managed_plugin_setting_from_root(root: &Path, plugin_id: &str) -> Option<bool> {
    let mut value = plugin_setting(&root.join("managed-settings.json"), plugin_id);
    let dir = root.join("managed-settings.d");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().and_then(|ext| ext.to_str()) == Some("json")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| !name.starts_with('.'))
        })
        .collect();
    files.sort();
    for file in files {
        if let Some(enabled) = plugin_setting(&file, plugin_id) {
            value = Some(enabled);
        }
    }
    value
}

fn managed_settings_root() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        return Some(PathBuf::from("/Library/Application Support/ClaudeCode"));
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        return Some(PathBuf::from("/etc/claude-code"));
    }
    #[cfg(target_os = "windows")]
    {
        return Some(PathBuf::from(r"C:\Program Files\ClaudeCode"));
    }
    #[allow(unreachable_code)]
    None
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let Ok(path) = std::fs::canonicalize(path) else {
        return false;
    };
    let Ok(root) = std::fs::canonicalize(root) else {
        return false;
    };
    path == root || path.starts_with(root)
}

fn scan_root(root: &Path, scope: &str, source: &str) -> Vec<DiscoveredSkill> {
    let Ok(reader) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in reader.flatten() {
        let dir = ent.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(folder) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if folder.starts_with('.') || folder == "skills-cursor" {
            continue;
        }
        let skill_md = skill_md_path(&dir);
        let Some(skill_md) = skill_md else { continue };
        let Ok(bytes) = read_prefix(&skill_md, MAX_FRONTMATTER_BYTES) else {
            continue;
        };
        let Some(text) = utf8_prefix(bytes) else {
            continue;
        };
        let fallback = slug_name(folder);
        if fallback.is_empty() {
            continue;
        }
        let (name, description) = parse_frontmatter(&text, &fallback);
        if name.is_empty() {
            continue;
        }
        out.push(DiscoveredSkill {
            name,
            description,
            path: crate::scm::path_to_js(&skill_md),
            scope: scope.to_string(),
            source: source.to_string(),
        });
    }
    out
}

fn skill_md_path(dir: &Path) -> Option<PathBuf> {
    let upper = dir.join("SKILL.md");
    if upper.is_file() {
        return Some(upper);
    }
    let lower = dir.join("skill.md");
    if lower.is_file() {
        return Some(lower);
    }
    None
}

fn read_prefix(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(max.min(4096));
    file.take(max as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Decodes the bytes from `read_prefix`, which can stop in the middle of a
/// multi-byte character. Removes an incomplete character at the end.
/// Rejects other invalid UTF-8.
fn utf8_prefix(bytes: Vec<u8>) -> Option<String> {
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(err) if err.utf8_error().error_len().is_none() => {
            let valid = err.utf8_error().valid_up_to();
            let mut bytes = err.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).ok()
        }
        Err(_) => None,
    }
}

fn parse_frontmatter(text: &str, fallback: &str) -> (String, String) {
    let trimmed = text.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed.strip_prefix("---") else {
        return (fallback.to_string(), String::new());
    };
    let rest = rest.strip_prefix('\r').unwrap_or(rest);
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    let end = rest
        .find("\n---")
        .or_else(|| rest.find("\r\n---"))
        .unwrap_or(rest.len());
    let yaml = &rest[..end];

    let mut name: Option<String> = None;
    let mut description = String::new();
    let mut in_desc = false;
    let mut fold_desc = false;

    for raw in yaml.lines() {
        if in_desc {
            if is_yaml_indent(raw) {
                let piece = raw.trim();
                if piece.is_empty() {
                    continue;
                }
                if !description.is_empty() {
                    description.push(if fold_desc { ' ' } else { '\n' });
                }
                description.push_str(piece);
                continue;
            }
            in_desc = false;
        }

        let line = raw.trim_end();
        if let Some(value) = yaml_value(line, "name") {
            name = Some(unquote(&value));
        } else if let Some(value) = yaml_value(line, "description") {
            let value = value.trim();
            if is_folded_scalar(value) {
                in_desc = true;
                fold_desc = value.starts_with('>');
                description.clear();
            } else {
                description = unquote(value);
            }
        }
    }

    let folder = fallback.to_string();
    let name = name.filter(|n| is_valid_skill_name(n)).unwrap_or(folder);
    (name, description.trim().to_string())
}

fn yaml_value(line: &str, key: &str) -> Option<String> {
    let line = line.trim_start();
    let prefix = format!("{key}:");
    line.strip_prefix(&prefix)
        .map(|rest| rest.trim().to_string())
}

fn is_folded_scalar(value: &str) -> bool {
    value.starts_with('>') || value.starts_with('|')
}

fn is_yaml_indent(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t')
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

pub fn is_valid_skill_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let mut prev_dash = true;
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            prev_dash = false;
            continue;
        }
        if ch == '-' && i > 0 && !prev_dash {
            prev_dash = true;
            continue;
        }
        return false;
    }
    !prev_dash
}

pub fn slug_name(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 64 {
        out.truncate(64);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

pub const CREATE_PROVIDERS: &[(&str, &str)] = &[
    ("agents", "Shared"),
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("cursor", "Cursor"),
    ("grok", "Grok Build"),
    ("opencode", "OpenCode"),
    ("pi", "Pi"),
    ("omp", "omp"),
    ("fx", "fx"),
    ("hermes", "Hermes Agent"),
    ("antigravity", "Antigravity"),
    ("devin", "Devin"),
    ("kiro", "Kiro"),
];

pub(crate) fn devin_config_home(home: &Path) -> PathBuf {
    let variable = if cfg!(windows) {
        "APPDATA"
    } else {
        "XDG_CONFIG_HOME"
    };
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            home.join(if cfg!(windows) {
                "AppData/Roaming"
            } else {
                ".config"
            })
        })
        .join("devin")
}

pub(crate) fn pi_agent_home(home: &Path, provider: &str) -> Option<PathBuf> {
    if provider == "omp" {
        let root = std::env::var_os("PI_CONFIG_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".omp"));
        if let Some(profile) =
            std::env::var_os("OMP_PROFILE").or_else(|| std::env::var_os("PI_PROFILE"))
        {
            let profile = profile.to_str().unwrap_or("");
            if !matches!(profile, "" | "default")
                && profile
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Some(root.join("profiles").join(profile).join("agent"));
            }
        }
        if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
        {
            return Some(dir);
        }
        return Some(root.join("agent"));
    }
    std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

pub(crate) fn hermes_home(home: &Path) -> PathBuf {
    std::env::var_os("HERMES_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".hermes"))
}

pub(crate) fn kiro_home(home: &Path) -> PathBuf {
    std::env::var_os("KIRO_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && !home.starts_with(dir))
        .unwrap_or_else(|| home.join(".kiro"))
}

pub fn skill_directory(provider: &str, personal: bool) -> Option<&'static str> {
    Some(match (provider, personal) {
        ("agents", _) | ("antigravity", false) => ".agents/skills",
        ("claude", _) => ".claude/skills",
        ("codex", _) => ".agents/skills",
        ("cursor", _) => ".cursor/skills",
        ("grok", _) => ".grok/skills",
        ("opencode", false) => ".opencode/skills",
        ("opencode", true) => ".config/opencode/skills",
        ("pi", false) => ".pi/skills",
        ("pi", true) => ".pi/agent/skills",
        ("omp", false) => ".omp/skills",
        ("omp", true) => ".omp/agent/skills",
        ("fx", true) => ".fx/skills",
        ("hermes", true) => ".hermes/skills",
        ("antigravity", true) => ".gemini/config/skills",
        ("devin", false) => ".devin/skills",
        ("devin", true) => ".config/devin/skills",
        ("kiro", _) => ".kiro/skills",
        _ => return None,
    })
}

/// Create the same starter SKILL.md as React. Existing skills are never overwritten.
pub fn create_blank(cwd: &str, raw: &str, personal: bool) -> Result<PathBuf, String> {
    create_for_provider(cwd, raw, personal, "agents", &Default::default())
}

pub fn skill_destination(
    cwd: &str,
    provider: &str,
    personal: bool,
    profile: &crate::accounts::Profile,
) -> Result<PathBuf, String> {
    use crate::provider::Kind;
    let personal = personal || cwd.is_empty() || cwd == "~";
    let relative = skill_directory(provider, personal)
        .ok_or("This provider has no skill directory for that scope")?;
    if !personal {
        return Ok(expand_home(cwd).join(relative));
    }
    let home = PathBuf::from(dirs_home().ok_or("Home directory not found")?);
    let path = match provider {
        "claude" => Some(profile.home(Kind::Claude)?.join("skills")),
        "codex" if profile.directory(Kind::Codex)?.is_some() => {
            Some(profile.home(Kind::Codex)?.join("skills"))
        }
        "pi" | "omp" => pi_agent_home(&home, provider).map(|dir| dir.join("skills")),
        "kiro" => Some(kiro_home(&home).join("skills")),
        "hermes" => Some(hermes_home(&home).join("skills")),
        "devin" => Some(devin_config_home(&home).join("skills")),
        _ => None,
    };
    Ok(path.unwrap_or_else(|| home.join(relative)))
}

pub fn create_for_provider(
    cwd: &str,
    raw: &str,
    personal: bool,
    provider: &str,
    profile: &crate::accounts::Profile,
) -> Result<PathBuf, String> {
    let dir = skill_destination(cwd, provider, personal, profile)?;
    create_in(&dir, raw)
}

pub fn create_global(dir: &Path, raw: &str) -> Result<PathBuf, String> {
    create_library_skill(dir, raw, &Availability::default())
}

pub fn create_library_skill(dir: &Path, raw: &str, rule: &Availability) -> Result<PathBuf, String> {
    let name = starter_name(raw)?;
    publish_library_skill(dir, &name, rule, |_, entry| {
        std::fs::write(entry, starter_body(&name))
    })
}

fn starter_name(raw: &str) -> Result<String, String> {
    let name = slug_name(raw)
        .chars()
        .take(64)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned();
    if !is_valid_skill_name(&name) {
        return Err("Use a lowercase name with letters, numbers, and hyphens.".into());
    }
    Ok(name)
}

fn create_in(dir: &Path, raw: &str) -> Result<PathBuf, String> {
    let name = starter_name(raw)?;
    let folder = dir.join(&name);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join("SKILL.md");
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("Could not create skill: {e}"))?;
    file.write_all(starter_body(&name).as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(path)
}

fn starter_body(name: &str) -> String {
    let title = name
        .split('-')
        .map(|s| {
            let mut chars = s.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "---\nname: {name}\ndescription: {title}. Use when the user asks to {}.\n---\n\n# {title}\n\n## Instructions\n\n",
        name.replace('-', " ")
    )
}

/// Import a complete skill folder, publishing its entry point only after its
/// resources have been copied. The source and any existing install stay intact.
pub fn install_global(root: &Path, source: &Path) -> Result<PathBuf, String> {
    import_library_skill(root, source, &Availability::default())
}

pub fn import_library_skill(
    root: &Path,
    source: &Path,
    rule: &Availability,
) -> Result<PathBuf, String> {
    let source = source
        .canonicalize()
        .map_err(|e| format!("Could not open skill folder: {e}"))?;
    let entry = skill_md_path(&source).ok_or("Choose a folder containing SKILL.md.")?;
    let fallback = slug_name(
        source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    );
    let text = utf8_prefix(read_prefix(&entry, MAX_FRONTMATTER_BYTES).map_err(|e| e.to_string())?)
        .ok_or("SKILL.md must be UTF-8 text.")?;
    let (name, _) = parse_frontmatter(&text, &fallback);
    if !is_valid_skill_name(&name) {
        return Err("SKILL.md needs a lowercase name with letters, numbers, and hyphens.".into());
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    if root
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(&source)
    {
        return Err("The skill folder contains the Monocode library.".into());
    }
    publish_library_skill(root, &name, rule, |dest, staged_entry| {
        for item in std::fs::read_dir(&source)? {
            let item = item?;
            if !item.file_name().eq_ignore_ascii_case("SKILL.md")
                && !item
                    .file_name()
                    .eq_ignore_ascii_case(LIBRARY_AVAILABILITY_FILE)
            {
                copy_skill_resource(&item.path(), &dest.join(item.file_name()))?;
            }
        }
        copy_skill_resource(&entry, staged_entry)
    })
}

pub fn library_availability(skill: &Path) -> std::io::Result<Availability> {
    let parent = skill
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing skill folder"))?;
    match read_prefix(&parent.join(LIBRARY_AVAILABILITY_FILE), 128 * 1024 + 1) {
        Ok(bytes) if bytes.len() <= 128 * 1024 => Ok(serde_json::from_slice(&bytes)?),
        Ok(_) => Err(std::io::Error::other("Skill availability is too large")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Availability::default()),
        Err(error) => Err(error),
    }
}

pub fn set_library_availability(
    root: &Path,
    skill: &Path,
    rule: &Availability,
) -> Result<(), String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let skill = skill.canonicalize().map_err(|e| e.to_string())?;
    let folder = skill.parent().ok_or("Missing skill folder")?;
    if folder.parent() != Some(root.as_path())
        || !skill
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
    {
        return Err("The skill file is outside the Monocode library.".into());
    }
    write_library_availability(folder, rule)
        .map_err(|e| format!("Could not save availability: {e}"))
}

fn write_library_availability(folder: &Path, rule: &Availability) -> std::io::Result<()> {
    if !rule.valid() {
        return Err(std::io::Error::other(
            "Choose at least one project or provider for each active limit.",
        ));
    }
    let mut stage = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(stage.as_file_mut(), rule)?;
    stage.persist(folder.join(LIBRARY_AVAILABILITY_FILE))?;
    Ok(())
}

fn publish_library_skill(
    root: &Path,
    name: &str,
    rule: &Availability,
    prepare: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let dest = root.join(name);
    std::fs::create_dir(&dest).map_err(|e| format!("Could not install {name}: {e}"))?;
    let result = (|| {
        if rule != &Availability::default() {
            write_library_availability(&dest, rule)?;
        }
        let stage = tempfile::NamedTempFile::new_in(&dest)?;
        prepare(&dest, stage.path())?;
        stage.persist_noclobber(dest.join("SKILL.md"))?;
        Ok::<_, std::io::Error>(dest.join("SKILL.md"))
    })();
    result.map_err(|e| {
        let _ = std::fs::remove_dir_all(&dest);
        format!("Could not install {name}: {e}")
    })
}

fn copy_skill_resource(source: &Path, dest: &Path) -> std::io::Result<()> {
    let kind = source.symlink_metadata()?.file_type();
    if kind.is_file() {
        std::fs::copy(source, dest)?;
    } else if kind.is_dir() {
        std::fs::create_dir(dest)?;
        for item in std::fs::read_dir(source)? {
            let item = item?;
            copy_skill_resource(&item.path(), &dest.join(item.file_name()))?;
        }
    } else {
        return Err(std::io::Error::other(format!(
            "{} is a symbolic link or special file",
            source.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn global_install_copies_resources_and_preserves_existing_skills() {
        use std::fs;
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        fs::create_dir_all(source.join("references")).unwrap();
        let body = "---\nname: demo-skill\ndescription: Demo\n---\nInstructions";
        fs::write(source.join("SKILL.md"), body).unwrap();
        fs::write(source.join("references/guide.md"), "A reference").unwrap();
        let root = directory.path().join("global");
        let installed = super::install_global(&root, &source).unwrap();
        assert_eq!(installed, root.join("demo-skill/SKILL.md"));
        assert_eq!(fs::read_to_string(&installed).unwrap(), body);
        assert_eq!(
            fs::read_to_string(root.join("demo-skill/references/guide.md")).unwrap(),
            "A reference"
        );
        fs::write(source.join("SKILL.md"), format!("{body} changed")).unwrap();
        assert!(super::install_global(&root, &source).is_err());
        assert_eq!(fs::read_to_string(installed).unwrap(), body);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_global_install_leaves_the_name_available_to_retry() {
        use std::{fs, os::unix::fs::symlink};
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("demo-skill");
        let root = directory.path().join("global");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("SKILL.md"), "Instructions").unwrap();
        let link = source.join("unsupported-link");
        symlink(&source, &link).unwrap();
        assert!(super::install_global(&root, &source).is_err());
        assert!(!root.join("demo-skill").exists());
        fs::remove_file(link).unwrap();
        assert!(super::install_global(&root, &source).is_ok());
    }

    #[test]
    fn settings_shows_each_provider_file_when_skill_names_match() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path().to_str().unwrap();
        let profile = Default::default();
        let claude = super::create_for_provider(cwd, "repeat", false, "claude", &profile).unwrap();
        let kiro = super::create_for_provider(cwd, "repeat", false, "kiro", &profile).unwrap();
        assert!(kiro.ends_with(".kiro/skills/repeat/SKILL.md"));
        let picker = super::scan_skill_sources(directory.path(), None, None, false, None);
        assert_eq!(picker.len(), 1);
        let managed = super::scan_skill_sources(directory.path(), None, None, true, None);
        assert_eq!(managed.len(), 2);
        assert!(managed
            .iter()
            .any(|skill| std::path::Path::new(&skill.path) == claude));
        assert!(managed
            .iter()
            .any(|skill| std::path::Path::new(&skill.path) == kiro));
    }

    #[test]
    fn starter_skills_validate_and_never_replace_existing_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = super::create_blank(dir.path().to_str().unwrap(), "My Skill", false).unwrap();
        assert!(path.ends_with(".agents/skills/my-skill/SKILL.md"));
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(before.contains("description: My Skill. Use when the user asks to my skill."));
        assert!(super::create_blank(dir.path().to_str().unwrap(), "my-skill", false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(super::create_blank(dir.path().to_str().unwrap(), "!!!", false).is_err());
    }

    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(label: &str) -> Tmp {
        loop {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "monocode-skills-{label}-{}-{stamp}-{seq}",
                std::process::id()
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Tmp(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{}", error),
            }
        }
    }

    fn write_skill(root: &Path, folder: &str, body: &str) {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
    }

    fn write_plugin_setting(root: &Path, file: &str, plugin_id: &str, enabled: bool) {
        let dir = root.join(".claude");
        std::fs::create_dir_all(&dir).unwrap();
        let settings = serde_json::json!({
            "enabledPlugins": { plugin_id: enabled }
        });
        std::fs::write(dir.join(file), serde_json::to_vec(&settings).unwrap()).unwrap();
    }

    #[test]
    fn parse_frontmatter_reads_name_and_folded_description() {
        let (name, desc) = parse_frontmatter(
            "---\nname: review-pr\ndescription: >\n  Review pull requests.\n  Use when asked to review.\n---\n\n# hi\n",
            "fallback",
        );
        assert_eq!(name, "review-pr");
        assert_eq!(desc, "Review pull requests. Use when asked to review.");
    }

    #[test]
    fn parse_frontmatter_falls_back_to_folder_name() {
        let (name, desc) = parse_frontmatter("# no yaml\n", "create-skill");
        assert_eq!(name, "create-skill");
        assert_eq!(desc, "");
    }

    #[test]
    fn utf8_prefix_drops_only_a_cut_character() {
        // 2-byte, 3-byte and 4-byte characters, with each possible cut.
        for text in ["abж", "ab€", "ab😀"] {
            let bytes = text.as_bytes();
            let last = text.chars().last().unwrap().len_utf8();
            for removed in 1..last {
                let cut = bytes[..bytes.len() - removed].to_vec();
                assert_eq!(utf8_prefix(cut).as_deref(), Some("ab"));
            }
            assert_eq!(utf8_prefix(bytes.to_vec()).as_deref(), Some(text));
        }
        assert_eq!(utf8_prefix(vec![b'a', 0xff, b'b']), None);
    }

    #[test]
    fn lists_large_skill_when_prefix_cuts_a_character() {
        let project = tmp("proj");
        let home = tmp("home");
        let mut body = String::from("---\nname: big-cyrillic\ndescription: Big skill\n---\n");
        // Put the first byte of a 2-byte character at the last byte of the prefix.
        while body.len() < MAX_FRONTMATTER_BYTES - 1 {
            body.push('x');
        }
        body.push_str(&"ж".repeat(1_000));
        write_skill(&home.0.join(".agents/skills"), "big-cyrillic", &body);

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let skill = skills.iter().find(|s| s.name == "big-cyrillic").unwrap();
        assert_eq!(skill.description, "Big skill");
    }

    #[test]
    fn agents_skills_win_over_provider_dirs() {
        let project = tmp("proj");
        let home = tmp("home");
        write_skill(
            &project.0.join(".agents/skills"),
            "ship",
            "---\nname: ship\ndescription: MonoCode ship\n---\n",
        );
        write_skill(
            &project.0.join(".claude/skills"),
            "ship",
            "---\nname: ship\ndescription: Claude ship\n---\n",
        );
        write_skill(
            &home.0.join(".agents/skills"),
            "greet",
            "---\nname: greet\ndescription: Hello\n---\n",
        );
        write_skill(
            &project.0.join(".cursor/skills"),
            "cursor-only",
            "---\nname: cursor-only\ndescription: Cursor native\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let ship = skills.iter().find(|s| s.name == "ship").unwrap();
        assert_eq!(ship.description, "MonoCode ship");
        assert_eq!(ship.source, "agents");
        assert_eq!(ship.scope, "project");

        let greet = skills.iter().find(|s| s.name == "greet").unwrap();
        assert_eq!(greet.scope, "user");
        assert_eq!(greet.source, "agents");

        let native = skills.iter().find(|s| s.name == "cursor-only").unwrap();
        assert_eq!(native.source, "cursor");
        assert_eq!(native.scope, "project");
    }

    #[test]
    fn lists_large_catalogs_from_every_root() {
        let project = tmp("proj");
        let home = tmp("home");
        for index in 0..1_400 {
            let name = format!("shared-{index:04}");
            write_skill(
                &home.0.join(".agents/skills"),
                &name,
                &format!("---\nname: {name}\ndescription: Shared skill {index}\n---\n"),
            );
        }
        write_skill(
            &home.0.join(".codex/skills"),
            "codex-only",
            "---\nname: codex-only\ndescription: Codex native\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        assert_eq!(skills.len(), 1_401);
        assert!(skills.iter().any(|s| s.name == "shared-1399"));
        let codex = skills.iter().find(|s| s.name == "codex-only").unwrap();
        assert_eq!(codex.source, "codex");
    }

    #[test]
    fn discovers_pi_project_and_user_skills() {
        let project = tmp("proj-pi");
        let home = tmp("home-pi");
        write_skill(
            &project.0.join(".pi/skills"),
            "pi-review",
            "---\nname: pi-review\ndescription: Pi project skill\n---\n",
        );
        write_skill(
            &home.0.join(".pi/agent/skills"),
            "pi-global",
            "---\nname: pi-global\ndescription: Pi user skill\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let project_skill = skills.iter().find(|s| s.name == "pi-review").unwrap();
        assert_eq!(project_skill.source, "pi");
        assert_eq!(project_skill.scope, "project");
        let user_skill = skills.iter().find(|s| s.name == "pi-global").unwrap();
        assert_eq!(user_skill.source, "pi");
        assert_eq!(user_skill.scope, "user");
    }

    #[test]
    fn discovers_fx_project_and_user_skills() {
        let project = tmp("proj-fx");
        let home = tmp("home-fx");
        write_skill(
            &project.0.join(".fx/skills"),
            "fx-review",
            "---\nname: fx-review\ndescription: fx project skill\n---\n",
        );
        write_skill(
            &home.0.join(".fx/skills"),
            "fx-global",
            "---\nname: fx-global\ndescription: fx user skill\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let project_skill = skills.iter().find(|s| s.name == "fx-review").unwrap();
        assert_eq!(project_skill.source, "fx");
        assert_eq!(project_skill.scope, "project");
        let user_skill = skills.iter().find(|s| s.name == "fx-global").unwrap();
        assert_eq!(user_skill.source, "fx");
        assert_eq!(user_skill.scope, "user");
    }

    #[test]
    fn discovers_grok_project_and_user_skills() {
        let project = tmp("proj-grok");
        let home = tmp("home-grok");
        write_skill(
            &project.0.join(".grok/skills"),
            "grok-review",
            "---\nname: grok-review\ndescription: grok project skill\n---\n",
        );
        write_skill(
            &home.0.join(".grok/skills"),
            "grok-global",
            "---\nname: grok-global\ndescription: grok user skill\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let project_skill = skills.iter().find(|s| s.name == "grok-review").unwrap();
        assert_eq!(project_skill.source, "grok");
        assert_eq!(project_skill.scope, "project");
        let user_skill = skills.iter().find(|s| s.name == "grok-global").unwrap();
        assert_eq!(user_skill.source, "grok");
        assert_eq!(user_skill.scope, "user");
    }

    #[test]
    fn discovers_hermes_project_and_user_skills() {
        let project = tmp("proj-hermes");
        let home = tmp("home-hermes");
        write_skill(
            &project.0.join(".hermes/skills"),
            "hermes-review",
            "---\nname: hermes-review\ndescription: Hermes project skill\n---\n",
        );
        write_skill(
            &home.0.join(".hermes/skills"),
            "hermes-global",
            "---\nname: hermes-global\ndescription: Hermes user skill\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let project_skill = skills.iter().find(|s| s.name == "hermes-review").unwrap();
        assert_eq!(project_skill.source, "hermes");
        assert_eq!(project_skill.scope, "project");
        let user_skill = skills.iter().find(|s| s.name == "hermes-global").unwrap();
        assert_eq!(user_skill.source, "hermes");
        assert_eq!(user_skill.scope, "user");
    }

    #[test]
    fn discovers_devin_project_and_user_skills() {
        let project = tmp("proj-devin");
        let home = tmp("home-devin");
        write_skill(
            &project.0.join(".devin/skills"),
            "devin-review",
            "---\nname: devin-review\ndescription: Devin project skill\n---\n",
        );
        write_skill(
            &home.0.join(".config/devin/skills"),
            "devin-global",
            "---\nname: devin-global\ndescription: Devin user skill\n---\n",
        );

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let project_skill = skills.iter().find(|s| s.name == "devin-review").unwrap();
        assert_eq!(project_skill.source, "devin");
        assert_eq!(project_skill.scope, "project");
        let user_skill = skills.iter().find(|s| s.name == "devin-global").unwrap();
        assert_eq!(user_skill.source, "devin");
        assert_eq!(user_skill.scope, "user");
    }

    #[test]
    fn discovers_antigravity_user_skills() {
        let project = tmp("proj-agy");
        let home = tmp("home-agy");
        write_skill(
            &home.0.join(".gemini/antigravity/skills"),
            "agy-review",
            "---\nname: agy-review\ndescription: Antigravity user skill\n---\n",
        );
        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let agy = skills.iter().find(|s| s.name == "agy-review").unwrap();
        assert_eq!(agy.source, "antigravity");
        assert_eq!(agy.scope, "user");
    }

    #[test]
    fn antigravity_skills_do_not_shadow_existing_providers() {
        let project = tmp("proj-agy-shadow");
        let home = tmp("home-agy-shadow");
        for (root, desc) in [
            (home.0.join(".omp/agent/skills"), "OMP agent skill"),
            (
                home.0.join(".gemini/antigravity/skills"),
                "Antigravity user skill",
            ),
        ] {
            write_skill(
                &root,
                "shared-name",
                &format!("---\nname: shared-name\ndescription: {desc}\n---\n"),
            );
        }
        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let skill = skills.iter().find(|s| s.name == "shared-name").unwrap();
        assert_eq!(skill.description, "OMP agent skill");
        assert_eq!(skill.source, "omp");
    }

    #[test]
    fn discovers_installed_claude_plugin_skills() {
        let project = tmp("proj-claude-plugin");
        let home = tmp("home-claude-plugin");
        let plugin = home
            .0
            .join(".claude/plugins/cache/community/workflow-kit/1.2.3");
        write_skill(
            &plugin.join("skills"),
            "quick-plan",
            "---\nname: quick-plan\ndescription: Plan from plugin\n---\n",
        );
        write_skill(
            &home.0.join(".claude/skills"),
            "quick-plan",
            "---\nname: quick-plan\ndescription: Personal plan\n---\n",
        );
        std::fs::create_dir_all(home.0.join(".claude/plugins")).unwrap();
        std::fs::write(
            home.0.join(".claude/plugins/installed_plugins.json"),
            r#"{"version":2,"plugins":{"workflow-kit@community":[{"scope":"user","installPath":"~/.claude/plugins/cache/community/workflow-kit/1.2.3","version":"1.2.3"}]}}"#,
        )
        .unwrap();

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        let skill = skills
            .iter()
            .find(|skill| skill.name == "workflow-kit:quick-plan")
            .unwrap();
        assert_eq!(skill.description, "Plan from plugin");
        assert_eq!(skill.source, "claude");
        assert_eq!(skill.scope, "user");
        assert!(skill
            .path
            .ends_with("workflow-kit/1.2.3/skills/quick-plan/SKILL.md"));
        assert!(skills.iter().any(|skill| skill.name == "quick-plan"));
    }

    #[test]
    fn claude_project_plugins_only_apply_to_their_project() {
        let project = tmp("proj-claude-scoped");
        let other = tmp("other-claude-scoped");
        let home = tmp("home-claude-scoped");
        let plugin = home
            .0
            .join(".claude/plugins/cache/community/workflow-kit/2.0.0");
        write_skill(
            &plugin.join("skills"),
            "feature-delivery",
            "---\nname: feature-delivery\ndescription: Deliver feature\n---\n",
        );
        std::fs::create_dir_all(home.0.join(".claude/plugins")).unwrap();
        let registry = serde_json::json!({
            "version": 2,
            "plugins": {
                "workflow-kit@community": [{
                    "scope": "project",
                    "projectPath": project.0.to_string_lossy(),
                    "installPath": plugin.to_string_lossy(),
                    "version": "2.0.0"
                }]
            }
        });
        std::fs::write(
            home.0.join(".claude/plugins/installed_plugins.json"),
            serde_json::to_vec(&registry).unwrap(),
        )
        .unwrap();

        let nested = project.0.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        let matching = list_skills_from(&nested, Some(&home.0), None);
        let skill = matching
            .iter()
            .find(|skill| skill.name == "workflow-kit:feature-delivery")
            .unwrap();
        assert_eq!(skill.scope, "project");

        let unrelated = list_skills_from(&other.0, Some(&home.0), None);
        assert!(!unrelated
            .iter()
            .any(|skill| skill.name == "workflow-kit:feature-delivery"));
    }

    #[test]
    fn disabled_claude_plugin_skills_are_hidden() {
        let project = tmp("proj-claude-disabled");
        let home = tmp("home-claude-disabled");
        let plugin = home
            .0
            .join(".claude/plugins/cache/community/workflow-kit/1.2.3");
        write_skill(
            &plugin.join("skills"),
            "quick-plan",
            "---\nname: quick-plan\ndescription: Plan from plugin\n---\n",
        );
        std::fs::create_dir_all(home.0.join(".claude/plugins")).unwrap();
        std::fs::write(
            home.0.join(".claude/plugins/installed_plugins.json"),
            r#"{"version":2,"plugins":{"workflow-kit@community":[{"scope":"user","installPath":"~/.claude/plugins/cache/community/workflow-kit/1.2.3","version":"1.2.3"}]}}"#,
        )
        .unwrap();
        write_plugin_setting(&home.0, "settings.json", "workflow-kit@community", false);

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        assert!(!skills
            .iter()
            .any(|skill| skill.name == "workflow-kit:quick-plan"));
    }

    #[test]
    fn claude_plugin_enablement_uses_local_project_user_precedence() {
        let project = tmp("proj-claude-precedence");
        let nested = project.0.join("src");
        let home = tmp("home-claude-precedence");
        std::fs::create_dir_all(&nested).unwrap();
        write_plugin_setting(&home.0, "settings.json", "workflow-kit@community", false);
        write_plugin_setting(&project.0, "settings.json", "workflow-kit@community", true);
        assert!(claude_plugin_enabled(
            &home.0,
            &nested,
            "workflow-kit@community"
        ));
        write_plugin_setting(
            &project.0,
            "settings.local.json",
            "workflow-kit@community",
            false,
        );
        assert!(!claude_plugin_enabled(
            &home.0,
            &nested,
            "workflow-kit@community"
        ));
    }

    #[test]
    fn managed_plugin_settings_apply_dropins_in_order() {
        let root = tmp("managed-settings");
        let plugin_id = "workflow-kit@community";
        let base = serde_json::json!({ "enabledPlugins": { plugin_id: true } });
        std::fs::write(
            root.0.join("managed-settings.json"),
            serde_json::to_vec(&base).unwrap(),
        )
        .unwrap();
        let dropins = root.0.join("managed-settings.d");
        std::fs::create_dir_all(&dropins).unwrap();
        let earlier = serde_json::json!({ "enabledPlugins": { plugin_id: true } });
        let later = serde_json::json!({ "enabledPlugins": { plugin_id: false } });
        std::fs::write(
            dropins.join("10-enable.json"),
            serde_json::to_vec(&earlier).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dropins.join("20-disable.json"),
            serde_json::to_vec(&later).unwrap(),
        )
        .unwrap();

        assert_eq!(
            managed_plugin_setting_from_root(&root.0, plugin_id),
            Some(false)
        );
    }

    #[test]
    fn path_is_within_fails_closed_when_either_path_is_missing() {
        let root = tmp("path-root");
        let nested = root.0.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(path_is_within(&nested, &root.0));
        assert!(!path_is_within(&root.0.join("missing"), &root.0));
        assert!(!path_is_within(&nested, &root.0.join("missing")));
    }

    #[test]
    fn ignores_unregistered_claude_plugin_cache_versions() {
        let project = tmp("proj-claude-stale");
        let home = tmp("home-claude-stale");
        let stale = home
            .0
            .join(".claude/plugins/cache/community/workflow-kit/0.9.0");
        write_skill(
            &stale.join("skills"),
            "stale-skill",
            "---\nname: stale-skill\ndescription: Old cached skill\n---\n",
        );
        std::fs::create_dir_all(home.0.join(".claude/plugins")).unwrap();
        std::fs::write(
            home.0.join(".claude/plugins/installed_plugins.json"),
            r#"{"version":2,"plugins":{}}"#,
        )
        .unwrap();

        let skills = list_skills_from(&project.0, Some(&home.0), None);
        assert!(!skills.iter().any(|skill| skill.name == "stale-skill"));
    }

    #[test]
    fn skips_dirs_without_skill_md() {
        let project = tmp("empty");
        std::fs::create_dir_all(project.0.join(".agents/skills/nope")).unwrap();
        let skills = list_skills_from(&project.0, None, None);
        assert!(skills.is_empty());
    }
    #[test]
    fn disabled_project_skill_falls_back_to_same_name_personal_skill() {
        let project = tmp("proj-fallback");
        let home = tmp("home-fallback");
        write_skill(
            &project.0.join(".agents/skills"),
            "review",
            "---\nname: review\ndescription: Project review\n---\n",
        );
        write_skill(
            &home.0.join(".agents/skills"),
            "review",
            "---\nname: review\ndescription: Personal review\n---\n",
        );

        let project_skill_path =
            crate::scm::path_to_js(&project.0.join(".agents/skills/review/SKILL.md"));
        let personal_skill_path =
            crate::scm::path_to_js(&home.0.join(".agents/skills/review/SKILL.md"));

        // 1. When neither is disabled, project skill wins.
        let enabled_skills = list_skills_from(&project.0, Some(&home.0), None);
        let review = enabled_skills.iter().find(|s| s.name == "review").unwrap();
        assert_eq!(review.description, "Project review");
        assert_eq!(review.path, project_skill_path);
        assert_eq!(review.scope, "project");

        // 2. When only project skill is disabled, personal skill is active fallback.
        let fallback_skills = list_skills_from(
            &project.0,
            Some(&home.0),
            Some(std::slice::from_ref(&project_skill_path)),
        );
        let review = fallback_skills.iter().find(|s| s.name == "review").unwrap();
        assert_eq!(review.description, "Personal review");
        assert_eq!(review.path, personal_skill_path);
        assert_eq!(review.scope, "user");

        // 3. When project skill is re-enabled, project skill wins again.
        let restored_skills = list_skills_from(&project.0, Some(&home.0), Some(&[]));
        let review = restored_skills.iter().find(|s| s.name == "review").unwrap();
        assert_eq!(review.description, "Project review");
        assert_eq!(review.path, project_skill_path);

        // 4. When both are disabled, skill is omitted from catalog.
        let none_skills = list_skills_from(
            &project.0,
            Some(&home.0),
            Some(&[project_skill_path.clone(), personal_skill_path.clone()]),
        );
        assert!(none_skills.iter().all(|s| s.name != "review"));

        // 5. When lower-priority personal skill is disabled, project winner is unaffected.
        let winner_skills = list_skills_from(
            &project.0,
            Some(&home.0),
            Some(std::slice::from_ref(&personal_skill_path)),
        );
        let review = winner_skills.iter().find(|s| s.name == "review").unwrap();
        assert_eq!(review.description, "Project review");
        assert_eq!(review.path, project_skill_path);
    }

    #[cfg(windows)]
    #[test]
    fn disabled_skill_matching_handles_windows_separators_and_case() {
        let project = tmp("proj-sep");
        let home = tmp("home-sep");
        write_skill(
            &project.0.join(".agents/skills"),
            "fmt",
            "---\nname: fmt\ndescription: Project fmt\n---\n",
        );
        write_skill(
            &home.0.join(".agents/skills"),
            "fmt",
            "---\nname: fmt\ndescription: Personal fmt\n---\n",
        );

        // Windows: verify both backslash separator handling and case-insensitivity
        let raw_project_path = project
            .0
            .join(".agents/skills/fmt/SKILL.md")
            .to_string_lossy()
            .replace('/', "\\")
            .to_uppercase();
        let skills = list_skills_from(&project.0, Some(&home.0), Some(&[raw_project_path]));
        let fmt = skills.iter().find(|s| s.name == "fmt").unwrap();
        assert_eq!(fmt.description, "Personal fmt");
        assert_eq!(fmt.scope, "user");
    }

    #[cfg(unix)]
    #[test]
    fn disabled_skill_matching_preserves_distinct_unix_paths_with_backslashes() {
        let project = tmp("proj-unix-bs");
        let skill_with_bs_dir = project.0.join(".agents/skills/a\\b");
        write_skill(
            skill_with_bs_dir.parent().unwrap(),
            "a\\b",
            "---\nname: slash-skill\ndescription: Slash skill\n---\n",
        );
        let nested_file = project.0.join(".agents/skills/a/b/SKILL.md");
        std::fs::create_dir_all(nested_file.parent().unwrap()).unwrap();
        std::fs::write(
            &nested_file,
            "---\nname: nested-skill\ndescription: Nested\n---\n",
        )
        .unwrap();

        assert!(skill_with_bs_dir.join("SKILL.md").exists());
        assert!(nested_file.exists());

        let nested_path = crate::scm::path_to_js(&nested_file);
        let skills = list_skills_from(&project.0, None, Some(&[nested_path]));
        let slash_skill = skills.iter().find(|s| s.name == "slash-skill");
        assert!(
            slash_skill.is_some(),
            "distinct backslash path on Unix must not be disabled by colliding slash path"
        );
    }
}
