//! Markup annotations (Ghostex browser pins + Plannotator-style plan
//! review): numbered notes anchored to web elements (browser module) or
//! to Markdown plan blocks (here), delivered to an agent as one numbered
//! payload it can act on directly.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One Markdown block for plan review (heading, list item, paragraph,
/// fenced code, table line). `index` is its position in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanBlock {
    pub index: usize,
    pub text: String,
    /// Stable content anchor: hash of normalized text, so notes survive
    /// blocks being inserted above them (index-only anchoring used to
    /// silently reattach notes to the wrong block after edits).
    pub hash: String,
}

impl PlanBlock {
    /// Short anchor excerpt identifying this block in the source file.
    pub fn excerpt(&self) -> String {
        self.text.chars().take(160).collect()
    }
}

/// Normalized identity of a block's text: whitespace-collapsed,
/// truncated — what note anchors hash and match on.
pub fn normalize_block_text(text: &str) -> String {
    // Strip list markers per line first: inserting a step renumbers the
    // following items ("2. Second step" -> "3. Second step") and that
    // must not break their anchors.
    let stripped: Vec<&str> = text
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            for marker in ["- [ ] ", "- [x] ", "- [X] ", "- ", "* ", "+ "] {
                if let Some(rest) = trimmed.strip_prefix(marker) {
                    return rest.trim();
                }
            }
            let digits = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).count();
            if (1..=3).contains(&digits) && trimmed[digits..].starts_with(['.', ')']) {
                trimmed[digits + 1..].trim()
            } else {
                trimmed
            }
        })
        .collect();
    stripped
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1000)
        .collect()
}

pub fn block_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let normalized = normalize_block_text(text);
    format!("{:x}", Sha256::digest(normalized.as_bytes()))[..16].to_string()
}

fn is_heading(trimmed: &str) -> bool {
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    (1..=6).contains(&hashes) && trimmed[hashes..].chars().next().is_none_or(|ch| ch == ' ')
}

fn is_hr(trimmed: &str) -> bool {
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) if matches!(first, '-' | '*' | '_') => {
            trimmed.len() >= 3 && chars.all(|ch| ch == first)
        }
        _ => false,
    }
}

fn is_list_item(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
        return true;
    }
    // Numbered item: 1-3 digit marker + '.' or ')' + space. The digit
    // cap keeps year-leading prose ("2026 was...") a paragraph.
    let digits = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).count();
    (1..=3).contains(&digits)
        && trimmed[digits..].starts_with(['.', ')'])
        && trimmed[digits..].chars().nth(1).is_some_and(|ch| ch == ' ')
}

fn flush_into(lines: &mut Vec<&str>, blocks: &mut Vec<String>) {
    if !lines.is_empty() {
        blocks.push(lines.join("\n"));
        lines.clear();
    }
}

/// Split Markdown into annotatable blocks: headings (ATX + setext),
/// list items, paragraphs, whole tables, blockquotes, fenced code
/// (``` or ~~~), and horizontal rules each count once.
pub fn split_blocks(markdown: &str) -> Vec<PlanBlock> {
    split_blocks_capped(markdown, MAX_BLOCKS).0
}

pub const MAX_BLOCKS: usize = 5000;

