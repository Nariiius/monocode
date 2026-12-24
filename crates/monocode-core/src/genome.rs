//! Read-only repository map ("genome lite", FR-049): which files import
//! which, which files change together in git history, and which files are
//! hot for the files an agent is currently touching. Bounded and honest —
//! it reports truncation instead of silently scanning forever.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
};

pub const DEFAULT_MAX_FILES: usize = 4_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const SKIP_DIRS: [&str; 12] = [
    ".git",
    "node_modules",
    "target",
    "vendor",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    ".monocode",
    ".idea",
    ".cache",
];
const TEXT_EXTS: [&str; 24] = [
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "swift", "c", "h",
    "cpp", "hpp", "cs", "rb", "php", "vue", "svelte", "scala", "sh", "bash",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanOptions {
    pub max_files: usize,
    pub git_history_commits: usize,
}
impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_files: DEFAULT_MAX_FILES,
            git_history_commits: 60,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileNode {
    /// Project-relative path with `/` separators.
    pub path: String,
    pub lines: usize,
    /// Raw import specifiers as written in the source.
    pub imports: Vec<String>,
    /// Specifiers resolved to files inside the scanned tree.
    pub resolved: Vec<String>,
    /// How many scanned files import this one (hub signal).
    pub importers: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CoChange {
    pub a: String,
    pub b: String,
    pub commits: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Genome {
    pub root: String,
    pub files: Vec<FileNode>,
    pub co_changes: Vec<CoChange>,
    pub truncated: bool,
    pub scanned_files: usize,
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

fn collect(root: &Path, opts: &ScanOptions, out: &mut Vec<PathBuf>, truncated: &mut bool) {
    let mut stack = vec![root.to_path_buf()];
    let mut dirs: Vec<PathBuf> = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        names.sort();
        for path in names {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    dirs.push(path);
                }
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| TEXT_EXTS.contains(&ext))
            {
                if out.len() >= opts.max_files {
                    *truncated = true;
                    return;
                }
                out.push(path);
            }
        }
        // Breadth-first-ish: process queued dirs after current for determinism.
        // (Dirs were pushed in sorted-name order, so no re-sort needed.)
        stack.extend(dirs.drain(..).rev());
    }
}

fn spec_after<'a>(line: &'a str, needles: &[&str]) -> Option<&'a str> {
    for needle in needles {
        if let Some(idx) = line.find(needle) {
            let rest = &line[idx + needle.len()..];
            let rest = rest.trim_start_matches([' ', '\t']);
            let end = rest.find(['\'', '"', ';', '\n']).unwrap_or(rest.len());
            let spec = rest[..end].trim();
            if !spec.is_empty() {
                return Some(spec);
            }
        }
    }
    None
}

/// Extract import specifiers per language family without a full parser.
fn extract_imports(path: &Path, text: &str) -> Vec<String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut out: Vec<String> = Vec::new();
    let mut push = |spec: &str| {
        let spec = spec.trim().trim_matches(['\'', '"']);
        if !spec.is_empty() && !out.iter().any(|s| s == spec) {
            out.push(spec.to_string());
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        match ext {
            "rs" => {
                if let Some(rest) = line.strip_prefix("use ") {
                    let spec = rest.trim_end_matches(';').trim();
                    // `use crate::a::b::{c, d}` → keep the head module path.
                    let head = spec.split("::{").next().unwrap_or(spec);
                    push(head);
                } else if let Some(rest) = line.strip_prefix("mod ") {
                    let name = rest.split([';', '{', ' ']).next().unwrap_or("").trim();
                    if !name.is_empty() {
                        push(&format!("mod:{name}"));
                    }
                }
            }
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => {
                // `import { x } from 'spec'`, `import 'spec'`, `require('spec')`:
                // the specifier is the first quoted string on the line.
                let declares = line.starts_with("import ")
                    || line.starts_with("export ")
                    || line.contains("require(");
                if declares {
                    let bytes = line.as_bytes();
                    if let Some(start) = bytes.iter().position(|b| *b == b'\'' || *b == b'"') {
                        let quote = bytes[start] as char;
                        if let Some(end) = line[start + 1..].find(quote) {
                            push(&line[start + 1..start + 1 + end]);
                        }
                    }
                }
            }
            "py" => {
                if let Some(rest) = line.strip_prefix("from ") {
                    let head = rest.split_whitespace().next().unwrap_or("");
                    if !head.is_empty() {
                        push(head);
                    }
                } else if let Some(rest) = line.strip_prefix("import ") {
                    for part in rest.split(',') {
                        let head = part.split_whitespace().next().unwrap_or("");
                        if !head.is_empty() {
                            push(head);
                        }
                    }
                }
            }
            "go" => {
                if line.starts_with("import ") {
                    if let Some(spec) = spec_after(line, &["import "]) {
                        push(spec);
                    }
                } else if line.starts_with('"') {
                    push(line.trim());
                }
            }
            _ => {
                if line.starts_with("#include ") {
                    if let Some(spec) = spec_after(line, &["#include "]) {
                        push(spec);
                    }
                }
            }
        }
    }
    out
}

