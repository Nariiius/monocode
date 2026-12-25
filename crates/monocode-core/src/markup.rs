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
}

impl PlanBlock {
    /// Short anchor excerpt identifying this block in the source file.
    pub fn excerpt(&self) -> String {
        self.text.chars().take(160).collect()
    }
}

/// Split Markdown into annotatable blocks: headings, list items,
/// paragraphs, fenced code blocks, and table lines each count once.
/// Blank lines separate paragraphs; list items are individual blocks
/// (plan steps), which is what reviewers annotate.
pub fn split_blocks(markdown: &str) -> Vec<PlanBlock> {
    let mut blocks: Vec<String> = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut fence: Option<Vec<&str>> = None;
    let flush_paragraph = |paragraph: &mut Vec<&str>, blocks: &mut Vec<String>| {
        if !paragraph.is_empty() {
            blocks.push(paragraph.join("\n"));
            paragraph.clear();
        }
    };
    for line in markdown.lines() {
        if let Some(code) = fence.as_mut() {
            code.push(line);
            if line.trim_start().starts_with("```") {
                blocks.push(code.join("\n"));
                fence = None;
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            flush_paragraph(&mut paragraph, &mut blocks);
            fence = Some(vec![line]);
            continue;
        }
        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            continue;
        }
        if trimmed.starts_with('#')
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
            || trimmed.starts_with('|')
            || trimmed.split(['.', ')']).next().is_some_and(|head| {
                !head.is_empty()
                    && head.bytes().all(|b| b.is_ascii_digit())
                    && trimmed[head.len()..].starts_with(['.', ')'])
            })
        {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(line.trim().to_string());
            continue;
        }
        paragraph.push(line);
    }
    if let Some(code) = fence.take() {
        blocks.push(code.join("\n"));
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    blocks
        .into_iter()
        .enumerate()
        .map(|(index, text)| PlanBlock { index, text })
        .collect()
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

/// Numbered payload for the agent: notes sorted by block, with the
/// anchor excerpt and the plan file path, ready to paste as a prompt.
pub fn plan_notes_text(file: &str, notes: &[PlanNote]) -> String {
    let mut mine: Vec<&PlanNote> = notes.iter().filter(|note| note.file == file).collect();
    mine.sort_by(|a, b| {
        a.block_index
            .cmp(&b.block_index)
            .then(a.created_at.cmp(&b.created_at))
    });
    let mut text = format!("Plan annotations for {file}:\n");
    for (ix, note) in mine.iter().enumerate() {
        text.push_str(&format!(
            "{}. [block {}] \"{}\": {}\n",
            ix + 1,
            note.block_index + 1,
            note.excerpt,
            note.note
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
        let payload = plan_notes_text("docs/PLAN.md", &notes);
        // Sorted by block, numbered from 1.
        assert!(
            payload.starts_with("Plan annotations for docs/PLAN.md:\n1. [block 2]"),
            "{payload}"
        );
        assert!(payload.contains("2. [block 3]"), "{payload}");
        assert!(!payload.contains("other file"), "{payload}");
        remove_note(root.path(), &notes[0].id).unwrap();
        assert_eq!(load_notes(root.path()).len(), 2);
        assert!(remove_note(root.path(), "missing").is_err());
        assert!(add_note(root.path(), "f.md", 0, "x", "  ").is_err());
    }
}
