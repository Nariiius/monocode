//! Command-output lenses, inspired by Tern's built-in lenses (73 parsers
//! that turn `git`/`cargo`/`docker`/... output into structured views).
//!
//! [`lens_output`] scans raw terminal output once and produces a bounded,
//! structured report: errors/warnings with source locations, test
//! summaries and failures, git-status changes, file references and URLs,
//! plus a one-line headline. Raw output stays untouched beside it — the
//! lens is an index over it, never a replacement.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read as _;

/// Maximum lines scanned in one pass.
const MAX_LINES: usize = 4_000;
/// Maximum entries kept in a report.
const MAX_ENTRIES: usize = 500;
/// Maximum URLs kept (dev-server banners can repeat one URL per line).
const MAX_URLS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LensKind {
    Error,
    Warning,
    TestFailure,
    TestSummary,
    GitChange,
    FileRef,
    Url,
    Summary,
}

impl LensKind {
    pub fn label(self) -> &'static str {
        match self {
            LensKind::Error => "error",
            LensKind::Warning => "warning",
            LensKind::TestFailure => "test-failure",
            LensKind::TestSummary => "test-summary",
            LensKind::GitChange => "git",
            LensKind::FileRef => "file",
            LensKind::Url => "url",
            LensKind::Summary => "summary",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LensEntry {
    pub kind: LensKind,
    pub text: String,
    /// `path:line:col` (or `path:line`) when the entry points at source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LensReport {
    pub command: String,
    pub headline: String,
    pub entries: Vec<LensEntry>,
    pub errors: usize,
    pub warnings: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_passed: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_failed: Option<usize>,
    pub lines_scanned: usize,
    pub truncated: bool,
}

/// Strip ANSI CSI escape sequences (colors/styles) from terminal output.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn looks_like_path(token: &str) -> bool {
    const EXTS: [&str; 12] = [
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".py", ".go", ".md", ".json", ".toml", ".css", ".html",
    ];
    token.contains('/') || EXTS.iter().any(|ext| token.ends_with(ext))
}

/// Find the first `path:line[:col]` reference in a line, if any.
fn first_file_ref(line: &str) -> Option<String> {
    for raw in line.split_whitespace() {
        let token = raw.trim_matches(|c| matches!(c, ',' | ';' | ')' | '(' | '"' | '\''));
        let parts: Vec<&str> = token.split(':').collect();
        if parts.len() >= 2
            && looks_like_path(parts[0])
            && !parts[1].is_empty()
            && parts[1].parse::<usize>().is_ok()
        {
            let valid_third =
                parts.len() == 2 || (parts.len() >= 3 && parts[2].parse::<usize>().is_ok());
            if valid_third {
                return Some(token.to_string());
            }
        }
    }
    None
}

/// Parse `N passed` / `N failed` / `N ignored` style counts from a line.
fn parse_count(line: &str, label: &str) -> Option<usize> {
    let idx = line.find(label)?;
    let before = line[..idx].trim_end();
    let number: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    number.parse().ok()
}

fn is_git_porcelain(line: &str) -> Option<(String, String)> {
    let bytes = line.as_bytes();
    if bytes.len() < 4 || bytes[2] != b' ' {
        return None;
    }
    let status = &line[..2];
    let path = line[3..].trim();
    if path.is_empty() {
        return None;
    }
    let valid = status
        .chars()
        .all(|c| matches!(c, ' ' | 'M' | 'A' | 'D' | 'R' | 'C' | 'U' | '?' | '!'));
    if !valid {
        return None;
    }
    let word = match status.chars().find(|c| *c != ' ') {
        Some('M') => "modified",
        Some('A') => "added",
        Some('D') => "deleted",
        Some('R') => "renamed",
        Some('C') => "copied",
        Some('U') => "unmerged",
        Some('?') => "untracked",
        Some('!') => "ignored",
        _ => "changed",
    };
    // Renames print `old -> new`; keep the destination as the target.
    let target_path = path.rsplit(" -> ").next().unwrap_or(path);
    Some((word.to_string(), target_path.to_string()))
}

/// Lens raw command output into a bounded structured report.
pub fn lens_output(command: &str, output: &str) -> LensReport {
    let cleaned = strip_ansi(output);
    let mut report = LensReport {
        command: command.to_string(),
        ..Default::default()
    };
    let mut urls_seen: BTreeSet<String> = BTreeSet::new();
    let mut git_changes = 0usize;
    let mut kubectl_status_col: Option<usize> = None;
    let mut docker_table = false;

    let push = |report: &mut LensReport, entry: LensEntry| {
        if report.entries.len() < MAX_ENTRIES {
            report.entries.push(entry);
        } else {
            report.truncated = true;
        }
    };

    for (index, raw_line) in cleaned.lines().enumerate() {
        if index >= MAX_LINES {
            report.truncated = true;
            break;
        }
        report.lines_scanned += 1;
        let line = raw_line.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // rustc location line: attach to the preceding diagnostic.
        if let Some(rest) = trimmed.strip_prefix("-->") {
            let target = rest.trim().to_string();
            match report.entries.iter_mut().rev().find(|e| {
                matches!(e.kind, LensKind::Error | LensKind::Warning) && e.target.is_none()
            }) {
                Some(entry) => entry.target = Some(target),
                None => push(
                    &mut report,
                    LensEntry {
                        kind: LensKind::FileRef,
                        text: target.clone(),
                        target: Some(target),
                    },
                ),
            }
            continue;
        }

        let lower = trimmed.to_ascii_lowercase();
        let mut entry_kind: Option<LensKind> = None;
        if lower.starts_with("error") {
            entry_kind = Some(LensKind::Error);
            report.errors += 1;
        } else if lower.starts_with("warning") {
            entry_kind = Some(LensKind::Warning);
            report.warnings += 1;
        } else if (trimmed.starts_with("test ") && trimmed.ends_with("FAILED"))
            || trimmed.starts_with("FAIL ")
            || trimmed.starts_with("FAIL\t")
        {
            entry_kind = Some(LensKind::TestFailure);
        }

        if let Some(kind) = entry_kind {
            let target = first_file_ref(trimmed);
            push(
                &mut report,
                LensEntry {
                    kind,
                    text: trimmed.to_string(),
                    target,
                },
            );
            continue;
        }

        // Test summaries (cargo: `test result: ok. N passed; ...`;
        // vitest: `Tests  N passed | M skipped`, `Test Files  N passed`).
        if trimmed.starts_with("test result:") || trimmed.starts_with("Test result:") {
            add_counts(&mut report, trimmed);
            push(
                &mut report,
                LensEntry {
                    kind: LensKind::TestSummary,
                    text: trimmed.to_string(),
                    target: None,
                },
            );
            continue;
        }
        if (trimmed.starts_with("Tests") || trimmed.starts_with("Test Files"))
            && (trimmed.contains("passed") || trimmed.contains("failed"))
        {
            add_counts(&mut report, trimmed);
            push(
                &mut report,
                LensEntry {
                    kind: LensKind::TestSummary,
                    text: trimmed.to_string(),
                    target: None,
                },
            );
            continue;
        }

        // kubectl tables (`kubectl get pods|nodes|svc`): header carries
        // the STATUS column position; bad statuses become findings.
        if trimmed.starts_with("NAME") && trimmed.contains("STATUS") {
            let cols: Vec<&str> = trimmed.split_whitespace().collect();
            kubectl_status_col = cols.iter().position(|col| *col == "STATUS");
            continue;
        }
        if let Some(status_col) = kubectl_status_col {
            match parse_kubectl_row(trimmed, status_col) {
                Some(Some(entry)) => {
                    if entry.kind == LensKind::Error {
                        report.errors += 1;
                    } else {
                        report.warnings += 1;
                    }
                    push(&mut report, entry);
                    continue;
                }
                Some(None) => continue, // healthy row; table continues
                None => kubectl_status_col = None, // table ended; fall through
            }
        }

        // docker ps tables: STATUS is found by scanning for its keywords
        // (COMMAND contains spaces, so fixed columns do not work).
        if trimmed.starts_with("CONTAINER ID") {
            docker_table = true;
            continue;
        }
        if docker_table {
            match parse_docker_row(trimmed) {
                Some(Some(entry)) => {
                    if entry.kind == LensKind::Error {
                        report.errors += 1;
                    } else {
                        report.warnings += 1;
                    }
                    push(&mut report, entry);
                    continue;
                }
                Some(None) => continue, // running row; table continues
                None => docker_table = false,
            }
        }

        // terraform plan summary: `Plan: 3 to add, 1 to change, 0 to destroy.`
        if trimmed.starts_with("Plan:") && trimmed.contains("to add") {
            push(
                &mut report,
                LensEntry {
                    kind: LensKind::Summary,
                    text: trimmed.trim_start_matches("Plan:").trim().to_string(),
                    target: None,
                },
            );
            continue;
        }

        // git status --porcelain lines.
        if let Some((word, path)) = is_git_porcelain(line) {
            git_changes += 1;
            push(
                &mut report,
                LensEntry {
                    kind: LensKind::GitChange,
                    text: format!("{word} {path}"),
                    target: Some(path),
                },
            );
            continue;
        }

        // URLs (dev-server banners etc.), deduped and capped.
        for token in trimmed.split_whitespace() {
            let token = token.trim_matches(|c| matches!(c, ',' | ';' | ')' | '('));
            if (token.starts_with("http://") || token.starts_with("https://"))
                && urls_seen.len() < MAX_URLS
                && urls_seen.insert(token.to_string())
            {
                push(
                    &mut report,
                    LensEntry {
                        kind: LensKind::Url,
                        text: token.to_string(),
                        target: Some(token.to_string()),
                    },
                );
            }
        }

        // Standalone file references (stack traces, grep hits).
        if let Some(reference) = first_file_ref(trimmed) {
            push(
                &mut report,
                LensEntry {
                    kind: LensKind::FileRef,
                    text: trimmed.to_string(),
                    target: Some(reference),
                },
            );
        }
    }

    report.headline = headline(command, &report, git_changes);
    report
}

/// Outer None: not a table row (table ended). Inner None: healthy row.
fn parse_kubectl_row(line: &str, status_col: usize) -> Option<Option<LensEntry>> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let status = fields.get(status_col)?;
    let name = fields.first()?;
    let kind = match *status {
        "CrashLoopBackOff" | "Error" | "ImagePullBackOff" | "ErrImagePull" | "Failed"
        | "Unknown" | "NotReady" | "Evicted" => LensKind::Error,
        "Pending" => LensKind::Warning,
        _ => return Some(None),
    };
    Some(Some(LensEntry {
        kind,
        text: format!("{name}: {status}"),
        target: None,
    }))
}

