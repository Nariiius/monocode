//! Graphify: a persistent, queryable knowledge graph of a project.
//!
//! Two ways a graph exists:
//! - **External** (`<project>/graphify-out/graph.json`, built by the
//!   `graphify` CLI): loaded natively — god nodes, communities, query,
//!   path and explain all run on it without Python at runtime.
//! - **Built-in**: when no `graphify-out/` exists, MonoCode builds the
//!   same node-link shape itself from structural extraction (files,
//!   symbols, imports, name-matched calls) and saves it back to
//!   `graphify-out/graph.json` + `GRAPH_REPORT.md`, so the external
//!   `graphify` tooling can read MonoCode-built graphs too.
//!
//! Honesty rules (mirroring graphify): never invent an edge — calls are
//! name matches, labelled as such; extraction limits are documented in
//! the report and README-facing docs, not hidden.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GNode {
    pub id: String,
    pub label: String,
    /// file | symbol | document | concept (external graphs may differ)
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub community: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GEdge {
    pub source: String,
    pub target: String,
    /// contains | imports | calls | related
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<GNode>,
    pub edges: Vec<GEdge>,
    pub directed: bool,
    /// "graphify-out" (external CLI) | "built-in" (MonoCode extraction)
    pub source: String,
}

type Adjacency<'a> = HashMap<&'a str, Vec<&'a GEdge>>;

impl Graph {
    pub fn adjacency(&self) -> Adjacency<'_> {
        let mut adj: Adjacency = HashMap::new();
        for edge in &self.edges {
            adj.entry(edge.source.as_str()).or_default().push(edge);
            if !self.directed {
                adj.entry(edge.target.as_str()).or_default().push(edge);
            }
        }
        adj
    }

    fn other<'a>(&'a self, edge: &'a GEdge, id: &str) -> &'a str {
        if edge.source == id {
            &edge.target
        } else {
            &edge.source
        }
    }

    pub fn node(&self, id: &str) -> Option<&GNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// Resolve a typed ref: exact id, exact label (any case), or a unique
    /// case-insensitive substring of id/label.
    pub fn resolve(&self, needle: &str) -> Option<String> {
        let needle = needle.trim();
        if needle.is_empty() {
            return None;
        }
        if self.nodes.iter().any(|node| node.id == needle) {
            return Some(needle.to_string());
        }
        let lower = needle.to_lowercase();
        if let Some(node) = self
            .nodes
            .iter()
            .find(|node| node.label.to_lowercase() == lower)
        {
            return Some(node.id.clone());
        }
        let hits: Vec<&GNode> = self
            .nodes
            .iter()
            .filter(|node| {
                node.id.to_lowercase().contains(&lower)
                    || node.label.to_lowercase().contains(&lower)
            })
            .collect();
        (hits.len() == 1).then(|| hits[0].id.clone())
    }

    /// Highest-degree nodes ("god nodes" in graphify terms).
    pub fn god_nodes(&self, limit: usize) -> Vec<(&GNode, usize)> {
        let adj = self.adjacency();
        let mut ranked: Vec<(&GNode, usize)> = self
            .nodes
            .iter()
            .map(|node| (node, adj.get(node.id.as_str()).map(Vec::len).unwrap_or(0)))
            .collect();
        ranked.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.label.cmp(&b.0.label))
                .then_with(|| a.0.id.cmp(&b.0.id))
        });
        ranked.truncate(limit.max(1));
        ranked
    }

    /// Communities grouped by id, largest first.
    pub fn communities(&self) -> Vec<(usize, Vec<&GNode>)> {
        let mut groups: BTreeMap<usize, Vec<&GNode>> = BTreeMap::new();
        for node in &self.nodes {
            groups
                .entry(node.community.unwrap_or(usize::MAX))
                .or_default()
                .push(node);
        }
        let mut out: Vec<(usize, Vec<&GNode>)> = groups.into_iter().collect();
        out.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
        out
    }

    pub fn neighbors(&self, id: &str) -> Vec<(&GEdge, &GNode)> {
        let adj = self.adjacency();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut out = Vec::new();
        if let Some(edges) = adj.get(id) {
            for edge in edges {
                let other_id = self.other(edge, id);
                if seen.insert(other_id) {
                    if let Some(node) = self.node(other_id) {
                        out.push((*edge, node));
                    }
                }
            }
        }
        out
    }

    /// Plain-language node explanation (graphify `explain`).
    pub fn explain(&self, id: &str) -> Option<String> {
        let node = self.node(id)?;
        let neighbors = self.neighbors(id);
        let mut text = format!("{} ({})", node.label, node.kind);
        if let Some(file) = &node.file {
            text.push_str(&format!(" — {file}"));
            if let Some(line) = node.line {
                text.push_str(&format!(":{line}"));
            }
        }
        if let Some(community) = node.community {
            let size = self
                .nodes
                .iter()
                .filter(|other| other.community == Some(community))
                .count();
            text.push_str(&format!("; in community {community} ({size} nodes)"));
        }
        text.push_str(&format!(
            "; {} connection{}",
            neighbors.len(),
            if neighbors.len() == 1 { "" } else { "s" }
        ));
        if !neighbors.is_empty() {
            let top: Vec<&str> = neighbors
                .iter()
                .take(8)
                .map(|(edge, other)| {
                    let _ = edge;
                    other.label.as_str()
                })
                .collect();
            text.push_str(&format!(": {}", top.join(", ")));
            if neighbors.len() > 8 {
                text.push_str(&format!(" +{} more", neighbors.len() - 8));
            }
        }
        Some(text)
    }

    /// Shortest path (BFS) between two node refs (ids or labels).
    pub fn shortest_path(&self, a_ref: &str, b_ref: &str) -> Option<Vec<String>> {
        let start = self.resolve(a_ref)?;
        let goal = self.resolve(b_ref)?;
        if start == goal {
            return Some(vec![start]);
        }
        let adj = self.adjacency();
        let mut prev: HashMap<String, String> = HashMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(start.clone());
        queue.push_back(start.clone());
        while let Some(current) = queue.pop_front() {
            let Some(edges) = adj.get(current.as_str()) else {
                continue;
            };
            for edge in edges {
                let next = self.other(edge, &current).to_string();
                if seen.insert(next.clone()) {
                    prev.insert(next.clone(), current.clone());
                    if next == goal {
                        let mut path = vec![goal.clone()];
                        let mut cursor = goal;
                        while let Some(parent) = prev.get(&cursor) {
                            path.push(parent.clone());
                            cursor = parent.clone();
                        }
                        path.reverse();
                        return Some(path);
                    }
                    queue.push_back(next);
                }
            }
        }
        None
    }

    /// Graphify-style query: rank nodes by vocabulary overlap with the
    /// question, then BFS one hop out from the best matches.
    pub fn query(&self, question: &str, budget: usize) -> Vec<String> {
        let tokens: Vec<String> = question
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|token| token.len() > 2)
            .map(|token| token.to_lowercase())
            .collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        let adj = self.adjacency();
        let mut scored: Vec<(&GNode, usize)> = self
            .nodes
            .iter()
            .map(|node| {
                let haystack = format!(
                    "{} {} {}",
                    node.id,
                    node.label,
                    node.file.as_deref().unwrap_or("")
                )
                .to_lowercase();
                let score = tokens
                    .iter()
                    .filter(|token| haystack.contains(token.as_str()))
                    .count();
                (node, score)
            })
            .filter(|(_, score)| *score > 0)
            .collect();
        scored.sort_by(|a, b| {
            b.1.cmp(&a.1).then_with(|| {
                let deg = |id: &str| adj.get(id).map(Vec::len).unwrap_or(0);
                deg(&b.0.id).cmp(&deg(&a.0.id))
            })
        });
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (node, _) in scored.iter().take(12) {
            if seen.insert(node.id.clone()) {
                out.push(node.id.clone());
            }
        }
        // One BFS hop so callers get the neighbourhood, graphify-style.
        let seeds = out.clone();
        for seed in &seeds {
            if let Some(edges) = adj.get(seed.as_str()) {
                for edge in edges {
                    let next = self.other(edge, seed).to_string();
                    if seen.insert(next.clone()) {
                        out.push(next);
                        if out.len() >= budget.max(1) {
                            return out;
                        }
                    }
                }
            }
        }
        out.truncate(budget.max(1));
        out
    }
}