/// Split with a hard block cap; second return is true when truncated.
pub fn split_blocks_capped(markdown: &str, max: usize) -> (Vec<PlanBlock>, bool) {
    let mut blocks: Vec<String> = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut table: Vec<&str> = Vec::new();
    let mut quote: Vec<&str> = Vec::new();
    let mut fence: Option<(char, Vec<&str>)> = None;
    for line in markdown.lines() {
        if let Some((marker, code)) = fence.as_mut() {
            code.push(line);
            let trimmed = line.trim_start();
            if trimmed.starts_with(&marker.to_string().repeat(3)) {
                blocks.push(code.join("\n"));
                fence = None;
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            flush_into(&mut paragraph, &mut blocks);
            flush_into(&mut table, &mut blocks);
            flush_into(&mut quote, &mut blocks);
            fence = Some((trimmed.chars().next().unwrap(), vec![line]));
            continue;
        }
        if trimmed.is_empty() {
            flush_into(&mut paragraph, &mut blocks);
            flush_into(&mut table, &mut blocks);
            flush_into(&mut quote, &mut blocks);
            continue;
        }
        // Setext heading underline joins the paragraph above it.
        let setext = !trimmed.is_empty()
            && (trimmed.chars().all(|ch| ch == '=') || trimmed.chars().all(|ch| ch == '-'))
            && !paragraph.is_empty()
            && table.is_empty()
            && quote.is_empty();
        if setext {
            paragraph.push(line);
            flush_into(&mut paragraph, &mut blocks);
            continue;
        }
        if is_heading(trimmed) || is_hr(trimmed) {
            flush_into(&mut paragraph, &mut blocks);
            flush_into(&mut table, &mut blocks);
            flush_into(&mut quote, &mut blocks);
            blocks.push(line.trim().to_string());
            continue;
        }
        if trimmed.starts_with('|') {
            flush_into(&mut paragraph, &mut blocks);
            flush_into(&mut quote, &mut blocks);
            table.push(line);
            continue;
        }
        if trimmed.starts_with("> ")
            || trimmed == ">"
            || trimmed.starts_with('>') && trimmed[1..].starts_with(' ')
        {
            flush_into(&mut paragraph, &mut blocks);
            flush_into(&mut table, &mut blocks);
            quote.push(line);
            continue;
        }
        if is_list_item(trimmed) {
            flush_into(&mut paragraph, &mut blocks);
            flush_into(&mut table, &mut blocks);
            flush_into(&mut quote, &mut blocks);
            blocks.push(line.trim().to_string());
            continue;
        }
        flush_into(&mut table, &mut blocks);
        flush_into(&mut quote, &mut blocks);
        paragraph.push(line);
    }
    if let Some((_, code)) = fence.take() {
        blocks.push(code.join("\n"));
    }
    flush_into(&mut paragraph, &mut blocks);
    flush_into(&mut table, &mut blocks);
    flush_into(&mut quote, &mut blocks);
    let truncated = blocks.len() > max;
    let blocks = blocks
        .into_iter()
        .take(max)
        .enumerate()
        .map(|(index, text)| PlanBlock {
            hash: block_hash(&text),
            index,
            text,
        })
        .collect();
    (blocks, truncated)
}

/// One annotation anchored to a plan block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanNote {
    pub id: String,
    /// Project-relative markdown file the note belongs to.
    pub file: String,
    pub block_index: usize,
    /// Block text snapshot at annotation time (the anchor).
    pub excerpt: String,
    /// Content hash of the anchored block (empty for legacy notes, which
    /// resolve by excerpt prefix / exact excerpt + index instead).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor_hash: String,
    pub note: String,
    pub created_at: i64,
}
impl Default for PlanNote {
    fn default() -> Self {
        Self {
            id: String::new(),
            file: String::new(),
            block_index: 0,
            excerpt: String::new(),
            anchor_hash: String::new(),
            note: String::new(),
            created_at: 0,
        }
    }
}

pub fn notes_path(root: &Path) -> PathBuf {
    root.join(".monocode").join("plan-notes.json")
}

