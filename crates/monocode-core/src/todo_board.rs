//! TODO.md board (Tern-inspired subset, FR-049-adjacent): a Markdown task
//! file read as lanes (`## Heading`) of cards (`- [ ] text`), edited in
//! place. Toggling touches only the checkbox character of its line;
//! moving a card to the done lane rewrites just the two affected line
//! ranges. Unrecognized lines are prose and always preserved.
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoCard {
    /// 0-based line index in the file.
    pub line: usize,
    pub text: String,
    pub done: bool,
    /// `#tag` tokens found in the text.
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Lane {
    pub title: String,
    pub heading_line: Option<usize>,
    pub cards: Vec<TodoCard>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoBoard {
    pub lanes: Vec<Lane>,
}

const DONE_TITLES: [&str; 6] = [
    "done",
    "complete",
    "completed",
    "finished",
    "closed",
    "shipped",
];

fn is_done_title(title: &str) -> bool {
    let cleaned: String = title
        .trim()
        .trim_end_matches(['#', ' ', '\t'])
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ')
        .collect::<String>()
        .to_ascii_lowercase();
    DONE_TITLES.contains(&cleaned.trim())
}

impl TodoBoard {
    /// The done lane: first lane whose title names completion, if any.
    pub fn done_lane(&self) -> Option<usize> {
        self.lanes.iter().position(|l| is_done_title(&l.title))
    }

    pub fn card_count(&self) -> usize {
        self.lanes.iter().map(|l| l.cards.len()).sum()
    }
}

/// Parse board markdown. Never fails: unrecognized lines are prose.
pub fn parse(text: &str) -> TodoBoard {
    let mut lanes: Vec<Lane> = Vec::new();
    let mut in_fence: Option<String> = None;
    let mut seen_heading = false;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if let Some(fence) = &in_fence {
            if trimmed.starts_with(fence.as_str()) {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = Some(trimmed[..3].to_string());
            continue;
        }
        if let Some(heading) = line.strip_prefix("## ") {
            seen_heading = true;
            lanes.push(Lane {
                title: heading.trim().trim_end_matches('#').trim().to_string(),
                heading_line: Some(index),
                cards: Vec::new(),
            });
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent > 3 {
            continue;
        }
        let Some(rest) = strip_list_marker(trimmed) else {
            continue;
        };
        let (done, body, has_checkbox) = parse_card(rest);
        if !seen_heading && !has_checkbox {
            continue;
        }
        if lanes.is_empty() {
            lanes.push(Lane {
                title: String::new(),
                heading_line: None,
                cards: Vec::new(),
            });
        }
        let tags = body
            .split_whitespace()
            .filter(|w| w.starts_with('#') && w.len() > 1)
            .map(|w| w.trim_end_matches(['.', ',', ';']).to_string())
            .collect();
        lanes.last_mut().unwrap().cards.push(TodoCard {
            line: index,
            text: body.to_string(),
            done,
            tags,
        });
    }
    TodoBoard { lanes }
}

fn strip_list_marker(trimmed: &str) -> Option<&str> {
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            return Some(rest);
        }
    }
    // Ordered lists: "1. text" / "1) text"
    let digits: usize = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &trimmed[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(rest);
        }
    }
    None
}

fn parse_card(rest: &str) -> (bool, &str, bool) {
    if let Some(after) = rest.strip_prefix("[ ]") {
        (false, after.trim_start(), true)
    } else if let Some(after) = rest
        .strip_prefix("[x]")
        .or_else(|| rest.strip_prefix("[X]"))
        .or_else(|| rest.strip_prefix("[-]"))
    {
        (true, after.trim_start(), true)
    } else {
        (false, rest, false)
    }
}

/// Flip a card's checkbox in place (only that byte changes).
pub fn toggle(text: &str, line_index: usize) -> Result<String, String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let line = lines
        .get_mut(line_index)
        .ok_or_else(|| format!("line {line_index} out of range"))?;
    let pos = line
        .find("[ ]")
        .or_else(|| line.find("[x]"))
        .or_else(|| line.find("[X]"))
        .or_else(|| line.find("[-]"))
        .ok_or_else(|| format!("line {} has no checkbox to toggle", line_index + 1))?;
    let replacement = if line[pos + 1..].starts_with(' ') {
        "x"
    } else {
        " "
    };
    line.replace_range(pos + 1..pos + 2, replacement);
    Ok(lines.concat())
}

