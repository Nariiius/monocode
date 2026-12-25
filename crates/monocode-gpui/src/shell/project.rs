//! Project ops panel: stale-worktree cleanup plan (FR-045) and dev-server
//! launch recipes (FR-050) for the current project. Cleanup is dry-run by
//! default; the only destructive action is removing worktrees the core
//! plan marks safe_to_remove (clean + fully merged), one explicit click
//! each. Dev servers spawn only from an explicit Run click.
use crate::input::Input;
use gpui::{
    App, AppContext, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, div, px,
};
use monocode_core::{
    backlog::{BacklogQueue, BacklogTask},
    devserver::Recipe,
    provider::{self, Event as ProviderEvent, Kind},
    worktree_cleanup::WorktreeReport,
};
use std::{path::PathBuf, process::Child, time::Duration};

pub(crate) enum Event {
    Close,
    OpenUrl(String),
    SendPlanNotes(String),
    OpenLazygit,
    OpenSession(i64),
    PrCleanup {
        slug: String,
        branch: String,
        alert_id: String,
    },
    PrKeep {
        alert_id: String,
    },
    SaveWorkspace(String),
    LoadWorkspace(String),
    DeleteWorkspace(String),
    OpenAnnotate,
}

struct ServerState {
    name: String,
    url: Option<String>,
    status: String,
}

enum State {
    Loading,
    Ready {
        reports: Vec<WorktreeReport>,
        recipes: Vec<Recipe>,
        presets: Vec<monocode_core::presets::Preset>,
        memory: Vec<(String, String, String)>,
        beads: Vec<monocode_core::beads::Bead>,
        todo: monocode_core::todo_board::TodoBoard,
        server: Option<ServerState>,
        notice: Option<String>,
    },
    Failed(String),
}