/// Stream a file line-by-line (bounded by MAX_FILE_BYTES via the caller's
/// size check), counting lines and feeding only import-relevant lines to
/// the extractor — identical results to whole-file extraction without
/// materializing large files.
fn scan_file_streaming(path: &Path) -> (usize, Vec<String>) {
    use std::io::BufRead as _;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let relevant = |line: &str| -> bool {
        let trimmed = line.trim_start();
        match ext {
            "rs" => trimmed.starts_with("use ") || trimmed.starts_with("mod "),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => {
                trimmed.starts_with("import ")
                    || trimmed.starts_with("export ")
                    || line.contains("require(")
            }
            "py" => trimmed.starts_with("import ") || trimmed.starts_with("from "),
            "go" => trimmed.starts_with("import ") || trimmed.starts_with('"'),
            _ => trimmed.starts_with("#include "),
        }
    };
    let Ok(file) = std::fs::File::open(path) else {
        return (0, Vec::new());
    };
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut lines = 0usize;
    let mut acc = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        lines += 1;
        if relevant(&line) {
            acc.push_str(&line);
            acc.push('\n');
        }
    }
    (lines, extract_imports(path, &acc))
}

fn resolve_one(
    from_rel: &str,
    spec: &str,
    ext: &str,
    file_set: &BTreeSet<String>,
) -> Option<String> {
    let from_dir = Path::new(from_rel)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let join = |base: &str, rel: &str| -> String {
        let mut parts: Vec<&str> = Vec::new();
        let joined = if base.is_empty() {
            rel.to_string()
        } else {
            format!("{base}/{rel}")
        };
        for part in joined.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        parts.join("/")
    };
    if let Some(module) = spec.strip_prefix("mod:") {
        // `mod foo;` in dir → dir/foo.rs or dir/foo/mod.rs
        let stems = [
            join(&from_dir, &format!("{module}.rs")),
            join(&from_dir, &format!("{module}/mod.rs")),
        ];
        return stems.into_iter().find(|s| file_set.contains(s));
    }
    if ext == "rs" && spec.starts_with("crate::") {
        let tail = spec.trim_start_matches("crate::").replace("::", "/");
        for cand in [format!("src/{tail}.rs"), format!("src/{tail}/mod.rs")] {
            if file_set.contains(&cand) {
                return Some(cand);
            }
        }
        return None;
    }
    if spec.starts_with('.') && matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py") {
        let base = join(&from_dir, spec);
        let mut candidates = vec![base.clone()];
        for e in ["ts", "tsx", "js", "jsx", "py", "rs"] {
            candidates.push(format!("{base}.{e}"));
            candidates.push(format!("{base}/index.{e}"));
        }
        if ext == "py" {
            candidates.push(format!("{base}/__init__.py"));
        }
        return candidates.into_iter().find(|c| file_set.contains(c));
    }
    // Bare specifier: match by suffix (e.g. python `import pkg.mod`).
    let tail = spec.replace('.', "/");
    let hits: Vec<&String> = file_set
        .iter()
        .filter(|f| f.ends_with(&format!("/{tail}.py")) || f.ends_with(&format!("/{tail}.rs")))
        .collect();
    if hits.len() == 1 {
        return Some(hits[0].clone());
    }
    None
}

fn co_changes(root: &Path, commits: usize) -> Vec<CoChange> {
    if commits == 0 {
        return Vec::new();
    }
    let out = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "log",
            &format!("--max-count={commits}"),
            "--name-only",
            "--pretty=format:",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut commit_files: Vec<String> = Vec::new();
    let flush = |files: &mut Vec<String>, counts: &mut BTreeMap<(String, String), usize>| {
        files.sort();
        files.dedup();
        let take = files.len().min(24);
        for i in 0..take {
            for j in (i + 1)..take {
                *counts
                    .entry((files[i].clone(), files[j].clone()))
                    .or_default() += 1;
            }
        }
        files.clear();
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            flush(&mut commit_files, &mut counts);
        } else {
            commit_files.push(line.to_string());
        }
    }
    flush(&mut commit_files, &mut counts);
    let mut pairs: Vec<CoChange> = counts
        .into_iter()
        .map(|((a, b), commits)| CoChange { a, b, commits })
        .collect();
    pairs.sort_by(|x, y| {
        y.commits
            .cmp(&x.commits)
            .then(x.a.cmp(&y.a))
            .then(x.b.cmp(&y.b))
    });
    pairs.truncate(40);
    pairs
}

