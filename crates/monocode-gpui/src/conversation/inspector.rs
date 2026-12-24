//! Monocode's native context/diagnostics popover, using the conversation's
//! existing workspace controls, input, scroll surfaces and theme.
use super::*;
use gpui::Div;
use monocode_core::diagnostics::{self, Artifact, Policy, RequestRow, Snapshot};
use monocode_core::provider::{self, Kind, Request};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Context,
    Configuration,
    Requests,
    Cache,
    Memory,
    Compaction,
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn artifact(kind: &str, scope: &str, path: &str, text: &str) -> Artifact {
        Artifact {
            kind: kind.into(),
            path: path.into(),
            scope: scope.into(),
            evidence: String::new(),
            text: text.into(),
            revision: String::new(),
        }
    }

    #[test]
    fn context_overview_splits_active_files_from_files_on_disk() {
        let artifacts = vec![
            artifact("instructions", "project", "/p/AGENTS.md", &"x".repeat(4000)),
            artifact("memory", "pinned", "/m/a.md", &"y".repeat(800)),
            artifact("memory", "project", "/m/b.md", &"z".repeat(8000)),
            artifact(
                "attachment",
                "current message",
                "/tmp/shot.png",
                "90000 bytes",
            ),
            artifact("configuration", "global", "/c/settings.json", "{}"),
        ];
        let active: Vec<_> = artifacts.iter().map(in_context).collect();
        assert_eq!(active, [true, true, false, true, false]);
        let usage = monocode_core::context::Usage {
            used: 10_000,
            window: Some(100_000),
            estimated: false,
        };
        let rows = context_breakdown(&artifacts, Some(usage));
        let tokens = |name: &str| rows.iter().find(|r| r.0 == name).unwrap().1;
        assert_eq!(tokens("Instructions"), 1_000);
        assert_eq!(tokens("Pinned memory"), 200);
        assert_eq!(tokens("Attachments"), 1_500, "images use a flat allowance");
        assert_eq!(tokens("Conversation"), 10_000 - 1_000 - 200 - 1_500);
        assert!(
            context_breakdown(&artifacts, None)
                .iter()
                .all(|r| r.0 != "Conversation")
        );
    }

    use monocode_core::store::Store;
    use std::sync::{Arc, Mutex};

    #[gpui::test]
    fn inspector_exit_remains_mounted_and_reverses_without_losing_focus_controls(
        cx: &mut TestAppContext,
    ) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("codex", "/project").unwrap();
        let window = cx.update(|cx| {
            cx.set_reduce_motion(false);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, Arc::new(Mutex::new(store)), cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, window, cx| {
                chat.inspector.open = true;
                chat.close_inspector(cx);
                assert!(!chat.inspector.open);
                assert!(
                    chat.inspector_panel(cx).is_some(),
                    "closing surface stays mounted"
                );
                chat.inspector
                    .closing
                    .as_ref()
                    .unwrap()
                    .freeze_elapsed(std::time::Duration::from_millis(35));
                let before = chat
                    .inspector
                    .closing
                    .as_ref()
                    .unwrap()
                    .at(std::time::Instant::now())
                    .0;
                assert!(before > 0. && before < 1.);
                chat.toggle_inspector(window, cx);
                assert!(chat.inspector.open);
                let after = chat
                    .inspector
                    .closing
                    .as_ref()
                    .unwrap()
                    .at(std::time::Instant::now())
                    .0;
                assert!(
                    (before - after).abs() < 0.01,
                    "reversing keeps the drawn opacity"
                );
                cx.set_reduce_motion(true);
                chat.close_inspector(cx);
                assert!(
                    chat.inspector_panel(cx).is_none(),
                    "reduced motion closes immediately"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn policy_edits_save_in_order_and_old_scope_refreshes_do_not_replace_them(
        cx: &mut TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-inspector-policy-{}-{}",
            std::process::id(),
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&root.join("monocode.db")).unwrap();
        let summary = store.create("codex", root.to_str().unwrap()).unwrap();
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, Arc::new(Mutex::new(store)), cx))
            })
            .unwrap()
        });
        cx.run_until_parked();
        let profile = window
            .update(cx, |chat, _, cx| {
                chat.inspector.policy.cache_retention_seconds = Some(300);
                chat.save_inspector_policy(cx);
                chat.inspector.policy.cache_retention_seconds = Some(3600);
                chat.inspector.policy.related_memory_limit = 3;
                chat.save_inspector_policy(cx);
                chat.inspector_root().unwrap()
            })
            .unwrap();
        cx.run_until_parked();
        let saved = diagnostics::policy(&profile, &root).unwrap();
        assert_eq!(saved.cache_retention_seconds, Some(3600));
        assert_eq!(saved.related_memory_limit, 3);
        window
            .update(cx, |chat, _, cx| {
                chat.refresh_inspector(cx);
                chat.settings.worktree_cwd = Some(
                    root.join("different-worktree")
                        .to_string_lossy()
                        .into_owned(),
                );
                chat.inspector.policy.cache_retention_seconds = Some(123);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, _| {
                assert_eq!(chat.inspector.policy.cache_retention_seconds, Some(123))
            })
            .unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opt-in offscreen Metal snapshots"]
    fn capture_inspector_tabs() {
        let tabs = [
            (Tab::Context, "inspector-context"),
            (Tab::Configuration, "inspector-config"),
            (Tab::Requests, "inspector-requests"),
            (Tab::Cache, "inspector-cache"),
            (Tab::Memory, "inspector-memory"),
            (Tab::Compaction, "inspector-compaction"),
        ];
        let mut cx = crate::ui_test::context();
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/project").unwrap();
        let window = cx
            .open_window(gpui::size(px(900.), px(780.)), |_, cx| {
                cx.new(|cx| {
                    let mut chat = Conversation::new(session, Arc::new(Mutex::new(store)), cx);
                    chat.loaded = true;
                    chat.summary.has_messages = true;
                    chat
                })
            })
            .unwrap();
        let fixture = |chat: &mut Conversation| {
            chat.context = Some(monocode_core::context::Usage {
                used: 58_000,
                window: Some(200_000),
                estimated: false,
            });
            chat.inspector.snapshot.artifacts = vec![
                Artifact {
                    kind: "instructions".into(),
                    path: "/project/AGENTS.md".into(),
                    scope: "project".into(),
                    evidence: "Instruction file. Providers that read it load it on every turn"
                        .into(),
                    text: "x".repeat(6_000),
                    revision: "1".into(),
                },
                Artifact {
                    kind: "attachment".into(),
                    path: "/tmp/screenshot.png".into(),
                    scope: "current message".into(),
                    evidence: "Attached to your next message. Sent when you press Send".into(),
                    text: "245000 bytes".into(),
                    revision: String::new(),
                },
                Artifact {
                    kind: "memory".into(),
                    path: "/project/MEMORY.md".into(),
                    scope: "pinned".into(),
                    evidence: "Pinned. Included in your next prompts".into(),
                    text: "y".repeat(1_200),
                    revision: "2".into(),
                },
                Artifact {
                    kind: "configuration".into(),
                    path: "/Users/me/.claude/settings.json".into(),
                    scope: "global".into(),
                    evidence: "Available on disk; provider loading is not reported".into(),
                    text: "{}".into(),
                    revision: "3".into(),
                },
            ];
        };
        cx.update_window(window.into(), |view, window, cx| {
            let chat = view.downcast::<Conversation>().unwrap();
            chat.update(cx, |chat, cx| chat.toggle_inspector(window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        for (tab, name) in tabs {
            cx.update_window(window.into(), |view, _, cx| {
                let chat = view.downcast::<Conversation>().unwrap();
                chat.update(cx, |chat, cx| {
                    fixture(chat);
                    chat.inspector.tab = tab;
                    chat.inspector.tab_reveal = None;
                    cx.notify();
                });
            })
            .unwrap();
            crate::ui_test::capture(&mut cx, window.into(), name);
        }
    }

    #[gpui::test]
    fn native_inspector_search_tabs_and_escape_follow_conversation_controls(
        cx: &mut TestAppContext,
    ) {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/project").unwrap();
        let window = cx.update(|cx| {
            input::bind(cx);
            cx.set_reduce_motion(true);
            crate::popover::bind(cx);
            crate::shell::bind_keys(cx);
            cx.open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        gpui::point(px(0.), px(0.)),
                        gpui::size(px(460.), px(760.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(|cx| Conversation::new(session, Arc::new(Mutex::new(store)), cx)),
            )
            .unwrap()
        });
        window
            .update(cx, |chat, _, _| {
                chat.loaded = true;
                chat.inspector.snapshot.artifacts = vec![
                    Artifact {
                        kind: "instructions".into(),
                        path: "/project/AGENTS.md".into(),
                        scope: "project".into(),
                        evidence: "Fixture source".into(),
                        text: "Project coding instructions".into(),
                        revision: "1".into(),
                    },
                    Artifact {
                        kind: "memory".into(),
                        path: "/project/MEMORY.md".into(),
                        scope: "project".into(),
                        evidence: "Fixture source".into(),
                        text: "Remember the violet widget".into(),
                        revision: "2".into(),
                    },
                ];
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let trigger = visual.debug_bounds("context-inspector").unwrap();
        assert_eq!(
            trigger.size.width,
            px(26.),
            "context diagnostics uses the existing circular control"
        );
        assert_eq!(trigger.size.height, px(26.));
        window
            .update(visual, |chat, _, _| assert!(chat.context.is_none()))
            .unwrap();
        visual.simulate_click(trigger.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .update(visual, |chat, _, _| {
                assert!(chat.inspector.open);
                assert_eq!(chat.inspector.snapshot.artifacts.len(), 2);
            })
            .unwrap();
        assert!(
            visual.debug_bounds("inspector-artifact-0").is_some(),
            "surface={:?} body={:?} tab={:?} other={:?}",
            visual.debug_bounds("inspector-surface"),
            visual.debug_bounds("inspector-body"),
            visual.debug_bounds("inspector-tab-0"),
            visual.debug_bounds("inspector-artifact-1")
        );
        assert!(visual.debug_bounds("inspector-artifact-1").is_some());
        assert!(visual.debug_bounds("inspector-surface").unwrap().right() <= px(460.));
        window
            .update(visual, |chat, window, cx| {
                assert!(
                    chat.inspector
                        .query
                        .as_ref()
                        .unwrap()
                        .focus_handle(cx)
                        .is_focused(window)
                )
            })
            .unwrap();
        visual.simulate_input("violet");
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("inspector-artifact-0").is_none());
        assert!(visual.debug_bounds("inspector-artifact-1").is_some());
        let tab = visual.debug_bounds("inspector-tab-1").unwrap();
        visual.simulate_click(tab.center(), Default::default());
        visual.refresh().unwrap();
        window
            .update(visual, |chat, _, _| {
                assert!(chat.inspector.tab == Tab::Configuration)
            })
            .unwrap();
        visual.simulate_keystrokes("escape");
        visual.refresh().unwrap();
        window
            .update(visual, |chat, _, _| assert!(!chat.inspector.open))
            .unwrap();
    }
}
const TABS: [(Tab, &str); 6] = [
    (Tab::Context, "Context"),
    (Tab::Configuration, "Config"),
    (Tab::Requests, "Requests"),
    (Tab::Cache, "Cache"),
    (Tab::Memory, "Memory"),
    (Tab::Compaction, "Compaction"),
];
#[derive(Default)]
pub(super) struct State {
    pub(super) open: bool,
    closing: Option<crate::pane_motion::PaneSlide>,
    tab_reveal: Option<crate::pane_motion::PaneReveal>,
    anchor: AnchorSlot,
    tab: Tab,
    snapshot: Snapshot,
    requests: Vec<RequestRow>,
    latest_request: Option<RequestRow>,
    cache_evidence: serde_json::Value,
    cache_applying: bool,
    policy: Policy,
    loading: bool,
    error: Option<String>,
    query: Option<Entity<input::Input>>,
    editor: Option<(Artifact, Entity<input::Input>)>,
    observations: Vec<Subscription>,
    idle_loading: bool,
    idle_compacted_after: Option<u64>,
    related: Vec<diagnostics::MemoryMatch>,
    search_revision: u64,
    expanded: std::collections::HashSet<PathBuf>,
    only_session: bool,
    search_pending: bool,
    query_value: String,
    policy_revision: u64,
    policy_baseline: Policy,
    policy_saving: bool,
    policy_pending: std::collections::VecDeque<(PathBuf, Policy, Policy, u64)>,
}
fn inspector_action(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    // The same chip look as every other small action. Callers add the label.
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .group(id)
        .cursor_pointer()
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(24.))
        .px(px(9.))
        .rounded_md()
        .border_1()
        .border_color(content(0.1))
        .bg(content(0.04))
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(content(0.75))
        .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
        .active(|s| s.opacity(0.8))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}
/// A small caps heading that starts a group inside the inspector.
fn group_heading(text: impl Into<SharedString>) -> Div {
    div()
        .mt_2()
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(content(0.5))
        .child(text.into())
}
/// Muted explanatory text.
fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(content(0.45))
        .child(text.into())
}
/// A bordered tile with a label above its value. Unreported values are dimmed.
fn stat_tile(label: &str, value: impl Into<SharedString>, reported: bool) -> Div {
    div()
        .flex_1()
        .min_w(px(180.))
        .p_3()
        .rounded_lg()
        .bg(content(0.035))
        .border_1()
        .border_color(content(0.06))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(11.))
                .text_color(content(0.45))
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(content(if reported { 0.92 } else { 0.4 }))
                .child(value.into()),
        )
}
/// A surface that groups related controls.
fn surface_panel() -> Div {
    div()
        .p_3()
        .rounded_lg()
        .bg(content(0.035))
        .border_1()
        .border_color(content(0.06))
        .flex()
        .flex_col()
        .gap_2()
}
/// A placeholder for a list with nothing in it yet.
fn empty_note(title: &str, detail: &str) -> Div {
    div()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(content(0.06))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(content(0.7))
                .child(title.to_owned()),
        )
        .child(note(detail.to_owned()))
}
/// One of several exclusive choices; the current one is highlighted.
fn choice(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> gpui::Stateful<Div> {
    chip_button(
        id,
        selected.then_some("check"),
        label,
        if selected { Chip::Primary } else { Chip::Quiet },
    )
}
/// A request's outcome as a coloured pill.
fn state_pill(state: &str) -> Div {
    let lower = state.to_lowercase();
    let color: gpui::Hsla = if lower.contains("fail") || lower.contains("error") {
        gpui::rgb(0xf87171).into()
    } else if lower.contains("complete") || lower.contains("success") || lower == "ok" {
        gpui::rgb(0x34d399).into()
    } else {
        content(0.6)
    };
    div()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .bg(color.opacity(0.14))
        .text_size(px(10.))
        .text_color(color)
        .child(state.to_owned())
}
/// Whether an artifact is part of what the model receives, as opposed to a
/// file that merely exists on disk.
fn in_context(artifact: &Artifact) -> bool {
    match artifact.kind.as_str() {
        "attachment" | "instructions" | "routed instructions" => true,
        "memory" => artifact.scope == "pinned",
        _ => false,
    }
}

/// A rough token cost. The provider reports only a total, so files are counted
/// at about four characters per token and images at a flat allowance.
fn estimated_tokens(artifact: &Artifact) -> u64 {
    if artifact.kind == "attachment" {
        let image = artifact
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "gif" | "webp"
                )
            });
        if image {
            return 1_500;
        }
        let bytes = artifact
            .text
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0);
        return bytes / 4;
    }
    artifact.text.chars().count() as u64 / 4
}