/// Outer None: not a table row. Inner None: running container.
fn parse_docker_row(line: &str) -> Option<Option<LensEntry>> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 3 {
        return None;
    }
    let name = *fields.last()?;
    let status_at = fields.iter().position(|f| {
        matches!(
            *f,
            "Up" | "Exited" | "Created" | "Restarting" | "Paused" | "Dead"
        )
    })?;
    let status_word = fields[status_at];
    if status_word == "Up" {
        return Some(None);
    }
    let detail = if status_word == "Exited" {
        match fields.get(status_at + 1) {
            Some(paren) if paren.starts_with('(') => format!("exited {paren}"),
            _ => "exited".to_string(),
        }
    } else {
        status_word.to_lowercase()
    };
    let kind = if status_word == "Exited"
        && fields
            .get(status_at + 1)
            .is_some_and(|p| !p.contains("(0)"))
    {
        LensKind::Error
    } else {
        LensKind::Warning
    };
    Some(Some(LensEntry {
        kind,
        text: format!("container {name}: {detail}"),
        target: None,
    }))
}

fn add_counts(report: &mut LensReport, line: &str) {
    if let Some(passed) = parse_count(line, "passed") {
        report.tests_passed = Some(report.tests_passed.unwrap_or(0) + passed);
    }
    if let Some(failed) = parse_count(line, "failed") {
        report.tests_failed = Some(report.tests_failed.unwrap_or(0) + failed);
    }
}

