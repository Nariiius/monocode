//! Native Monocode conversation branch tree and fork controls.
use super::*;
use gpui::{AnyElement, Context, EventEmitter, Role, div, prelude::*, px, rgb};
use monocode_core::store::{BranchFamily, BranchNode, ForkBoundary};

/// Emitted when the user selects a sibling, parent, or child branch in the lineage tree.
///
/// Shell handles this to navigate to or activate the selected session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenBranchSession(pub i64);

impl EventEmitter<OpenBranchSession> for Conversation {}

/// Local UI state for the conversation branch tree popover.
#[derive(Default)]
pub(super) struct State {
    pub open: bool,
    hovered: bool,
    pub anchor: AnchorSlot,
    pub family: Option<BranchFamily>,
    pub loading: bool,
    pub error: Option<String>,
}

impl Conversation {
    pub(super) fn tree_button(&self, cx: &mut Context<Self>) -> AnyElement {
        workspace_button(
            "conversation-branch-tree",
            "git-branch-2",
            "Tree".into(),
            true,
        )
        .debug_selector(|| "conversation-branch-tree".into())
        .aria_label("Conversation tree")
        .aria_expanded(self.tree.open)
        .child(self.tree.anchor.probe())
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            this.tree.hovered = *hovered && !this.tree.open;
            if this.tree.hovered {
                this.refresh_tree(cx);
            }
            cx.notify();
        }))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_tree(cx);
        }))
        .when(self.tree.hovered && !self.tree.open, |d| {
            d.child(self.tree_preview())
        })
        .into_any_element()
    }

    fn tree_preview(&self) -> impl IntoElement {
        const PREVIEW_NODES: usize = 5;
        let mut body = div()
            .id("tree-preview-content")
            .debug_selector(|| "tree-preview-content".into())
            .p_3()
            .flex()
            .flex_col()
            .gap_1p5()
            .text_size(px(12.))
            .text_color(content(0.85))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Conversation tree"),
            );
        if self.tree.error.is_some() {
            body = body.child(
                div()
                    .text_color(content(0.5))
                    .child("Could not load branches"),
            );
        } else if let Some(family) = &self.tree.family {
            let order = &family.display_order;
            let active = order
                .iter()
                .position(|&id| id == family.active_id)
                .unwrap_or(0);
            let start = active
                .saturating_sub(2)
                .min(order.len().saturating_sub(PREVIEW_NODES));
            let nodes = order
                .iter()
                .skip(start)
                .take(PREVIEW_NODES)
                .filter_map(|id| family.nodes.get(id));
            let min_depth = nodes.clone().map(|node| node.depth).min().unwrap_or(0);
            for node in nodes {
                let depth = node.depth.saturating_sub(min_depth).min(4);
                let is_active = node.is_active;
                body = body.child(
                    div()
                        .debug_selector(move || {
                            if is_active {
                                "tree-preview-current".into()
                            } else {
                                "tree-preview-branch".into()
                            }
                        })
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .pl(px(10. * depth as f32))
                        .text_color(content(if node.is_active { 1. } else { 0.65 }))
                        .child(icon(
                            if depth > 0 {
                                "git-branch-dot"
                            } else {
                                "git-branch"
                            },
                            12.,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(branch_title(node)),
                        )
                        .when(node.is_active, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(content(0.5))
                                    .child("Current"),
                            )
                        }),
                );
            }
            if order.len() > PREVIEW_NODES {
                body = body.child(
                    div()
                        .text_color(content(0.5))
                        .child(format!("{} more", order.len() - PREVIEW_NODES)),
                );
            }
        } else {
            body = body.child(div().text_color(content(0.5)).child("Loading branches…"));
        }
        popover("tree-preview", Anchor::Slot(self.tree.anchor.clone()))
            .side(Side::Top)
            .width(300.)
            .child(body)
    }

    /// Toggles the tree popover and requests an async refresh if opened.
    pub(super) fn toggle_tree(&mut self, cx: &mut Context<Self>) {
        self.tree.open = !self.tree.open;
        if self.tree.open {
            self.tree.hovered = false;
            self.menu = None;
            if self.response_menu.is_some() {
                self.close_response_menu(cx);
            }
            self.close_monitor(cx);
            self.close_inspector(cx);
            self.omp_tasks.open = false;
            self.refresh_tree(cx);
        }
        cx.notify();
    }

    /// Closes the tree popover.
    pub(super) fn close_tree(&mut self, cx: &mut Context<Self>) {
        self.tree.open = false;
        cx.notify();
    }

    /// Refreshes the local fork family from SQLite asynchronously off the UI thread.
    ///
    /// Avoids repeated disk scans on every render frame.
    fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        if self.tree.loading {
            return;
        }
        self.tree.loading = true;
        self.tree.error = None;
        let store = self.store.clone();
        let session_id = self.summary.id;

        let work = cx.background_executor().spawn(async move {
            let store_guard = locked(&store)?;
            store_guard.fork_family(session_id)
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.tree.loading = false;
                match result {
                    Ok(family) => {
                        this.tree.family = Some(family);
                        this.tree.error = None;
                    }
                    Err(error) => {
                        this.tree.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();

        cx.notify();
    }

    /// Renders the compact native GPUI popover showing branch lineage and prompt actions.
    pub(super) fn tree_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tree.open {
            return None;
        }

        let weak = cx.entity().downgrade();
        let panel = popover(
            "conversation-branch-tree-panel",
            Anchor::Slot(self.tree.anchor.clone()),
        )
        .side(Side::Top)
        .width(460.)
        .height(520.)
        .allow_outside_press()
        .on_dismiss(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.close_tree(cx);
            });
        });

        let mut body = div()
            .id("conversation-branch-tree-content")
            .debug_selector(|| "conversation-branch-tree-content".into())
            .role(Role::Group)
            .aria_label("Monocode branches")
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(12.))
            .text_color(content(0.85));

        // Header
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .p_3()
                .border_b_1()
                .border_color(content(0.08))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon("git-branch-2", 16.).text_color(content(0.8)))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Monocode Branches"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(content(0.08))
                                .text_size(px(10.))
                                .text_color(content(0.6))
                                .child("local lineage"),
                        ),
                )
                .child(
                    div()
                        .id("tree-refresh-button")
                        .role(Role::Button)
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(content(0.6))
                        .hover(|s| s.text_color(content(1.)))
                        .child(if self.tree.loading {
                            "Scanning…"
                        } else {
                            "Refresh"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_tree(cx);
                        })),
                ),
        );

        // Scrollable content area
        let mut scroll_content = div()
            .id("conversation-branch-tree-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_3();

        if let Some(err) = &self.tree.error {
            scroll_content = scroll_content.child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0x331111))
                    .text_color(rgb(0xff8888))
                    .child(format!("Lineage scan error: {err}")),
            );
        }

        // Section 1: Lineage Tree
        scroll_content = scroll_content.child(
            div()
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(content(0.5))
                .child("CONVERSATION LINEAGE"),
        );

        if let Some(family) = &self.tree.family {
            let mut tree_list = div().flex().flex_col().gap_1();

            for &node_id in &family.display_order {
                if let Some(node) = family.nodes.get(&node_id) {
                    tree_list = tree_list.child(self.render_branch_node(node, cx));
                }
            }
            scroll_content = scroll_content.child(tree_list);
        } else if self.tree.loading {
            scroll_content = scroll_content.child(
                div()
                    .text_color(content(0.5))
                    .child("Scanning branch relationships…"),
            );
        }

        // Section 2: Prompt boundaries for active conversation
        scroll_content = scroll_content.child(
            div()
                .mt_2()
                .pt_2()
                .border_t_1()
                .border_color(content(0.08))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(content(0.5))
                        .child("BRANCH FROM PROMPT"),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(content(0.4))
                        .child("Duplicates prior context up to turn"),
                ),
        );

        let prompt_actions = self.render_prompt_boundaries(cx);
        scroll_content = scroll_content.child(prompt_actions);

        Some(panel.child(body.child(scroll_content)).into_any_element())
    }

    /// Renders an individual node in the lineage hierarchy.
    fn render_branch_node(&self, node: &BranchNode, cx: &mut Context<Self>) -> AnyElement {
        let is_current = node.is_active;
        let indent = px(node.depth as f32 * 16.);
        let target_id = node.session_id;

        let provider = node
            .session
            .as_ref()
            .map(|s| s.provider.as_str())
            .unwrap_or(&self.summary.provider);

        let mut row = div()
            .id(format!("branch-node-{}", node.session_id))
            .role(Role::Button)
            .py_1p5()
            .px_2()
            .pl(indent + px(8.))
            .rounded_md()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_size(px(12.));

        if is_current {
            row = row
                .bg(content(0.12))
                .border_1()
                .border_color(content(0.25))
                .text_color(content(1.0));
        } else if node.session.is_some() {
            row = row
                .cursor_pointer()
                .hover(|s| s.bg(content(0.06)).text_color(content(1.0)))
                .text_color(content(0.75))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tree.open = false;
                    cx.emit(OpenBranchSession(target_id));
                    cx.notify();
                }));
        } else {
            row = row.text_color(content(0.4)).opacity(0.8);
        }

        let left = div()
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .flex_1()
            .when(node.depth > 0, |d| {
                d.child(icon("git-branch-dot", 12.).text_color(content(0.4)))
            })
            .child(provider_icon(provider, 14.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(if is_current {
                        gpui::FontWeight::MEDIUM
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .child(branch_title(node)),
            );

        let mut badges = div().flex().items_center().gap_1p5();

        if is_current {
            badges = badges.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgb(0x1a3a2a))
                    .text_color(rgb(0x44dd88))
                    .text_size(px(10.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("Active"),
            );
        }

        if node.parent_id.is_some() {
            if node.portable {
                // Clearly labeled copied-context branch; no fake universal native rewind
                badges = badges.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(rgb(0x2d2315))
                        .text_color(rgb(0xe0a040))
                        .text_size(px(10.))
                        .child("Context Copy"),
                );
            } else {
                badges = badges.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(content(0.08))
                        .text_color(content(0.7))
                        .text_size(px(10.))
                        .child("Native Branch"),
                );
            }
        }

        if let Some(rows) = node.copied_rows {
            badges = badges.child(
                div()
                    .text_size(px(10.))
                    .text_color(content(0.4))
                    .child(format!("@{} rows", rows)),
            );
        }

        if node.session.is_none() {
            badges = badges.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgb(0x331a1a))
                    .text_color(rgb(0xff7777))
                    .text_size(px(10.))
                    .child("Deleted"),
            );
        }

        row.child(left).child(badges).into_any_element()
    }

    /// Renders list of user prompts in the active conversation allowing branch before turn.
    fn render_prompt_boundaries(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.transcript.read(cx).history_complete() {
            return div()
                .text_color(content(0.5))
                .child("Load older messages before branching from a prompt.")
                .into_any_element();
        }
        let rows = self.transcript.read(cx).history_rows();
        let mut prompt_entries = Vec::new();
        let mut user_index = 0usize;

        for (row_idx, row) in rows.iter().enumerate() {
            if row.first && row.role == "user" {
                let preview = row.text.lines().next().unwrap_or("").trim();
                let snippet = if preview.chars().count() > 50 {
                    format!("{}…", preview.chars().take(49).collect::<String>())
                } else if preview.is_empty() {
                    "(empty prompt)".to_string()
                } else {
                    preview.to_string()
                };
                prompt_entries.push((user_index, row_idx, snippet));
                user_index += 1;
            }
        }

        if prompt_entries.is_empty() {
            return div()
                .p_2()
                .text_color(content(0.4))
                .child("No user prompts in this conversation yet.")
                .into_any_element();
        }

        let mut list = div().flex().flex_col().gap_1();
        for (u_idx, _r_idx, preview) in prompt_entries {
            let row = div()
                .id(format!("prompt-boundary-{}", u_idx))
                .py_1()
                .px_2()
                .rounded_md()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .hover(|s| s.bg(content(0.05)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(content(0.5))
                                .child(format!("#{}", u_idx + 1)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(content(0.8))
                                .child(preview),
                        ),
                )
                .child(
                    div()
                        .id(format!("branch-prompt-action-{}", u_idx))
                        .role(Role::Button)
                        .cursor_pointer()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(content(0.1))
                        .hover(|s| s.bg(content(0.2)).text_color(content(1.0)))
                        .text_color(content(0.8))
                        .text_size(px(11.))
                        .child("Branch before")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.tree.open = false;
                            this.duplicate_session(
                                ForkBoundary::BeforeUser { user_index: u_idx },
                                cx,
                            );
                            cx.notify();
                        })),
                );
            list = list.child(row);
        }

        list.into_any_element()
    }
}

fn branch_title(node: &BranchNode) -> String {
    node.session
        .as_ref()
        .map(|session| session.title.clone())
        .unwrap_or_else(|| format!("Session #{} (original removed)", node.session_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tree_state_is_closed_and_empty() {
        let state = State::default();
        assert!(!state.open);
        assert!(!state.loading);
        assert!(state.family.is_none());
        assert!(state.error.is_none());
    }

    #[test]
    fn open_branch_session_event_holds_target_session_id() {
        let event = OpenBranchSession(42);
        assert_eq!(event.0, 42);
    }
}