pub fn load_notes(root: &Path) -> Vec<PlanNote> {
    match std::fs::read(notes_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn save_notes(root: &Path, notes: &[PlanNote]) -> Result<(), String> {
    let path = notes_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(notes).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}

pub fn add_note(
    root: &Path,
    file: &str,
    block_index: usize,
    excerpt: &str,
    note: &str,
) -> Result<PlanNote, String> {
    if note.trim().is_empty() {
        return Err("Plan note is empty".into());
    }
    let now = crate::time::now_ms() as i64;
    let created = PlanNote {
        id: crate::mono::new_id(),
        file: file.to_string(),
        block_index,
        excerpt: excerpt.to_string(),
        anchor_hash: block_hash(excerpt),
        note: note.trim().to_string(),
        created_at: now,
    };
    let mut notes = load_notes(root);
    notes.push(created.clone());
    save_notes(root, &notes)?;
    Ok(created)
}

pub fn remove_note(root: &Path, id: &str) -> Result<(), String> {
    let mut notes = load_notes(root);
    let before = notes.len();
    notes.retain(|note| note.id != id);
    if notes.len() == before {
        return Err(format!("No plan note with id '{id}'"));
    }
    save_notes(root, &notes)
}

/// Add a note anchored to a whole block (preferred API: the hash
/// survives later edits elsewhere in the document).
pub fn add_note_for_block(
    root: &Path,
    file: &str,
    block: &PlanBlock,
    note: &str,
) -> Result<PlanNote, String> {
    if note.trim().is_empty() {
        return Err("Plan note is empty".into());
    }
    let now = crate::time::now_ms() as i64;
    let created = PlanNote {
        id: crate::mono::new_id(),
        file: file.to_string(),
        block_index: block.index,
        excerpt: block.excerpt(),
        anchor_hash: block.hash.clone(),
        note: note.trim().to_string(),
        created_at: now,
    };
    let mut notes = load_notes(root);
    notes.push(created.clone());
    save_notes(root, &notes)?;
    Ok(created)
}

/// A note paired with the block it currently anchors to (None = the
/// block changed or vanished; never silently misattaches by index).
#[derive(Clone, Debug)]
pub struct ResolvedNote<'a> {
    pub note: &'a PlanNote,
    pub block_index: Option<usize>,
}

/// Resolve notes for `file` against the document's current blocks:
/// exact anchor hash first, then excerpt prefix, then legacy
/// index+exact-excerpt. Each block anchors at most one note per pass
/// in the order notes were created.
pub fn resolve_notes<'a>(
    file: &str,
    notes: &'a [PlanNote],
    blocks: &[PlanBlock],
) -> Vec<ResolvedNote<'a>> {
    let mut used: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for note in notes.iter().filter(|note| note.file == file) {
        let mut found: Option<usize> = None;
        if !note.anchor_hash.is_empty() {
            found = blocks
                .iter()
                .position(|block| !used.contains(&block.index) && block.hash == note.anchor_hash);
        }
        if found.is_none() && !note.excerpt.trim().is_empty() {
            let excerpt = normalize_block_text(&note.excerpt);
            if excerpt.chars().count() >= 8 {
                found = blocks.iter().position(|block| {
                    !used.contains(&block.index)
                        && normalize_block_text(&block.text).starts_with(&excerpt)
                });
            }
        }
        if found.is_none() {
            if let Some(block) = blocks.get(note.block_index) {
                if block.excerpt() == note.excerpt {
                    found = Some(block.index);
                }
            }
        }
        if let Some(ix) = found {
            used.insert(ix);
        }
        out.push(ResolvedNote {
            note,
            block_index: found,
        });
    }
    out
}