fn headline(command: &str, report: &LensReport, git_changes: usize) -> String {
    let name = if command.trim().is_empty() {
        "output"
    } else {
        command.trim()
    };
    if let Some(passed) = report.tests_passed {
        let failed = report.tests_failed.unwrap_or(0);
        let mut text = format!("{name}: {passed} passed");
        if failed > 0 {
            text.push_str(&format!(", {failed} failed"));
        }
        return text;
    }
    if report.errors > 0 || report.warnings > 0 {
        let mut parts = Vec::new();
        if report.errors > 0 {
            parts.push(format!("{} error{}", report.errors, plural(report.errors)));
        }
        if report.warnings > 0 {
            parts.push(format!(
                "{} warning{}",
                report.warnings,
                plural(report.warnings)
            ));
        }
        return format!("{name}: {}", parts.join(", "));
    }
    if let Some(plan) = report
        .entries
        .iter()
        .find(|entry| entry.kind == LensKind::Summary)
        .map(|entry| entry.text.as_str())
    {
        return format!("{name}: {plan}");
    }
    if git_changes > 0 {
        return format!("{name}: {git_changes} changed file{}", plural(git_changes));
    }
    if let Some(url) = report
        .entries
        .iter()
        .find(|e| e.kind == LensKind::Url)
        .map(|e| e.text.as_str())
    {
        return format!("{name}: {url}");
    }
    format!("{name}: {} lines scanned", report.lines_scanned)
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// CLI: `lens [--cmd NAME]` — read command output on stdin, print the
/// headline followed by one structured entry per line.
pub fn cli(args: &[String]) -> Result<(), String> {
    let mut command = "output".to_string();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--cmd" => {
                index += 1;
                command = args.get(index).cloned().unwrap_or_default();
            }
            other if !other.starts_with('-') => command = other.to_string(),
            other => return Err(format!("unknown lens option: {other}")),
        }
        index += 1;
    }
    let mut input = String::new();
    std::io::stdin()
        .take(4 * 1024 * 1024)
        .read_to_string(&mut input)
        .map_err(|error| error.to_string())?;
    let report = lens_output(&command, &input);
    println!("{}", report.headline);
    for entry in &report.entries {
        match &entry.target {
            Some(target) if entry.kind != LensKind::FileRef && entry.kind != LensKind::Url => {
                println!("[{}] {} @ {}", entry.kind.label(), entry.text, target);
            }
            _ => println!("[{}] {}", entry.kind.label(), entry.text),
        }
    }
    if report.truncated {
        eprintln!("(truncated: output exceeded lens bounds)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_build_errors_attach_rustc_locations() {
        let output = "\u{1b}[31merror[E0308]\u{1b}[0m: mismatched types\n  --> src/main.rs:10:5\nwarning: unused variable\n   --> src/lib.rs:3:9\n";
        let report = lens_output("cargo build", output);
        assert_eq!(report.errors, 1);
        assert_eq!(report.warnings, 1);
        assert_eq!(report.headline, "cargo build: 1 error, 1 warning");
        let error = report
            .entries
            .iter()
            .find(|entry| entry.kind == LensKind::Error)
            .expect("error entry");
        assert_eq!(error.target.as_deref(), Some("src/main.rs:10:5"));
        let warning = report
            .entries
            .iter()
            .find(|entry| entry.kind == LensKind::Warning)
            .expect("warning entry");
        assert_eq!(warning.target.as_deref(), Some("src/lib.rs:3:9"));
    }

    #[test]
    fn cargo_test_summary_and_failures() {
        let output = "test foo::bar ... FAILED\ntest result: FAILED. 10 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out\n";
        let report = lens_output("cargo test", output);
        assert_eq!(report.tests_passed, Some(10));
        assert_eq!(report.tests_failed, Some(2));
        assert_eq!(report.headline, "cargo test: 10 passed, 2 failed");
        assert!(report
            .entries
            .iter()
            .any(|entry| entry.kind == LensKind::TestFailure));
    }

    #[test]
    fn vitest_summary_counts() {
        let output =
            " Test Files  514 passed (514)\n      Tests  5583 passed | 13 skipped (5596)\n";
        let report = lens_output("npm test", output);
        assert_eq!(report.tests_passed, Some(514 + 5583));
        assert_eq!(report.tests_failed, None);
    }

    #[test]
    fn git_status_porcelain_becomes_changes() {
        let output = " M src/main.rs\n?? notes.md\nR  old.rs -> new.rs\n";
        let report = lens_output("git status", output);
        assert_eq!(report.headline, "git status: 3 changed files");
        let texts: Vec<&str> = report
            .entries
            .iter()
            .filter(|entry| entry.kind == LensKind::GitChange)
            .map(|entry| entry.text.as_str())
            .collect();
        assert_eq!(
            texts,
            [
                "modified src/main.rs",
                "untracked notes.md",
                "renamed new.rs"
            ]
        );
    }

    #[test]
    fn urls_and_file_refs_are_indexed() {
        let output = "Local: http://localhost:4173/\n  at server.ts:42:7 in handler\n";
        let report = lens_output("npm run dev", output);
        assert_eq!(report.headline, "npm run dev: http://localhost:4173/");
        assert!(report
            .entries
            .iter()
            .any(|entry| entry.kind == LensKind::Url));
        let file_ref = report
            .entries
            .iter()
            .find(|entry| entry.kind == LensKind::FileRef)
            .expect("file ref");
        assert_eq!(file_ref.target.as_deref(), Some("server.ts:42:7"));
    }

    #[test]
    fn bounds_truncate_huge_output() {
        let output = "error boom\n".repeat(MAX_LINES + 50);
        let report = lens_output("cargo build", &output);
        assert!(report.truncated);
        assert_eq!(report.lines_scanned, MAX_LINES);
        assert_eq!(report.entries.len(), MAX_ENTRIES);
    }

    #[test]
    fn kubectl_bad_pod_statuses_become_errors() {
        let output = "NAME            READY   STATUS             RESTARTS   AGE\nweb-7d9c       1/1     Running            0          2d\napi-55f          0/1     CrashLoopBackOff   4          3m\njob-x            0/1     Pending            0          12s\n";
        let report = lens_output("kubectl get pods", output);
        assert_eq!(report.errors, 1, "{report:?}");
        assert_eq!(report.warnings, 1, "{report:?}");
        assert!(report
            .entries
            .iter()
            .any(|e| e.text == "api-55f: CrashLoopBackOff"));
        assert!(report.entries.iter().any(|e| e.text == "job-x: Pending"));
    }

    #[test]
    fn docker_exited_containers_are_findings() {
        let output = "CONTAINER ID   IMAGE          COMMAND       CREATED        STATUS          PORTS     NAMES\nabc123         nginx          \"nginx\"       2 hours ago    Up 2 hours      80/tcp    web\ndead42         redis          \"redis-server\" 2 hours ago    Exited (1) 1h ago             cache\nold7           busybox        \"sleep 1\"     3 days ago     Exited (0) 2 days ago         once\n";
        let report = lens_output("docker ps -a", output);
        assert_eq!(report.errors, 1, "{report:?}");
        assert_eq!(report.warnings, 1, "{report:?}");
        assert!(report
            .entries
            .iter()
            .any(|e| e.text == "container cache: exited (1)"));
        assert!(report
            .entries
            .iter()
            .any(|e| e.text == "container once: exited (0)"));
    }

    #[test]
    fn terraform_plan_summary_drives_headline() {
        let output = "Terraform will perform the following actions:\n\nPlan: 3 to add, 1 to change, 0 to destroy.\n";
        let report = lens_output("terraform plan", output);
        assert_eq!(
            report.headline,
            "terraform plan: 3 to add, 1 to change, 0 to destroy."
        );
        assert!(report.entries.iter().any(|e| e.kind == LensKind::Summary));
    }

    #[test]
    fn plain_output_headline_reports_lines() {
        let report = lens_output("make tea", "pour\nsteep\n");
        assert_eq!(report.headline, "make tea: 2 lines scanned");
        assert!(report.entries.is_empty());
    }
}
