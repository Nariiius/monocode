//! Keyboard browsing reuses transcript rows and list anchors; no history edits.
use super::*;

#[derive(Default)]
pub(super) struct Browse {
    selected: Option<usize>,
    origin: Option<(usize, Pixels, bool)>,
}

fn messages(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.first && matches!(row.role.as_str(), "user" | "assistant"))
        .map(|(i, _)| i)
        .collect()
}

impl TranscriptView {
    pub(crate) fn browsing(&self) -> bool {
        self.browse.selected.is_some()
    }
    pub(crate) fn browse_selected(&self) -> Option<(usize, String, String)> {
        let start = self.browse.selected?;
        let row = self.source.get(start)?;
        let end = (start + 1..self.source.len())
            .find(|&i| self.source[i].first)
            .unwrap_or(self.source.len());
        Some((
            start,
            row.role.clone(),
            self.source[start..end]
                .iter()
                .map(|r| r.text.as_str())
                .collect(),
        ))
    }
    pub(crate) fn browse_store_row(&self) -> Option<usize> {
        self.browse.selected?.checked_sub(self.base)
    }
    pub(super) fn shift_browse(&mut self, f: &dyn Fn(usize) -> Option<usize>) {
        self.browse.selected = self.browse.selected.and_then(f);
        self.browse.origin = None;
    }
    pub(crate) fn browse_step(
        &mut self,
        delta: isize,
        edge: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mono || self.document || self.side_question {
            return false;
        }
        let targets = messages(&self.source);
        if targets.is_empty() {
            return false;
        }
        if self.browse.origin.is_none() {
            let offset = self.list.logical_scroll_top();
            self.browse.origin = Some((
                offset.item_ix,
                offset.offset_in_item,
                self.list.is_following_tail(),
            ));
        }
        let current = self
            .browse
            .selected
            .and_then(|at| targets.iter().position(|&i| i == at));
        let index = if edge {
            if delta < 0 { 0 } else { targets.len() - 1 }
        } else if let Some(current) = current {
            current.saturating_add_signed(delta).min(targets.len() - 1)
        } else {
            // Start at the latest prompt so recall/edit/fork are immediately
            // useful. Responses remain reachable with Down/J.
            targets
                .iter()
                .rposition(|&at| self.source[at].role == "user")
                .unwrap_or(targets.len() - 1)
        };
        if !edge && delta < 0 && current == Some(0) {
            self.load_older_history(cx);
        }
        let selected = targets[index];
        self.browse.selected = Some(selected);
        let display = self
            .messages
            .iter()
            .find(|message| message.start == selected)
            .map(|message| message.display_start);
        if let Some(item_ix) = display {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        let focus = self
            .selection_focus
            .get_or_insert_with(|| cx.focus_handle());
        window.focus(focus, cx);
        cx.notify();
        true
    }
    pub(crate) fn browse_exit(&mut self, restore: bool, cx: &mut Context<Self>) {
        self.browse.selected = None;
        if let Some((item_ix, offset_in_item, following)) = self.browse.origin.take()
            && restore
        {
            if following {
                self.list.scroll_to_end();
            } else {
                self.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item,
                });
            }
        }
        cx.notify();
    }
    pub(super) fn browse_row(&self, ix: usize) -> bool {
        let Some(start) = self.browse.selected else {
            return false;
        };
        self.rows
            .get(ix)
            .and_then(|row| self.messages.get(row.message))
            .is_some_and(|message| message.start == start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn browse_preserves_chunks_skips_tools_and_does_not_edit_history(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.update(|cx| {
            cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|_| TranscriptView::new())
            })
            .unwrap()
        });
        window
            .update(cx, |view, window, cx| {
                let mut transcript = monocode_core::transcript::Transcript::default();
                transcript.begin("user");
                transcript.append("First prompt");
                transcript.begin("tool");
                transcript.append("not selectable");
                transcript.begin("assistant");
                transcript.append(&"α".repeat(3000));
                transcript.begin("user");
                transcript.append("Last prompt");
                let original = transcript.rows.clone();
                view.patch(0, transcript.rows, cx);
                assert!(view.browse_step(-1, false, window, cx));
                assert_eq!(view.browse_selected().unwrap().2, "Last prompt");
                view.browse_step(-1, false, window, cx);
                assert_eq!(view.browse_selected().unwrap().2, "α".repeat(3000));
                view.browse_step(-1, false, window, cx);
                assert_eq!(view.browse_selected().unwrap().2, "First prompt");
                view.browse_step(-1, false, window, cx);
                assert_eq!(view.browse_selected().unwrap().2, "First prompt");
                view.browse_exit(true, cx);
                assert!(!view.browsing());
                assert_eq!(view.source_rows(), original.as_slice());
            })
            .unwrap();
    }
}
