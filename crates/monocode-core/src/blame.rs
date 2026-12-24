//! Line authorship via `git blame --line-porcelain` (FR-043): who wrote each
//! line, when, in which commit — bounded and read-only.
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BlameLine {
    /// 1-based line number in the working-tree file.
    pub line: usize,
    pub author: String,
    /// Author time, unix ms.
    pub author_time_ms: i64,
    pub summary: String,
    /// Full commit sha.
    pub commit: String,
}

pub const DEFAULT_MAX_LINES: usize = 400;

/// Parse `git blame --line-porcelain` output into per-line records.
pub fn parse_porcelain(text: &str, max_lines: usize) -> Vec<BlameLine> {
    let mut out: Vec<BlameLine> = Vec::new();
    let mut commit = String::new();
    let mut author = String::new();
    let mut author_time_ms: i64 = 0;
    let mut summary = String::new();
    let mut final_line: Option<usize> = None;
    for raw in text.lines() {
        let raw = raw.strip_prefix('^').unwrap_or(raw);
        if raw.len() >= 40 && raw[..40].bytes().all(|b| b.is_ascii_hexdigit()) && raw.len() > 40 {
            // Header: "<sha> <orig> <final> <num-lines>"
            let mut parts = raw.split_whitespace();
            commit = parts.next().unwrap_or_default().to_string();
            let _orig = parts.next();
            final_line = parts.next().and_then(|p| p.parse().ok());
            author.clear();
            summary.clear();
            author_time_ms = 0;
        } else if let Some(rest) = raw.strip_prefix("author ") {
            author = rest.to_string();
        } else if let Some(rest) = raw.strip_prefix("author-time ") {
            author_time_ms = rest.trim().parse::<i64>().unwrap_or(0).saturating_mul(1000);
        } else if let Some(rest) = raw.strip_prefix("summary ") {
            summary = rest.to_string();
        } else if raw.starts_with('\t') {
            if let Some(line) = final_line {
                out.push(BlameLine {
                    line,
                    author: author.clone(),
                    author_time_ms,
                    summary: summary.clone(),
                    commit: commit.clone(),
                });
                if out.len() >= max_lines {
                    break;
                }
            }
        }
    }
    out
}

/// Blame `rel_path` inside the repo rooted at `root` (bounded lines).
pub fn blame_file(root: &Path, rel_path: &str, max_lines: usize) -> Result<Vec<BlameLine>, String> {
    let out = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "blame",
            "--line-porcelain",
            "--",
            rel_path,
        ])
        .output()
        .map_err(|e| format!("Could not run git blame: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git blame failed for {rel_path}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(parse_porcelain(
        &String::from_utf8_lossy(&out.stdout),
        max_lines.max(1),
    ))
}

pub const HELP: &str = "Monocode line blame\nUsage: monocode-gpui blame <file> [--repo path] [--max-lines N]\nPrints one line per source line: number, author, date, short commit, summary.\n";

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut file: Option<String> = None;
    let mut repo = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut max_lines = DEFAULT_MAX_LINES;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "help" | "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--repo" => {
                i += 1;
                repo = Path::new(args.get(i).ok_or("--repo needs a path")?).to_path_buf();
            }
            "--max-lines" => {
                i += 1;
                max_lines = args
                    .get(i)
                    .ok_or("--max-lines needs a number")?
                    .parse()
                    .map_err(|_| "--max-lines needs a number")?;
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown option '{other}'; run blame help"))
            }
            other => file = Some(other.to_string()),
        }
        i += 1;
    }
    let file = file.ok_or("blame needs a file path; run blame help")?;
    let lines = blame_file(&repo, &file, max_lines)?;
    for line in &lines {
        let date = chrono::DateTime::from_timestamp_millis(line.author_time_ms)
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        println!(
            "{:>4}  {:<24} {}  {}  {}",
            line.line,
            line.author,
            date,
            &line.commit[..line.commit.len().min(8)],
            line.summary
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let run = |args: &[&str], env: &[(&str, &str)]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .envs(env.iter().copied())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?} {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-q", "-b", "main"], &[]);
        run(&["config", "user.email", "a@x.y"], &[]);
        run(&["config", "user.name", "Alice"], &[]);
        fs::write(root.join("code.rs"), "let a = 1;\nlet b = 2;\nlet c = 3;\n").unwrap();
        run(&["add", "code.rs"], &[]);
        run(
            &["commit", "-qm", "alice: initial"],
            &[
                ("GIT_AUTHOR_NAME", "Alice"),
                ("GIT_AUTHOR_EMAIL", "alice@example.com"),
                ("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z"),
                ("GIT_COMMITTER_NAME", "Alice"),
                ("GIT_COMMITTER_EMAIL", "alice@example.com"),
                ("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z"),
            ],
        );
        fs::write(
            root.join("code.rs"),
            "let a = 1;\nlet b = 22;\nlet c = 3;\n",
        )
        .unwrap();
        run(&["add", "code.rs"], &[]);
        run(
            &["commit", "-qm", "bob: tweak b"],
            &[
                ("GIT_AUTHOR_NAME", "Bob"),
                ("GIT_AUTHOR_EMAIL", "bob@example.com"),
                ("GIT_AUTHOR_DATE", "2026-02-03T04:05:06Z"),
                ("GIT_COMMITTER_NAME", "Bob"),
                ("GIT_COMMITTER_EMAIL", "bob@example.com"),
                ("GIT_COMMITTER_DATE", "2026-02-03T04:05:06Z"),
            ],
        );
        dir
    }

    #[test]
    fn blame_attributes_lines_to_authors_and_commits() {
        let dir = repo();
        let lines = blame_file(dir.path(), "code.rs", 10).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].author, "Alice");
        assert_eq!(lines[0].summary, "alice: initial");
        assert_eq!(lines[1].author, "Bob");
        assert_eq!(lines[1].summary, "bob: tweak b");
        assert_eq!(lines[2].author, "Alice");
        assert!(lines[1].author_time_ms > lines[0].author_time_ms);
        assert_eq!(lines[0].commit.len(), 40);
        assert_ne!(lines[0].commit, lines[1].commit);
    }

    #[test]
    fn blame_errors_on_missing_file_and_caps_lines() {
        let dir = repo();
        assert!(blame_file(dir.path(), "nope.rs", 10).is_err());
        let lines = blame_file(dir.path(), "code.rs", 2).unwrap();
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn porcelain_parser_handles_sample_output() {
        let sha = "a".repeat(40);
        let text = format!(
            "{sha} 1 1 1\nauthor Alice\nauthor-time 1700000000\nsummary first\n\tlet a = 1;\n{sha} 2 2 1\nauthor Bob\nauthor-time 1700000100\nsummary second\n\tlet b = 2;\n"
        );
        let lines = parse_porcelain(&text, 10);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].line, 2);
        assert_eq!(lines[1].author_time_ms, 1_700_000_100_000);
    }
}