#[derive(Clone)]
enum ConnectorAction {
    Connect(&'static monocode_core::connectors::Service),
    CopySlug(String),
    RecheckGh,
    CustomRemove(String),
}

#[derive(Clone)]
struct ConnectorRow {
    name: String,
    state: String,
    action: ConnectorAction,
}

#[derive(Clone)]
struct HarnessRow {
    kind: Kind,
    mcp: Vec<(String, bool)>,
    skills: Vec<(String, bool)>,
}

pub(crate) struct ProjectView {
    state: State,
    focus: FocusHandle,
    generation: u64,
    root: String,
    child: Option<Child>,
    backlog: BacklogQueue,
    backlog_input: gpui::Entity<Input>,
    beads_input: gpui::Entity<Input>,
    autopilot: std::cell::RefCell<Option<monocode_core::autopilot::Settings>>,
    autopilot_log: std::cell::RefCell<Vec<monocode_core::autopilot::Decision>>,
    plan_input: gpui::Entity<Input>,
    plan_note_input: gpui::Entity<Input>,
    plan_file: String,
    plan_blocks: Vec<monocode_core::markup::PlanBlock>,
    plan_notes: Vec<monocode_core::markup::PlanNote>,
    plan_selected: Option<usize>,
    plan_annotate: bool,
    plan_missing: bool,
    connectors: std::cell::RefCell<Option<Vec<ConnectorRow>>>,
    connector_feedback: std::cell::RefCell<Option<String>>,
    orch_plans: std::cell::RefCell<Option<Vec<monocode_core::orchestrate::Plan>>>,
    remote_cache: std::cell::RefCell<
        Option<(
            monocode_core::remote_control::Settings,
            usize,
            Vec<monocode_core::remote_control::Reply>,
        )>,
    >,
    store: crate::runtime::Database,
    prompt_input: gpui::Entity<Input>,
    prompt_results: std::cell::RefCell<Vec<monocode_core::search::PromptHit>>,
    usage_cache: std::cell::RefCell<Option<Option<monocode_core::usage_history::UsageDashboard>>>,
    pr_cache: std::cell::RefCell<Option<monocode_core::pr_watch::WatchState>>,
    ws_input: gpui::Entity<Input>,
    ws_cache: std::cell::RefCell<Option<monocode_core::workspaces::Workspaces>>,
    harness_cache: std::cell::RefCell<Option<Vec<HarnessRow>>>,
    custom_name_input: gpui::Entity<Input>,
    custom_url_input: gpui::Entity<Input>,
    plugin_name_input: gpui::Entity<Input>,
    backlog_provider: String,
}

impl Drop for ProjectView {
    fn drop(&mut self) {
        self.stop_server();
    }
}

impl ProjectView {
    pub(crate) fn new(store: crate::runtime::Database, cx: &mut Context<Self>) -> Self {
        Self {
            state: State::Loading,
            focus: cx.focus_handle(),
            generation: 0,
            root: String::new(),
            child: None,
            backlog: BacklogQueue::new(1),
            backlog_input: cx.new(|cx| {
                Input::field(
                    "Backlog task",
                    "Task title to run later…",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            backlog_provider: "codex".into(),
            beads_input: cx.new(|cx| {
                Input::field("Bead title", "Bead title…", gpui::hsla(0., 0., 0.4, 1.), cx)
            }),
            autopilot: std::cell::RefCell::new(None),
            autopilot_log: std::cell::RefCell::new(Vec::new()),
            plan_input: cx.new(|cx| {
                Input::field("Plan file", "docs/PLAN.md", gpui::hsla(0., 0., 0.4, 1.), cx)
            }),
            plan_note_input: cx.new(|cx| {
                Input::field(
                    "Plan note",
                    "Note for the selected block…",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            store,
            prompt_input: cx.new(|cx| {
                Input::field(
                    "Prompt search",
                    "Search past prompts\u{2026}",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            prompt_results: std::cell::RefCell::new(Vec::new()),
            usage_cache: std::cell::RefCell::new(None),
            pr_cache: std::cell::RefCell::new(None),
            ws_input: cx.new(|cx| {
                Input::field(
                    "Workspace name",
                    "Workspace name e.g. Morning setup",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            ws_cache: std::cell::RefCell::new(None),
            harness_cache: std::cell::RefCell::new(None),
            plan_file: "docs/PLAN.md".to_string(),
            plan_blocks: Vec::new(),
            plan_notes: Vec::new(),
            plan_selected: None,
            plan_annotate: false,
            plan_missing: false,
            connectors: std::cell::RefCell::new(None),
            connector_feedback: std::cell::RefCell::new(None),
            orch_plans: std::cell::RefCell::new(None),
            remote_cache: std::cell::RefCell::new(None),
            custom_name_input: cx.new(|cx| {
                Input::field(
                    "Custom MCP name",
                    "My service",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            plugin_name_input: cx.new(|cx| {
                Input::field("Plugin name", "my-plugin", gpui::hsla(0., 0., 0.4, 1.), cx)
            }),
            custom_url_input: cx.new(|cx| {
                Input::field(
                    "Custom MCP URL",
                    "https://example.com/mcp",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
        }
    }

    fn autopilot_root(&self) -> PathBuf {
        monocode_core::mesh::resolve_root(&crate::data_dir())
    }

    fn autopilot_settings(&self) -> monocode_core::autopilot::Settings {
        if self.autopilot.borrow().is_none() {
            let root = self.autopilot_root();
            *self.autopilot.borrow_mut() = Some(monocode_core::autopilot::load_settings(&root));
            *self.autopilot_log.borrow_mut() = monocode_core::autopilot::recent_log(&root, 8);
        }
        self.autopilot.borrow().clone().unwrap_or_default()
    }

    fn save_autopilot(
        &mut self,
        settings: monocode_core::autopilot::Settings,
        cx: &mut Context<Self>,
    ) {
        let root = self.autopilot_root();
        let _ = monocode_core::autopilot::save_settings(&root, &settings);
        *self.autopilot.borrow_mut() = Some(settings);
        *self.autopilot_log.borrow_mut() = monocode_core::autopilot::recent_log(&root, 8);
        cx.notify();
    }

    fn toggle_autopilot(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.autopilot_settings();
        settings.enabled = !settings.enabled;
        settings.updated_at = monocode_core::time::now_ms() as i64;
        let root = self.autopilot_root();
        let _ = monocode_core::autopilot::log_decision(
            &root,
            &monocode_core::autopilot::Decision {
                at_ms: settings.updated_at,
                session_id: 0,
                action: if settings.enabled {
                    "Enabled".into()
                } else {
                    "Disabled".into()
                },
                reason: "user toggle (Project panel)".into(),
                outcome: "user".into(),
            },
        );
        self.save_autopilot(settings, cx);
    }

    fn cycle_autopilot_questions(&mut self, cx: &mut Context<Self>) {
        use monocode_core::autopilot::QuestionPolicy;
        let mut settings = self.autopilot_settings();
        settings.question_policy = match settings.question_policy {
            QuestionPolicy::Wait => QuestionPolicy::Immediately,
            QuestionPolicy::Immediately => QuestionPolicy::RecommendedAfter(5),
            QuestionPolicy::RecommendedAfter(_) => QuestionPolicy::Wait,
        };
        settings.updated_at = monocode_core::time::now_ms() as i64;
        self.save_autopilot(settings, cx);
    }

    fn cycle_autopilot_scope(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.autopilot_settings();
        settings.scope = match &settings.scope {
            monocode_core::autopilot::Scope::Every => {
                monocode_core::autopilot::Scope::Projects(vec![self.root.clone()])
            }
            _ => monocode_core::autopilot::Scope::Every,
        };
        settings.updated_at = monocode_core::time::now_ms() as i64;
        self.save_autopilot(settings, cx);
    }

    fn toggle_hard_limit(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut settings = self.autopilot_settings();
        match id {
            "push_branch" => settings.hard_limits.push_branch = !settings.hard_limits.push_branch,
            "push_main" => settings.hard_limits.push_main = !settings.hard_limits.push_main,
            "merge_pr" => settings.hard_limits.merge_pr = !settings.hard_limits.merge_pr,
            "finish_release" => {
                settings.hard_limits.finish_release = !settings.hard_limits.finish_release
            }
            "delete_outside" => {
                settings.hard_limits.delete_outside = !settings.hard_limits.delete_outside
            }
            "edit_outside" => {
                settings.hard_limits.edit_outside = !settings.hard_limits.edit_outside
            }
            "post_public" => settings.hard_limits.post_public = !settings.hard_limits.post_public,
            _ => {}
        }
        settings.updated_at = monocode_core::time::now_ms() as i64;
        self.save_autopilot(settings, cx);
    }

    fn load_plan(&mut self) {
        let root = PathBuf::from(&self.root);
        match std::fs::read_to_string(root.join(&self.plan_file)) {
            Ok(text) => {
                self.plan_blocks = monocode_core::markup::split_blocks(&text);
                self.plan_missing = false;
            }
            Err(_) => {
                self.plan_blocks.clear();
                self.plan_missing = true;
            }
        }
        self.plan_notes = monocode_core::markup::load_notes(&root);
        if self
            .plan_selected
            .is_some_and(|selected| selected >= self.plan_blocks.len())
        {
            self.plan_selected = None;
        }
    }

    fn reload_plan_file(&mut self, cx: &mut Context<Self>) {
        let typed = self.plan_input.read(cx).content.trim().to_string();
        self.plan_file = if typed.is_empty() {
            "docs/PLAN.md".to_string()
        } else {
            typed
        };
        self.load_plan();
        cx.notify();
    }

    fn add_plan_note(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.plan_selected else {
            return;
        };
        let Some(block) = self.plan_blocks.get(index) else {
            return;
        };
        let note = self.plan_note_input.read(cx).content.trim().to_string();
        if note.is_empty() {
            return;
        }
        let root = PathBuf::from(&self.root);
        let excerpt = block.excerpt();
        if monocode_core::markup::add_note(&root, &self.plan_file, index, &excerpt, &note).is_ok() {
            self.plan_notes = monocode_core::markup::load_notes(&root);
            self.plan_note_input
                .update(cx, |input, cx| input.set_text("".into(), cx));
        }
        cx.notify();
    }

    fn remove_plan_note(&mut self, id: String, cx: &mut Context<Self>) {
        let root = PathBuf::from(&self.root);
        let _ = monocode_core::markup::remove_note(&root, &id);
        self.plan_notes = monocode_core::markup::load_notes(&root);
        cx.notify();
    }

    fn send_plan_notes(&mut self, cx: &mut Context<Self>) {
        let payload = monocode_core::markup::plan_notes_text(
            &self.plan_file,
            &self.plan_notes,
            &self.plan_blocks,
        );
        if self
            .plan_notes
            .iter()
            .any(|note| note.file == self.plan_file)
        {
            cx.emit(Event::SendPlanNotes(payload));
        }
        cx.notify();
    }

    fn connector_home(&self) -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    fn connectors_rows(&self) -> Vec<ConnectorRow> {
        if self.connectors.borrow().is_none() {
            let home = self.connector_home();
            let root = crate::data_dir();
            let mut rows: Vec<ConnectorRow> = monocode_core::connectors::CATALOG
                .iter()
                .map(|service| {
                    let status = monocode_core::connectors::detect(&home, service);
                    let (state, action) = match service.path {
                        monocode_core::connectors::PathKind::Gh => (
                            if status.gh_signed_in {
                                "gh signed in".to_string()
                            } else {
                                "gh not signed in".to_string()
                            },
                            ConnectorAction::RecheckGh,
                        ),
                        monocode_core::connectors::PathKind::Server => (
                            if status.registered_in.is_empty() {
                                "not registered".to_string()
                            } else {
                                format!("registered in {}", status.registered_in.join(", "))
                            },
                            ConnectorAction::Connect(service),
                        ),
                        monocode_core::connectors::PathKind::Composio => (
                            "via Composio".to_string(),
                            ConnectorAction::CopySlug(
                                service.composio_app.unwrap_or(service.id).to_string(),
                            ),
                        ),
                        monocode_core::connectors::PathKind::Slack => (
                            "per-agent or Composio".to_string(),
                            ConnectorAction::CopySlug("slack".to_string()),
                        ),
                        monocode_core::connectors::PathKind::Custom => (
                            "custom".to_string(),
                            ConnectorAction::CopySlug(service.id.to_string()),
                        ),
                    };
                    ConnectorRow {
                        name: service.name.to_string(),
                        state,
                        action,
                    }
                })
                .collect();
            for custom in monocode_core::connectors::load_customs(&root) {
                let locations = monocode_core::connectors::registered_locations(
                    &home,
                    &custom.id,
                    Some(&custom.url),
                );
                rows.push(ConnectorRow {
                    name: custom.name.clone(),
                    state: if locations.is_empty() {
                        format!("custom · {}", custom.url)
                    } else {
                        format!("registered in {}", locations.join(", "))
                    },
                    action: ConnectorAction::CustomRemove(custom.id.clone()),
                });
            }
            *self.connectors.borrow_mut() = Some(rows);
        }
        self.connectors.borrow().clone().unwrap_or_default()
    }

    fn reload_connectors(&self) {
        *self.connectors.borrow_mut() = None;
    }

    fn connect_service(
        &self,
        service: &'static monocode_core::connectors::Service,
        cx: &mut Context<Self>,
    ) {
        let home = self.connector_home();
        let outcomes = monocode_core::connectors::register(&home, service);
        *self.connector_feedback.borrow_mut() = Some(outcomes.join(" · "));
        self.reload_connectors();
        cx.notify();
    }

    fn add_custom_connector(&mut self, cx: &mut Context<Self>) {
        let name = self.custom_name_input.read(cx).content.trim().to_string();
        let url = self.custom_url_input.read(cx).content.trim().to_string();
        if name.is_empty() || !url.contains("://") {
            *self.connector_feedback.borrow_mut() =
                Some("Custom connector needs a name and a URL with a scheme".into());
            cx.notify();
            return;
        }
        let root = crate::data_dir();
        let id = format!(
            "custom-{}",
            name.to_lowercase()
                .replace(|c: char| !c.is_alphanumeric(), "-")
        );
        let mut customs = monocode_core::connectors::load_customs(&root);
        customs.retain(|existing| existing.id != id);
        customs.push(monocode_core::connectors::CustomService {
            id: id.clone(),
            name,
            url: url.clone(),
        });
        let outcome = monocode_core::connectors::save_customs(&root, &customs)
            .and_then(|_| {
                monocode_core::connectors::register_codex(&self.connector_home(), &id, &url)
            })
            .map(|_| format!("Added custom connector {id}"));
        *self.connector_feedback.borrow_mut() = Some(match outcome {
            Ok(message) => message,
            Err(error) => error,
        });
        self.reload_connectors();
        cx.notify();
    }

    fn remove_custom_connector(&mut self, id: String, cx: &mut Context<Self>) {
        let root = crate::data_dir();
        let mut customs = monocode_core::connectors::load_customs(&root);
        customs.retain(|existing| existing.id != id);
        let _ = monocode_core::connectors::save_customs(&root, &customs);
        self.reload_connectors();
        cx.notify();
    }

    fn scaffold_plugin(&mut self, cx: &mut Context<Self>) {
        let name = self.plugin_name_input.read(cx).content.trim().to_string();
        let root = crate::data_dir();
        let outcome = if name.is_empty() {
            Err("Name your plugin first".to_string())
        } else {
            monocode_core::connectors::scaffold_plugin(&root, &name).map(|dir| {
                format!(
                    "Scaffolded {} — edit its SKILL.md and plugin.json",
                    dir.display()
                )
            })
        };
        *self.connector_feedback.borrow_mut() = Some(match outcome {
            Ok(message) => message,
            Err(error) => error,
        });
        cx.notify();
    }

    fn orch_root(&self) -> PathBuf {
        monocode_core::mesh::resolve_root(&crate::data_dir())
    }

    fn orch_rows(&self) -> Vec<monocode_core::orchestrate::Plan> {
        if self.orch_plans.borrow().is_none() {
            *self.orch_plans.borrow_mut() =
                Some(monocode_core::orchestrate::load_plans(&self.orch_root()));
        }
        self.orch_plans.borrow().clone().unwrap_or_default()
    }

    fn mark_plan_task(
        &mut self,
        plan_id: String,
        task_id: String,
        success: bool,
        cx: &mut Context<Self>,
    ) {
        let root = self.orch_root();
        let mut plans = monocode_core::orchestrate::load_plans(&root);
        if let Some(plan) = plans.iter_mut().find(|plan| plan.id == plan_id) {
            plan.complete(
                &task_id,
                success,
                Some(if success {
                    "marked done from Project panel".to_string()
                } else {
                    "marked failed from Project panel".to_string()
                }),
            );
            let plan = plan.clone();
            let _ = monocode_core::orchestrate::update_plan(&root, &plan);
        }
        *self.orch_plans.borrow_mut() = None;
        cx.notify();
    }

    /// Settings + pending count + recent replies, loaded once and cached
    /// (previously re-read from disk on every render of this section).
    fn remote_snapshot(
        &self,
    ) -> (
        monocode_core::remote_control::Settings,
        usize,
        Vec<monocode_core::remote_control::Reply>,
    ) {
        if self.remote_cache.borrow().is_none() {
            let root = self.orch_root();
            *self.remote_cache.borrow_mut() = Some((
                monocode_core::remote_control::load_settings(&root),
                monocode_core::remote_control::pending_notes(&root).len(),
                monocode_core::remote_control::recent_replies(&root, 2),
            ));
        }
        self.remote_cache.borrow().clone().unwrap_or_default()
    }

    fn remote_settings(&self) -> monocode_core::remote_control::Settings {
        self.remote_snapshot().0
    }

    fn remote_changed(&mut self, cx: &mut Context<Self>) {
        *self.remote_cache.borrow_mut() = None;
        cx.notify();
    }

    fn usage_dashboard(&self) -> Option<monocode_core::usage_history::UsageDashboard> {
        if self.usage_cache.borrow().is_none() {
            let path = self.orch_root().join("usage-history.sqlite");
            let loaded = path.exists().then(|| {
                monocode_core::usage_history::Ledger::open(&path)
                    .ok()
                    .and_then(|ledger| {
                        ledger
                            .query_dashboard(
                                &monocode_core::usage_history::UsageFilter::new()
                                    .period(monocode_core::usage_history::UsagePeriod::Last30Days),
                            )
                            .ok()
                    })
            });
            *self.usage_cache.borrow_mut() = Some(loaded.flatten());
        }
        self.usage_cache.borrow().clone()?
    }

    fn run_prompt_search(&mut self, cx: &mut Context<Self>) {
        let query = self.prompt_input.read(cx).content.trim().to_string();
        if query.is_empty() {
            self.prompt_results.borrow_mut().clear();
            cx.notify();
            return;
        }
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            (|| {
                let locked = crate::runtime::locked(&store)?;
                match locked.search_reader()? {
                    Some(reader) => reader.search_prompts(&query, 30),
                    None => locked.search_prompts(&query, 30),
                }
            })()
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                *this.prompt_results.borrow_mut() = result.unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
    }

    fn pr_state(&self) -> monocode_core::pr_watch::WatchState {
        if self.pr_cache.borrow().is_none() {
            *self.pr_cache.borrow_mut() =
                Some(monocode_core::pr_watch::load_state(&self.orch_root()));
        }
        self.pr_cache.borrow().clone().unwrap_or_default()
    }

    pub(crate) fn pr_changed(&mut self, cx: &mut Context<Self>) {
        *self.pr_cache.borrow_mut() = None;
        cx.notify();
    }

    pub(crate) fn ws_changed(&mut self, cx: &mut Context<Self>) {
        *self.ws_cache.borrow_mut() = None;
        cx.notify();
    }

    fn workspaces(&self) -> monocode_core::workspaces::Workspaces {
        if self.ws_cache.borrow().is_none() {
            *self.ws_cache.borrow_mut() = Some(monocode_core::workspaces::load(&self.orch_root()));
        }
        self.ws_cache.borrow().clone().unwrap_or_default()
    }

    pub(crate) fn pr_keep(&mut self, alert_id: &str, cx: &mut Context<Self>) {
        let root = self.orch_root();
        let mut state = monocode_core::pr_watch::load_state(&root);
        monocode_core::pr_watch::dismiss(&mut state, alert_id);
        let _ = monocode_core::pr_watch::save_state(&root, &state);
        self.pr_changed(cx);
    }

    fn harness_rows(&self, cx: &mut Context<Self>) -> Vec<HarnessRow> {
        if self.harness_cache.borrow().is_none() {
            let root = self.orch_root();
            let state = monocode_core::harness::load(&root);
            #[allow(deprecated)]
            let home = std::env::home_dir().unwrap_or_default();
            let catalog = crate::settings::skill_catalog(cx, &self.root);
            let mut rows = Vec::new();
            for kind in [
                Kind::Codex,
                Kind::Claude,
                Kind::Cursor,
                Kind::OpenCode,
                Kind::Antigravity,
                Kind::Kiro,
                Kind::Pi,
                Kind::Omp,
            ] {
                let mcp_ids: Vec<String> = match kind {
                    Kind::Codex => monocode_core::harness::codex_mcp_ids(&home),
                    Kind::Claude => monocode_core::harness::claude_mcp_ids(&home),
                    _ => {
                        let mut ids: Vec<String> = monocode_core::connectors::CATALOG
                            .iter()
                            .filter(|service| service.url.is_some())
                            .map(|service| service.id.to_string())
                            .collect();
                        ids.extend(
                            monocode_core::connectors::load_customs(&root)
                                .into_iter()
                                .map(|custom| custom.id),
                        );
                        ids
                    }
                };
                let mcp = mcp_ids
                    .iter()
                    .take(14)
                    .map(|id| (id.clone(), state.mcp_enabled(kind.id(), id)))
                    .collect();
                let mut seen_names = std::collections::HashSet::new();
                let skills = catalog
                    .list_for(&self.root, Some(kind))
                    .into_iter()
                    .filter(|skill| seen_names.insert(skill.name.clone()))
                    .take(12)
                    .map(|skill| {
                        (
                            skill.name.clone(),
                            state.skill_enabled(kind.id(), &skill.name),
                        )
                    })
                    .collect();
                rows.push(HarnessRow { kind, mcp, skills });
            }
            *self.harness_cache.borrow_mut() = Some(rows);
        }
        self.harness_cache.borrow().clone().unwrap_or_default()
    }

    fn toggle_harness_mcp(&mut self, kind_id: &str, server: &str, cx: &mut Context<Self>) {
        let root = self.orch_root();
        let mut state = monocode_core::harness::load(&root);
        let enabled = !state.mcp_enabled(kind_id, server);
        state.set_mcp(kind_id, server, enabled);
        let _ = monocode_core::harness::save(&root, &state);
        if kind_id == Kind::Claude.id() {
            #[allow(deprecated)]
            let home = std::env::home_dir().unwrap_or_default();
            let _ = monocode_core::harness::set_claude_disabled(
                &home,
                &state.disabled_mcp_for(Kind::Claude.id()),
            );
        }
        *self.harness_cache.borrow_mut() = None;
        cx.notify();
    }

    fn toggle_harness_skill(&mut self, kind_id: &str, skill: &str, cx: &mut Context<Self>) {
        let root = self.orch_root();
        let mut state = monocode_core::harness::load(&root);
        let enabled = !state.skill_enabled(kind_id, skill);
        state.set_skill(kind_id, skill, enabled);
        let _ = monocode_core::harness::save(&root, &state);
        *self.harness_cache.borrow_mut() = None;
        cx.notify();
    }

    fn backlog_path(&self) -> PathBuf {
        PathBuf::from(&self.root)
            .join(".monocode")
            .join("backlog.json")
    }

    fn save_backlog(&self, cx: &mut Context<Self>) {
        let path = self.backlog_path();
        let queue = self.backlog.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = queue.save(&path);
            })
            .detach();
    }

    fn add_backlog_task(&mut self, cx: &mut Context<Self>) {
        let title = self.backlog_input.read(cx).content.trim().to_string();
        if title.is_empty() {
            return;
        }
        let id = format!("task-{}", monocode_core::mono::new_id());
        let added = self.backlog.enqueue(BacklogTask {
            id,
            title,
            provider: self.backlog_provider.clone(),
            model: None,
            priority: 0,
        });
        if added {
            self.backlog_input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            self.save_backlog(cx);
        }
        cx.notify();
    }

    fn sync_memory(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let work = cx
            .background_executor()
            .spawn(async move { monocode_core::memory_sync::apply(&PathBuf::from(&root)) });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if let State::Ready { notice, .. } = &mut this.state {
                    *notice = Some(match result {
                        Ok(written) if written.is_empty() => {
                            "Memory already in sync (or conflicts).".into()
                        }
                        Ok(written) => format!("Memory synced: {}", written.join(", ")),
                        Err(error) => error,
                    });
                }
                this.refresh(root_again, None, cx);
            });
        })
        .detach();
    }

    fn add_bead(&mut self, cx: &mut Context<Self>) {
        let title = self.beads_input.read(cx).content.trim().to_string();
        if title.is_empty() {
            return;
        }
        let root = self.root.clone();
        let work = cx
            .background_executor()
            .spawn(async move { monocode_core::beads::add(&PathBuf::from(&root), &title, 2, &[]) });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if result.is_ok() {
                    this.beads_input
                        .update(cx, |input, cx| input.set_text(String::new(), cx));
                }
                this.refresh(root_again, None, cx);
            });
        })
        .detach();
    }

    fn close_bead(&mut self, id: String, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let work = cx.background_executor().spawn(async move {
            monocode_core::beads::set_status(
                &PathBuf::from(&root),
                &id,
                monocode_core::beads::BeadStatus::Done,
            )
        });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let _ = work.await;
            let _ = this.update(cx, |this, cx| this.refresh(root_again, None, cx));
        })
        .detach();
    }

    fn toggle_todo(&mut self, line: usize, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let work = cx.background_executor().spawn(async move {
            let path = PathBuf::from(&root).join("TODO.md");
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let next = monocode_core::todo_board::toggle(&text, line)?;
            std::fs::write(&path, next).map_err(|e| e.to_string())
        });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let _ = work.await;
            let _ = this.update(cx, |this, cx| this.refresh(root_again, None, cx));
        })
        .detach();
    }

    fn move_todo_to_done(&mut self, line: usize, cx: &mut Context<Self>) {
        let (board, lane) = match &self.state {
            State::Ready { todo, .. } => match todo.done_lane() {
                Some(index) => (todo.clone(), todo.lanes[index].clone()),
                None => return,
            },
            _ => return,
        };
        let root = self.root.clone();
        let work = cx.background_executor().spawn(async move {
            let path = PathBuf::from(&root).join("TODO.md");
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let next = monocode_core::todo_board::move_card(&text, line, &lane, &board)?;
            std::fs::write(&path, next).map_err(|e| e.to_string())
        });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let _ = work.await;
            let _ = this.update(cx, |this, cx| this.refresh(root_again, None, cx));
        })
        .detach();
    }

    fn run_next_backlog(&mut self, cx: &mut Context<Self>) {
        let now = monocode_core::time::now_ms() as i64;
        let Some(task) = self.backlog.next_ready(now) else {
            if let State::Ready { notice, .. } = &mut self.state {
                *notice = Some(match self.backlog.paused_until_ms() {
                    Some(wake) => {
                        format!("Backlog paused until the provider reset (wake at {wake}).")
                    }
                    None => "No queued backlog tasks.".into(),
                });
            }
            cx.notify();
            return;
        };
        let provider = task.provider.clone();
        let provider_for_outcome = provider.clone();
        let title = task.title.clone();
        let task_id = task.id.clone();
        let work = cx.background_executor().spawn(async move {
            let kind = Kind::parse(&provider).unwrap_or(Kind::Codex);
            let binary = match provider::resolve(kind) {
                Some(binary) => binary,
                None => {
                    return Err(kind.unavailable_hint());
                }
            };
            let settings = monocode_core::agent::Settings {
                access: monocode_core::agent::AccessMode::ReadOnly,
                text_only: true,
                model: task.model.clone(),
                ..Default::default()
            };
            let request = provider::Request {
                kind,
                binary,
                cwd: std::env::temp_dir(),
                prompt: format!(
                    "You are completing a queued backlog task. {title}\nReply concisely with the result."
                ),
                provider_id: None,
                model: task.model.clone(),
                settings,
            };
            let mut answer = String::new();
            provider::run(
                request,
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                |events| {
                    for event in events {
                        if let ProviderEvent::Text(text) = event {
                            answer.push_str(&text);
                        }
                    }
                    Ok(())
                },
            )?;
            Ok::<_, String>(answer)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(answer) => {
                        this.backlog.complete(&task_id);
                        if let State::Ready { notice, .. } = &mut this.state {
                            let preview: String = answer.chars().take(120).collect();
                            *notice = Some(format!("Backlog task done: {preview}"));
                        }
                    }
                    Err(error) => {
                        let class = monocode_core::resilience::classify_failure(&error);
                        let plan = this.backlog.pause_for_failure(
                            &class,
                            0,
                            &provider_for_outcome,
                            1,
                            monocode_core::time::now_ms() as i64,
                        );
                        if plan.hard_stop {
                            this.backlog.fail(&task_id, &error);
                        } else {
                            this.backlog.requeue(&task_id);
                        }
                        if let State::Ready { notice, .. } = &mut this.state {
                            *notice = Some(format!("Backlog task paused: {}", class.message()));
                        }
                    }
                }
                this.save_backlog(cx);
                cx.notify();
            });
        })
        .detach();
        self.save_backlog(cx);
        cx.notify();
    }

