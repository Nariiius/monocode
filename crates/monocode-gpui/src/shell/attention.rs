//! Needs You: one inbox for everything waiting on the human across all
//! sessions — approvals, questions, blocked workers, quota waits, failures
//! and finished results (FR-019/020). Backed by the core resilience queue;
//! the shell re-gathers items from open conversations when the view opens.
use gpui::{
    App, Context, Div, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, div, px,
};
use monocode_core::resilience::{AttentionItem, AttentionQueue};

pub(crate) enum Event {
    Close,
    OpenSession(i64),
}

/// One directed agent-to-agent message, aggregated for display.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CommEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
}

/// Aggregate edges into counted rows, busiest first (then alphabetical).
pub(crate) fn aggregate_edges(edges: Vec<CommEdge>) -> Vec<(String, String, String, usize)> {
    use std::collections::BTreeMap;
    let mut counts: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for edge in edges {
        *counts.entry((edge.from, edge.to, edge.kind)).or_default() += 1;
    }
    let mut rows: Vec<(String, String, String, usize)> = counts
        .into_iter()
        .map(|((from, to, kind), n)| (from, to, kind, n))
        .collect();
    rows.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
    rows.truncate(30);
    rows
}

pub(crate) struct AttentionView {
    queue: AttentionQueue,
    focus: FocusHandle,
    transcripts: std::collections::HashMap<String, String>,
    expanded: std::collections::HashSet<String>,
    edges: Vec<(String, String, String, usize)>,
}

impl AttentionView {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            queue: AttentionQueue::new(),
            focus: cx.focus_handle(),
            transcripts: std::collections::HashMap::new(),
            expanded: std::collections::HashSet::new(),
            edges: Vec::new(),
        }
    }

    /// Push one externally produced item (e.g. a PR transition) into the
    /// queue without waiting for the next gather.
    pub(crate) fn push_item(
        &mut self,
        item: monocode_core::resilience::AttentionItem,
        cx: &mut Context<Self>,
    ) {
        self.queue.upsert(item);
        cx.notify();
    }

    /// Merge freshly gathered items (read state survives re-gathering) and
    /// replace the delegate transcript map (keyed by delegate call id).
    pub(crate) fn refresh(
        &mut self,
        items: Vec<AttentionItem>,
        transcripts: std::collections::HashMap<String, String>,
        edges: Vec<CommEdge>,
        cx: &mut Context<Self>,
    ) {
        for item in items {
            self.queue.upsert(item);
        }
        self.transcripts = transcripts;
        self.edges = aggregate_edges(edges);
        cx.notify();
    }
}

impl EventEmitter<Event> for AttentionView {}

impl Focusable for AttentionView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn row(
    item: AttentionItem,
    transcript: Option<String>,
    expanded: bool,
    cx: &mut Context<AttentionView>,
) -> gpui::Stateful<Div> {
    let id = item.id.clone();
    let session_id = item.session_id;
    let mut header = div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::BOLD)
                .child(item.kind.label()),
        )
        .child(div().text_size(px(13.)).child(item.title.clone()));
    if !item.provider.is_empty() {
        header = header.child(
            div()
                .text_size(px(11.))
                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                .child(item.provider.clone()),
        );
    }
    let mut out = div()
        .id(format!("attention-{id}"))
        .flex()
        .flex_col()
        .gap_1()
        .px(px(12.))
        .py(px(10.))
        .border_b_1()
        .border_color(gpui::hsla(0., 0., 0.5, 0.08))
        .child(header);
    if !item.detail.trim().is_empty() {
        out = out.child(
            div()
                .text_size(px(12.))
                .text_color(gpui::hsla(0., 0., 0.35, 1.))
                .child(item.detail.clone()),
        );
    }
    let ack_id = item.id.clone();
    let open_id = item.id.clone();
    out = out.child(
        div()
            .flex()
            .gap_2()
            .child(
                div()
                    .id(format!("attention-open-{open_id}"))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .child("Open session")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.queue.ack(&id);
                        cx.emit(Event::OpenSession(session_id));
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id(format!("attention-ack-{ack_id}"))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .child("Mark read")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.queue.ack(&ack_id);
                        cx.notify();
                    })),
            ),
    );
    if let Some(text) = &transcript {
        let toggle_id = item.id.clone();
        let label = if expanded {
            "Hide transcript"
        } else {
            "View transcript"
        };
        out = out.child(
            div()
                .id(format!("attention-transcript-toggle-{toggle_id}"))
                .cursor_pointer()
                .text_size(px(12.))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded.insert(toggle_id.clone()) {
                        this.expanded.remove(&toggle_id);
                    }
                    cx.notify();
                })),
        );
        if expanded {
            for line in text.lines() {
                out = out.child(
                    div()
                        .px(px(12.))
                        .text_size(px(12.))
                        .text_color(gpui::hsla(0., 0., 0.3, 1.))
                        .child(line.to_string()),
                );
            }
        }
    }
    out
}

impl Render for AttentionView {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pending = self.queue.pending();
        let mut list = div()
            .id("needs-you-list")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .py(px(10.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Needs you"),
                    )
                    .child(
                        div()
                            .id("needs-you-close")
                            .ml_2()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .child("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            );
        if pending.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(20.))
                    .text_size(px(13.))
                    .child("Nothing is waiting on you. Approvals, agent questions, blocked workers and quota waits will appear here."),
            );
        } else {
            for item in pending {
                let call_id = item.id.strip_prefix("delegate:").map(str::to_string);
                let transcript = call_id
                    .as_ref()
                    .and_then(|id| self.transcripts.get(id).cloned());
                let expanded = call_id
                    .as_ref()
                    .is_some_and(|id| self.expanded.contains(id));
                list = list.child(row(item, transcript, expanded, cx));
            }
        }
        if !self.edges.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .pt(px(14.))
                    .pb(px(4.))
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Agent activity"),
            );
            for (from, to, kind, count) in &self.edges {
                list = list.child(
                    div()
                        .px(px(12.))
                        .py(px(2.))
                        .text_size(px(12.))
                        .child(format!("{from} → {to} · {kind} ×{count}")),
                );
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::resilience::{AttentionKind, AttentionQueue as CoreQueue};

    #[test]
    fn aggregate_edges_counts_and_sorts() {
        let rows = aggregate_edges(vec![
            CommEdge {
                from: "A".into(),
                to: "B".into(),
                kind: "ask".into(),
            },
            CommEdge {
                from: "A".into(),
                to: "B".into(),
                kind: "ask".into(),
            },
            CommEdge {
                from: "B".into(),
                to: "A".into(),
                kind: "review".into(),
            },
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].3, 2);
        assert_eq!(rows[0].0, "A");
    }

    #[test]
    fn view_queue_orders_by_severity_then_age() {
        let mut q = CoreQueue::new();
        q.upsert(AttentionItem {
            id: "approval:1:x".into(),
            kind: AttentionKind::Approval,
            session_id: 1,
            provider: "codex".into(),
            title: "Run npm test?".into(),
            detail: String::new(),
            created_ms: 10,
            read: false,
        });
        q.upsert(AttentionItem {
            id: "finished:2".into(),
            kind: AttentionKind::Finished,
            session_id: 2,
            provider: "cursor".into(),
            title: "Worker finished".into(),
            detail: String::new(),
            created_ms: 1,
            read: false,
        });
        let pending = q.pending();
        assert_eq!(pending[0].kind, AttentionKind::Approval);
        assert_eq!(pending[1].kind, AttentionKind::Finished);
    }
}