// ------------------------------------------------------------- graphify-out

pub fn graphify_out_dir(project: &Path) -> PathBuf {
    project.join("graphify-out")
}

pub fn graph_json_path(project: &Path) -> PathBuf {
    graphify_out_dir(project).join("graph.json")
}

fn parse_source_location(value: &str) -> (Option<String>, Option<usize>) {
    // Graphify uses "path/to/file.py:123" (sometimes with a column).
    let mut parts = value.rsplitn(2, ':');
    let tail = parts.next().unwrap_or_default();
    if let Some(head) = parts.next() {
        if let Ok(line) = tail.trim().parse::<usize>() {
            return (Some(head.to_string()), Some(line));
        }
    }
    // Line-only locations ("L1") carry no path — don't invent a file.
    (None, None)
}

/// Load an external graphify graph (`graphify-out/graph.json`, NetworkX
/// node-link JSON). Tolerant of field-name variations across versions.
pub fn load_graphify_out(project: &Path) -> Option<Graph> {
    let text = std::fs::read_to_string(graph_json_path(project)).ok()?;
    load_graph_json(&text)
}

pub fn load_graph_json(text: &str) -> Option<Graph> {
    let root: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut nodes = Vec::new();
    for item in root.get("nodes")?.as_array()? {
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            continue;
        }
        let label = item
            .get("label")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&id)
            .to_string();
        let kind = ["kind", "file_type", "type"]
            .iter()
            .find_map(|key| item.get(*key).and_then(serde_json::Value::as_str))
            .unwrap_or("concept")
            .to_string();
        let (file, line) = item
            .get("source_location")
            .and_then(serde_json::Value::as_str)
            .map(parse_source_location)
            .unwrap_or_default();
        let community = item
            .get("community")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as usize);
        nodes.push(GNode {
            id,
            label,
            kind,
            file,
            line,
            community,
        });
    }
    if nodes.is_empty() {
        return None;
    }
    let known: HashSet<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    let mut edges = Vec::new();
    if let Some(links) = root.get("links").and_then(serde_json::Value::as_array) {
        for link in links {
            let (Some(source), Some(target)) = (
                link.get("source").and_then(serde_json::Value::as_str),
                link.get("target").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            if !known.contains(source) || !known.contains(target) {
                continue;
            }
            let kind = ["relation", "type", "kind"]
                .iter()
                .find_map(|key| link.get(*key).and_then(serde_json::Value::as_str))
                .unwrap_or("related")
                .to_string();
            edges.push(GEdge {
                source: source.to_string(),
                target: target.to_string(),
                kind,
            });
        }
    }
    Some(Graph {
        nodes,
        edges,
        directed: root
            .get("directed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        source: "graphify-out".to_string(),
    })
}

/// Save in graphify's node-link format so the external CLI can read it.
pub fn save_graph(project: &Path, graph: &Graph) -> Result<PathBuf, String> {
    let out = graphify_out_dir(project);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let nodes: Vec<serde_json::Value> = graph
        .nodes
        .iter()
        .map(|node| {
            let mut value = serde_json::json!({
                "id": node.id,
                "label": node.label,
                "kind": node.kind,
            });
            if let Some(file) = &node.file {
                let location = match node.line {
                    Some(line) => format!("{file}:{line}"),
                    None => file.clone(),
                };
                value["source_location"] = serde_json::json!(location);
            }
            if let Some(community) = node.community {
                value["community"] = serde_json::json!(community);
            }
            value
        })
        .collect();
    let links: Vec<serde_json::Value> = graph
        .edges
        .iter()
        .map(|edge| {
            serde_json::json!({
                "source": edge.source,
                "target": edge.target,
                "relation": edge.kind,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "directed": graph.directed,
        "multigraph": false,
        "graph": {"source": "monocode-graphify"},
        "nodes": nodes,
        "links": links,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    let path = graph_json_path(project);
    std::fs::write(&path, format!("{text}\n")).map_err(|e| e.to_string())?;
    let report = graph.report_markdown(project);
    std::fs::write(out.join("GRAPH_REPORT.md"), report).map_err(|e| e.to_string())?;
    Ok(path)
}

impl Graph {
    pub fn report_markdown(&self, project: &Path) -> String {
        let mut out = format!(
            "# Graph report — {}\n\n{} nodes · {} edges · {} communities · source: {}\n",
            project.display(),
            self.nodes.len(),
            self.edges.len(),
            self.communities().len(),
            self.source,
        );
        out.push_str("\n## God nodes\n\n");
        for (node, degree) in self.god_nodes(15) {
            out.push_str(&format!(
                "- **{}** (degree {degree}){}",
                node.label,
                node.file
                    .as_deref()
                    .map(|file| format!(
                        " — {file}{}",
                        node.line.map(|line| format!(":{line}")).unwrap_or_default()
                    ))
                    .unwrap_or_default()
            ));
            out.push('\n');
        }
        out.push_str("\n## Communities\n\n");
        for (community, members) in self.communities().iter().take(20) {
            let sample: Vec<&str> = members
                .iter()
                .take(6)
                .map(|node| node.label.as_str())
                .collect();
            out.push_str(&format!(
                "- Community {community}: {} nodes ({}{})\n",
                members.len(),
                sample.join(", "),
                if members.len() > 6 { ", …" } else { "" }
            ));
        }
        out.push_str(
            "\n## Extraction honesty\n\nBuilt-in extraction is structural: files, \
             symbol definitions, imports, and name-matched calls (`name(` occurrences \
             attributed to the nearest preceding definition in the same file). \
             Name collisions can invent weak call edges; missing dynamic dispatch \
             is invisible. An external graphify build (AST + semantic) supersedes \
             this when `graphify-out/graph.json` comes from the `graphify` CLI.\n",
        );
        out
    }
}

// ------------------------------------------------------------ built-in build

const SKIP_DIRS: [&str; 10] = [
    ".git",
    "target",
    "node_modules",
    "graphify-out",
    "dist",
    "build",
    ".venv",
    "__pycache__",
    ".next",
    "vendor",
];

const CODE_EXTS: [&str; 24] = [
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "kts", "swift", "c",
    "h", "cpp", "hpp", "cc", "cs", "rb", "php", "scala", "sh", "bash",
];

const MAX_FILES: usize = 4000;
const MAX_FILE_BYTES: u64 = 1 << 20;
const MAX_NODES: usize = 60_000;

fn rel_label(project: &Path, path: &Path) -> String {
    path.strip_prefix(project)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn file_id(rel: &str) -> String {
    let mut id = String::with_capacity(rel.len());
    for ch in rel.chars() {
        if ch.is_ascii_alphanumeric() {
            id.push(ch.to_ascii_lowercase());
        } else {
            id.push('_');
        }
    }
    id
}

fn collect_files(project: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![project.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().map(|name| name.to_string_lossy());
                let name = name.as_deref().unwrap_or_default();
                if !SKIP_DIRS.contains(&name) && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if out.len() < MAX_FILES {
                let is_code = path
                    .extension()
                    .map(|ext| {
                        let ext = ext.to_string_lossy().to_lowercase();
                        CODE_EXTS.contains(&ext.as_str()) || matches!(ext.as_str(), "md" | "txt")
                    })
                    .unwrap_or(false);
                if is_code {
                    if let Ok(meta) = entry.metadata() {
                        if meta.len() <= MAX_FILE_BYTES {
                            out.push(path);
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

fn symbol_name(rest: &str) -> Option<String> {
    let rest = rest.trim_start();
    let mut chars = rest.chars();
    let mut name = String::new();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            name.push(ch);
        } else {
            break;
        }
    }
    (!name.is_empty()
        && name.len() >= 2
        && !name.chars().next().is_some_and(|c| c.is_ascii_digit()))
    .then_some(name)
}

fn definition_at(line: &str, ext: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let keywords: &[&str] = match ext {
        "rs" => &[
            "pub fn ",
            "fn ",
            "pub async fn ",
            "async fn ",
            "pub struct ",
            "struct ",
            "pub enum ",
            "enum ",
            "pub trait ",
            "trait ",
            "pub type ",
            "type ",
            "pub const ",
            "const ",
            "pub static ",
            "static ",
        ],
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => &[
            "export function ",
            "function ",
            "export class ",
            "class ",
            "export interface ",
            "interface ",
            "export type ",
            "type ",
            "export const ",
            "const ",
            "export enum ",
            "enum ",
        ],
        "py" => &["def ", "async def ", "class "],
        "go" => &["func ", "type "],
        "java" | "kt" | "kts" | "scala" => &["class ", "interface ", "object ", "fun ", "trait "],
        "swift" => &[
            "func ",
            "class ",
            "struct ",
            "enum ",
            "protocol ",
            "extension ",
        ],
        "cs" => &["class ", "interface ", "struct ", "enum "],
        "rb" => &["def ", "class ", "module "],
        "php" => &["function ", "class ", "interface ", "trait "],
        "sh" | "bash" => &[],
        _ => &[],
    };
    for keyword in keywords {
        if let Some(rest) = trimmed.strip_prefix(keyword) {
            // Go method receiver: func (r *T) Name(...)
            let rest = if ext == "go" && rest.starts_with('(') {
                match rest.find(')') {
                    Some(end) => &rest[end + 1..],
                    None => rest,
                }
            } else {
                rest
            };
            if let Some(name) = symbol_name(rest) {
                // const NAME = in JS/TS needs a following = or : to count.
                if matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs")
                    && *keyword == "const "
                    && !trimmed.contains('=')
                    && !trimmed.contains(':')
                {
                    continue;
                }
                return Some(name);
            }
        }
    }
    // Shell functions: name() {
    if matches!(ext, "sh" | "bash") {
        if let Some(end) = trimmed.find("()") {
            let name = trimmed[..end].trim();
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn import_stems(line: &str, ext: &str) -> Vec<String> {
    let trimmed = line.trim_start();
    let mut out: Vec<String> = Vec::new();
    let mut push_path = |raw: &str, out: &mut Vec<String>| {
        let raw = raw
            .trim()
            .trim_matches(|c| c == '\'' || c == '"' || c == '`' || c == ';');
        if raw.is_empty() {
            return;
        }
        let base = raw
            .rsplit(['/', '\\', ':'])
            .next()
            .unwrap_or(raw)
            .trim_end_matches(".rs")
            .to_string();
        if !base.is_empty() {
            out.push(base);
        }
    };
    match ext {
        "rs" => {
            if let Some(rest) = trimmed.strip_prefix("use ") {
                push_path(rest.split(" as ").next().unwrap_or(rest), &mut out);
            } else if let Some(rest) = trimmed.strip_prefix("mod ") {
                push_path(rest, &mut out);
            } else if let Some(rest) = trimmed.strip_prefix("pub mod ") {
                push_path(rest, &mut out);
            }
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            if trimmed.starts_with("import ") || trimmed.starts_with("export ") {
                if let Some(start) = trimmed.find(" from ") {
                    push_path(&trimmed[start + 6..], &mut out);
                }
            }
            if let Some(start) = trimmed.find("require(") {
                push_path(&trimmed[start + 8..], &mut out);
            }
        }
        "py" => {
            if let Some(rest) = trimmed.strip_prefix("from ") {
                if let Some(module) = rest.split(" import").next() {
                    push_path(module, &mut out);
                }
            } else if let Some(rest) = trimmed.strip_prefix("import ") {
                push_path(rest.split(',').next().unwrap_or(rest), &mut out);
            }
        }
        "go" => {
            if let Some(rest) = trimmed.strip_prefix("import ") {
                push_path(rest, &mut out);
            }
        }
        _ => {}
    }
    out
}

struct FileScan {
    rel: String,
    fid: String,
    defs: Vec<(usize, String)>, // (line, symbol name)
    imports: Vec<String>,
}

fn scan_file(project: &Path, path: &Path) -> Option<FileScan> {
    let rel = rel_label(project, path);
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let file = std::fs::File::open(path).ok()?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut defs = Vec::new();
    let mut imports = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let Ok(line) = line else { break };
        if let Some(name) = definition_at(&line, &ext) {
            defs.push((index + 1, name));
        }
        imports.extend(import_stems(&line, &ext));
    }
    Some(FileScan {
        fid: file_id(&rel),
        rel,
        defs,
        imports,
    })
}

/// Label-propagation communities (deterministic order).
fn label_communities(graph: &mut Graph) {
    let n = graph.nodes.len();
    if n == 0 {
        return;
    }
    let adj = graph.adjacency();
    let index_of: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(ix, node)| (node.id.as_str(), ix))
        .collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| graph.nodes[*a].id.cmp(&graph.nodes[*b].id));
    let mut labels: Vec<usize> = (0..n).collect();
    for _ in 0..30 {
        let mut changed = false;
        for &ix in &order {
            let id = graph.nodes[ix].id.clone();
            let Some(edges) = adj.get(id.as_str()) else {
                continue;
            };
            let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
            for edge in edges {
                let other = if edge.source == id {
                    &edge.target
                } else {
                    &edge.source
                };
                if let Some(&other_ix) = index_of.get(other.as_str()) {
                    *counts.entry(labels[other_ix]).or_default() += 1;
                }
            }
            if let Some((best, _)) = counts
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            {
                if labels[ix] != *best {
                    labels[ix] = *best;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Renumber by size (largest community = 0).
    let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
    for label in &labels {
        *sizes.entry(*label).or_default() += 1;
    }
    let mut groups: Vec<(usize, usize)> =
        sizes.iter().map(|(label, size)| (*label, *size)).collect();
    groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let renumber: HashMap<usize, usize> = groups
        .iter()
        .enumerate()
        .map(|(new_id, (old, _))| (*old, new_id))
        .collect();
    for (node, label) in graph.nodes.iter_mut().zip(labels.iter()) {
        node.community = renumber.get(label).copied();
    }
}

fn push_edge_unique(
    edges: &mut Vec<GEdge>,
    seen: &mut HashSet<(String, String, String)>,
    source: String,
    target: String,
    kind: &str,
) {
    if source != target && seen.insert((source.clone(), target.clone(), kind.to_string())) {
        edges.push(GEdge {
            source,
            target,
            kind: kind.to_string(),
        });
    }
}

/// Parallel file scan (scoped threads, deterministic merge by chunk).
fn scan_files_parallel(project: &Path, files: &[PathBuf]) -> Vec<FileScan> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    if files.len() < 64 || workers <= 1 {
        return files
            .iter()
            .filter_map(|path| scan_file(project, path))
            .collect();
    }
    let chunk = files.len().div_ceil(workers);
    let parts: Vec<Vec<FileScan>> = std::thread::scope(|scope| {
        let handles: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .filter_map(|path| scan_file(project, path))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    parts.into_iter().flatten().collect()
}

/// Call edges for one file (token pass; see build_graph pass 2 notes).
fn call_edges_for_file(
    path: &Path,
    scan: &FileScan,
    by_name: &HashMap<String, Vec<String>>,
    common: &HashSet<String>,
) -> Vec<GEdge> {
    let mut edges: Vec<GEdge> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let Ok(file) = std::fs::File::open(path) else {
        return edges;
    };
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut current_def: Option<String> = None;
    let mut def_ix = 0usize;
    for (index, line) in reader.lines().enumerate() {
        let Ok(line) = line else { break };
        while def_ix < scan.defs.len() && scan.defs[def_ix].0 <= index + 1 {
            current_def = Some(format!("{}::{}", scan.fid, scan.defs[def_ix].1));
            def_ix += 1;
        }
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'(' {
                i += 1;
                continue;
            }
            let mut start = i;
            while start > 0
                && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_')
            {
                start -= 1;
            }
            if i - start >= 4 && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
                if let Ok(name) = std::str::from_utf8(&bytes[start..i]) {
                    let lower = name.to_lowercase();
                    if !common.contains(lower.as_str()) {
                        if let Some(ids) = by_name.get(lower.as_str()) {
                            for target in ids {
                                if Some(target.as_str()) != current_def.as_deref() {
                                    let source =
                                        current_def.clone().unwrap_or_else(|| scan.fid.clone());
                                    push_edge_unique(
                                        &mut edges,
                                        &mut seen,
                                        source,
                                        target.clone(),
                                        "calls",
                                    );
                                }
                            }
                        }
                    }
                }
            }
            i += 1;
        }
    }
    edges
}

/// Build a graph for `project` by structural extraction.
pub fn build_graph(project: &Path) -> Graph {
    let files = collect_files(project);
    let scans: Vec<FileScan> = scan_files_parallel(project, &files);
    // stem → file id (shortest rel path wins)
    let mut by_stem: HashMap<String, String> = HashMap::new();
    for scan in &scans {
        let stem = Path::new(&scan.rel)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if stem.is_empty() {
            continue;
        }
        match by_stem.get(&stem) {
            Some(existing) if existing.len() <= scan.fid.len() => {}
            _ => {
                by_stem.insert(stem, scan.fid.clone());
            }
        }
    }
    let mut nodes: Vec<GNode> = Vec::new();
    let mut edges: Vec<GEdge> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    let mut push_edge = |edges: &mut Vec<GEdge>,
                         seen: &mut HashSet<(String, String, String)>,
                         source: String,
                         target: String,
                         kind: &str| {
        if source != target && seen.insert((source.clone(), target.clone(), kind.to_string())) {
            edges.push(GEdge {
                source,
                target,
                kind: kind.to_string(),
            });
        }
    };
    let mut edge_seen: HashSet<(String, String, String)> = HashSet::new();
    // symbol name → node ids (for call matching; ignore super-common names)
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for scan in &scans {
        let is_doc = scan
            .rel
            .rsplit('.')
            .next()
            .map(|ext| matches!(ext, "md" | "txt"))
            .unwrap_or(false);
        if known.insert(scan.fid.clone()) {
            nodes.push(GNode {
                id: scan.fid.clone(),
                label: scan.rel.clone(),
                kind: if is_doc {
                    "document".into()
                } else {
                    "file".into()
                },
                file: Some(scan.rel.clone()),
                line: None,
                community: None,
            });
        }
        for (line, name) in &scan.defs {
            if nodes.len() >= MAX_NODES {
                break;
            }
            let sid = format!("{}::{name}", scan.fid);
            if known.insert(sid.clone()) {
                nodes.push(GNode {
                    id: sid.clone(),
                    label: name.clone(),
                    kind: "symbol".into(),
                    file: Some(scan.rel.clone()),
                    line: Some(*line),
                    community: None,
                });
                by_name
                    .entry(name.to_lowercase())
                    .or_default()
                    .push(sid.clone());
                push_edge(
                    &mut edges,
                    &mut edge_seen,
                    scan.fid.clone(),
                    sid,
                    "contains",
                );
            }
        }
        for stem in &scan.imports {
            let stem = stem.to_lowercase();
            if let Some(target) = by_stem.get(&stem) {
                if *target != scan.fid {
                    push_edge(
                        &mut edges,
                        &mut edge_seen,
                        scan.fid.clone(),
                        target.clone(),
                        "imports",
                    );
                }
            }
        }
    }
    // Ubiquitous stdlib method names: call edges to these are noise
    // (every file "calls" is_empty/map/join), whatever defines them.
    const CALL_STOPWORDS: [&str; 52] = [
        "is_empty",
        "map",
        "filter",
        "join",
        "clone",
        "iter",
        "into_iter",
        "push",
        "pop",
        "get_mut",
        "contains",
        "insert",
        "remove",
        "extend",
        "format",
        "to_string",
        "as_str",
        "as_bytes",
        "as_ref",
        "as_mut",
        "unwrap",
        "expect",
        "collect",
        "fold",
        "reduce",
        "sum",
        "count",
        "min",
        "max",
        "sort",
        "sort_by",
        "reverse",
        "trim",
        "split",
        "replace",
        "chars",
        "bytes",
        "lines",
        "read",
        "write",
        "close",
        "open",
        "default",
        "from_str",
        "to_owned",
        "to_vec",
        "contains_key",
        "drain",
        "len",
        "get",
        "err",
        "new",
    ];
    let common: HashSet<String> = by_name
        .iter()
        .filter(|(name, ids)| {
            name.len() < 4 || ids.len() > 8 || CALL_STOPWORDS.contains(&name.as_str())
        })
        .map(|(name, _)| name.clone())
        .collect();
    // Pass 2: name-matched calls — parallel per-file token passes
    // (see call_edges_for_file), merged with global dedupe. Deterministic:
    // chunks are index ranges over the sorted file list.
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    let call_files: Vec<(&PathBuf, &FileScan)> = files
        .iter()
        .zip(scans.iter())
        .filter(|(path, _)| {
            let ext = path
                .extension()
                .map(|ext| ext.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            ext != "md" && ext != "txt"
        })
        .collect();
    let merged: Vec<GEdge> = if call_files.len() < 64 || workers <= 1 {
        call_files
            .iter()
            .flat_map(|(path, scan)| call_edges_for_file(path, scan, &by_name, &common))
            .collect()
    } else {
        let chunk = call_files.len().div_ceil(workers);
        let by_name_ref = &by_name;
        let common_ref = &common;
        let parts: Vec<Vec<GEdge>> = std::thread::scope(|scope| {
            let handles: Vec<_> = call_files
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || {
                        part.iter()
                            .flat_map(|(path, scan)| {
                                call_edges_for_file(path, scan, by_name_ref, common_ref)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        parts.into_iter().flatten().collect()
    };
    for edge in merged {
        if edge.source != edge.target
            && edge_seen.insert((edge.source.clone(), edge.target.clone(), edge.kind.clone()))
        {
            edges.push(edge);
        }
    }
    let mut graph = Graph {
        nodes,
        edges,
        directed: false,
        source: "built-in".to_string(),
    };
    label_communities(&mut graph);
    graph
}

/// Load the external graph if present, else build in-memory (no save).
pub fn load_or_build(project: &Path) -> Graph {
    load_graphify_out(project).unwrap_or_else(|| build_graph(project))
}

// --------------------------------------------------------------------- cli

const USAGE: &str = "Usage:
  monocode graphify status                 Graph present? nodes/edges/communities/gods
  monocode graphify build [--force]        Build graphify-out/graph.json from this project
  monocode graphify gods [--limit N]       Highest-degree nodes
  monocode graphify query \"<question>\" [--budget N]
  monocode graphify path \"<a>\" \"<b>\"       Shortest path between two nodes
  monocode graphify explain \"<node>\"       Plain-language node summary";

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

pub fn cli(args: &[String], project: &Path) -> Result<(), String> {
    let verb = args.first().map(String::as_str).unwrap_or("status");
    let rest: Vec<String> = if args.len() > 1 {
        args[1..].to_vec()
    } else {
        Vec::new()
    };
    let positionals: Vec<String> = {
        let mut out = Vec::new();
        let mut skip = false;
        for arg in &rest {
            if skip {
                skip = false;
                continue;
            }
            if arg.starts_with("--") {
                skip = true;
                continue;
            }
            out.push(arg.clone());
        }
        out
    };
    match verb {
        "help" | "-h" | "--help" => println!("{USAGE}"),
        "status" => match load_graphify_out(project) {
            Some(graph) => {
                println!(
                    "Graph: {} nodes · {} edges · {} communities (source: {})",
                    graph.nodes.len(),
                    graph.edges.len(),
                    graph.communities().len(),
                    graph.source
                );
                for (node, degree) in graph.god_nodes(5) {
                    println!("  god: {} (degree {degree})", node.label);
                }
            }
            None => println!(
                "No graphify-out/graph.json in {} — run `monocode graphify build` (or the graphify CLI).",
                project.display()
            ),
        },
        "build" => {
            let force = rest.iter().any(|arg| arg == "--force");
            if !force && graph_json_path(project).exists() {
                return Err(
                    "graphify-out/graph.json already exists — use --force to rebuild it here \
                     (this overwrites the external graph; the graphify CLI can rebuild its own)"
                        .to_string(),
                );
            }
            let graph = build_graph(project);
            if graph.nodes.is_empty() {
                return Err(format!(
                    "no supported files found under {}",
                    project.display()
                ));
            }
            let path = save_graph(project, &graph)?;
            println!(
                "Built {} nodes · {} edges · {} communities → {}",
                graph.nodes.len(),
                graph.edges.len(),
                graph.communities().len(),
                path.display()
            );
            for (node, degree) in graph.god_nodes(5) {
                println!("  god: {} (degree {degree})", node.label);
            }
        }
        "gods" => {
            let limit = flag_value(&rest, "--limit")
                .and_then(|value| value.parse().ok())
                .unwrap_or(15);
            let graph = load_or_build(project);
            for (node, degree) in graph.god_nodes(limit) {
                let whereabouts = node
                    .file
                    .as_deref()
                    .map(|file| format!(" — {file}{}", node.line.map(|l| format!(":{l}")).unwrap_or_default()))
                    .unwrap_or_default();
                println!("{degree:>4}  {}{whereabouts}", node.label);
            }
        }
        "query" => {
            let question = positionals.join(" ");
            if question.trim().is_empty() {
                return Err("query needs a question: monocode graphify query \"...\"".to_string());
            }
            let budget = flag_value(&rest, "--budget")
                .and_then(|value| value.parse().ok())
                .unwrap_or(40);
            let graph = load_or_build(project);
            let hits = graph.query(&question, budget);
            if hits.is_empty() {
                println!("No nodes match '{question}'.");
            }
            for id in &hits {
                if let Some(node) = graph.node(id) {
                    match (&node.file, node.line) {
                        (Some(file), Some(line)) => {
                            println!("{} — {file}:{line}", node.label)
                        }
                        (Some(file), None) => println!("{} — {file}", node.label),
                        _ => println!("{}", node.label),
                    }
                }
            }
        }
        "path" => {
            if positionals.len() < 2 {
                return Err("path needs two nodes: monocode graphify path \"<a>\" \"<b>\"".to_string());
            }
            let graph = load_or_build(project);
            match graph.shortest_path(&positionals[0], &positionals[1]) {
                Some(path_nodes) => {
                    let labels: Vec<String> = path_nodes
                        .iter()
                        .filter_map(|id| graph.node(id).map(|node| node.label.clone()))
                        .collect();
                    println!("{}", labels.join(" → "));
                }
                None => println!(
                    "No path between '{}' and '{}' in this graph.",
                    positionals[0], positionals[1]
                ),
            }
        }
        "explain" => {
            let target = positionals.join(" ");
            if target.trim().is_empty() {
                return Err("explain needs a node: monocode graphify explain \"<node>\"".to_string());
            }
            let graph = load_or_build(project);
            match graph.resolve(&target).and_then(|id| graph.explain(&id)) {
                Some(text) => println!("{text}"),
                None => return Err(format!("no node matches '{target}'")),
            }
        }
        other => return Err(format!("unknown graphify command: {other}\n{USAGE}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "monocode-graphify-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/main.rs"),
            "mod util;\nfn alpha() {\n    beta();\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/util.rs"),
            "pub fn beta() {\n    gamma();\n}\npub fn gamma() {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/other.rs"),
            "pub fn delta() {\n    alpha();\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("README.md"), "# Fixture\n").unwrap();
        dir
    }

    #[test]
    fn built_graph_has_files_symbols_imports_calls() {
        let dir = fixture("build");
        let graph = build_graph(&dir);
        let labels: Vec<&str> = graph.nodes.iter().map(|node| node.label.as_str()).collect();
        assert!(labels.contains(&"alpha"), "{labels:?}");
        assert!(labels.contains(&"beta"));
        assert!(labels.contains(&"gamma"));
        assert!(labels.contains(&"delta"));
        assert!(graph.nodes.iter().any(|node| node.kind == "document"));
        let has_edge = |from: &str, to: &str, kind: &str| {
            graph.edges.iter().any(|edge| {
                edge.kind == kind
                    && (edge.source.contains(from)
                        || graph.node(&edge.source).is_some_and(|n| n.label == from))
                    && (edge.target.contains(to)
                        || graph.node(&edge.target).is_some_and(|n| n.label == to))
            })
        };
        assert!(
            has_edge("main", "util", "imports"),
            "mod import edge: {:?}",
            graph.edges
        );
        assert!(
            has_edge("alpha", "beta", "calls"),
            "alpha->beta call: {:?}",
            graph.edges
        );
        assert!(has_edge("delta", "alpha", "calls"), "delta->alpha call");
        assert!(graph.nodes.iter().all(|node| node.community.is_some()));
        let gods = graph.god_nodes(3);
        let god_labels: Vec<&str> = gods.iter().map(|(node, _)| node.label.as_str()).collect();
        assert!(
            god_labels.contains(&"beta") || god_labels.contains(&"alpha"),
            "gods: {god_labels:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_and_query_and_explain() {
        let dir = fixture("path");
        let graph = build_graph(&dir);
        let path = graph.shortest_path("alpha", "delta").expect("path exists");
        assert_eq!(path.len(), 2);
        let hits = graph.query("where is beta defined", 10);
        assert!(hits.iter().any(|id| id.contains("beta")), "{hits:?}");
        let explained = graph.explain(&graph.resolve("beta").unwrap()).unwrap();
        assert!(explained.contains("beta"), "{explained}");
        assert!(explained.contains("connection"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_external_graphify_out_and_round_trips() {
        let dir = fixture("load");
        let json_text = r#"{
          "directed": false, "multigraph": false,
          "nodes": [
            {"id":"a_rs","label":"a.rs","kind":"file","community":0},
            {"id":"b_rs","label":"b.rs","kind":"file","source_location":"src/b.rs:12","community":1}
          ],
          "links": [{"source":"a_rs","target":"b_rs","relation":"imports"}]
        }"#;
        let graph = load_graph_json(json_text).expect("parses");
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(
            graph.node("b_rs").unwrap().file.as_deref(),
            Some("src/b.rs")
        );
        assert_eq!(graph.node("b_rs").unwrap().line, Some(12));
        assert_eq!(graph.source, "graphify-out");
        // Built-in save → load round trip in graphify node-link shape.
        let built = build_graph(&dir);
        let path = save_graph(&dir, &built).unwrap();
        assert!(path.exists());
        assert!(dir.join("graphify-out/GRAPH_REPORT.md").exists());
        let reloaded = load_graphify_out(&dir).expect("reloads");
        let a: HashSet<&str> = built.nodes.iter().map(|n| n.id.as_str()).collect();
        let b: HashSet<&str> = reloaded.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(a, b);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