    fn stop_server(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let State::Ready { server, .. } = &mut self.state {
            *server = None;
        }
    }

    pub(crate) fn refresh(
        &mut self,
        root: String,
        provider: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(provider) = provider {
            self.backlog_provider = provider;
        }
        self.root = root.clone();
        self.load_plan();
        self.generation += 1;
        let generation = self.generation;
        self.state = State::Loading;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let path = PathBuf::from(&root);
            let reports = monocode_core::worktree_cleanup::plan(&path).unwrap_or_default();
            let recipes = monocode_core::devserver::detect(&path);
            let backlog_path = path.join(".monocode").join("backlog.json");
            let backlog = BacklogQueue::load(&backlog_path, 1);
            let presets = monocode_core::presets::load(&path);
            let beads = monocode_core::beads::open_beads(&path);
            let todo = monocode_core::todo_board::load(&path);
            let memory_plan = monocode_core::memory_sync::plan(&path);
            let memory = memory_plan
                .targets
                .iter()
                .map(|t| (t.path.clone(), t.label.clone(), t.action.id().to_string()))
                .collect::<Vec<_>>();
            Ok::<_, String>((reports, recipes, backlog, presets, memory, beads, todo))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.state = match result {
                    Ok((reports, recipes, backlog, presets, memory, beads, todo)) => {
                        this.backlog = backlog;
                        State::Ready {
                            reports,
                            recipes,
                            presets,
                            memory,
                            beads,
                            todo,
                            server: None,
                            notice: None,
                        }
                    }
                    Err(error) => State::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_safe(&mut self, path: String, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let work = cx.background_executor().spawn(async move {
            monocode_core::worktree_cleanup::remove_safe(
                &PathBuf::from(&root),
                &[PathBuf::from(&path)],
            )
        });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if let State::Ready { notice, .. } = &mut this.state {
                    *notice = Some(match result {
                        Ok((removed, _)) if !removed.is_empty() => {
                            format!("Removed {}", removed[0])
                        }
                        Ok((_, skipped)) => skipped
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| "Nothing removed".into()),
                        Err(error) => error,
                    });
                }
                this.refresh(root_again, None, cx);
            });
        })
        .detach();
    }

    fn run_recipe(&mut self, name: String, cx: &mut Context<Self>) {
        let recipe = match &self.state {
            State::Ready { recipes, .. } => recipes.iter().find(|r| r.name == name).cloned(),
            _ => None,
        };
        let Some(recipe) = recipe else {
            return;
        };
        self.stop_server();
        let root = PathBuf::from(self.root.clone());
        match monocode_core::devserver::spawn(&recipe, &root) {
            Ok(mut child) => {
                let stdout = child.stdout.take().expect("piped stdout");
                self.child = Some(child);
                if let State::Ready { server, notice, .. } = &mut self.state {
                    *server = Some(ServerState {
                        name: name.clone(),
                        url: None,
                        status: "starting…".into(),
                    });
                    *notice = None;
                }
                let waiting = cx.background_executor().spawn(async move {
                    monocode_core::devserver::wait_for_url(stdout, Duration::from_secs(120))
                });
                cx.spawn(async move |this, cx| {
                    let url = waiting.await;
                    let _ = this.update(cx, |this, cx| {
                        if let State::Ready {
                            server: Some(server),
                            ..
                        } = &mut this.state
                        {
                            match url {
                                Some(url) => {
                                    server.url = Some(url);
                                    server.status = "running".into();
                                }
                                None => {
                                    server.status =
                                        "no URL detected (check the recipe output)".into()
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(error) => {
                if let State::Ready { notice, .. } = &mut self.state {
                    *notice = Some(error);
                }
            }
        }
        cx.notify();
    }
}

impl EventEmitter<Event> for ProjectView {}

impl Focusable for ProjectView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn section(title: &str) -> gpui::Div {
    div()
        .px(px(12.))
        .pt(px(14.))
        .pb(px(4.))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::BOLD)
        .child(title.to_string())
}

fn action_button(
    id: String,
    label: &str,
    cx: &mut Context<ProjectView>,
    on_click: impl Fn(&mut ProjectView, &mut Context<ProjectView>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .cursor_pointer()
        .text_size(px(12.))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
}

impl Render for ProjectView {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("project-ops-list")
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
                            .child("Project"),
                    )
                    .child(
                        div()
                            .id("project-close")
                            .ml_2()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .child("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            );
        match &self.state {
            State::Loading => {
                list = list.child(div().px(px(12.)).py(px(20.)).child("Scanning project…"));
            }
            State::Failed(error) => {
                list = list.child(
                    div()
                        .px(px(12.))
                        .py(px(20.))
                        .text_size(px(13.))
                        .child(format!("Could not load project ops: {error}")),
                );
            }
            State::Ready {
                reports,
                recipes,
                presets,
                memory,
                beads,
                todo,
                server,
                notice,
            } => {
                if let Some(notice) = notice {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(12.))
                            .child(notice.clone()),
                    );
                }
                list = list.child(section("Worktrees (dry-run plan)"));
                if reports.is_empty() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .text_size(px(12.))
                            .child("No git worktrees found for this project."),
                    );
                }
                for report in reports {
                    let safe = report.verdict.removable();
                    let path = report.path.clone();
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(12.))
                        .py(px(6.))
                        .child(div().text_size(px(13.)).child(format!(
                            "{} [{}]",
                            report.path,
                            report.verdict.id()
                        )))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(format!(
                                    "{} · {:.1} MB{}",
                                    report.branch.as_deref().unwrap_or("(detached)"),
                                    report.size_bytes as f64 / (1024.0 * 1024.0),
                                    if report.dirty { " · dirty" } else { "" }
                                )),
                        );
                    if safe {
                        let remove_path = path.clone();
                        row = row.child(action_button(
                            format!("project-remove-{}", report.path),
                            "Remove this worktree (branch kept)",
                            cx,
                            move |this, cx| this.remove_safe(remove_path.clone(), cx),
                        ));
                    }
                    list = list.child(row);
                }
                list = list.child(section("Dev server"));
                if recipes.is_empty() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .text_size(px(12.))
                            .child("No dev-server recipes detected (package.json scripts)."),
                    );
                }
                for recipe in recipes {
                    let name = recipe.name.clone();
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(12.))
                        .py(px(6.))
                        .child(div().text_size(px(13.)).child(format!(
                            "{} — `{}`",
                            recipe.name,
                            recipe.argv.join(" ")
                        )))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(match recipe.port {
                                    Some(port) => format!("port {port} ({})", recipe.port_source),
                                    None => "port unknown".into(),
                                }),
                        );
                    let run_name = name.clone();
                    row = row.child(action_button(
                        format!("project-run-{}", recipe.name),
                        "Run",
                        cx,
                        move |this, cx| this.run_recipe(run_name.clone(), cx),
                    ));
                    list = list.child(row);
                }
                list = list.child(action_button(
                    "project-lazygit".into(),
                    "Open Lazygit in terminal",
                    cx,
                    move |_, cx| cx.emit(Event::OpenLazygit),
                ));
                list = list.child(section("Project memory (.monocode/memory.md)"));
                for (path, label, action) in memory {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(2.))
                            .text_size(px(12.))
                            .child(format!("{path} — {action} · {label}")),
                    );
                }
                list = list.child(action_button(
                    "project-memory-sync".into(),
                    "Sync memory files",
                    cx,
                    move |this, cx| this.sync_memory(cx),
                ));
                list = list.child(section("Autopilot"));
                {
                    let settings = self.autopilot_settings();
                    let scope_label = match &settings.scope {
                        monocode_core::autopilot::Scope::Every => "every session",
                        monocode_core::autopilot::Scope::Projects(_) => "this project",
                        monocode_core::autopilot::Scope::Sessions(_) => "picked sessions",
                    };
                    list = list.child(div().px(px(12.)).py(px(2.)).text_size(px(12.)).child(
                        format!(
                            "{} · scope: {scope_label} · questions: {}",
                            if settings.enabled { "on" } else { "off" },
                            settings.question_policy.id()
                        ),
                    ));
                    list = list.child(action_button(
                        "project-autopilot-toggle".into(),
                        if settings.enabled {
                            "Turn autopilot off"
                        } else {
                            "Turn autopilot on"
                        },
                        cx,
                        move |this, cx| this.toggle_autopilot(cx),
                    ));
                    list = list.child(action_button(
                        "project-autopilot-questions".into(),
                        "Questions policy: cycle",
                        cx,
                        move |this, cx| this.cycle_autopilot_questions(cx),
                    ));
                    list = list.child(action_button(
                        "project-autopilot-scope".into(),
                        "Scope: cycle Every/This project",
                        cx,
                        move |this, cx| this.cycle_autopilot_scope(cx),
                    ));
                    for (id, label, on) in [
                        (
                            "push_branch",
                            "Block git push (branch)",
                            settings.hard_limits.push_branch,
                        ),
                        (
                            "push_main",
                            "Block push to main",
                            settings.hard_limits.push_main,
                        ),
                        (
                            "merge_pr",
                            "Block merging pull requests",
                            settings.hard_limits.merge_pr,
                        ),
                        (
                            "finish_release",
                            "Block finishing a release",
                            settings.hard_limits.finish_release,
                        ),
                        (
                            "delete_outside",
                            "Block deleting outside the project",
                            settings.hard_limits.delete_outside,
                        ),
                        (
                            "edit_outside",
                            "Block edits outside the project",
                            settings.hard_limits.edit_outside,
                        ),
                        (
                            "post_public",
                            "Block posting publicly",
                            settings.hard_limits.post_public,
                        ),
                    ] {
                        list = list.child(action_button(
                            format!("project-autopilot-limit-{id}").into(),
                            &format!("{label}: {}", if on { "ON" } else { "off" }),
                            cx,
                            move |this, cx| this.toggle_hard_limit(id, cx),
                        ));
                    }
                    if self.autopilot_log.borrow().is_empty() {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(2.))
                                .text_size(px(12.))
                                .child("No autopilot decisions yet."),
                        );
                    }
                    for decision in self.autopilot_log.borrow().iter() {
                        list = list.child(div().px(px(12.)).py(px(1.)).text_size(px(11.)).child(
                            format!(
                                "{} · session {} · {} → {}",
                                decision.at_ms,
                                decision.session_id,
                                decision.action,
                                decision.outcome
                            ),
                        ));
                    }
                }
                list = list.child(section("Connectors (MCP services)"));
                for row in self.connectors_rows() {
                    let action = row.action.clone();
                    let label = match &action {
                        ConnectorAction::Connect(_) => "Connect",
                        ConnectorAction::CopySlug(_) => "Copy app",
                        ConnectorAction::RecheckGh => "Re-check gh",
                        ConnectorAction::CustomRemove(_) => "Remove",
                    };
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(1.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(format!("{} — {}", row.name, row.state)),
                            )
                            .child(action_button(
                                format!("project-connector-{}", row.name).into(),
                                label,
                                cx,
                                move |this, cx| match &action {
                                    ConnectorAction::Connect(service) => {
                                        this.connect_service(service, cx)
                                    }
                                    ConnectorAction::CopySlug(slug) => {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            slug.clone(),
                                        ));
                                    }
                                    ConnectorAction::RecheckGh => {
                                        this.reload_connectors();
                                        cx.notify();
                                    }
                                    ConnectorAction::CustomRemove(id) => {
                                        this.remove_custom_connector(id.clone(), cx)
                                    }
                                },
                            )),
                    );
                }
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(12.))
                        .child(div().flex_1().child(self.custom_name_input.clone()))
                        .child(div().flex_1().child(self.custom_url_input.clone()))
                        .child(action_button(
                            "project-connector-add-custom".into(),
                            "Add custom MCP",
                            cx,
                            move |this, cx| this.add_custom_connector(cx),
                        )),
                );
                if let Some(feedback) = self.connector_feedback.borrow().clone() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(1.))
                            .text_size(px(11.))
                            .text_color(gpui::hsla(0., 0., 0.45, 1.))
                            .child(feedback),
                    );
                }
                list = list.child(section("Your plugins"));
                for plugin in monocode_core::connectors::list_plugins(&crate::data_dir()) {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(1.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(format!("{} — {}", plugin.name, plugin.description)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                    .child(plugin.path.to_string_lossy().into_owned()),
                            ),
                    );
                }
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(12.))
                        .child(div().flex_1().child(self.plugin_name_input.clone()))
                        .child(action_button(
                            "project-plugin-scaffold".into(),
                            "Build your own",
                            cx,
                            move |this, cx| this.scaffold_plugin(cx),
                        )),
                );
                list = list.child(section("Remote control (chat bot)"));
                {
                    use monocode_core::remote_control::Sends;
                    let (settings, pending, recent_replies) = self.remote_snapshot();
                    let root = self.orch_root();
                    let _ = &root;
                    list = list.child(div().px(px(12.)).py(px(2.)).text_size(px(12.)).child(
                        format!(
                            "{} · {} · sends: {} · {} note{} waiting",
                            if settings.enabled { "On" } else { "Off" },
                            if settings.webhook_url.is_some() {
                                "chat connected"
                            } else {
                                "no chat connected"
                            },
                            settings.sends.label(),
                            pending,
                            if pending == 1 { "" } else { "s" },
                        ),
                    ));
                    let mut row = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .px(px(12.))
                        .py(px(2.));
                    row = row.child(action_button(
                        if settings.enabled {
                            "project-remote-off".to_string()
                        } else {
                            "project-remote-on".to_string()
                        },
                        if settings.enabled {
                            "Turn off"
                        } else {
                            "Turn on"
                        },
                        cx,
                        |this, cx| {
                            let on = !this.remote_settings().enabled;
                            let _ =
                                monocode_core::remote_control::set_enabled(&this.orch_root(), on);
                            this.remote_changed(cx);
                        },
                    ));
                    for mode in [Sends::Asks, Sends::AsksAndBlockers, Sends::Everything] {
                        let active = settings.sends == mode;
                        let label = if active {
                            format!("{} ●", mode.label())
                        } else {
                            mode.label().to_string()
                        };
                        row = row.child(action_button(
                            format!("project-remote-sends-{}", mode.id()),
                            &label,
                            cx,
                            move |this, cx| {
                                let _ = monocode_core::remote_control::set_sends(
                                    &this.orch_root(),
                                    mode,
                                );
                                this.remote_changed(cx);
                            },
                        ));
                    }
                    row = row.child(action_button(
                        "project-remote-brief".to_string(),
                        "Copy bot brief",
                        cx,
                        |_this, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                monocode_core::remote_control::BRIEF.to_string(),
                            ));
                        },
                    ));
                    row = row.child(action_button(
                        "project-remote-instructions".to_string(),
                        "Copy bot setup text",
                        cx,
                        |_this, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                monocode_core::remote_control::INSTRUCTIONS.to_string(),
                            ));
                        },
                    ));
                    if settings.webhook_url.is_some() {
                        row = row.child(action_button(
                            "project-remote-disconnect".to_string(),
                            "Disconnect chat",
                            cx,
                            |this, cx| {
                                let _ =
                                    monocode_core::remote_control::disconnect(&this.orch_root());
                                this.remote_changed(cx);
                            },
                        ));
                    }
                    list = list.child(row);
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(2.))
                            .text_size(px(12.))
                            .text_color(gpui::hsla(0., 0., 0.45, 1.))
                            .child(
                                "Once, paste the setup text into your chat bot and connect its webhook \
                                 (monocode remote-control connect). Then chat: \u{201c}check my agents\u{201d}, \
                                 \u{201c}tell #3 to run the tests\u{201d}. Agents ping you here only when they \
                                 need a decision. Approvals stay in MonoCode.",
                            ),
                    );
                    for reply in &recent_replies {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(format!(
                                    "[{}] {}",
                                    if reply.ok { "ok" } else { "failed" },
                                    monocode_core::response::limit(&reply.text, 160)
                                )),
                        );
                    }
                    if let Some(error) = &settings.last_error {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(format!("last send error: {error}")),
                        );
                    }
                }
                list = list.child(section("Usage stats (last 30 days)"));
                {
                    match self.usage_dashboard() {
                        Some(dashboard) => {
                            let summary = &dashboard.report.summary;
                            list =
                                list.child(div().px(px(12.)).py(px(2.)).text_size(px(12.)).child(
                                    format!(
                                        "{} turns · {} in / {} out tokens",
                                        summary.receipt_count,
                                        summary.input_tokens,
                                        summary.output_tokens,
                                    ),
                                ));
                            for provider in dashboard.report.providers.iter().take(3) {
                                list = list.child(
                                    div()
                                        .px(px(12.))
                                        .py(px(1.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                        .child(format!(
                                            "{} — {} turns · {} tokens",
                                            provider.provider,
                                            provider.receipt_count,
                                            provider.input_tokens + provider.output_tokens,
                                        )),
                                );
                            }
                            for model in dashboard.report.models.iter().take(3) {
                                list = list.child(
                                    div()
                                        .px(px(12.))
                                        .py(px(1.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                        .child(format!(
                                            "{}/{} — {} turns",
                                            model.provider, model.model, model.receipt_count,
                                        )),
                                );
                            }
                            let days: Vec<u64> = dashboard
                                .days
                                .iter()
                                .rev()
                                .take(14)
                                .map(|day| day.summary.input_tokens + day.summary.output_tokens)
                                .collect();
                            if !days.is_empty() {
                                let max = days.iter().copied().max().unwrap_or(1).max(1);
                                let bars: String = days
                                    .iter()
                                    .rev()
                                    .map(|tokens| {
                                        let level = (*tokens * 8 / max).min(8) as usize;
                                        ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']
                                            [level.saturating_sub(1).min(7)]
                                    })
                                    .collect();
                                list = list.child(
                                    div()
                                        .px(px(12.))
                                        .py(px(1.))
                                        .text_size(px(12.))
                                        .child(format!("daily tokens (14d): {bars}")),
                                );
                            }
                        }
                        None => {
                            list = list.child(
                                div()
                                    .px(px(12.))
                                    .py(px(2.))
                                    .text_size(px(12.))
                                    .child("No usage history yet."),
                            );
                        }
                    }
                }
                list = list.child(section("Prompt history"));
                {
                    let mut row = div().flex().items_center().gap_2().px(px(12.)).py(px(2.));
                    row = row.child(div().flex_1().child(self.prompt_input.clone()));
                    row = row.child(action_button(
                        "project-prompt-search".to_string(),
                        "Search",
                        cx,
                        |this, cx| this.run_prompt_search(cx),
                    ));
                    list = list.child(row);
                    let results = self.prompt_results.borrow().clone();
                    if results.is_empty() {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .text_size(px(12.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child("Search your past prompts across all sessions."),
                        );
                    }
                    for hit in results.iter().take(10) {
                        let session_id = hit.session_id;
                        let mut hit_row = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(1.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(format!("{} — {}", hit.title, hit.text)),
                            );
                        hit_row = hit_row.child(action_button(
                            format!("project-prompt-open-{session_id}"),
                            "Open",
                            cx,
                            move |_this, cx| cx.emit(Event::OpenSession(session_id)),
                        ));
                        list = list.child(hit_row);
                    }
                }
                list = list.child(section("Agent hooks"));
                {
                    let root = self.orch_root();
                    let config = monocode_core::hooks::load_config(&root);
                    if config.hooks.is_empty() {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .text_size(px(12.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child("No hooks yet. They live in hooks.json in the data folder and run on session_start, prompt_submit and turn_end."),
                        );
                        list = list.child(div().px(px(12.)).py(px(1.)).child(action_button(
                            "project-hooks-example".to_string(),
                            "Copy example hooks.json",
                            cx,
                            |_this, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    monocode_core::hooks::EXAMPLE_CONFIG.to_string(),
                                ));
                            },
                        )));
                    }
                    for hook in &config.hooks {
                        let matcher = hook
                            .matcher
                            .as_deref()
                            .map(|matcher| format!(" when text contains \"{matcher}\""))
                            .unwrap_or_default();
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .truncate()
                                .text_size(px(12.))
                                .child(format!("[{}] {}{}", hook.event, hook.command, matcher)),
                        );
                    }
                    for run in monocode_core::hooks::recent_runs(&root, 3) {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .truncate()
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(format!(
                                    "[{}] {} #{}: {}",
                                    if run.ok { "ok" } else { "failed" },
                                    run.event,
                                    run.session_id,
                                    run.output_tail,
                                )),
                        );
                    }
                }
                list = list.child(section("GitHub PR watch"));
                {
                    let state = self.pr_state();
                    if state.prs.is_empty() && state.alerts.is_empty() {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(2.))
                                .text_size(px(12.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child("No PRs watched yet — repos of open sessions are polled via gh every minute."),
                        );
                    }
                    let open_count = state
                        .prs
                        .values()
                        .filter(|seen| seen.state == "OPEN")
                        .count();
                    if open_count > 0 {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .text_size(px(12.))
                                .child(format!("{open_count} open PRs tracked")),
                        );
                    }
                    for alert in state
                        .alerts
                        .iter()
                        .rev()
                        .filter(|alert| !alert.dismissed)
                        .take(6)
                    {
                        let mut row = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(1.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(format!(
                                        "[{}] {}#{} {}",
                                        alert.kind.label(),
                                        alert.repo,
                                        alert.number,
                                        alert.title
                                    )),
                            );
                        let url = alert.url.clone();
                        row = row.child(action_button(
                            format!("project-pr-open-{}", alert.id),
                            "Open",
                            cx,
                            move |_this, cx| cx.emit(Event::OpenUrl(url.clone())),
                        ));
                        if alert.kind == monocode_core::pr_watch::AlertKind::Merged {
                            let slug = alert.repo.clone();
                            let branch = alert.branch.clone();
                            let alert_id = alert.id.clone();
                            row = row.child(action_button(
                                format!("project-pr-cleanup-{}", alert.id),
                                "Clean up",
                                cx,
                                move |_this, cx| {
                                    cx.emit(Event::PrCleanup {
                                        slug: slug.clone(),
                                        branch: branch.clone(),
                                        alert_id: alert_id.clone(),
                                    })
                                },
                            ));
                        }
                        let alert_id = alert.id.clone();
                        row = row.child(action_button(
                            format!("project-pr-keep-{}", alert.id),
                            "Keep",
                            cx,
                            move |this, cx| this.pr_keep(&alert_id, cx),
                        ));
                        list = list.child(row);
                    }
                }
                list = list.child(section("Workspaces"));
                {
                    let mut row = div().flex().items_center().gap_2().px(px(12.)).py(px(2.));
                    row = row.child(div().flex_1().child(self.ws_input.clone()));
                    row = row.child(action_button(
                        "project-ws-save".to_string(),
                        "Save current sessions",
                        cx,
                        |this, cx| {
                            let name = this.ws_input.read(cx).content.trim().to_string();
                            if !name.is_empty() {
                                cx.emit(Event::SaveWorkspace(name));
                            }
                        },
                    ));
                    list = list.child(row);
                    let workspaces = self.workspaces();
                    if workspaces.workspaces.is_empty() {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .text_size(px(12.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child("No saved workspaces — name this setup and save it to restore these sessions later."),
                        );
                    }
                    for workspace in &workspaces.workspaces {
                        let mut ws_row = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(1.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(format!("{} — {}", workspace.name, workspace.project)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                    .child(format!("{} sessions", workspace.sessions.len())),
                            );
                        let load_name = workspace.name.clone();
                        ws_row = ws_row.child(action_button(
                            format!("project-ws-load-{}", workspace.name),
                            "Load",
                            cx,
                            move |_this, cx| cx.emit(Event::LoadWorkspace(load_name.clone())),
                        ));
                        let delete_name = workspace.name.clone();
                        ws_row = ws_row.child(action_button(
                            format!("project-ws-delete-{}", workspace.name),
                            "Delete",
                            cx,
                            move |_this, cx| cx.emit(Event::DeleteWorkspace(delete_name.clone())),
                        ));
                        list = list.child(ws_row);
                    }
                }
                list = list.child(section("Harness control"));
                {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(1.))
                            .text_size(px(12.))
                            .text_color(gpui::hsla(0., 0., 0.45, 1.))
                            .child(
                                "MCP servers and skills per harness. Codex disables apply at launch, Claude writes disabledMcpServers, ACP agents only receive enabled servers.",
                            ),
                    );
                    for row in self.harness_rows(cx) {
                        let kind_id = row.kind.id().to_string();
                        list = list.child(
                            div()
                                .px(px(12.))
                                .pt(px(6.))
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(row.kind.label().to_string()),
                        );
                        if row.mcp.is_empty() {
                            list = list.child(
                                div()
                                    .px(px(12.))
                                    .py(px(1.))
                                    .text_size(px(12.))
                                    .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                    .child("No MCP servers configured (see Connectors)"),
                            );
                        } else {
                            let mut chips = div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .px(px(12.))
                                .py(px(1.));
                            for (server, enabled) in &row.mcp {
                                let server = server.clone();
                                let kind_id = kind_id.clone();
                                let marker = if *enabled { "●" } else { "○" };
                                chips = chips.child(action_button(
                                    format!("project-harness-mcp-{kind_id}-{server}"),
                                    &format!("{marker} {server}"),
                                    cx,
                                    move |this, cx| this.toggle_harness_mcp(&kind_id, &server, cx),
                                ));
                            }
                            list = list.child(chips);
                        }
                        if !row.skills.is_empty() {
                            let mut chips = div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .px(px(12.))
                                .py(px(1.));
                            for (skill, enabled) in &row.skills {
                                let skill = skill.clone();
                                let kind_id = kind_id.clone();
                                let marker = if *enabled { "●" } else { "○" };
                                chips = chips.child(action_button(
                                    format!("project-harness-skill-{kind_id}-{skill}"),
                                    &format!("{marker} {skill}"),
                                    cx,
                                    move |this, cx| this.toggle_harness_skill(&kind_id, &skill, cx),
                                ));
                            }
                            list = list.child(chips);
                        }
                    }
                }
                list = list.child(section("Orchestration plans"));
                {
                    let plans = self.orch_rows();
                    if plans.is_empty() {
                        list =
                            list.child(div().px(px(12.)).py(px(2.)).text_size(px(12.)).child(
                                "No orchestration plans yet — try /captain <goal> in a chat.",
                            ));
                    }
                    for plan in plans.iter().rev().take(3) {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .pt(px(6.))
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(format!("{} — {}", plan.title, plan.goal)),
                        );
                        for task in &plan.tasks {
                            let mut row = div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px(px(12.))
                                .py(px(1.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(format!("[{}] {}", task.status.id(), task.title)),
                                );
                            if matches!(
                                task.status,
                                monocode_core::orchestrate::TaskStatus::Pending
                                    | monocode_core::orchestrate::TaskStatus::Running
                            ) {
                                let plan_id = plan.id.clone();
                                let task_id = task.id.clone();
                                row = row.child(action_button(
                                    format!("project-plan-done-{}", task.id),
                                    "Done",
                                    cx,
                                    move |this, cx| {
                                        this.mark_plan_task(
                                            plan_id.clone(),
                                            task_id.clone(),
                                            true,
                                            cx,
                                        )
                                    },
                                ));
                                let plan_id = plan.id.clone();
                                let task_id = task.id.clone();
                                row = row.child(action_button(
                                    format!("project-plan-fail-{}", task.id),
                                    "Fail",
                                    cx,
                                    move |this, cx| {
                                        this.mark_plan_task(
                                            plan_id.clone(),
                                            task_id.clone(),
                                            false,
                                            cx,
                                        )
                                    },
                                ));
                            }
                            list = list.child(row);
                            if let Some(result) = &task.result {
                                list = list.child(
                                    div()
                                        .px(px(12.))
                                        .text_size(px(11.))
                                        .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                        .child(format!(
                                            "result: {}",
                                            monocode_core::response::limit(result, 160)
                                        )),
                                );
                            }
                        }
                    }
                }
                list = list.child(section("Annotate documents"));
                {
                    let notes = monocode_core::markup::load_notes(&PathBuf::from(&self.root));
                    let mut by_file: std::collections::BTreeMap<String, usize> =
                        std::collections::BTreeMap::new();
                    for note in &notes {
                        *by_file.entry(note.file.clone()).or_default() += 1;
                    }
                    list = list.child(div().px(px(12.)).py(px(2.)).child(action_button(
                        "project-open-annotate".to_string(),
                        "Open Annotate view",
                        cx,
                        |_this, cx| cx.emit(Event::OpenAnnotate),
                    )));
                    for (file, count) in by_file.iter().take(5) {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(1.))
                                .text_size(px(12.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(format!("{file} — {count} notes")),
                        );
                    }
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(1.))
                            .text_size(px(12.))
                            .text_color(gpui::hsla(0., 0., 0.45, 1.))
                            .child(
                                "Any Markdown or text file in this project. Notes anchor to block content, so edits don't orphan them.",
                            ),
                    );
                }
                list = list.child(section("Beads board (.beads/issues.jsonl)"));
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(12.))
                        .child(div().flex_1().child(self.beads_input.clone()))
                        .child(action_button(
                            "project-bead-add".into(),
                            "Add bead",
                            cx,
                            move |this, cx| this.add_bead(cx),
                        )),
                );
                if beads.is_empty() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(2.))
                            .text_size(px(12.))
                            .child("No open beads."),
                    );
                }
                for bead in beads {
                    let bead_id = bead.id.clone();
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(2.))
                            .child(div().text_size(px(12.)).flex_1().child(format!(
                                "[p{}] {} {} — {}",
                                bead.priority,
                                bead.status.id(),
                                bead.id,
                                bead.title
                            )))
                            .child(action_button(
                                format!("project-bead-close-{}", bead.id),
                                "Close",
                                cx,
                                move |this, cx| this.close_bead(bead_id.clone(), cx),
                            )),
                    );
                }
                list = list.child(section("Today board (TODO.md)"));
                if todo.card_count() == 0 {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(2.))
                            .text_size(px(12.))
                            .child("No TODO.md cards found in this project."),
                    );
                }
                let done_lane_index = todo.done_lane();
                for (lane_index, lane) in todo.lanes.iter().enumerate() {
                    if lane.cards.is_empty() {
                        continue;
                    }
                    list = list.child(
                        div()
                            .px(px(12.))
                            .pt(px(6.))
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(if lane.title.is_empty() {
                                "Cards".to_string()
                            } else {
                                lane.title.clone()
                            }),
                    );
                    for card in &lane.cards {
                        let line = card.line;
                        let mut row = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(12.))
                            .py(px(2.))
                            .child(div().text_size(px(12.)).flex_1().child(format!(
                                "{} {}",
                                if card.done { "☑" } else { "☐" },
                                card.text
                            )))
                            .child(action_button(
                                format!("project-todo-toggle-{line}"),
                                if card.done { "Reopen" } else { "Done" },
                                cx,
                                move |this, cx| this.toggle_todo(line, cx),
                            ));
                        if Some(lane_index) != done_lane_index && done_lane_index.is_some() {
                            row = row.child(action_button(
                                format!("project-todo-move-{line}"),
                                "→ Done lane",
                                cx,
                                move |this, cx| this.move_todo_to_done(line, cx),
                            ));
                        }
                        list = list.child(row);
                    }
                }
                list = list.child(section("Delegation presets"));
                for preset in presets {
                    list = list.child(div().px(px(12.)).py(px(2.)).text_size(px(12.)).child(
                        format!(
                            "{} — {} · {} · {}",
                            preset.name,
                            preset.provider,
                            preset.model.as_deref().unwrap_or("model from caller"),
                            preset.mode.map(|m| m.id()).unwrap_or("read_only"),
                        ),
                    ));
                }
                list = list.child(section("Backlog"));
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(12.))
                        .child(div().flex_1().child(self.backlog_input.clone()))
                        .child(action_button(
                            "project-backlog-add".into(),
                            "Add",
                            cx,
                            move |this, cx| this.add_backlog_task(cx),
                        ))
                        .child(action_button(
                            "project-backlog-run".into(),
                            "Run next",
                            cx,
                            move |this, cx| this.run_next_backlog(cx),
                        )),
                );
                if let Some(wake) = self.backlog.paused_until_ms() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(12.))
                            .child(format!("Paused until provider reset (wake {wake} ms).")),
                    );
                }
                for (id, state) in self.backlog.snapshot() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(2.))
                            .text_size(px(12.))
                            .child(format!("{id}: {state}")),
                    );
                }
                if let Some(server) = server {
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(12.))
                        .py(px(6.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .child(format!("{}: {}", server.name, server.status)),
                        );
                    if let Some(url) = &server.url {
                        let open_url = url.clone();
                        row = row.child(div().text_size(px(12.)).child(url.clone()));
                        row = row.child(action_button(
                            "project-open-url".into(),
                            "Open in browser",
                            cx,
                            move |_, cx| cx.emit(Event::OpenUrl(open_url.clone())),
                        ));
                    }
                    let stop_name = server.name.clone();
                    let _ = stop_name;
                    row = row.child(action_button(
                        "project-stop-server".into(),
                        "Stop server",
                        cx,
                        move |this, cx| {
                            this.stop_server();
                            cx.notify();
                        },
                    ));
                    list = list.child(row);
                }
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use monocode_core::worktree_cleanup::Verdict;

    #[test]
    fn only_safe_worktrees_are_removable() {
        assert!(Verdict::SafeToRemove.removable());
        assert!(!Verdict::Dirty.removable());
        assert!(!Verdict::Unmerged.removable());
        assert!(!Verdict::Locked.removable());
        assert!(!Verdict::MainCopy.removable());
    }
}
