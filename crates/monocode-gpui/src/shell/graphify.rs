//! Graphify view: the project as a knowledge graph — god nodes,
//! communities, natural-language query, shortest-path finder and node
//! explain. Reads `graphify-out/graph.json` when the graphify CLI (or a
//! previous MonoCode build) produced one; otherwise offers a built-in
//! structural build that writes the same format back.
use super::*;
use gpui::EventEmitter;
use std::path::PathBuf;

pub(crate) enum Event {
    Close,
    OpenPath(String),
}

enum State {
    Loading,
    Ready(GraphCache),
    Missing,
    Failed(String),
}

pub(crate) struct GraphifyView {
    state: State,
    focus: FocusHandle,
    generation: u64,
    project: PathBuf,
    query_input: gpui::Entity<crate::input::Input>,
    path_from: gpui::Entity<crate::input::Input>,
    path_to: gpui::Entity<crate::input::Input>,
    results: Vec<String>,
    selected: Option<String>,
    community_filter: Option<usize>,
    path_result: Vec<String>,
    path_error: Option<String>,
}

/// Theme-chip button (MonoCode design system: hairline border, tone fill).
fn mini_button<F>(
    cx: &mut Context<GraphifyView>,
    id: String,
    label: impl Into<gpui::SharedString>,
    tone: crate::theme::Chip,
    on_click: F,
) -> gpui::AnyElement
where
    F: Fn(&mut GraphifyView, &mut Context<GraphifyView>) + 'static,
{
    crate::theme::chip_button(id, None, label, tone)
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .into_any_element()
}

/// Derived indexes computed ONCE per graph load. Rendering used to
/// clone the whole graph and rebuild adjacency/gods/communities every
/// frame — on a 30k-edge graph that was the view's visible jank.
struct GraphCache {
    graph: monocode_core::graphify::Graph,
    gods: Vec<(String, String, usize)>,
    communities: Vec<(usize, Vec<String>)>,
    adjacency: std::collections::HashMap<String, Vec<(String, String)>>,
    index: std::collections::HashMap<String, usize>,
}