fn scan_one(path: &Path, rel_path: &str, file_set: &BTreeSet<String>) -> Option<FileNode> {
    let meta = std::fs::metadata(path).ok()?;
    let (lines, imports) = if meta.len() <= MAX_FILE_BYTES {
        scan_file_streaming(path)
    } else {
        (0, Vec::new())
    };
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let resolved: Vec<String> = imports
        .iter()
        .filter_map(|spec| resolve_one(rel_path, spec, ext, file_set))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Some(FileNode {
        path: rel_path.to_string(),
        lines,
        imports,
        resolved,
        importers: 0,
    })
}

/// Scan all files, using scoped worker threads for large trees. Results
/// merge back in index order, so output is identical to sequential scan.
fn scan_files_parallel(
    paths: &[PathBuf],
    rel_paths: &[String],
    file_set: &BTreeSet<String>,
) -> Vec<FileNode> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    if paths.len() < 64 || workers <= 1 {
        return paths
            .iter()
            .zip(rel_paths.iter())
            .filter_map(|(path, rel_path)| scan_one(path, rel_path, file_set))
            .collect();
    }
    let chunk = paths.len().div_ceil(workers);
    let mut indexed: Vec<(usize, FileNode)> = Vec::with_capacity(paths.len());
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (index, (path_chunk, rel_chunk)) in
            paths.chunks(chunk).zip(rel_paths.chunks(chunk)).enumerate()
        {
            let start = index * chunk;
            handles.push(scope.spawn(move || {
                path_chunk
                    .iter()
                    .zip(rel_chunk.iter())
                    .enumerate()
                    .filter_map(|(offset, (path, rel_path))| {
                        scan_one(path, rel_path, file_set).map(|node| (start + offset, node))
                    })
                    .collect::<Vec<(usize, FileNode)>>()
            }));
        }
        for handle in handles {
            if let Ok(mut part) = handle.join() {
                indexed.append(&mut part);
            }
        }
    });
    indexed.sort_by_key(|(index, _)| *index);
    indexed.into_iter().map(|(_, node)| node).collect()
}

/// Scan `root` into a genome map. Read-only; bounded by `opts`.
pub fn scan(root: &Path, opts: &ScanOptions) -> Result<Genome, String> {
    if !root.is_dir() {
        return Err(format!(
            "Genome root is not a directory: {}",
            root.display()
        ));
    }
    let mut paths = Vec::new();
    let mut truncated = false;
    collect(root, opts, &mut paths, &mut truncated);
    paths.sort();
    let rel_paths: Vec<String> = paths.iter().map(|p| rel(root, p)).collect();
    let file_set: BTreeSet<String> = rel_paths.iter().cloned().collect();
    let mut files: Vec<FileNode> = scan_files_parallel(&paths, &rel_paths, &file_set);
    let mut importer_counts: HashMap<String, usize> = HashMap::new();
    for f in &files {
        for target in &f.resolved {
            *importer_counts.entry(target.clone()).or_default() += 1;
        }
    }
    for f in &mut files {
        f.importers = importer_counts.get(&f.path).copied().unwrap_or(0);
    }
    let scanned = files.len();
    Ok(Genome {
        root: root.to_string_lossy().into_owned(),
        co_changes: co_changes(root, opts.git_history_commits),
        files,
        truncated,
        scanned_files: scanned,
    })
}

impl Genome {
    pub fn file(&self, path: &str) -> Option<&FileNode> {
        self.files.iter().find(|f| f.path == path)
    }

    /// Hub files by importer count (most depended-on first).
    pub fn hubs(&self, limit: usize) -> Vec<&FileNode> {
        let mut hubs: Vec<&FileNode> = self.files.iter().filter(|f| f.importers > 0).collect();
        hubs.sort_by(|a, b| b.importers.cmp(&a.importers).then(a.path.cmp(&b.path)));
        hubs.truncate(limit);
        hubs
    }