/// The categories of the context bar, in display order.
fn context_breakdown(
    artifacts: &[Artifact],
    usage: Option<monocode_core::context::Usage>,
) -> Vec<(&'static str, u64, gpui::Hsla)> {
    let sum = |keep: &dyn Fn(&Artifact) -> bool| -> u64 {
        artifacts
            .iter()
            .filter(|a| keep(a))
            .map(estimated_tokens)
            .sum()
    };
    let instructions = sum(&|a| matches!(a.kind.as_str(), "instructions" | "routed instructions"));
    let memory = sum(&|a| a.kind == "memory" && a.scope == "pinned");
    let attachments = sum(&|a| a.kind == "attachment");
    let mut rows = vec![
        ("Instructions", instructions, gpui::rgb(0x60a5fa).into()),
        ("Pinned memory", memory, gpui::rgb(0xa78bfa).into()),
        ("Attachments", attachments, gpui::rgb(0xfbbf24).into()),
    ];
    if let Some(usage) = usage {
        let known = instructions + memory + attachments;
        rows.push((
            "Conversation",
            usage.used.saturating_sub(known),
            gpui::rgb(0x34d399).into(),
        ));
    }
    rows
}

struct InspectorTip(&'static str);
impl Render for InspectorTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(floating_fill())
            .border_1()
            .border_color(content(0.12))
            .text_size(px(11.))
            .text_color(content(0.85))
            .child(self.0)
    }
}
impl Conversation {
    fn refresh_related_memory(&mut self, cx: &mut Context<Self>) {
        self.inspector.search_revision += 1;
        let revision = self.inspector.search_revision;
        let query = self
            .inspector
            .query
            .as_ref()
            .map(|q| q.read(cx).content.to_string())
            .unwrap_or_default();
        self.inspector.query_value = query.clone();
        let Ok(root) = self.inspector_root() else {
            return;
        };
        let cwd = PathBuf::from(self.execution_cwd());
        let scope = cwd.clone();
        let session = self.inspector.only_session.then_some(self.summary.id);
        let owner = self.summary.id;
        self.inspector.search_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            if !this
                .update(cx, |this, _| this.inspector.search_revision == revision)
                .unwrap_or(false)
            {
                return;
            }
            let work = cx.background_executor().spawn(async move {
                (
                    diagnostics::related_memories(&root, &cwd, &query, 3),
                    diagnostics::requests(&root, session, &query),
                    diagnostics::latest_request(&root, owner, "conversation"),
                )
            });
            let (rows, requests, latest) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.inspector.search_revision == revision {
                    this.inspector.search_pending = false;
                    if Path::new(this.execution_cwd()) != scope {
                        return;
                    }
                    this.inspector.related = rows;
                    this.inspector.search_pending = false;
                    if let Ok(latest) = latest {
                        this.inspector.latest_request = latest;
                    }
                    match requests {
                        Ok(rows) => this.inspector.requests = rows,
                        Err(error) => this.inspector.error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn load_inspector_policy(&mut self, cx: &mut Context<Self>) {
        let Ok(root) = self.inspector_root() else {
            return;
        };
        let cwd = PathBuf::from(self.execution_cwd());
        let scope = cwd.clone();
        let revision = self.inspector.policy_revision;
        let work = cx
            .background_executor()
            .spawn(async move { diagnostics::policy(&root, &cwd) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if Path::new(this.execution_cwd()) != scope
                    || this.inspector.policy_revision != revision
                {
                    return;
                }
                if let Ok(policy) = result {
                    this.inspector.policy_baseline = policy.clone();
                    this.inspector.policy = policy;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn diagnostic_context(&self, lane: &str) -> Option<diagnostics::RunContext> {
        let store = locked(&self.store).ok()?;
        store
            .has_persistent_store()
            .then(|| diagnostics::RunContext {
                root: store.discovery_data_dir(),
                session: Some(self.summary.id),
                lane: lane.into(),
            })
    }
    pub(super) fn idle_compaction_tick(&mut self, cx: &mut Context<Self>) {
        if self.inspector.open {
            cx.notify();
            if !self.inspector.loading && !self.inspector.search_pending {
                self.refresh_related_memory(cx);
            }
        }
        if self.inspector.idle_loading
            || !self.can_prepare_edit(cx)
            || !self.input.read(cx).content.is_empty()
            || !self.attachments.is_empty()
            || !provider::supports_compact(Kind::from_id(&self.summary.provider))
        {
            return;
        }
        let Ok(root) = self.inspector_root() else {
            return;
        };
        let cwd = PathBuf::from(self.execution_cwd());
        let scope = cwd.clone();
        let revision = self.inspector.policy_revision;
        self.inspector.idle_loading = true;
        let work = cx
            .background_executor()
            .spawn(async move { diagnostics::policy(&root, &cwd) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.inspector.idle_loading = false;
                if Path::new(this.execution_cwd()) != scope
                    || this.inspector.policy_revision != revision
                {
                    return;
                }
                let Ok(policy) = result else { return };
                let last = this
                    .settings
                    .turns
                    .values()
                    .filter_map(|t| t.completed_at)
                    .max();
                if this.can_prepare_edit(cx)
                    && this.input.read(cx).content.is_empty()
                    && this.attachments.is_empty()
                    && diagnostics::idle_compaction_due(
                        &policy,
                        this.context.and_then(|c| c.ratio()),
                        last,
                        this.inspector.idle_compacted_after,
                        monocode_core::time::now_ms(),
                    )
                {
                    this.inspector.idle_compacted_after = last;
                    this.compact_context(cx);
                }
            });
        })
        .detach();
    }
    #[cfg(feature = "ui-audit")]
    pub(crate) fn audit_toggle_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_inspector(window, cx);
    }
    pub(super) fn toggle_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote() {
            return;
        }
        if self.inspector.open {
            self.close_inspector(cx);
            window.focus(&self.input.focus_handle(cx), cx);
            return;
        }
        self.inspector.open = true;
        self.inspector.closing = self
            .inspector
            .closing
            .as_ref()
            .map(|slide| slide.retarget(1., std::time::Instant::now()));
        self.context_hovered = false;
        if self.inspector.open {
            self.close_monitor(cx);
            self.omp_tasks.open = false;
            self.tree.open = false;
            if self.inspector.query.is_none() {
                let input = cx.new(|cx| {
                    input::Input::field(
                        "Search diagnostics",
                        "Search context, lane, effort or state…",
                        content(0.4),
                        cx,
                    )
                });
                self.inspector
                    .observations
                    .push(cx.observe(&input, |this, _, cx| {
                        if this.inspector.query.as_ref().is_some_and(|q| {
                            q.read(cx).content.as_str() != this.inspector.query_value
                        }) {
                            this.refresh_related_memory(cx);
                        }
                        cx.notify();
                    }));
                self.inspector.query = Some(input);
            }
            self.refresh_inspector(cx);
            if let Some(input) = &self.inspector.query {
                window.focus(&input.focus_handle(cx), cx);
            }
        }
        cx.notify();
    }
    pub(super) fn close_inspector(&mut self, cx: &mut Context<Self>) {
        if !self.inspector.open {
            return;
        }
        self.inspector.open = false;
        self.context_hovered = false;
        self.inspector.closing = if cx.reduce_motion() {
            None
        } else {
            Some(self.inspector.closing.as_ref().map_or_else(
                || crate::pane_motion::PaneSlide::new(1., 0., 14.),
                |slide| slide.retarget(0., std::time::Instant::now()),
            ))
        };
        cx.notify();
    }
    /// The existing context ring is also the inspector's control.
    pub(super) fn context_control(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let ratio = self.context.and_then(|usage| usage.ratio());
        let headline = if self.context.is_some_and(|usage| usage.estimated) {
            format!(
                "Estimated visible conversation: ≈{} tokens",
                monocode_core::context::format_tokens(self.context.unwrap().used)
            )
        } else {
            ratio
                .map(|r| format!("{:.0}% context used", r * 100.))
                .unwrap_or_else(|| {
                    if self.summary.has_messages {
                        "Context usage unavailable".into()
                    } else {
                        "No context used yet".into()
                    }
                })
        };
        let mut label = headline;
        if let Some(usage) = self.context.filter(|usage| !usage.estimated) {
            label.push_str(&format!(
                ", {} / {} tokens",
                monocode_core::context::format_tokens(usage.used),
                monocode_core::context::format_tokens(usage.window.unwrap_or(0))
            ));
        }
        if let Some(balance) = self.pinned_balance_label(cx) {
            label.push_str(&format!(", {balance}"));
        }
        if !self.is_remote() {
            label.push_str(", Context and diagnostics");
        }
        div()
            .id(id)
            .debug_selector(|| "context-inspector".into())
            .role(if self.is_remote() {
                Role::Image
            } else {
                Role::Button
            })
            .aria_label(label)
            .aria_expanded(self.inspector.open)
            .flex_shrink_0()
            .size(px(26.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .when(!self.is_remote(), |d| {
                d.cursor_pointer().hover(|s| s.bg(content(0.08)))
            })
            .child(self.context_anchor.probe())
            .child(self.inspector.anchor.probe())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.context_hovered = *hovered;
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_inspector(window, cx)))
            .child(crate::context_meter::ring(ratio.unwrap_or(0.)))
            .when(self.context_hovered && !self.inspector.open, |d| {
                d.child(
                    popover("context-tooltip", Anchor::Slot(self.context_anchor.clone()))
                        .side(Side::Top)
                        .align(Align::End)
                        .max_width(320.)
                        .padding(0.)
                        .child(self.context_details(cx))
                        .when_some(self.pinned_balance_label(cx), |d, balance| {
                            d.child(
                                div()
                                    .px_3()
                                    .pb_2()
                                    .text_size(px(11.))
                                    .text_color(content(0.6))
                                    .child(balance),
                            )
                        }),
                )
            })
            .into_any_element()
    }
    /// The summary at the top of the Context tab: how full the window is and
    /// what the space is spent on, with the actions that free it.
    fn context_overview(&self, cx: &mut Context<Self>) -> Div {
        let usage = self.context;
        let rows = context_breakdown(&self.inspector.snapshot.artifacts, usage);
        let window = usage.and_then(|u| u.window).filter(|w| *w > 0);
        let used = usage.map_or(0, |u| u.used);
        let denominator = window.unwrap_or_else(|| rows.iter().map(|r| r.1).sum::<u64>().max(1));
        let headline = match (usage, window) {
            (Some(u), Some(w)) => format!(
                "{}{} of {} tokens · {:.0}% used",
                if u.estimated { "≈" } else { "" },
                monocode_core::context::format_tokens(u.used),
                monocode_core::context::format_tokens(w),
                u.used as f64 / w as f64 * 100.
            ),
            (Some(u), None) => format!(
                "{} tokens used · window size unknown",
                monocode_core::context::format_tokens(u.used)
            ),
            _ => "No context reported yet. It appears after the first reply".to_string(),
        };
        let mut bar = div()
            .h(px(10.))
            .w_full()
            .rounded_full()
            .bg(content(0.08))
            .overflow_hidden()
            .flex();
        for (_, tokens, color) in &rows {
            if *tokens > 0 {
                bar = bar.child(
                    div()
                        .h_full()
                        .w(gpui::relative(
                            (*tokens as f32 / denominator as f32).min(1.),
                        ))
                        .bg(*color),
                );
            }
        }
        let legend = rows.iter().map(|(label, tokens, color)| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(11.))
                .text_color(content(0.7))
                .child(div().size(px(8.)).rounded_full().bg(*color))
                .child(format!(
                    "{label} · ≈{}",
                    monocode_core::context::format_tokens(*tokens)
                ))
        });
        let free = window.map(|w| w.saturating_sub(used));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(content(0.035))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(content(0.9))
                    .child("What the model sees now"),
            )
            .child(div().text_color(content(0.75)).child(headline))
            .child(bar)
            .child(div().flex().flex_wrap().gap_x_4().gap_y_1().children(legend))
            .when_some(free, |d, free| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child(format!(
                            "{} tokens free. Sizes are estimates (about four characters per token); the provider reports only the total.",
                            monocode_core::context::format_tokens(free)
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        inspector_action("context-compact", "Summarize older conversation to free space")
                            .child("Compact now")
                            .on_click(cx.listener(|this, _, _, cx| this.compact_context(cx))),
                    )
                    .child(
                        inspector_action("context-refresh", "Reload files and settings")
                            .child("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_inspector(cx))),
                    ),
            )
    }
    fn pinned_balance_label(&self, cx: &gpui::App) -> Option<String> {
        let id = self.inspector.policy.pinned_balance.as_ref()?;
        let (provider, account, billing, meter_id) =
            serde_json::from_str::<(String, String, String, String)>(id).ok()?;
        if provider != self.summary.provider || account != self.settings.account.id {
            return None;
        }
        let accounts = crate::accounts::get(cx)?;
        let accounts = accounts.read(cx);
        accounts
            .usage
            .iter()
            .filter(|(key, _)| {
                key.kind == Kind::from_id(&self.summary.provider)
                    && key.profile.id == self.settings.account.id
                    && key.billing == billing
            })
            .filter_map(|(_, cached)| {
                let snapshot = cached.snapshot.as_ref()?;
                let meter = snapshot
                    .native
                    .as_ref()?
                    .meters
                    .iter()
                    .find(|meter| meter.id == meter_id)?;
                Some((snapshot.updated_at, meter))
            })
            .max_by_key(|(at, _)| *at)
            .map(|(_, meter)| {
                format!(
                    "{}: {} {}",
                    meter.label,
                    meter
                        .remaining
                        .map(|v| v.to_string())
                        .unwrap_or("unknown".into()),
                    meter.unit
                )
            })
    }
    fn inspector_model_controls(
        &self,
        words: &[&str],
        prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if let Some(model) = self.model_info() {
            for (ix, control) in model.controls.iter().enumerate() {
                if !words.iter().any(|word| {
                    format!("{} {}", control.id, control.name)
                        .to_lowercase()
                        .contains(word)
                }) {
                    continue;
                }
                let current = self
                    .settings
                    .model_settings
                    .get(&control.id)
                    .unwrap_or(&control.current);
                let mut options = div().flex().flex_wrap().gap_2();
                for (position, (value, label)) in control.choices.iter().enumerate() {
                    let encoded = format!(
                        "model-setting:{}",
                        serde_json::to_string(&(control.id.clone(), value.clone())).unwrap()
                    );
                    options = options.child(
                        choice(
                            ("provider-option", position),
                            label.clone(),
                            current == value,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.menu_choice(&encoded, cx)),
                        ),
                    );
                }
                let card = div()
                    .id((prefix, ix))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(group_heading(control.name.to_uppercase()))
                    .child(options);
                items.push(card.into_any_element());
            }
        }
        items
    }
    fn reveal_inspector_evidence(
        &mut self,
        evidence: &diagnostics::HistoryEvidence,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.transcript.read(cx);
        if view
            .source_rows()
            .get(evidence.row)
            .is_some_and(|row| diagnostics::digest(row.text.as_bytes()) == evidence.revision)
        {
            let row = view.history_rows().len() - view.source_rows().len() + evidence.row;
            self.transcript
                .update(cx, |view, cx| view.reveal_search(row, "", cx));
            self.close_inspector(cx);
            window.focus(&self.input.focus_handle(cx), cx);
        } else {
            self.status =
                "History changed; refresh the inspector before revealing this event".into();
            self.refresh_inspector(cx);
        }
        cx.notify();
    }
    fn apply_cache_warming(&mut self, mode: &str, cx: &mut Context<Self>) {
        if Kind::from_id(&self.summary.provider) != Kind::Omp
            || self.inspector.cache_applying
            || self.busy
            || self.stopping
            || self.editing_last_turn.pending()
            || self.account_switching
        {
            return;
        }
        self.attach_account(cx);
        self.settings.cache_warming = Some(mode.into());
        self.save_settings(cx);
        let Some(binary) = provider::resolve(Kind::Omp) else {
            self.inspector.error =
                Some("OMP is unavailable; warming mode saved for its next launch".into());
            cx.notify();
            return;
        };
        let mut settings = self.settings.clone();
        settings.environment.extend(self.app_environment.clone());
        settings.disable_claude_hooks = cx
            .try_global::<crate::settings::Preferences>()
            .is_some_and(|p| !p.claude_hooks);
        settings.diagnostics = self.diagnostic_context("cache-control");
        let cwd = self.execution_cwd().to_owned();
        let expected = (
            self.summary.id,
            self.settings.account.id.clone(),
            cwd.clone(),
        );
        let request = Request {
            kind: Kind::Omp,
            binary,
            cwd: cwd.into(),
            prompt: String::new(),
            provider_id: self.summary.provider_id.clone(),
            model: self.model.clone(),
            settings,
        };
        let mode = mode.to_owned();
        self.inspector.cache_applying = true;
        let work = cx
            .background_executor()
            .spawn(async move { provider::set_cache_warming(&request, &mode) });
        cx.spawn(async move |this,cx| { let result=work.await;let _=this.update(cx,|this,cx| {
            this.inspector.cache_applying=false;
            if expected!=(this.summary.id,this.settings.account.id.clone(),this.execution_cwd().to_owned()) { return; }
            match result { Ok(true)=>this.status="Native OMP cache warming updated. No chat prompt was sent.".into(),Ok(false)=>this.status="Warming mode saved for the next OMP turn; no matching idle provider process is available.".into(),Err(error)=>this.inspector.error=Some(error) }
            this.refresh_inspector(cx);cx.notify();
        }); }).detach();
        cx.notify();
    }
    fn inspector_root(&self) -> Result<PathBuf, String> {
        let store = locked(&self.store)?;
        if !store.has_persistent_store() {
            return Err("Diagnostics require a saved profile".into());
        }
        Ok(store.discovery_data_dir())
    }
    fn refresh_inspector(&mut self, cx: &mut Context<Self>) {
        if self.inspector.loading {
            return;
        }
        let root = match self.inspector_root() {
            Ok(root) => root,
            Err(error) => {
                self.inspector.error = Some(error);
                return;
            }
        };
        self.inspector.loading = true;
        self.inspector.error = None;
        let cwd = PathBuf::from(self.execution_cwd());
        let scope = cwd.clone();
        let policy_revision = self.inspector.policy_revision;
        let mut settings = self.settings.clone();
        settings.model = self.model.clone();
        settings.attachments.extend(self.attachments.clone());
        let query = self
            .inspector
            .query
            .as_ref()
            .map(|q| q.read(cx).content.to_string())
            .unwrap_or_default();
        let session = self.inspector.only_session.then_some(self.summary.id);
        let owner = self.summary.id;
        let search_revision = self.inspector.search_revision;
        let store = self.store.clone();
        let global=cx.try_global::<crate::settings::Preferences>().map(|p|serde_json::json!({"default_provider":p.default_provider,"default_models":p.default_models,"default_access":p.default_access,"provider_efforts":p.provider_efforts,"background_model":p.background_model}));
        let project = cx
            .try_global::<crate::settings::Preferences>()
            .and_then(|p| p.project_providers.get(&self.summary.cwd))
            .and_then(|v| serde_json::to_value(v).ok());
        let runtime = serde_json::json!({"provider":self.summary.provider,"requested_model":self.model,"reported_model":self.resolved_model,"working_directory":self.execution_cwd()});
        let cache_provider = self.summary.provider.clone();
        let cache_account = self.settings.account.id.clone();
        let cache_native = self.summary.provider_id.clone();
        let work = cx.background_executor().spawn(async move {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from);
            let mut snapshot = diagnostics::inspect(&cwd, home.as_deref(), &settings, &root);
            if let Some(global) = global {
                diagnostics::add_configuration(
                    &mut snapshot,
                    "monocode.global",
                    "Monocode global preferences, including defaults",
                    &global,
                );
            }
            if let Some(project) = project {
                diagnostics::add_configuration(
                    &mut snapshot,
                    "monocode.project",
                    "Monocode project preferences",
                    &project,
                );
            }
            diagnostics::add_configuration(
                &mut snapshot,
                "monocode.runtime",
                "Selected session; reported_model is provider-confirmed only when available",
                &runtime,
            );
            let rows = locked(&store)?.load(owner)?.rows;
            snapshot.maintenance = diagnostics::inspect_maintenance(&rows);
            let requests = diagnostics::requests(&root, session, &query)?;
            let policy = diagnostics::policy(&root, &cwd)?;
            let latest = diagnostics::latest_request(&root, owner, "conversation")?;
            let cache = diagnostics::cache_evidence(
                &root,
                owner,
                &cache_provider,
                &cache_account,
                &cwd,
                cache_native.as_deref(),
            )?;
            Ok::<_, String>((snapshot, requests, policy, latest, cache))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.inspector.loading = false;
                if Path::new(this.execution_cwd()) != scope {
                    return;
                }
                match result {
                    Ok((snapshot, requests, policy, latest, cache)) => {
                        this.inspector.cache_evidence = cache;
                        this.inspector.snapshot = snapshot;
                        if this.inspector.search_revision == search_revision {
                            this.inspector.requests = requests;
                        }
                        if this.inspector.policy_revision == policy_revision
                            && !this.inspector.policy_saving
                        {
                            this.inspector.policy_baseline = policy.clone();
                            this.inspector.policy = policy;
                        }
                        this.inspector.latest_request = latest;
                    }
                    Err(error) => this.inspector.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn save_inspector_policy(&mut self, cx: &mut Context<Self>) {
        self.inspector.policy_revision += 1;
        let cwd = PathBuf::from(self.execution_cwd());
        let before = self
            .inspector
            .policy_pending
            .iter()
            .find(|(scope, _, _, _)| scope == &cwd)
            .map(|(_, before, _, _)| before.clone())
            .unwrap_or_else(|| self.inspector.policy_baseline.clone());
        self.inspector
            .policy_pending
            .retain(|(scope, _, _, _)| scope != &cwd);
        self.inspector.policy_pending.push_back((
            cwd,
            before,
            self.inspector.policy.clone(),
            self.inspector.policy_revision,
        ));
        self.inspector.policy_baseline = self.inspector.policy.clone();
        self.flush_inspector_policy(cx);
    }
    fn flush_inspector_policy(&mut self, cx: &mut Context<Self>) {
        if self.inspector.policy_saving {
            return;
        }
        let Some((cwd, before, policy, revision)) = self.inspector.policy_pending.pop_front()
        else {
            return;
        };
        let root = match self.inspector_root() {
            Ok(root) => root,
            Err(error) => {
                self.inspector.error = Some(error);
                return;
            }
        };
        self.inspector.policy_saving = true;
        let scope = cwd.clone();
        let work = cx
            .background_executor()
            .spawn(async move { diagnostics::patch_policy(&root, &cwd, &before, &policy) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.inspector.policy_saving = false;
                if Path::new(this.execution_cwd()) == scope
                    && this.inspector.policy_revision == revision
                {
                    if let Err(error) = result {
                        this.inspector.error = Some(error)
                    } else {
                        this.refresh_inspector(cx)
                    }
                }
                this.flush_inspector_policy(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn export_inspector(&mut self, cx: &mut Context<Self>) {
        let root = match self.inspector_root() {
            Ok(root) => root,
            Err(error) => {
                self.inspector.error = Some(error);
                return;
            }
        };
        let cwd = PathBuf::from(self.execution_cwd());
        let snapshot = self.inspector.snapshot.clone();
        let work = cx
            .background_executor()
            .spawn(async move { diagnostics::export(&root, &cwd, &snapshot) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(path) => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            path.display().to_string(),
                        ));
                        this.status = format!(
                            "Redacted diagnostics saved to {}; path copied",
                            path.display()
                        );
                    }
                    Err(error) => this.inspector.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn inspector_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (progress, settled) = self
            .inspector
            .closing
            .as_ref()
            .map(|slide| {
                if cx.reduce_motion() {
                    (if self.inspector.open { 1. } else { 0. }, true)
                } else {
                    slide.at(std::time::Instant::now())
                }
            })
            .unwrap_or((if self.inspector.open { 1. } else { 0. }, true));
        if settled {
            self.inspector.closing = None;
        }
        if !self.inspector.open && settled {
            return None;
        }
        let (body_progress, body_settled) = self
            .inspector
            .tab_reveal
            .as_ref()
            .map(|reveal| {
                if cx.reduce_motion() {
                    (1., true)
                } else {
                    reveal.opacity(std::time::Instant::now())
                }
            })
            .unwrap_or((1., true));
        if body_settled {
            self.inspector.tab_reveal = None;
        }
        let animating = !settled || !body_settled;
        let frame = cx.weak_entity();
        let weak = cx.entity().downgrade();
        let panel = popover(
            "context-inspector-panel",
            Anchor::Slot(self.inspector.anchor.clone()),
        )
        .side(Side::Top)
        .max_width(660.)
        .width(660.)
        .height(540.)
        .on_dismiss(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.close_inspector(cx);
                window.focus(&this.input.focus_handle(cx), cx);
            });
        });
        let query = self
            .inspector
            .query
            .as_ref()
            .map(|q| q.read(cx).content.to_lowercase())
            .unwrap_or_default();
        let matches = |text: &str| {
            query
                .split_whitespace()
                .all(|q| text.to_lowercase().contains(q))
        };
        let mut body = div()
            .id("inspector-body")
            .debug_selector(|| "inspector-body".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .opacity(body_progress);
        if let Some(error) = &self.inspector.error {
            body = body.child(
                div()
                    .id("inspector-error")
                    .role(Role::Alert)
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_color(content(0.8))
                    .child(icon("alert-circle", 14.).text_color(content(0.55)))
                    .child(error.clone()),
            );
        }
        match self.inspector.tab {
            Tab::Context | Tab::Memory => {
                let memory = self.inspector.tab == Tab::Memory;
                if !memory && query.is_empty() {
                    body = body.child(self.context_overview(cx));
                }
                if !memory {
                    if let Some(request) = &self.inspector.latest_request
                        && let Some(sources) = request.data["supplied_context"].as_array()
                    {
                        body = body.child(div().text_color(content(0.9)).child(format!(
                            "Prepared for the latest Monocode request · {}",
                            request.state
                        )));
                        for source in sources {
                            let path = source["path"].as_str().unwrap_or("");
                            let excerpt = source["excerpt"].as_str().unwrap_or("");
                            if matches(&format!("{path} {excerpt}")) {
                                body = body.child(
                                    div().p_2().rounded_md().bg(content(0.04)).child(format!(
                                        "{} · {}\nExcerpt:\n{}",
                                        path,
                                        source["reason"].as_str().unwrap_or("Monocode context"),
                                        excerpt
                                    )),
                                );
                            }
                        }
                    }
                } else {
                    for finding in &self.inspector.snapshot.memory_health {
                        body = body.child(finding.clone());
                    }
                }
                let artifacts = &self.inspector.snapshot.artifacts;
                let mut order: Vec<usize> = (0..artifacts.len()).collect();
                if !memory {
                    order.sort_by_key(|&i| (!in_context(&artifacts[i]), i));
                }
                let mut last_group: Option<bool> = None;
                for ix in order {
                    let artifact = &artifacts[ix];
                    if (memory && artifact.kind != "memory")
                        || !matches(&format!(
                            "{} {} {}",
                            artifact.path.display(),
                            artifact.kind,
                            artifact.text
                        ))
                    {
                        continue;
                    }
                    if !memory && last_group != Some(in_context(artifact)) {
                        last_group = Some(in_context(artifact));
                        let active = in_context(artifact);
                        let count = artifacts
                            .iter()
                            .filter(|other| in_context(other) == active)
                            .count();
                        body = body.child(
                            div()
                                .mt_2()
                                .text_size(px(11.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(content(if active { 0.85 } else { 0.5 }))
                                .child(if active {
                                    format!("ACTIVE IN CONTEXT · {count}")
                                } else {
                                    format!("ON DISK, NOT SENT UNLESS USED · {count}")
                                }),
                        );
                    }
                    let a = artifact.clone();
                    let path = a.path.clone();
                    let mut card = div()
                        .id(("inspector-artifact", ix))
                        .debug_selector(move || format!("inspector-artifact-{ix}"))
                        .p_3()
                        .rounded_lg()
                        .bg(content(0.03))
                        .border_1()
                        .border_color(content(0.06))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(content(0.9))
                                .child(
                                    icon(if memory { "brain" } else { "file" }, 14.)
                                        .text_color(content(0.45)),
                                )
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(a.kind.clone()),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(content(0.07))
                                        .text_size(px(10.))
                                        .text_color(content(0.55))
                                        .child(a.scope.clone()),
                                )
                                .child(
                                    div()
                                        .ml_auto()
                                        .text_size(px(11.))
                                        .text_color(content(0.45))
                                        .child(format!(
                                            "≈{} tokens",
                                            monocode_core::context::format_tokens(
                                                estimated_tokens(&a)
                                            )
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(content(0.65))
                                .child(a.path.display().to_string()),
                        )
                        .child(note(a.evidence.clone()));
                    let mut actions = div().flex().flex_wrap().items_center().gap_2();
                    if memory {
                        let pinned = self.inspector.policy.pinned_memories.contains(&path);
                        actions = actions.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    inspector_action(
                                        "inspector-pin",
                                        "Pin memory for subsequent prompts",
                                    )
                                    .child(if pinned { "Unpin" } else { "Pin" })
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if pinned {
                                                this.inspector
                                                    .policy
                                                    .pinned_memories
                                                    .retain(|p| p != &path)
                                            } else {
                                                this.inspector
                                                    .policy
                                                    .pinned_memories
                                                    .push(path.clone())
                                            }
                                            this.save_inspector_policy(cx);
                                        },
                                    )),
                                )
                                .child(
                                    div()
                                        .id(("memory-edit", ix))
                                        .cursor_pointer()
                                        .child("Edit")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let editor = cx.new(|cx| {
                                                input::Input::multiline_field("Memory", "", cx)
                                            });
                                            editor.update(cx, |input, cx| {
                                                input.set_text(a.text.clone(), cx)
                                            });
                                            window.focus(&editor.focus_handle(cx), cx);
                                            this.inspector.editor = Some((a.clone(), editor));
                                            cx.notify();
                                        })),
                                ),
                        );
                    }
                    if memory {
                        let hidden_path = artifact.path.clone();
                        actions = actions.child(
                            inspector_action("memory-hide", "Hide this memory")
                                .child("Hide")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.inspector
                                        .policy
                                        .pinned_memories
                                        .retain(|p| p != &hidden_path);
                                    if !this.inspector.policy.hidden_memories.contains(&hidden_path)
                                    {
                                        this.inspector
                                            .policy
                                            .hidden_memories
                                            .push(hidden_path.clone());
                                    }
                                    this.save_inspector_policy(cx);
                                })),
                        );
                    }
                    if artifact.kind == "instructions" || artifact.kind == "routed instructions" {
                        let path = artifact.path.clone();
                        let model = self.model.clone().unwrap_or("*".into());
                        let routed = self
                            .inspector
                            .policy
                            .instruction_files
                            .get(&model)
                            .is_some_and(|paths| paths.contains(&path));
                        actions = actions.child(
                            inspector_action("inspector-route", "Route instructions to this model")
                                .child(if routed {
                                    "Remove model routing"
                                } else {
                                    "Use for this model"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let paths = this
                                        .inspector
                                        .policy
                                        .instruction_files
                                        .entry(model.clone())
                                        .or_default();
                                    if routed {
                                        paths.retain(|p| p != &path)
                                    } else {
                                        paths.push(path.clone())
                                    }
                                    this.save_inspector_policy(cx);
                                })),
                        );
                    }
                    if !memory && artifact.kind == "attachment" {
                        let attached = artifact.path.clone();
                        actions = actions.child(
                            inspector_action("inspector-detach", "Remove from the next message")
                                .child("Remove from message")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.attachments.retain(|p| p != &attached);
                                    this.inspector.snapshot.artifacts.retain(|a| {
                                        !(a.kind == "attachment" && a.path == attached)
                                    });
                                    cx.notify();
                                })),
                        );
                    }
                    if !memory && artifact.kind == "memory" && artifact.scope == "pinned" {
                        let pinned = artifact.path.clone();
                        actions = actions.child(
                            inspector_action("inspector-unpin", "Stop including this memory")
                                .child("Unpin")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.inspector
                                        .policy
                                        .pinned_memories
                                        .retain(|p| p != &pinned);
                                    this.inspector.snapshot.artifacts.retain(|a| {
                                        !(a.kind == "memory"
                                            && a.path == pinned
                                            && a.scope == "pinned")
                                    });
                                    this.save_inspector_policy(cx);
                                })),
                        );
                    }
                    let file = artifact.path.clone();
                    let cwd = self.execution_cwd().to_owned();
                    actions = actions.child(
                        inspector_action("inspector-open", "Open this document in Monocode")
                            .child("Open file")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(OpenSessionChanges(crate::review::ReviewTab::File {
                                    cwd: cwd.clone(),
                                    path: file.display().to_string(),
                                }))
                            })),
                    );
                    let path = artifact.path.clone();
                    let expanded = self.inspector.expanded.contains(&path);
                    actions = actions.child(
                        inspector_action("inspector-preview", "Preview document contents")
                            .child(if expanded {
                                "Hide contents"
                            } else {
                                "Show contents"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.inspector.expanded.remove(&path) {
                                    this.inspector.expanded.insert(path.clone());
                                }
                                cx.notify();
                            })),
                    );
                    card = card.child(actions);
                    if expanded {
                        card = card.child(
                            div()
                                .text_size(px(11.))
                                .child(artifact.text.chars().take(6000).collect::<String>()),
                        );
                    }
                    body = body.child(card);
                }
                for warning in &self.inspector.snapshot.warnings {
                    body = body.child(div().text_color(content(0.45)).child(warning.clone()));
                }
                if memory {
                    for (ix, path) in self.inspector.policy.hidden_memories.iter().enumerate() {
                        let path = path.clone();
                        body = body.child(
                            div()
                                .id(("restore-memory", ix))
                                .cursor_pointer()
                                .p_2()
                                .child(format!("Restore hidden memory: {}", path.display()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.inspector.policy.hidden_memories.retain(|p| p != &path);
                                    this.save_inspector_policy(cx);
                                })),
                        );
                    }
                    body=body.child(div().text_color(content(0.45)).child("Pinned memories are included in subsequent prompts. Related-memory retrieval uses local keyword matching; no embedding backend is configured."));
                    for (ix, global) in [false, true].into_iter().enumerate() {
                        body = body.child(
                            div()
                                .id(("create-memory", ix))
                                .cursor_pointer()
                                .p_2()
                                .rounded_md()
                                .hover(|s| s.bg(content(0.08)))
                                .child(if global {
                                    "New global memory"
                                } else {
                                    "New project memory"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Ok(root) = this.inspector_root() else {
                                        return;
                                    };
                                    let cwd = PathBuf::from(this.execution_cwd());
                                    let work = cx.background_executor().spawn(async move {
                                        diagnostics::create_memory(&root, &cwd, global)
                                    });
                                    cx.spawn(async move |this, cx| {
                                        let result = work.await;
                                        let _ = this.update(cx, |this, cx| {
                                            match result {
                                                Ok(artifact) => {
                                                    let editor = cx.new(|cx| {
                                                        input::Input::multiline_field(
                                                            "Memory", "", cx,
                                                        )
                                                    });
                                                    editor.update(cx, |input, cx| {
                                                        input.set_text(artifact.text.clone(), cx)
                                                    });
                                                    this.inspector.editor =
                                                        Some((artifact, editor));
                                                    this.refresh_inspector(cx);
                                                }
                                                Err(error) => this.inspector.error = Some(error),
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                })),
                        );
                    }
                    let enabled = self.inspector.policy.related_memory_limit > 0;
                    body = body.child(
                        inspector_action("related-memory-toggle", "Related memory retrieval")
                            .child(if enabled {
                                "Disable related memory"
                            } else {
                                "Include up to 3 related memories"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.inspector.policy.related_memory_limit =
                                    if enabled { 0 } else { 3 };
                                this.save_inspector_policy(cx);
                            })),
                    );
                    for result in &self.inspector.related {
                        body = body.child(format!("{} · {}", result.path.display(), result.reason));
                    }
                }
            }
            Tab::Configuration => {
                let mut shown = 0;
                for (key, value) in &self.inspector.snapshot.config {
                    if !matches(&format!("{key} {value}")) {
                        continue;
                    }
                    shown += 1;
                    let source = self
                        .inspector
                        .snapshot
                        .config_sources
                        .get(key)
                        .cloned()
                        .unwrap_or_default();
                    body = body.child(
                        div()
                            .py_2()
                            .border_b_1()
                            .border_color(content(0.06))
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(content(0.9))
                                            .child(key.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(content(0.6))
                                            .child(value.to_string().trim_matches('"').to_owned()),
                                    ),
                            )
                            .when(!source.is_empty(), |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .max_w(px(220.))
                                        .px_2()
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(content(0.06))
                                        .text_size(px(10.))
                                        .text_color(content(0.5))
                                        .truncate()
                                        .child(source),
                                )
                            }),
                    );
                }
                if shown == 0 {
                    body = body.child(empty_note(
                        "No settings to show",
                        "Provider, model and account settings for this chat appear here once they load. Use Refresh above to reload them.",
                    ));
                }
            }
            Tab::Requests => {
                let own = self.inspector.only_session;
                body = body
                    .child(
                        chip_button(
                            "request-scope",
                            Some("filter"),
                            if own { "This session" } else { "All sessions" },
                            Chip::Quiet,
                        )
                        .aria_label("Filter request log by session")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspector.only_session = !own;
                            this.refresh_related_memory(cx);
                            cx.notify();
                        })),
                    )
                    .child(note("Filter the log by typing lane:naming, state:failed, effort:high or session:123. Quote lanes with spaces: lane:\"side question\"."));
                if self.inspector.search_pending {
                    body = body.child(note("Searching…"));
                }
                if self.inspector.requests.is_empty() && !self.inspector.search_pending {
                    body = body.child(empty_note(
                        "No requests recorded",
                        "Each request Monocode sends appears here with its model, timing and token counts.",
                    ));
                }
                for row in self.inspector.requests.iter().take(200) {
                    if self.inspector.search_pending {
                        continue;
                    }
                    let number = |key: &str| {
                        row.data[key]
                            .as_u64()
                            .map(|v| format!("{v} ms"))
                            .unwrap_or("not reported".into())
                    };
                    let metric = |key: &str| {
                        row.data["metrics"][key]
                            .as_u64()
                            .map(monocode_core::context::format_tokens)
                            .unwrap_or_else(|| "-".into())
                    };
                    body = body.child(
                        surface_panel()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(content(0.9))
                                            .child(row.lane.clone()),
                                    )
                                    .child(state_pill(&row.state))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(content(0.5))
                                            .child(format!(
                                                "{} · {}",
                                                row.provider,
                                                row.data["resolved_model"]
                                                    .as_str()
                                                    .or(row.model.as_deref())
                                                    .unwrap_or("provider default")
                                            )),
                                    ),
                            )
                            .child(note(format!(
                                "Session {} · effort {} · latency {} · first token {}",
                                row.session
                                    .map(|s| s.to_string())
                                    .unwrap_or("background".into()),
                                row.effort.as_deref().unwrap_or("provider default"),
                                number("latency_ms"),
                                number("first_token_ms")
                            )))
                            .when(row.data.get("metrics").is_some(), |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_x_4()
                                        .gap_y_1()
                                        .text_size(px(11.))
                                        .text_color(content(0.7))
                                        .child(format!("Input {}", metric("input_tokens")))
                                        .child(format!("Output {}", metric("output_tokens")))
                                        .child(format!(
                                            "Cache read {}",
                                            metric("cache_read_tokens")
                                        ))
                                        .child(format!(
                                            "Cache write {}",
                                            metric("cache_write_tokens")
                                        )),
                                )
                            })
                            .child(note(
                                row.data["estimated_api_cost_usd"]
                                    .as_f64()
                                    .map(|cost| format!("API-equivalent estimate ${cost:.6}"))
                                    .unwrap_or("API cost not reported or unpriced".into()),
                            ))
                            .when_some(row.data["error"].as_str(), |d, error| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(gpui::rgb(0xf87171))
                                        .child(error.to_owned()),
                                )
                            }),
                    );
                }
            }
            Tab::Cache => {
                let last = self
                    .settings
                    .turns
                    .values()
                    .filter_map(|t| t.completed_at)
                    .max();
                let metrics = self.usage_status(cx).0;
                let data = diagnostics::cache_summary(
                    metrics,
                    last,
                    self.inspector.policy.cache_retention_seconds,
                    monocode_core::time::now_ms(),
                );
                let tokens = metrics.map(|m| {
                    format!(
                        "{} read · {} written",
                        monocode_core::context::format_tokens(m.cache_read_tokens),
                        monocode_core::context::format_tokens(m.cache_write_tokens)
                    )
                });
                let remaining = data["estimated_seconds_remaining"]
                    .as_u64()
                    .map(|s| format!("About {s}s left (estimate)"));
                body = body
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .child(stat_tile(
                                "Cache tokens, last turn",
                                tokens.clone().unwrap_or_else(|| "Not reported".into()),
                                tokens.is_some(),
                            ))
                            .child(stat_tile(
                                "Cache residency",
                                remaining.clone().unwrap_or_else(|| "Not reported".into()),
                                remaining.is_some(),
                            )),
                    )
                    .child(note("The provider controls cache residency and warming. A retention interval you set is an estimate, not a guarantee."));
                let kind = Kind::from_id(&self.summary.provider);
                if kind == Kind::Omp {
                    body = body
                        .child(group_heading("EXACT-PREFIX WARMING"))
                        .child(note("OMP replays the same main-loop request, keeping its model, account, tools and prompt prefix. Refreshes may use provider quota. The provider applies model support, savings checks and bounded idle and run windows."));
                    let enabled = !self.busy && !self.inspector.cache_applying;
                    let mut modes = div().flex().flex_wrap().gap_2();
                    for (mode, label) in [
                        ("off", "Off"),
                        ("streaming", "Active runs"),
                        ("idle", "Active runs and idle gaps"),
                    ] {
                        let selected = self.settings.cache_warming.as_deref() == Some(mode);
                        modes = modes.child(
                            choice(
                                match mode {
                                    "off" => "cache-warm-off",
                                    "streaming" => "cache-warm-streaming",
                                    _ => "cache-warm-idle",
                                },
                                label,
                                selected,
                            )
                            .opacity(if enabled { 1. } else { 0.45 })
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if enabled {
                                        this.apply_cache_warming(mode, cx)
                                    }
                                },
                            )),
                        );
                    }
                    body = body.child(modes);
                    let cache = &self.inspector.cache_evidence;
                    body=body.child(cache["mode"].as_str().map(|m|format!("Provider acknowledged mode: {m}")).unwrap_or("No native warming acknowledgement for this session yet".into()))
                        .child(cache["last_outcome"].as_str().map(|v|format!("Last actual refresh: {v} · {}",cache["last_metrics"])).unwrap_or("No cache refresh outcome reported".into()))
                        .child(cache["last_confirmed_hit_at"].as_u64().map(|at|format!("Cache residency confirmed by a hit {}s ago; current backend residency is not queryable",monocode_core::time::now_ms().saturating_sub(at)/1000)).unwrap_or("Backend residency has not been confirmed by a warm response".into()));
                    if cache["declared_ttl_ms"]
                        .as_object()
                        .is_some_and(|v| !v.is_empty())
                    {
                        body = body.child(format!(
                            "Provider model declares TTL tiers (milliseconds): {}",
                            cache["declared_ttl_ms"]
                        ));
                    }
                    if let Some(reason) = cache["stop_reason"].as_str() {
                        body = body.child(format!("Warming stopped: {reason}"));
                    }
                    body=body.child("Use Refresh to read the latest off-transcript warming evidence. Actual warm requests appear in Requests under cache-warming.");
                } else {
                    body = body.child(note("This harness manages its cache itself and exposes no warming control. Monocode sends no keep-alive requests. Retention options the model advertises appear below."));
                }
                if let Some(model) = self.model_info() {
                    for (ix, control) in model.controls.iter().enumerate().filter(|(_, control)| {
                        ["cache", "warm", "retention", "upload"].iter().any(|word| {
                            format!("{} {}", control.id, control.name)
                                .to_lowercase()
                                .contains(word)
                        })
                    }) {
                        body = body.child(group_heading(control.name.to_uppercase()));
                        let current = self
                            .settings
                            .model_settings
                            .get(&control.id)
                            .unwrap_or(&control.current);
                        let mut options = div().flex().flex_wrap().gap_2();
                        for (position, (value, label)) in control.choices.iter().enumerate() {
                            let encoded = format!(
                                "model-setting:{}",
                                serde_json::to_string(&(control.id.clone(), value.clone()))
                                    .unwrap()
                            );
                            options =
                                options.child(
                                    choice(
                                        ("cache-provider-control", ix * 1000 + position),
                                        label.clone(),
                                        current == value,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| this.menu_choice(&encoded, cx),
                                    )),
                                );
                        }
                        body = body.child(options);
                    }
                }
                if let Some(accounts) = crate::accounts::get(cx) {
                    let accounts = accounts.read(cx);
                    for (key, cached) in &accounts.usage {
                        if key.kind != Kind::from_id(&self.summary.provider)
                            || key.profile.id != self.settings.account.id
                        {
                            continue;
                        }
                        if let Some(native) =
                            cached.snapshot.as_ref().and_then(|s| s.native.as_ref())
                        {
                            for meter in &native.meters {
                                let id = serde_json::to_string(&(
                                    self.summary.provider.as_str(),
                                    self.settings.account.id.as_str(),
                                    key.billing.as_str(),
                                    meter.id.as_str(),
                                ))
                                .unwrap();
                                let pinned =
                                    self.inspector.policy.pinned_balance.as_ref() == Some(&id);
                                body = body.child(
                                    div()
                                        .id(SharedString::from(format!("route-balance-{id}")))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .p_2()
                                        .rounded_md()
                                        .bg(content(0.04))
                                        .child(format!(
                                            "{} · {} remaining {}",
                                            meter.label,
                                            meter
                                                .remaining
                                                .map(|v| v.to_string())
                                                .unwrap_or("not reported".into()),
                                            meter.unit
                                        ))
                                        .child(
                                            div()
                                                .id("pin-route-balance")
                                                .cursor_pointer()
                                                .child(if pinned {
                                                    "Unpin balance"
                                                } else {
                                                    "Pin balance"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.inspector.policy.pinned_balance = if pinned
                                                    {
                                                        None
                                                    } else {
                                                        Some(id.clone())
                                                    };
                                                    this.save_inspector_policy(cx);
                                                })),
                                        ),
                                )
                            }
                        }
                    }
                }
                body = body.child(group_heading("RETENTION ESTIMATE"));
                let mut estimates = div().flex().flex_wrap().gap_2();
                for (seconds, label) in [
                    (None, "None"),
                    (Some(300), "5 minutes"),
                    (Some(3600), "1 hour"),
                ] {
                    estimates = estimates.child(
                        choice(
                            ("cache-retention", seconds.unwrap_or(0) as usize),
                            label,
                            self.inspector.policy.cache_retention_seconds == seconds,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspector.policy.cache_retention_seconds = seconds;
                            this.save_inspector_policy(cx);
                        })),
                    );
                }
                body = body.child(estimates);
            }
            Tab::Compaction => {
                body = body
                    .child(note("The provider compacts the conversation. Your full local transcript and recorded edits stay available afterwards."))
                    .child(
                        surface_panel()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(content(0.9))
                                    .child("Free up context"),
                            )
                            .child(note("Summarise older messages now, or start a branch that carries the saved history into a fresh context."))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        chip_button("inspector-compact", Some("refresh-cw"), "Compact now", Chip::Primary)
                                            .aria_label("Compact this conversation")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if this.settings.mono.is_none() {
                                                    this.compact_context(cx)
                                                } else {
                                                    this.status = "Compaction of managed workers is owned by their provider".into();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child(
                                        chip_button("inspector-recover", Some("git-branch-2"), "Continue in a branch", Chip::Quiet)
                                            .aria_label("Continue from saved history in a copied-context branch")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.duplicate_session_as_context(cx)
                                            })),
                                    ),
                            ),
                    )
                    .children(self.inspector_model_controls(&["compact", "prun", "repeat"], "compaction-control", cx))
                    .child(group_heading("COMPACT WHEN IDLE"))
                    .child(note("Compact automatically after the chat sits idle, once context passes 70%."));
                let mut idle = div().flex().flex_wrap().gap_2();
                for (minutes, label) in [
                    (None, "Off"),
                    (Some(5), "After 5 min"),
                    (Some(15), "After 15 min"),
                    (Some(60), "After 1 hour"),
                ] {
                    idle = idle.child(
                        choice(
                            ("idle-compact", minutes.unwrap_or(0) as usize),
                            label,
                            self.inspector.policy.idle_compact_minutes == minutes,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspector.policy.idle_compact_minutes = minutes;
                            this.inspector.policy.compact_threshold_percent = 70;
                            this.save_inspector_policy(cx);
                        })),
                    );
                }
                body = body
                    .child(idle)
                    .child(group_heading("COMPACTION AND REPEATED OUTPUT"));
                let mut any = false;
                for (ix, evidence) in self
                    .inspector
                    .snapshot
                    .maintenance
                    .compactions
                    .iter()
                    .chain(&self.inspector.snapshot.maintenance.repeated_outputs)
                    .enumerate()
                {
                    any = true;
                    let evidence = evidence.clone();
                    body = body.child(
                        surface_panel()
                            .id(("context-evidence", ix))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(content(0.9))
                                            .child(evidence.label.clone()),
                                    )
                                    .child(note(format!("{} occurrence(s)", evidence.count))),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(16.))
                                    .text_color(content(0.6))
                                    .child(evidence.excerpt.clone()),
                            )
                            .child(
                                chip_button(
                                    "reveal-context-evidence",
                                    None,
                                    "Reveal in conversation",
                                    Chip::Quiet,
                                )
                                .aria_label("Reveal original transcript evidence")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.reveal_inspector_evidence(&evidence, window, cx)
                                    },
                                )),
                            ),
                    );
                }
                if !any {
                    body = body.child(empty_note(
                        "Nothing compacted yet",
                        "When a chat is compacted or repeats long output, the evidence is listed here and you can jump to it.",
                    ));
                }
            }
        }
        if let Some((artifact, editor)) = &self.inspector.editor {
            let artifact = artifact.clone();
            let editor = editor.clone();
            body = body.child(div().h(px(180.)).child(editor.clone())).child(
                inspector_action("memory-save", "Save memory")
                    .child("Save memory")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let artifact = artifact.clone();
                        let text = editor.read(cx).content.to_string();
                        let work = cx
                            .background_executor()
                            .spawn(async move { diagnostics::edit_memory(&artifact, &text) });
                        cx.spawn(async move |this, cx| {
                            let result = work.await;
                            let _ = this.update(cx, |this, cx| {
                                match result {
                                    Ok(()) => {
                                        this.inspector.editor = None;
                                        this.refresh_inspector(cx);
                                    }
                                    Err(error) => this.inspector.error = Some(error),
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    })),
            );
        }
        Some(
            panel
                .child(
                    div()
                        .id("inspector-surface")
                        .debug_selector(|| "inspector-surface".into())
                        .capture_key_down(cx.listener(
                            |this, event: &gpui::KeyDownEvent, window, cx| {
                                if event.keystroke.key == "escape" {
                                    this.close_inspector(cx);
                                    window.focus(&this.input.focus_handle(cx), cx);
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .size_full()
                        .opacity(progress.clamp(0., 1.))
                        .child(
                            gpui::canvas(
                                |_, _, _| (),
                                move |_, _, window, cx| {
                                    if animating {
                                        window.request_animation_frame();
                                        let _ = frame.update(cx, |_, cx| cx.notify());
                                    }
                                },
                            )
                            .absolute()
                            .size(px(1.)),
                        )
                        .flex()
                        .flex_col()
                        .text_size(px(12.))
                        .text_color(content(0.8))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .p_3()
                                .border_b_1()
                                .border_color(content(0.08))
                                .child(icon("search", 15.).text_color(content(0.55)))
                                .child(
                                    div()
                                        .flex_1()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child("Context"),
                                )
                                .child(
                                    icon_button_enabled(
                                        "inspector-refresh",
                                        "Refresh context",
                                        "refresh-cw",
                                        !self.inspector.loading,
                                    )
                                    .active(|style| style.bg(content(0.13)))
                                    .tooltip(|_, cx| {
                                        cx.new(|_| InspectorTip("Refresh context")).into()
                                    })
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if !this.inspector.loading {
                                                this.refresh_inspector(cx)
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    icon_button(
                                        "inspector-export",
                                        "Export redacted debug bundle",
                                        "download",
                                    )
                                    .active(|style| style.bg(content(0.13)))
                                    .tooltip(|_, cx| {
                                        cx.new(|_| InspectorTip("Export redacted logs")).into()
                                    })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.export_inspector(cx)),
                                    ),
                                )
                                .child(
                                    icon_button("inspector-close", "Close context", "x")
                                        .active(|style| style.bg(content(0.13)))
                                        .tooltip(|_, cx| {
                                            cx.new(|_| InspectorTip("Close context")).into()
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_inspector(cx);
                                            window.focus(&this.input.focus_handle(cx), cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id("inspector-tabs")
                                .flex()
                                .flex_shrink_0()
                                .overflow_x_scroll()
                                .gap_1()
                                .px_3()
                                .py_2()
                                .children(TABS.into_iter().enumerate().map(
                                    |(ix, (tab, label))| {
                                        div()
                                            .id(("inspector-tab", ix))
                                            .debug_selector(move || format!("inspector-tab-{ix}"))
                                            .role(Role::Tab)
                                            .aria_selected(self.inspector.tab == tab)
                                            .cursor_pointer()
                                            .flex_shrink_0()
                                            .px_2()
                                            .py_1p5()
                                            .rounded_md()
                                            .text_size(px(11.))
                                            .text_color(content(if self.inspector.tab == tab {
                                                1.
                                            } else {
                                                0.55
                                            }))
                                            .when(self.inspector.tab == tab, |d| {
                                                d.bg(content(0.08))
                                            })
                                            .hover(|s| s.bg(content(0.06)).text_color(content(1.)))
                                            .active(|s| s.bg(content(0.12)))
                                            .child(label)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if this.inspector.tab != tab {
                                                    this.inspector.tab = tab;
                                                    this.inspector.tab_reveal = (!cx
                                                        .reduce_motion())
                                                    .then(crate::pane_motion::PaneReveal::default);
                                                    cx.notify();
                                                }
                                            }))
                                    },
                                )),
                        )
                        .when_some(self.inspector.query.as_ref(), |d, input| {
                            d.child(div().px_3().pb_2().child(input.clone()))
                        })
                        .child(body),
                )
                .into_any_element(),
        )
    }
}