impl GraphCache {
    fn new(graph: monocode_core::graphify::Graph) -> Self {
        let gods = graph
            .god_nodes(15)
            .into_iter()
            .map(|(node, degree)| (node.id.clone(), node.label.clone(), degree))
            .collect();
        let communities = graph
            .communities()
            .into_iter()
            .map(|(id, members)| (id, members.iter().map(|node| node.id.clone()).collect()))
            .collect();
        let mut adjacency: std::collections::HashMap<String, Vec<(String, String)>> =
            std::collections::HashMap::new();
        for node in &graph.nodes {
            adjacency.insert(node.id.clone(), Vec::new());
        }
        for edge in &graph.edges {
            adjacency
                .entry(edge.source.clone())
                .or_default()
                .push((edge.target.clone(), edge.kind.clone()));
            if !graph.directed {
                adjacency
                    .entry(edge.target.clone())
                    .or_default()
                    .push((edge.source.clone(), edge.kind.clone()));
            }
        }
        let index = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(ix, node)| (node.id.clone(), ix))
            .collect();
        Self {
            graph,
            gods,
            communities,
            adjacency,
            index,
        }
    }

    fn node(&self, id: &str) -> Option<&monocode_core::graphify::GNode> {
        self.index.get(id).map(|ix| &self.graph.nodes[*ix])
    }

    fn explain(&self, id: &str) -> Option<String> {
        let node = self.node(id)?;
        let mut seen = std::collections::HashSet::new();
        let mut labels: Vec<&str> = Vec::new();
        if let Some(neighbors) = self.adjacency.get(id) {
            for (neighbor_id, _) in neighbors {
                if seen.insert(neighbor_id.as_str()) {
                    if let Some(other) = self.node(neighbor_id) {
                        labels.push(other.label.as_str());
                    }
                }
            }
        }
        let mut text = format!("{} ({})", node.label, node.kind);
        if let Some(file) = &node.file {
            text.push_str(&format!(" — {file}"));
            if let Some(line) = node.line {
                text.push_str(&format!(":{line}"));
            }
        }
        if let Some(community) = node.community {
            let size = self
                .graph
                .nodes
                .iter()
                .filter(|other| other.community == Some(community))
                .count();
            text.push_str(&format!("; in community {community} ({size} nodes)"));
        }
        text.push_str(&format!(
            "; {} connection{}",
            labels.len(),
            if labels.len() == 1 { "" } else { "s" }
        ));
        if !labels.is_empty() {
            text.push_str(&format!(
                ": {}",
                labels
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            if labels.len() > 8 {
                text.push_str(&format!(" +{} more", labels.len() - 8));
            }
        }
        Some(text)
    }
}

impl GraphifyView {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: State::Loading,
            focus: cx.focus_handle(),
            generation: 0,
            project: PathBuf::new(),
            query_input: cx.new(|cx| {
                crate::input::Input::field(
                    "Graph search",
                    "Ask the graph…",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            path_from: cx.new(|cx| {
                crate::input::Input::field("Path from", "Node A…", gpui::hsla(0., 0., 0.4, 1.), cx)
            }),
            path_to: cx.new(|cx| {
                crate::input::Input::field("Path to", "Node B…", gpui::hsla(0., 0., 0.4, 1.), cx)
            }),
            results: Vec::new(),
            selected: None,
            community_filter: None,
            path_result: Vec::new(),
            path_error: None,
        }
    }

    pub(crate) fn refresh(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if root == self.project && matches!(self.state, State::Ready(_) | State::Missing) {
            return;
        }
        self.project = root;
        self.selected = None;
        self.results.clear();
        self.community_filter = None;
        self.path_result.clear();
        self.path_error = None;
        self.state = match monocode_core::graphify::load_graphify_out(&self.project) {
            Some(graph) => State::Ready(GraphCache::new(graph)),
            None => State::Missing,
        };
        cx.notify();
    }

    fn build(&mut self, cx: &mut Context<Self>) {
        if self.project.as_os_str().is_empty() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let project = self.project.clone();
        self.state = State::Loading;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let graph = monocode_core::graphify::build_graph(&project);
            let _ = monocode_core::graphify::save_graph(&project, &graph);
            graph
        });
        cx.spawn(async move |this, cx| {
            let graph = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.selected = graph.god_nodes(1).first().map(|(node, _)| node.id.clone());
                    let graph = GraphCache::new(graph);
                    this.state = if graph.graph.nodes.is_empty() {
                        State::Failed(format!(
                            "No supported files found under {}",
                            this.project.display()
                        ))
                    } else {
                        State::Ready(graph)
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_query(&mut self, cx: &mut Context<Self>) {
        let question = self.query_input.read(cx).content.trim().to_string();
        self.community_filter = None;
        if let State::Ready(graph) = &self.state {
            self.results = graph.graph.query(&question, 40);
        }
        cx.notify();
    }

    fn find_path(&mut self, cx: &mut Context<Self>) {
        let from = self.path_from.read(cx).content.trim().to_string();
        let to = self.path_to.read(cx).content.trim().to_string();
        self.path_result.clear();
        self.path_error = None;
        if let State::Ready(graph) = &self.state {
            match graph.graph.shortest_path(&from, &to) {
                Some(path) => self.path_result = path,
                None => {
                    self.path_error = Some(format!(
                        "No path between '{from}' and '{to}' in this graph."
                    ))
                }
            }
        }
        cx.notify();
    }

    fn node_row(
        cx: &mut Context<Self>,
        graph: &GraphCache,
        id: &str,
        ix: usize,
    ) -> gpui::AnyElement {
        let Some(node) = graph.node(id) else {
            return div().into_any_element();
        };
        let location = match (&node.file, node.line) {
            (Some(file), Some(line)) => format!("{file}:{line}"),
            (Some(file), None) => file.clone(),
            _ => node.kind.clone(),
        };
        let select_id = id.to_string();
        div()
            .id(format!("graphify-node-{ix}"))
            .role(Role::Button)
            .aria_label(node.label.clone())
            .flex()
            .items_center()
            .gap_2()
            .px(px(6.))
            .py(px(3.))
            .rounded_md()
            .cursor_pointer()
            .hover(|div| div.bg(content(0.06)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .child(node.label.clone()),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child(location),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(select_id.clone());
                cx.notify();
            }))
            .into_any_element()
    }
}

impl EventEmitter<Event> for GraphifyView {}
impl Focusable for GraphifyView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GraphifyView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut ui = div()
            .id("graphify-view")
            .key_context("Graphify")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.85));
        let header_stats = match &self.state {
            State::Ready(graph) => format!(
                "{} nodes · {} edges · {} communities · {}",
                graph.graph.nodes.len(),
                graph.graph.edges.len(),
                graph.communities.len(),
                graph.graph.source,
            ),
            State::Loading => "building…".to_string(),
            State::Missing => "no graph yet".to_string(),
            State::Failed(error) => error.clone(),
        };
        ui = ui.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(content(0.08))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("Graphify"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(header_stats),
                )
                .child(div().flex_1())
                .child(mini_button(
                    cx,
                    "graphify-build".to_string(),
                    "Build / rebuild",
                    crate::theme::Chip::Primary,
                    |this, cx| this.build(cx),
                ))
                .child(div().w(px(4.)))
                .child(mini_button(
                    cx,
                    "graphify-close".to_string(),
                    "Close",
                    crate::theme::Chip::Quiet,
                    |_this, cx| cx.emit(Event::Close),
                )),
        );
        let body: gpui::AnyElement = match &self.state {
            State::Loading => div()
                .p_4()
                .text_size(px(12.))
                .text_color(content(0.5))
                .child("Extracting files, symbols, imports and calls…")
                .into_any_element(),
            State::Missing => div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .child("This project has no knowledge graph yet."),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(
                            "Build one here (saved to graphify-out/, readable by the graphify CLI too), or run the graphify CLI in this folder first.",
                        ),
                )
                .child(
                    div().pt(px(4.)).child(mini_button(
                        cx,
                        "graphify-build-first".to_string(),
                        "Build graph",
                        crate::theme::Chip::Primary, |this, cx| this.build(cx),
                    )),
                )
                .into_any_element(),
            State::Failed(error) => div()
                .p_4()
                .text_size(px(12.))
                .child(error.clone())
                .into_any_element(),
            State::Ready(graph) => {
                let mut left = div()
                    .w(px(340.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_r_1()
                    .border_color(content(0.08));
                // Search row
                let mut search_row = div().flex().items_center().gap_2();
                search_row = search_row.child(div().flex_1().child(self.query_input.clone()));
                search_row = search_row.child(mini_button(
                    cx,
                    "graphify-search".to_string(),
                    "Search",
                    crate::theme::Chip::Quiet, |this, cx| this.run_query(cx),
                ));
                left = left.child(search_row);
                // Results / community members
                if let Some(community) = self.community_filter {
                    left = left.child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.6))
                            .child(format!("Community {community}")),
                    );
                    let members: Vec<String> = graph
                        .communities
                        .iter()
                        .find(|(cid, _)| *cid == community)
                        .map(|(_, members)| members.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .take(40)
                        .collect();
                    for (ix, id) in members.iter().enumerate() {
                        left = left.child(Self::node_row(cx, &graph, id, 1000 + ix));
                    }
                    if members.is_empty() {
                        left = left.child(
                            div()
                                .text_size(px(12.))
                                .text_color(content(0.5))
                                .child("No nodes in this community."),
                        );
                    }
                } else if !self.results.is_empty() {
                    left = left.child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.6))
                            .child("Results"),
                    );
                    for (ix, id) in self.results.iter().enumerate() {
                        left = left.child(Self::node_row(cx, &graph, id, ix));
                    }
                } else {
                    left = left.child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.6))
                            .child("God nodes"),
                    );
                    for (ix, (id, label, degree)) in graph.gods.iter().take(12).enumerate() {
                        let id = id.clone();
                        let label = label.clone();
                        left = left.child(
                            div()
                                .id(format!("graphify-god-{ix}"))
                                .role(Role::Button)
                                .aria_label(label.clone())
                                .flex()
                                .items_center()
                                .gap_2()
                                .px(px(6.))
                                .py(px(3.))
                                .rounded_md()
                                .cursor_pointer()
                                .hover(|div| div.bg(content(0.06)))
                                .child(
                                    div()
                                        .w(px(28.))
                                        .text_size(px(11.))
                                        .text_color(content(0.45))
                                        .child(format!("{degree}")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(label.clone()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.selected = Some(id.clone());
                                    cx.notify();
                                })),
                        );
                    }
                }
                // Communities
                left = left.child(
                    div()
                        .pt(px(6.))
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(content(0.6))
                        .child("Communities"),
                );
                for (ix, (community, members)) in graph.communities.iter().take(15).enumerate() {
                    let community = *community;
                    let sample: Vec<String> = members
                        .iter()
                        .take(4)
                        .filter_map(|member_id| graph.node(member_id))
                        .map(|node| node.label.clone())
                        .collect();
                    left = left.child(
                        div()
                            .id(format!("graphify-community-{ix}"))
                            .role(Role::Button)
                            .aria_label(format!("Community {community}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(6.))
                            .py(px(3.))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|div| div.bg(content(0.06)))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .child(format!("Community {community}")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(content(0.45))
                                    .child(format!("{} nodes", members.len())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(content(0.45))
                                    .child(sample.join(", ")),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.community_filter = Some(community);
                                this.results.clear();
                                cx.notify();
                            })),
                    );
                }
                // Right: detail + path finder
                let mut right = div().flex_1().min_w_0().flex().flex_col().gap_3().p_3();
                match self
                    .selected
                    .as_ref()
                    .and_then(|id| graph.explain(id).map(|text| (id.clone(), text)))
                {
                    Some((id, explanation)) => {
                        right = right.child(
                            div()
                                .text_size(px(13.))
                                .child(explanation),
                        );
                        if let Some(file) = graph.node(&id).and_then(|node| node.file.clone()) {
                            let open_file = file.clone();
                            right = right.child(mini_button(
                                cx,
                                "graphify-open-file".to_string(),
                                "Open file",
                                crate::theme::Chip::Quiet, move |_this, cx| cx.emit(Event::OpenPath(open_file.clone())),
                            ));
                        }
                        right = right.child(
                            div()
                                .pt(px(4.))
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(content(0.6))
                                .child("Neighbors"),
                        );
                        let mut seen_nb = std::collections::HashSet::new();
                        let neighbor_rows: Vec<(String, String, String)> = graph
                            .adjacency
                            .get(id.as_str())
                            .map(|list| {
                                list.iter()
                                    .filter(|(nid, _)| seen_nb.insert(nid.clone()))
                                    .filter_map(|(nid, kind)| {
                                        graph.node(nid).map(|node| {
                                            (kind.clone(), node.label.clone(), nid.clone())
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        for (ix, (edge_kind, other_label, other_id)) in
                            neighbor_rows.iter().take(30).enumerate()
                        {
                            let other_id = other_id.clone();
                            right = right.child(
                                div()
                                    .id(format!("graphify-neighbor-{ix}"))
                                    .role(Role::Button)
                                    .aria_label(other_label.clone())
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|div| div.bg(content(0.06)))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(content(0.5))
                                            .child(format!("{} →", edge_kind)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .child(other_label.clone()),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected = Some(other_id.clone());
                                        cx.notify();
                                    })),
                            );
                        }
                    }
                    None => {
                        right = right.child(
                            div()
                                .text_size(px(12.))
                                .text_color(content(0.5))
                                .child("Select a node — a god node, a search result, or a neighbor — to explain it."),
                        );
                    }
                }
                // Path finder
                right = right.child(
                    div()
                        .pt(px(6.))
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(content(0.6))
                        .child("Shortest path"),
                );
                let mut path_row = div().flex().items_center().gap_2();
                path_row = path_row.child(div().flex_1().child(self.path_from.clone()));
                path_row = path_row.child(div().flex_1().child(self.path_to.clone()));
                path_row = path_row.child(mini_button(
                    cx,
                    "graphify-find-path".to_string(),
                    "Find path",
                    crate::theme::Chip::Quiet, |this, cx| this.find_path(cx),
                ));
                right = right.child(path_row);
                if let Some(error) = &self.path_error {
                    right = right.child(
                        div()
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .child(error.clone()),
                    );
                }
                if !self.path_result.is_empty() {
                    let labels: Vec<String> = self
                        .path_result
                        .iter()
                        .filter_map(|id| graph.node(id).map(|node| node.label.clone()))
                        .collect();
                    right = right.child(
                        div()
                            .text_size(px(12.))
                            .child(labels.join("  →  ")),
                    );
                }
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(left)
                    .child(right)
                    .into_any_element()
            }
        };
        ui.child(body).into_any_element()
    }
}