    /// Files relevant to what the agent is touching now: the active files
    /// themselves, their resolved imports, and their importers, ranked.
    pub fn hot_files(&self, active: &[String], limit: usize) -> Vec<(String, usize)> {
        let mut scores: BTreeMap<String, usize> = BTreeMap::new();
        let active_set: BTreeSet<&str> = active.iter().map(|s| s.as_str()).collect();
        for f in &self.files {
            if active_set.contains(f.path.as_str()) {
                *scores.entry(f.path.clone()).or_default() += 3;
                for dep in &f.resolved {
                    *scores.entry(dep.clone()).or_default() += 2;
                }
            }
            if f.resolved.iter().any(|d| active_set.contains(d.as_str())) {
                *scores.entry(f.path.clone()).or_default() += 1;
            }
        }
        for c in &self.co_changes {
            if active_set.contains(c.a.as_str()) {
                *scores.entry(c.b.clone()).or_default() += 1;
            }
            if active_set.contains(c.b.as_str()) {
                *scores.entry(c.a.clone()).or_default() += 1;
            }
        }
        let mut ranked: Vec<(String, usize)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked.truncate(limit);
        ranked
    }

    pub fn markdown_summary(&self, active: &[String]) -> String {
        let mut p = String::new();
        p.push_str(&format!("# Repository genome\n\nRoot: `{}`\n", self.root));
        p.push_str(&format!(
            "Scanned {} files{}.\n",
            self.scanned_files,
            if self.truncated {
                " (truncated at the file cap)"
            } else {
                ""
            }
        ));
        let hubs = self.hubs(10);
        if !hubs.is_empty() {
            p.push_str("\n## Most imported (hubs)\n");
            for f in hubs {
                p.push_str(&format!(
                    "- `{}` — {} importer(s), {} lines\n",
                    f.path, f.importers, f.lines
                ));
            }
        }
        let hot = self.hot_files(active, 20);
        if !hot.is_empty() {
            p.push_str("\n## Hot for current work\n");
            for (path, score) in hot {
                p.push_str(&format!("- `{path}` (score {score})\n"));
            }
        } else if !active.is_empty() {
            p.push_str(
                "\n## Hot for current work\n(none of the active files are in the scanned tree)\n",
            );
        }
        if !self.co_changes.is_empty() {
            p.push_str("\n## Frequently changed together (git history)\n");
            for c in self.co_changes.iter().take(15) {
                p.push_str(&format!(
                    "- `{}` + `{}` — {} commit(s)\n",
                    c.a, c.b, c.commits
                ));
            }
        }
        p
    }
}

/// Files with uncommitted changes (`git status --porcelain`), best effort:
/// empty when `root` is not a git checkout. Paths are git-root relative.
pub fn working_tree_changed(root: &Path) -> Vec<String> {
    let Ok(out) = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "status",
            "--porcelain=v1",
            "-z",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut files = Vec::new();
    for entry in text.split('\0') {
        // Porcelain v1 lines look like " M path" / "?? path"; renames add an
        // extra NUL-separated origin entry, filtered by requiring a path.
        let entry = entry.trim();
        let path = entry.strip_prefix("?? ").or_else(|| {
            entry.get(3..).filter(|_| {
                entry.len() > 3
                    && entry
                        .as_bytes()
                        .first()
                        .is_some_and(|b| b.is_ascii_graphic())
            })
        });
        if let Some(path) = path {
            files.push(path.trim().to_string());
        }
    }
    files
}