/// Move a card to the end of `target_lane`, marking it done when the
/// target is the done lane and open otherwise (Tern board semantics).
pub fn move_card(
    text: &str,
    card_line: usize,
    target_lane: &Lane,
    board: &TodoBoard,
) -> Result<String, String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    if card_line >= lines.len() {
        return Err(format!("line {card_line} out of range"));
    }
    let mut card = lines.remove(card_line);
    // Set the checkbox to match the destination lane.
    let done_target = is_done_title(&target_lane.title);
    if let Some(open) = card.find("[ ]") {
        if done_target {
            card.replace_range(open + 1..open + 2, "x");
        }
    } else if let Some(done_pos) = card.find("[x]").or_else(|| card.find("[X]")) {
        if !done_target {
            card.replace_range(done_pos + 1..done_pos + 2, " ");
        }
    }
    // Insert at the end of the target lane: just before the next heading
    // after it (or EOF), skipping trailing blank lines of that lane.
    let _ = board;
    let start = target_lane
        .heading_line
        .map(|h| if h > card_line { h - 1 } else { h })
        .unwrap_or(0);
    let mut insert_at = lines.len();
    for (i, raw) in lines.iter().enumerate().skip(start + 1) {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("## ") {
            insert_at = i;
            break;
        }
    }
    while insert_at > start + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }
    if !card.ends_with('\n') {
        card.push('\n');
    }
    lines.insert(insert_at, card);
    Ok(lines.concat())
}

/// Load and parse `<root>/TODO.md` (empty board when missing).
pub fn load(root: &Path) -> TodoBoard {
    match std::fs::read_to_string(root.join("TODO.md")) {
        Ok(text) => parse(&text),
        Err(_) => TodoBoard::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Plan\n\nSome preamble.\n\n## Todo\n- [ ] Write docs #docs\n- plain shipped item\n\n```\n- [ ] not a card\n```\n\n## Doing\n- [x] Refactor parser\n\n## Done\n- [x] Initial commit\n";

    #[test]
    fn parses_lanes_cards_tags_and_skips_fences() {
        let board = parse(SAMPLE);
        assert_eq!(board.lanes.len(), 3);
        assert_eq!(board.lanes[0].title, "Todo");
        assert_eq!(board.lanes[0].cards.len(), 2);
        assert_eq!(board.lanes[0].cards[0].text, "Write docs #docs");
        assert_eq!(board.lanes[0].cards[0].tags, vec!["#docs".to_string()]);
        assert!(!board.lanes[0].cards[0].done);
        assert!(!board.lanes[0].cards[1].done, "plain item is open");
        assert!(board.lanes[1].cards[0].done);
        assert_eq!(board.done_lane(), Some(2));
        assert_eq!(board.card_count(), 4);
    }

    #[test]
    fn preamble_checkbox_items_form_untitled_lane() {
        let board = parse("- [ ] first task\n\n## Later\n- [ ] second\n");
        assert_eq!(board.lanes.len(), 2);
        assert_eq!(board.lanes[0].title, "");
        assert_eq!(board.lanes[0].cards.len(), 1);
        assert_eq!(board.lanes[1].cards.len(), 1);
    }

    #[test]
    fn toggle_flips_only_the_checkbox_byte() {
        let out = toggle(SAMPLE, 5).unwrap();
        let reparsed = parse(&out);
        assert!(reparsed.lanes[0].cards[0].done);
        // Everything else byte-identical apart from that one character.
        assert_eq!(out.len(), SAMPLE.len());
        let diffs: Vec<usize> = SAMPLE
            .bytes()
            .zip(out.bytes())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert!(toggle(SAMPLE, 0).is_err(), "heading has no checkbox");
        assert!(toggle(SAMPLE, 999).is_err());
    }

    #[test]
    fn move_to_done_lane_marks_done_and_reorders() {
        let board = parse(SAMPLE);
        let card_line = board.lanes[0].cards[0].line;
        let done_lane = board.lanes[board.done_lane().unwrap()].clone();
        let out = move_card(SAMPLE, card_line, &done_lane, &board).unwrap();
        let reparsed = parse(&out);
        assert_eq!(reparsed.lanes[0].cards.len(), 1);
        let done_cards = &reparsed.lanes[2].cards;
        assert!(done_cards
            .iter()
            .any(|c| c.text.contains("Write docs") && c.done));
        // Untouched lines survive verbatim.
        assert!(out.contains("# Plan\n"));
        assert!(out.contains("```\n- [ ] not a card\n```"));
    }
}