/// Numbered payload for the agent: notes sorted by resolved block,
/// with the anchor excerpt and the document path. Detached notes
/// (their block changed) are listed last and say so.
pub fn plan_notes_text(file: &str, notes: &[PlanNote], blocks: &[PlanBlock]) -> String {
    let mut resolved = resolve_notes(file, notes, blocks);
    resolved.sort_by(|a, b| {
        a.block_index
            .unwrap_or(usize::MAX)
            .cmp(&b.block_index.unwrap_or(usize::MAX))
            .then(a.note.created_at.cmp(&b.note.created_at))
    });
    let mut text = format!("Document annotations for {file}:\n");
    for (ix, resolved) in resolved.iter().enumerate() {
        let label = match resolved.block_index {
            Some(block) => format!("[block {}]", block + 1),
            None => "[detached — block changed]".to_string(),
        };
        text.push_str(&format!(
            "{}. {label} \"{}\": {}\n",
            ix + 1,
            resolved.note.excerpt,
            resolved.note.note
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_blocks_groups_plans() {
        let md = "# Checkout redesign\n\nSteps\n\n1. Move Pay now under the summary.\n2. Retire old receipts page.\n- bullet step\n\nSome paragraph\ncontinues here.\n\n```\ncode line\n```\n";
        let blocks = split_blocks(md);
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "# Checkout redesign",
                "Steps",
                "1. Move Pay now under the summary.",
                "2. Retire old receipts page.",
                "- bullet step",
                "Some paragraph\ncontinues here.",
                "```\ncode line\n```",
            ]
        );
        assert_eq!(blocks[2].index, 2);
    }

    #[test]
    fn notes_round_trip_and_payload_numbering() {
        let root = tempfile::tempdir().unwrap();
        let blocks = split_blocks("# Plan\n\n1. First step\n2. Second step\n");
        add_note(
            root.path(),
            "docs/PLAN.md",
            2,
            &blocks[2].excerpt(),
            "ship this first",
        )
        .unwrap();
        add_note(
            root.path(),
            "docs/PLAN.md",
            1,
            &blocks[1].excerpt(),
            "rename heading",
        )
        .unwrap();
        add_note(root.path(), "docs/OTHER.md", 0, "x", "other file").unwrap();
        let notes = load_notes(root.path());
        assert_eq!(notes.len(), 3);
        let payload = plan_notes_text("docs/PLAN.md", &notes, &blocks);
        // Sorted by block, numbered from 1.
        assert!(
            payload.starts_with("Document annotations for docs/PLAN.md:\n1. [block 2]"),
            "{payload}"
        );
        assert!(payload.contains("2. [block 3]"), "{payload}");
        assert!(!payload.contains("other file"), "{payload}");
        remove_note(root.path(), &notes[0].id).unwrap();
        assert_eq!(load_notes(root.path()).len(), 2);
        assert!(remove_note(root.path(), "missing").is_err());
        assert!(add_note(root.path(), "f.md", 0, "x", "  ").is_err());
    }
    #[test]
    fn splitter_handles_tilde_tables_setext_and_year_prose() {
        let md = "# Title\n\n2026 was a long year.\n\n| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\nSub heading\n-----------\n\n~~~\n# not a heading\n~~~\n\n---\n\n> quoted line one\n> quoted line two\n\n100. numbered item\n";
        let blocks = split_blocks(md);
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert!(texts.contains(&"2026 was a long year."), "{texts:?}");
        assert_eq!(
            texts.iter().filter(|t| t.contains("| A | B |")).count(),
            1,
            "table is one block: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Sub heading") && t.contains("-----------")),
            "setext heading kept together: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("# not a heading")),
            "tilde fence content intact: {texts:?}"
        );
        assert!(texts.contains(&"100. numbered item"), "{texts:?}");
    }

    #[test]
    fn notes_survive_insertions_and_detach_on_edits() {
        let root = tempfile::tempdir().unwrap();
        let v1 = split_blocks("# Plan\n\n1. First step\n2. Second step\n");
        let note =
            add_note_for_block(root.path(), "docs/PLAN.md", &v1[2], "ship second first").unwrap();
        // Insert a step above: indices shift, hash anchor follows.
        let v2 = split_blocks("# Plan\n\n1. New first step\n2. First step\n3. Second step\n");
        let notes = load_notes(root.path());
        let resolved = resolve_notes("docs/PLAN.md", &notes, &v2);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].block_index, Some(3), "{resolved:?}");
        // Edit the anchored block's text: detached, never misattached.
        let v3 =
            split_blocks("# Plan\n\n1. New first step\n2. First step\n3. Final step (revised)\n");
        let resolved = resolve_notes("docs/PLAN.md", &notes, &v3);
        assert_eq!(resolved[0].block_index, None, "{resolved:?}");
        let _ = note;
    }

    #[test]
    fn legacy_index_notes_resolve_by_excerpt() {
        let root = tempfile::tempdir().unwrap();
        let blocks = split_blocks("# Plan\n\n1. First step\n2. Second step\n");
        add_note(
            root.path(),
            "docs/PLAN.md",
            2,
            &blocks[2].excerpt(),
            "legacy",
        )
        .unwrap();
        let notes = load_notes(root.path());
        let resolved = resolve_notes("docs/PLAN.md", &notes, &blocks);
        assert_eq!(resolved[0].block_index, Some(2));
    }
}