pub const HELP: &str = "Monocode repository genome\nUsage: monocode-gpui genome [path] [--active a.rs,b.rs] [--max-files N]\nPrints a read-only map: most-imported files, files hot for the active set, and git co-change pairs. Path defaults to the current directory.\n";

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut active: Vec<String> = Vec::new();
    let mut opts = ScanOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "help" | "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--active" => {
                i += 1;
                let value = args.get(i).ok_or("--active needs a comma-separated list")?;
                active = value
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--max-files" => {
                i += 1;
                let value = args.get(i).ok_or("--max-files needs a number")?;
                opts.max_files = value.parse().map_err(|_| "--max-files needs a number")?;
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown genome option '{other}'; run genome help"))
            }
            other => root = PathBuf::from(other),
        }
        i += 1;
    }
    let genome = scan(&root, &opts)?;
    print!("{}", genome.markdown_summary(&active));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("web")).unwrap();
        fs::create_dir_all(root.join("node_modules/leftpad")).unwrap();
        fs::write(
            root.join("src/main.rs"),
            "mod util;\nuse crate::util::helper;\nfn main() { helper(); }\n",
        )
        .unwrap();
        fs::write(root.join("src/util.rs"), "pub fn helper() {}\n").unwrap();
        fs::write(
            root.join("web/index.ts"),
            "import { helper } from '../src/util';\nimport './polyfill';\n",
        )
        .unwrap();
        fs::write(root.join("web/polyfill.ts"), "export {};\n").unwrap();
        fs::write(
            root.join("node_modules/leftpad/index.js"),
            "import x from 'x';\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn scan_resolves_imports_and_skips_vendored_dirs() {
        let dir = fixture();
        let g = scan(dir.path(), &ScanOptions::default()).unwrap();
        assert_eq!(g.scanned_files, 4, "{g:?}");
        assert!(!g.truncated);
        let main = g.file("src/main.rs").unwrap();
        assert!(main.resolved.iter().any(|r| r == "src/util.rs"), "{main:?}");
        let idx = g.file("web/index.ts").unwrap();
        assert!(idx.resolved.contains(&"src/util.rs".to_string()), "{idx:?}");
        assert!(idx.resolved.contains(&"web/polyfill.ts".to_string()));
        let util = g.file("src/util.rs").unwrap();
        assert_eq!(util.importers, 2);
        let hubs = g.hubs(5);
        assert_eq!(hubs[0].path, "src/util.rs");
    }

    #[test]
    fn parallel_scan_matches_sequential_results() {
        // >= 64 files exercises the scoped-thread path; results must be
        // complete, path-ordered, and resolve cross-imports correctly.
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(root.path().join("src")).expect("src dir");
        for i in 0..80 {
            let body = if i + 1 < 80 {
                format!("use crate::module_{};\n", i + 1)
            } else {
                String::new()
            };
            std::fs::write(root.path().join("src").join(format!("module_{i}.rs")), body)
                .expect("write fixture");
        }
        let genome = scan(
            root.path(),
            &ScanOptions {
                max_files: 500,
                git_history_commits: 0,
            },
        )
        .expect("scan");
        assert_eq!(genome.files.len(), 80);
        let paths: Vec<&str> = genome.files.iter().map(|f| f.path.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted, "parallel results merge back in path order");
        let first = genome
            .files
            .iter()
            .find(|f| f.path == "src/module_0.rs")
            .expect("module_0");
        assert_eq!(first.resolved, ["src/module_1.rs"]);
        let hub = genome
            .files
            .iter()
            .find(|f| f.path == "src/module_79.rs")
            .expect("module_79");
        assert_eq!(hub.importers, 1);
    }

    #[test]
    fn hot_files_rank_active_neighbors_first() {
        let dir = fixture();
        let g = scan(dir.path(), &ScanOptions::default()).unwrap();
        let hot = g.hot_files(&["src/main.rs".into()], 10);
        assert_eq!(hot[0].0, "src/main.rs");
        assert!(hot.iter().any(|(p, s)| p == "src/util.rs" && *s >= 2));
        // Importer of an active file is hot too.
        let hot2 = g.hot_files(&["src/util.rs".into()], 10);
        assert!(hot2.iter().any(|(p, _)| p == "web/index.ts"));
        let md = g.markdown_summary(&["src/main.rs".into()]);
        assert!(md.contains("Most imported"));
        assert!(md.contains("src/util.rs"));
    }

    #[test]
    fn scan_respects_the_file_cap_and_reports_truncation() {
        let dir = fixture();
        let opts = ScanOptions {
            max_files: 2,
            git_history_commits: 0,
        };
        let g = scan(dir.path(), &opts).unwrap();
        assert_eq!(g.scanned_files, 2);
        assert!(g.truncated);
    }

    #[test]
    fn co_changes_come_from_git_history() {
        let dir = fixture();
        let root = dir.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?} {:?}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@t.t"]);
        run(&["config", "user.name", "t"]);
        run(&["add", "-A"]);
        run(&["commit", "-qm", "one"]);
        fs::write(root.join("src/util.rs"), "pub fn helper() {} // v2\n").unwrap();
        fs::write(
            root.join("src/main.rs"),
            "mod util;\nuse crate::util::helper;\nfn main() { helper(); } // v2\n",
        )
        .unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "two"]);
        let g = scan(root, &ScanOptions::default()).unwrap();
        assert!(
            g.co_changes
                .iter()
                .any(|c| c.commits >= 2 && c.a == "src/main.rs" && c.b == "src/util.rs"),
            "{:?}",
            g.co_changes
        );
    }
}
