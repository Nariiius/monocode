//! The slash/@ layer lives beside Input, so typing never rebuilds the transcript
//! or shell. Its popover keeps native text/IME focus in the composer.
pub(crate) mod catalog;
use crate::{
    conversation::git_actions::GitAction,
    input,
    popover::{Anchor, AnchorSlot, Side, popover},
    theme::*,
};
use gpui::{
    App, Context, Entity, EventEmitter, Focusable, KeyBinding, ListSizingBehavior, MouseButton,
    Role, ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, Window, actions,
    div, prelude::*, px, uniform_list,
};
use monocode_core::{
    composer::{self, Token, Trigger},
    files::ProjectFile,
    skills::DiscoveredSkill,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

actions!(completion, [Accept, Dismiss]);
pub(crate) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", Accept, Some("Completion")),
        KeyBinding::new("escape", Dismiss, Some("Completion")),
    ]);
}
pub(crate) struct ModePicked(pub &'static str);

/// Staged picker state for `/delegate` and `/review`: after the command
/// word, choices walk provider/preset -> model -> free-text task. The
/// synthesized token spans the whole command prefix so picking replaces
/// it with the completed prefix (the model fragment has no trigger char
/// for the ordinary token machinery).
#[derive(Clone, Debug, PartialEq, Eq)]
enum DelegateStageKind {
    Provider,
    Model,
    Mode,
}

/// Mode words the picker offers (and the grammar accepts) for /delegate.
const DELEGATE_MODES: [(&str, &str, &str); 3] = [
    ("shared", "Shared — edit in place", "mode · shared"),
    ("worktree", "Worktree — isolated copy", "mode · worktree"),
    ("read_only", "Read only — answer only", "mode · read_only"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct DelegateStage {
    /// Canonical "/delegate" or "/review".
    command: String,
    /// Provider id or @preset as typed (Model/Mode stages).
    first_arg: Option<String>,
    /// Model as typed (Mode stage only).
    model_arg: Option<String>,
    kind: DelegateStageKind,
    token: Token,
}

fn delegate_stage_for(content: &str, end: usize) -> Option<DelegateStage> {
    let prefix = &content[..end.min(content.len())];
    let lead = prefix.len() - prefix.trim_start().len();
    let body = &prefix[lead..];
    let cmd_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
    let cmd_word = &body[..cmd_end];
    let command = if cmd_word.eq_ignore_ascii_case("/delegate") {
        "/delegate"
    } else if cmd_word.eq_ignore_ascii_case("/review") {
        "/review"
    } else {
        return None;
    };
    let rest = &body[cmd_end..];
    let rest_base = lead + cmd_end;
    // Whitespace-separated argument spans, relative to `rest`.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, ch) in rest.char_indices() {
        if ch.is_whitespace() {
            if let Some(span_start) = start.take() {
                spans.push((span_start, index));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(span_start) = start {
        spans.push((span_start, rest.len()));
    }
    let caret_rest = end.saturating_sub(rest_base);
    let (kind, first_arg, model_arg, query) = if spans.is_empty() || caret_rest <= spans[0].1 {
        let query = spans
            .first()
            .map(|(span_start, _)| rest[*span_start..caret_rest.min(rest.len())].to_string())
            .unwrap_or_default();
        (DelegateStageKind::Provider, None, None, query)
    } else if caret_rest <= spans.get(1).map(|span| span.1).unwrap_or(usize::MAX) {
        let query = if spans.len() > 1 && caret_rest > spans[1].0 {
            rest[spans[1].0..caret_rest.min(rest.len())].to_string()
        } else {
            String::new()
        };
        (
            DelegateStageKind::Model,
            Some(rest[spans[0].0..spans[0].1].to_string()),
            None,
            query,
        )
    } else if command == "/delegate" && spans.len() >= 2 {
        // Past the model: offer the mode step only while the next word
        // still looks like a mode prefix; anything else is task text.
        let partial = spans
            .get(2)
            .filter(|span| caret_rest >= span.0)
            .map(|span| rest[span.0..caret_rest.min(rest.len())].to_string())
            .unwrap_or_default();
        let lowered = partial.to_ascii_lowercase();
        if DELEGATE_MODES
            .iter()
            .any(|(mode, _, _)| mode.starts_with(&lowered))
        {
            (
                DelegateStageKind::Mode,
                Some(rest[spans[0].0..spans[0].1].to_string()),
                Some(rest[spans[1].0..spans[1].1].to_string()),
                partial,
            )
        } else {
            return None; // free-text task stage
        }
    } else {
        return None; // caret is in the free-text task/request stage
    };
    Some(DelegateStage {
        command: command.to_string(),
        first_arg,
        model_arg,
        kind,
        token: Token {
            trigger: Trigger::Skill,
            range: lead..end,
            query,
        },
    })
}

fn stage_provider_kind_and_model(
    stage: &DelegateStage,
    presets: Option<&[monocode_core::presets::Preset]>,
) -> Option<(monocode_core::provider::Kind, Option<String>)> {
    let first = stage.first_arg.as_deref()?;
    if let Some(name) = first.strip_prefix('@') {
        let preset = presets?.iter().find(|preset| preset.name == name)?;
        let kind = monocode_core::provider::Kind::parse(&preset.provider)?;
        return Some((kind, preset.model.clone()));
    }
    let kind = monocode_core::provider::Kind::parse(first)?;
    Some((kind, None))
}
#[derive(Clone)]
struct Choice {
    label: String,
    detail: String,
    insertion: String,
    builtin: Option<&'static str>,
    mode: Option<&'static str>,
    file: bool,
    server: Option<monocode_core::mcp::McpConnection>,
}
impl Choice {
    fn icon(&self) -> (&'static str, gpui::Hsla) {
        if let Some(command) = self.builtin.and_then(input::Command::from_name) {
            return (command.icon(), command.color());
        }
        let (path, dark, light) = match self.builtin {
            Some("btw") => ("command-btw", 0x99f6e4, 0x0f766e),
            Some("compact") => ("command-compact", 0xc4b5fd, 0x6d28d9),
            Some("stage") => (GitAction::Stage.icon(), 0xbbf7d0, 0x15803d),
            Some("commit") => (GitAction::Commit.icon(), 0xfed7aa, 0xc2410c),
            Some("visualize") => return ("command-visualize", accent_color()),
            _ => {
                return (
                    if self.insertion.starts_with("@note/") {
                        "note"
                    } else if self.insertion.starts_with("@session/") {
                        "message-square"
                    } else {
                        "sparkles"
                    },
                    accent_color(),
                );
            }
        };
        let dark_theme = content(1.).l > 0.5;
        let mut color: gpui::Hsla = gpui::rgb(if dark_theme { dark } else { light }).into();
        if dark_theme {
            color.a = 0.9;
        }
        (path, color)
    }
}
pub(crate) struct Completion {
    input: Entity<input::Input>,
    store: Option<crate::runtime::Database>,
    notes: Vec<monocode_core::notes::Note>,
    sessions: Vec<monocode_core::store::Session>,
    cwd: String,
    project: String,
    token: Option<Token>,
    dismissed: Option<Token>,
    skills: Vec<DiscoveredSkill>,
    provider: monocode_core::provider::Kind,
    native_commands: Vec<monocode_core::provider::NativeCommand>,
    native_loading: bool,
    native_revision: usize,
    mcp: Vec<monocode_core::mcp::McpConnection>,
    selected_mcp: Vec<(String, monocode_core::mcp::McpConnection)>,
    mcp_open: bool,
    disabled_paths: Vec<String>,
    skill_availability: std::collections::HashMap<String, monocode_core::skills::Availability>,
    catalog_revision: u64,
    known: std::collections::HashSet<String>,
    files: Vec<ProjectFile>,
    /// `@name` → `@relative/path` for file names unique in the project; the
    /// picker writes the short label and sending expands it back.
    short_mentions: std::collections::HashMap<String, String>,
    choices: Vec<Choice>,
    delegate_stage: Option<DelegateStage>,
    delegate_presets: Option<Vec<monocode_core::presets::Preset>>,
    delegate_models: Option<(String, Vec<monocode_core::catalog::Model>)>,
    delegate_loading: bool,
    active: usize,
    scroll: UniformListScrollHandle,
    loading: bool,
    loaded: Option<Instant>,
    error: Option<String>,
    generation: usize,
    cancel: Arc<AtomicBool>,
    anchor: AnchorSlot,
    composer_anchor: AnchorSlot,
    container_anchor: AnchorSlot,
    inline_field: bool,
    _observe: Subscription,
}
impl EventEmitter<ModePicked> for Completion {}
impl Drop for Completion {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Completion {
    pub(crate) fn new(input: Entity<input::Input>, cwd: String, cx: &mut Context<Self>) -> Self {
        input.update(cx, |input, cx| input.enable_inline_commands(cx));
        let observe = cx.observe(&input, |this, _, cx| this.sync(cx));
        Self {
            input,
            store: None,
            notes: Vec::new(),
            sessions: Vec::new(),
            project: cwd.clone(),
            cwd,
            token: None,
            dismissed: None,
            skills: Vec::new(),
            provider: monocode_core::provider::Kind::Codex,
            native_commands: Vec::new(),
            native_loading: false,
            native_revision: 0,
            mcp: Vec::new(),
            selected_mcp: Vec::new(),
            mcp_open: false,
            disabled_paths: Vec::new(),
            skill_availability: Default::default(),
            catalog_revision: monocode_core::provider::configuration_revision(),
            known: [
                "/plan",
                "/operator",
                "/orchestrator",
                "/compact",
                "/retry",
                "/goal",
                "/mcp",
                "/btw",
                "/stage",
                "/commit",
                "/visualize",
                "/export",
                "/delegate",
                "/captain",
                "/add-tasks",
                "/promote-queue",
                "/add-agent",
                "/review",
                "/send-at",
                "/send-list",
                "/send-cancel",
            ]
            .map(str::to_owned)
            .into_iter()
            .collect(),
            files: Vec::new(),
            short_mentions: Default::default(),
            choices: Vec::new(),
            delegate_stage: None,
            delegate_presets: None,
            delegate_models: None,
            delegate_loading: false,
            active: 0,
            scroll: UniformListScrollHandle::new(),
            loading: false,
            loaded: None,
            error: None,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            anchor: AnchorSlot::default(),
            composer_anchor: AnchorSlot::default(),
            container_anchor: AnchorSlot::default(),
            inline_field: false,
            _observe: observe,
        }
    }
    pub(crate) fn with_store(mut self, store: crate::runtime::Database) -> Self {
        self.store = Some(store);
        self
    }
    /// Growing document fields anchor suggestions beside the visible caret.
    pub(crate) fn inline_field(mut self) -> Self {
        self.inline_field = true;
        self
    }
    /// Keep composer suggestions inside the conversation, below its tabs.
    pub(crate) fn container_probe(&self) -> impl IntoElement {
        self.container_anchor.layout_probe()
    }
    pub(crate) fn composer_contains(&self, point: gpui::Point<gpui::Pixels>) -> bool {
        self.composer_anchor
            .get()
            .is_some_and(|bounds| bounds.contains(&point))
    }
    pub(crate) fn composer_probe(&self) -> impl IntoElement {
        // Include the composer's 1px border instead of measuring its padded
        // text area, so the menu's edges align with the whole input box.
        div()
            .absolute()
            .inset(px(-1.))
            .child(self.composer_anchor.layout_probe())
    }
    pub(crate) fn set_cwd(&mut self, cwd: &str, project: &str, cx: &mut Context<Self>) {
        if self.cwd == cwd && self.project == project {
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.generation += 1;
        self.cwd = cwd.into();
        self.project = project.into();
        self.skills.clear();
        self.native_commands.clear();
        self.native_loading = false;
        self.native_revision = self.native_revision.wrapping_add(1);
        self.mcp.clear();
        self.selected_mcp.clear();
        self.mcp_open = false;
        self.files.clear();
        self.short_mentions.clear();
        self.notes.clear();
        self.sessions.clear();
        self.known = [
            "/plan",
            "/operator",
            "/orchestrator",
            "/compact",
            "/retry",
            "/goal",
            "/mcp",
            "/btw",
            "/stage",
            "/commit",
            "/visualize",
            "/export",
            "/delegate",
            "/captain",
            "/add-tasks",
            "/promote-queue",
            "/add-agent",
            "/review",
            "/send-at",
            "/send-list",
            "/send-cancel",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect();
        self.loaded = None;
        self.loading = false;
        self.token = None;
        self.dismissed = None;
        self.sync(cx);
    }
    pub(crate) fn set_provider(&mut self, provider: &str, cx: &mut Context<Self>) {
        let provider = monocode_core::provider::Kind::from_id(provider);
        if self.provider != provider {
            self.cancel.store(true, Ordering::Relaxed);
            self.generation += 1;
            self.loading = false;
            self.loaded = None;
            self.token = None;
            self.dismissed = None;
            for skill in self.skills.drain(..) {
                self.known.remove(&format!("/{}", skill.name));
            }
            for command in &self.native_commands {
                self.known.remove(&format!("/{}", command.invocation));
            }
            for (token, _) in &self.selected_mcp {
                self.known.remove(token);
            }
            self.provider = provider;
            self.native_commands.clear();
            self.native_loading = false;
            self.native_revision = self.native_revision.wrapping_add(1);
            self.selected_mcp.clear();
            self.sync(cx);
            self.highlight(cx);
            self.rank();
            cx.notify();
        }
    }
    pub(crate) fn set_native_commands(
        &mut self,
        commands: Vec<monocode_core::provider::NativeCommand>,
        cx: &mut Context<Self>,
    ) {
        self.native_revision = self.native_revision.wrapping_add(1);
        for command in &self.native_commands {
            self.known.remove(&format!("/{}", command.invocation));
        }
        self.native_commands = commands
            .into_iter()
            .filter(|command| command.source == self.provider)
            .collect();
        self.known.extend(
            self.native_commands
                .iter()
                .map(|command| format!("/{}", command.invocation)),
        );
        self.highlight(cx);
        self.rank();
        cx.notify();
    }
    /// A skill or provider command already named `/{name}`, which wins over
    /// MonoCode's own command of the same name.
    pub(crate) fn has_user_command(&self, name: &str) -> bool {
        self.skills
            .iter()
            .map(|skill| skill.name.as_str())
            .chain(self.native_commands.iter().map(|c| c.invocation.as_str()))
            .any(|command| command.trim_start_matches('/').eq_ignore_ascii_case(name))
    }
    pub(crate) fn open_mcp(&mut self, cx: &mut Context<Self>) {
        let content = &self.input.read(cx).content;
        self.token = composer::token_at(content, content.trim_end().len());
        self.dismissed = None;
        self.mcp_open = true;
        if !self.loading {
            self.load(cx);
        }
        self.rank();
        cx.notify();
    }
    pub(crate) fn prepare_prompt(&self, text: &str) -> String {
        if self.cwd.starts_with("remote://") {
            return text.to_owned();
        }
        let text = self.expand_mentions(text);
        let text = monocode_core::provider::native_prompt(self.provider, &text);
        let text = self
            .store
            .as_ref()
            .and_then(|store| crate::runtime::locked(store).ok())
            .and_then(|store| store.apply_notes_to_turn(&text).ok())
            .unwrap_or(text);
        let text = self
            .store
            .as_ref()
            .and_then(|store| crate::runtime::locked(store).ok())
            .map(|store| composer::session_context(&store, &text))
            .unwrap_or(text);
        let servers = self
            .selected_mcp
            .iter()
            .filter(|(token, _)| {
                text.match_indices(token.as_str()).any(|(start, _)| {
                    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
                    if text[line_start..start].trim_start().starts_with('>') {
                        return false;
                    }
                    let end = start + token.len();
                    let before = text[..start]
                        .chars()
                        .next_back()
                        .is_none_or(|c| c.is_whitespace() || "([{ ".contains(c));
                    let after = text[end..]
                        .chars()
                        .next()
                        .is_none_or(|c| c.is_whitespace() || ")]}.!?;,".contains(c));
                    before && after
                })
            })
            .map(|(_, server)| {
                format!(
                    "{} ({})",
                    serde_json::to_string(&server.name).unwrap_or_default(),
                    server.provider
                )
            })
            .collect::<Vec<_>>();
        if servers.is_empty() {
            text
        } else {
            format!(
                "MCP context: Use the configured server{} {} when relevant to this request.\n\n{text}",
                if servers.len() == 1 { "" } else { "s" },
                servers.join(", ")
            )
        }
    }
    /// The bare file name when no other project file shares it.
    #[cfg(test)]
    fn mention_label(&self, file: &ProjectFile) -> String {
        catalog::mention_label(&self.short_mentions, file)
    }
    /// Short `@name` labels back to the project-relative paths the prompt
    /// resolves.
    pub(crate) fn expand_mentions(&self, text: &str) -> String {
        if self.short_mentions.is_empty() {
            return text.to_owned();
        }
        let labels = self.short_mentions.keys().cloned().collect();
        let mut text = text.to_owned();
        for range in composer::highlight_ranges(&text, &labels).into_iter().rev() {
            let full = self.short_mentions[&text[range.clone()]].clone();
            text.replace_range(range, &full);
        }
        text
    }
    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.mcp_open = false;
        self.delegate_stage = None;
        self.dismissed = self.token.take();
        cx.notify();
    }
    fn sync(&mut self, cx: &mut Context<Self>) {
        if self.cwd.starts_with("remote://") {
            self.choices.clear();
            self.token = None;
            self.input.update(cx, |input, cx| {
                input.highlight_composer_tokens(Vec::new(), cx)
            });
            return;
        }
        let prefs = cx.try_global::<crate::settings::Preferences>();
        let policy_changed = prefs.is_some_and(|prefs| {
            self.disabled_paths != prefs.disabled_skill_paths
                || self.skill_availability != prefs.skill_availability
        });
        let revision = monocode_core::provider::configuration_revision();
        if policy_changed || self.catalog_revision != revision {
            for skill in self.skills.drain(..) {
                self.known.remove(&format!("/{}", skill.name));
            }
            self.catalog_revision = revision;
            self.loaded = None;
            self.token = None;
        }
        self.highlight(cx);
        let mut token = self.input.read(cx).completion_token();
        // /delegate and /review walk staged pickers: the synthesized
        // stage token (spanning the whole prefix) drives completion
        // until the caret reaches the free-text task stage.
        let stage = if self.input.read(cx).is_composing() {
            None
        } else {
            let content = self.input.read(cx).content.clone();
            // Caret position: the live token's end, else end of content
            // (a trailing space after the provider means the model
            // stage, and trim_end would erase that signal).
            let end = token
                .as_ref()
                .map(|token| token.range.end)
                .unwrap_or(content.len());
            delegate_stage_for(&content, end)
        };
        if let Some(stage) = &stage {
            token = Some(stage.token.clone());
        }
        self.delegate_stage = stage;
        if token.is_some() && token == self.dismissed {
            return;
        }
        // An empty caret token closes the picker and clears an earlier Escape
        // dismissal, so deleting and retyping the same command can reopen it.
        self.dismissed = None;
        let close_mcp = self.mcp_open && token.as_ref().is_none_or(|token| token.query != "mcp");
        if close_mcp {
            self.mcp_open = false;
        }
        if token == self.token {
            if close_mcp {
                cx.notify();
            }
            return;
        }
        self.token = token;
        self.active = 0;
        if self.token.is_some()
            && !self.loading
            && self
                .loaded
                .is_none_or(|at| at.elapsed() > Duration::from_secs(30))
        {
            self.load(cx);
        }
        if self.delegate_stage.is_some() {
            let _ = self.delegate_presets_cached();
            let model_kind = self
                .delegate_stage
                .as_ref()
                .filter(|stage| stage.kind == DelegateStageKind::Model)
                .and_then(|stage| {
                    stage_provider_kind_and_model(stage, self.delegate_presets.as_deref())
                        .map(|(kind, _)| kind)
                });
            if let Some(kind) = model_kind {
                self.load_delegate_models(kind, cx);
            }
        }
        self.rank();
        cx.notify();
    }

    fn delegate_presets_cached(&mut self) -> Vec<monocode_core::presets::Preset> {
        if self.delegate_presets.is_none() {
            self.delegate_presets = Some(monocode_core::presets::load(std::path::Path::new(
                &self.cwd,
            )));
        }
        self.delegate_presets.clone().unwrap_or_default()
    }

    fn load_delegate_models(
        &mut self,
        kind: monocode_core::provider::Kind,
        cx: &mut Context<Self>,
    ) {
        let id = kind.id().to_string();
        if self.delegate_loading
            || self
                .delegate_models
                .as_ref()
                .is_some_and(|(have, _)| have == &id)
        {
            return;
        }
        self.delegate_loading = true;
        let generation = self.generation;
        let cancel = self.cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("Stopped".to_string());
                    }
                    monocode_core::catalog::models(kind)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.delegate_loading = false;
                if this.generation != generation {
                    return;
                }
                if let Ok(models) = result {
                    this.delegate_models = Some((id, models));
                }
                this.rank();
                cx.notify();
            });
        })
        .detach();
    }

    fn delegate_choices(&self, stage: &DelegateStage) -> Vec<Choice> {
        let query = stage.token.query.to_lowercase();
        let mut out = Vec::new();
        let mut push = |label: String, detail: String, insertion: String| {
            out.push(Choice {
                label,
                detail,
                insertion,
                builtin: None,
                mode: None,
                file: false,
                server: None,
            });
        };
        match stage.kind {
            DelegateStageKind::Provider => {
                for kind in monocode_core::provider::Kind::ALL {
                    if query.is_empty()
                        || kind.id().contains(&query)
                        || kind.label().to_lowercase().contains(&query)
                    {
                        push(
                            kind.label().to_string(),
                            format!("provider · {}", kind.id()),
                            format!("{} {}", stage.command, kind.id()),
                        );
                    }
                }
                let preset_query = query.trim_start_matches('@');
                if let Some(presets) = &self.delegate_presets {
                    for preset in presets {
                        if preset_query.is_empty()
                            || preset.name.to_lowercase().contains(preset_query)
                        {
                            push(
                                format!("@{}", preset.name),
                                format!(
                                    "preset · {} · {}",
                                    preset.provider,
                                    preset.model.as_deref().unwrap_or("preset model")
                                ),
                                format!("{} @{}", stage.command, preset.name),
                            );
                        }
                    }
                }
            }
            DelegateStageKind::Model => {
                let Some(first) = &stage.first_arg else {
                    return out;
                };
                let Some((kind, preset_model)) =
                    stage_provider_kind_and_model(stage, self.delegate_presets.as_deref())
                else {
                    return out;
                };
                if let Some(model) = &preset_model {
                    if query.is_empty() || model.to_lowercase().contains(&query) {
                        push(
                            model.clone(),
                            "preset model".to_string(),
                            format!("{} {} {}", stage.command, first, model),
                        );
                    }
                }
                if let Some((_, models)) = self
                    .delegate_models
                    .as_ref()
                    .filter(|(id, _)| id == kind.id())
                {
                    for model in models {
                        if query.is_empty()
                            || model.id.to_lowercase().contains(&query)
                            || model.name.to_lowercase().contains(&query)
                        {
                            push(
                                model.name.clone(),
                                if model.default {
                                    format!("{} · default", model.id)
                                } else {
                                    model.id.clone()
                                },
                                format!("{} {} {}", stage.command, first, model.id),
                            );
                        }
                    }
                }
            }
            DelegateStageKind::Mode => {
                let (Some(first), Some(model)) = (&stage.first_arg, &stage.model_arg) else {
                    return out;
                };
                for (mode, label, detail) in DELEGATE_MODES {
                    if query.is_empty() || mode.starts_with(&query) {
                        push(
                            label.to_string(),
                            detail.to_string(),
                            format!("{} {} {} {}", stage.command, first, model, mode),
                        );
                    }
                }
            }
        }
        out
    }

    fn load_native(&mut self, cx: &mut Context<Self>) {
        if self.native_loading
            || !matches!(
                self.provider,
                monocode_core::provider::Kind::Pi | monocode_core::provider::Kind::Omp
            )
        {
            return;
        }
        self.native_loading = true;
        let native_revision = self.native_revision;
        let provider = self.provider;
        let cwd = self.cwd.clone();
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let work = cx.background_executor().spawn(async move {
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped".into());
            }
            let Some(binary) = monocode_core::provider::resolve(provider) else {
                return Ok(Vec::new());
            };
            monocode_core::provider::discover_commands(
                monocode_core::provider::Request {
                    kind: provider,
                    binary,
                    cwd: cwd.into(),
                    prompt: String::new(),
                    provider_id: None,
                    model: None,
                    settings: Default::default(),
                },
                cancel,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation || this.provider != provider {
                    return;
                }
                this.native_loading = false;
                if this.native_revision != native_revision {
                    return;
                }
                match result {
                    Ok(commands) => this.set_native_commands(commands, cx),
                    Err(error) => {
                        this.error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.load_native(cx);
        let cancel = self.cancel.clone();
        let cwd = self.cwd.clone();
        let generation = self.generation;
        let skill_catalog = crate::settings::skill_catalog(cx, &self.project);
        let disabled_paths = skill_catalog.disabled_paths.clone();
        let skill_availability = skill_catalog.availability.clone();
        let provider = self.provider;
        let catalog_revision = monocode_core::provider::configuration_revision();
        self.catalog_revision = catalog_revision;
        self.disabled_paths = disabled_paths.clone();
        self.skill_availability = skill_availability.clone();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let sessions = store
                .as_ref()
                .and_then(|s| {
                    crate::runtime::locked(s)
                        .ok()
                        .and_then(|s| s.sessions().ok())
                })
                .unwrap_or_default();
            let notes = store
                .and_then(|s| {
                    crate::runtime::locked(&s)
                        .ok()
                        .and_then(|s| s.list_notes().ok())
                })
                .unwrap_or_default();
            let skills = skill_catalog.list_for(&cwd, Some(provider));
            let files =
                monocode_core::files::list_project_files_sync_cancellable(&cwd, Some(&cancel));
            let mcp = monocode_core::mcp::mcp_discover(cwd).unwrap_or_default();
            (skills, files, notes, mcp, sessions)
        });
        cx.spawn(async move |this, cx| {
            let (skills, files, notes, mcp, sessions) = work.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                this.loading = false;
                if catalog_revision != monocode_core::provider::configuration_revision()
                    || cx
                        .try_global::<crate::settings::Preferences>()
                        .is_some_and(|prefs| {
                            disabled_paths != prefs.disabled_skill_paths
                                || skill_availability != prefs.skill_availability
                        })
                {
                    this.loaded = None;
                    this.token = None;
                    this.sync(cx);
                    return;
                }
                this.loaded = Some(Instant::now());
                this.skills = skills;
                this.mcp = mcp;
                this.notes = notes;
                this.sessions = sessions;
                match files {
                    Ok(mut files) => {
                        let mut folders = std::collections::BTreeSet::new();
                        for file in &files {
                            let mut parent = std::path::Path::new(&file.relative).parent();
                            while let Some(path) = parent.filter(|p| !p.as_os_str().is_empty()) {
                                folders.insert(path.to_string_lossy().to_string());
                                parent = path.parent();
                            }
                        }
                        files.extend(folders.into_iter().map(|relative| {
                            ProjectFile {
                                name: format!(
                                    "{}/",
                                    std::path::Path::new(&relative)
                                        .file_name()
                                        .unwrap()
                                        .to_string_lossy()
                                ),
                                path: std::path::Path::new(&this.cwd)
                                    .join(&relative)
                                    .to_string_lossy()
                                    .to_string(),
                                relative: format!("{relative}/"),
                            }
                        }));
                        this.files = files;
                    }
                    Err(error) => this.error = Some(error),
                }
                this.short_mentions = catalog::short_mentions(&this.files);
                this.known = [
                    "/plan",
                    "/operator",
                    "/orchestrator",
                    "/compact",
                    "/retry",
                    "/goal",
                    "/mcp",
                    "/btw",
                    "/stage",
                    "/commit",
                    "/visualize",
                    "/export",
                    "/delegate",
                    "/captain",
                    "/add-tasks",
                    "/promote-queue",
                    "/add-agent",
                    "/review",
                    "/send-at",
                    "/send-list",
                    "/send-cancel",
                ]
                .map(str::to_owned)
                .into_iter()
                .chain(
                    this.native_commands
                        .iter()
                        .map(|c| format!("/{}", c.invocation)),
                )
                .chain(this.selected_mcp.iter().map(|(token, _)| token.clone()))
                .chain(this.skills.iter().map(|s| format!("/{}", s.name)))
                .chain(
                    this.files
                        .iter()
                        .map(|f| composer::mention_text(&f.relative)),
                )
                .chain(this.short_mentions.keys().cloned())
                .chain(this.sessions.iter().map(|s| format!("@session/{}", s.id)))
                .chain(this.notes.iter().map(|n| format!("@note/{}", n.slug)))
                .collect();
                this.highlight(cx);
                this.rank();
                cx.notify();
            });
        })
        .detach();
    }
    fn highlight(&self, cx: &mut Context<Self>) {
        let ranges = composer::highlight_ranges(&self.input.read(cx).content, &self.known);
        self.input
            .update(cx, |input, cx| input.highlight_composer_tokens(ranges, cx));
    }
    fn rank(&mut self) {
        self.choices.clear();
        let Some(token) = &self.token else {
            return;
        };
        if self.mcp_open {
            let mut servers = self.mcp.clone();
            servers.sort_by_key(|server| {
                (
                    server.provider != self.provider.id() || !server.enabled,
                    server.name.to_lowercase(),
                    server.provider.clone(),
                )
            });
            self.choices = servers
                .into_iter()
                .map(|server| Choice {
                    label: server.name.clone(),
                    detail: format!(
                        "{} · {} · {}",
                        server.provider,
                        server.scope,
                        if server.provider != self.provider.id() {
                            "Different provider"
                        } else if !server.enabled {
                            "Disabled in provider configuration"
                        } else {
                            "Configured for this provider"
                        }
                    ),
                    insertion: String::new(),
                    builtin: None,
                    mode: None,
                    file: false,
                    server: Some(server),
                })
                .collect();
        } else if let Some(stage) = &self.delegate_stage {
            let stage = stage.clone();
            self.choices = self.delegate_choices(&stage);
        } else {
            let sources = catalog::CompletionSources {
                provider: self.provider,
                skills: self.skills.clone(),
                native_commands: self.native_commands.clone(),
                notes: self.notes.clone(),
                sessions: self.sessions.clone(),
                files: self.files.clone(),
                short_mentions: self.short_mentions.clone(),
                phone: false,
            };
            self.choices = catalog::complete(token, &sources, usize::MAX)
                .into_iter()
                .map(|item| Choice {
                    label: item.label,
                    detail: item.detail,
                    insertion: item.insertion,
                    builtin: item.builtin,
                    mode: item.mode,
                    file: item.file,
                    server: None,
                })
                .collect();
        }
        self.active = self.active.min(self.choices.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.active, ScrollStrategy::Nearest);
    }
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.choices.is_empty() {
            self.active =
                (self.active as isize + delta).rem_euclid(self.choices.len() as isize) as usize;
            self.scroll
                .scroll_to_item(self.active / 2, ScrollStrategy::Nearest);
            cx.notify();
        }
    }
    fn pick(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.choices.get(ix).cloned() else {
            return;
        };
        let Some(token) = self.token.take() else {
            return;
        };
        // Validate against the live caret; an asynchronously loaded catalog must
        // never replace a stale range after a move or IME composition.
        let live = self.input.read(cx);
        let current_token = if self.delegate_stage.is_some() {
            let content = live.content.clone();
            let end = live
                .completion_token()
                .map(|token| token.range.end)
                .unwrap_or(content.len());
            delegate_stage_for(&content, end).map(|stage| stage.token)
        } else {
            live.completion_token()
        }
        .or_else(|| {
            self.mcp_open
                .then(|| composer::token_at(&live.content, live.content.trim_end().len()))
                .flatten()
        });
        if current_token.as_ref() != Some(&token) {
            self.mcp_open = false;
            return;
        }
        if choice.mode == Some("mcp") {
            self.token = Some(token);
            self.mcp_open = true;
            if !self.loading {
                self.load(cx);
            }
            self.rank();
            cx.notify();
            return;
        }
        let insertion = if let Some(server) = &choice.server {
            let base = format!("@mcp/{}", server.name);
            let mut token = base.clone();
            if self.selected_mcp.iter().any(|(known, _)| known == &token) {
                token = format!("@mcp/{}/{}", server.provider, server.name);
            }
            if self.selected_mcp.iter().any(|(known, _)| known == &token) {
                token = format!("@mcp/{}/{}/{}", server.provider, server.scope, server.name);
            }
            let disambiguated = token.clone();
            let mut suffix = 2;
            while self.selected_mcp.iter().any(|(known, _)| known == &token) {
                token = format!("{disambiguated}-{suffix}");
                suffix += 1;
            }
            self.selected_mcp.push((token.clone(), server.clone()));
            self.known.insert(token.clone());
            format!("{token} ")
        } else {
            match choice.mode {
                Some(mode) => format!("/{mode} "),
                None => format!("{} ", choice.insertion),
            }
        };
        self.mcp_open = false;
        self.delegate_stage = None;
        let mut range = token.range;
        if self.input.read(cx).content[range.end..].starts_with(' ') {
            range.end += 1;
        }
        self.input.update(cx, |input, cx| {
            input.replace_completion(range, &insertion, window, cx)
        });
        self.token = None;
        if let Some(mode) = choice.mode {
            cx.emit(ModePicked(mode));
        }
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }
    /// One completion as a small outline card (theme: hairline border,
    /// soft fill, accent border when active). Cards render two-abreast
    /// via `choice_pair_row` so the popup reads as a grid, not a list.
    fn choice_card(&self, ix: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let choice = &self.choices[ix];
        let (icon_path, icon_color) = choice.icon();
        let selected = ix == self.active;
        let border = if selected {
            gpui::Hsla {
                a: 0.55,
                ..accent_color()
            }
        } else {
            content(0.08)
        };
        div()
            .id(("completion-row", ix))
            .debug_selector(move || format!("completion-row-{ix}"))
            .role(Role::ListItem)
            .aria_label(choice.label.clone())
            .aria_selected(selected)
            .flex_1()
            .min_w_0()
            .h(px(64.))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(if selected {
                content(0.1)
            } else {
                content(0.04)
            })
            .cursor_pointer()
            .hover(|s| s.bg(content(0.08)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .rounded(px(6.))
                            .bg(content(0.05))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if choice.file {
                                crate::file_icons::file_type_icon(
                                    &choice.label,
                                    choice.detail.ends_with('/'),
                                    false,
                                    15.,
                                )
                            } else {
                                icon(icon_path, 15.)
                                    .text_color(icon_color)
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(choice.label.clone()),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child(choice.detail.clone()),
            )
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| this.pick(ix, window, cx)))
            .into_any_element()
    }

    /// One grid row: two cards side by side (second slot is a spacer on
    /// odd counts). Uniform-list rows stay virtualized; keyboard order
    /// remains the flat choice order (`step` scrolls to `active / 2`).
    fn choice_pair_row(&self, pair_ix: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let left = pair_ix * 2;
        let mut row = div().flex().gap_2().px_1().py_1().w_full();
        row = row.child(self.choice_card(left, cx));
        if left + 1 < self.choices.len() {
            row = row.child(self.choice_card(left + 1, cx));
        } else {
            row = row.child(div().flex_1());
        }
        row.into_any_element()
    }
}
impl Render for Completion {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.token.is_some() && self.input.focus_handle(cx).is_focused(window);
        let mut root = div()
            .debug_selector(|| "composer-text-field".into())
            .relative()
            .w_full()
            .child(self.anchor.layout_probe())
            .key_context(if open { "Completion" } else { "" })
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                if this.token.is_some() && !this.input.read(cx).is_composing() {
                    this.step(-1, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                if this.token.is_some() && !this.input.read(cx).is_composing() {
                    this.step(1, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, window, cx| {
                if this.token.is_some() && !this.input.read(cx).is_composing() {
                    if !this.choices.is_empty() {
                        this.pick(this.active, window, cx);
                    } else {
                        this.dismiss(cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &Accept, window, cx| {
                this.pick(this.active, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
                this.dismiss(cx);
                cx.stop_propagation();
            }))
            .child(self.input.clone());
        if open {
            let entity = cx.entity();
            let weak = cx.weak_entity();
            let title = if self.mcp_open {
                "MCP SERVERS"
            } else if self
                .token
                .as_ref()
                .is_some_and(|t| t.trigger == Trigger::Mention)
            {
                "FILES & NOTES"
            } else {
                "SKILLS & COMMANDS"
            };
            let anchor = if self.composer_anchor.get().is_some() {
                self.composer_anchor.clone()
            } else {
                self.anchor.clone()
            };
            let bounds = anchor.get().unwrap_or_default();
            let width = bounds
                .size
                .width
                .as_f32()
                .min((window.viewport_size().width.as_f32() - 16.).max(0.));
            let gap = 6.;
            // Measure from the conversation's top, rather than the window's,
            // so a centered composer's menu cannot cover the session tabs.
            let top = self.container_anchor.get().map_or(0., |b| b.top().as_f32());
            let max_height = (bounds.top().as_f32() - top - gap - 8.).clamp(0., 400.);
            let (anchor, side, width, max_height) = if self.inline_field {
                let caret = self.input.read(cx).cursor_anchor().unwrap_or(bounds);
                let above = (caret.top().as_f32() - gap - 8.).max(0.);
                let below =
                    (window.viewport_size().height.as_f32() - caret.bottom().as_f32() - gap - 8.)
                        .max(0.);
                let (y, side, room) = if below >= above {
                    (caret.bottom(), Side::Bottom, below)
                } else {
                    (caret.top(), Side::Top, above)
                };
                (
                    Anchor::Point(gpui::point(caret.left(), y)),
                    side,
                    width.min(400.),
                    room.min(400.),
                )
            } else {
                (Anchor::Slot(anchor), Side::Top, width, max_height)
            };
            root = root.child(
                popover("composer-completions", anchor)
                    .side(side)
                    .gap(gap)
                    .width(width)
                    .max_height(max_height)
                    .on_dismiss(move |_, cx| {
                        let _ = weak.update(cx, |this, cx| this.dismiss(cx));
                    })
                    .child(
                        div()
                            .id("composer-completion-list")
                            .debug_selector(|| "composer-completion-list".into())
                            .role(Role::ListBox)
                            .aria_label(title)
                            .p_2()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_2()
                                    .py_1()
                                    .text_size(px(10.))
                                    .text_color(content(0.4))
                                    .child(title),
                            )
                            .when(!self.choices.is_empty(), |d| {
                                d.child(
                                    uniform_list(
                                        "composer-completion-rows",
                                        self.choices.len().div_ceil(2),
                                        move |range, _, cx| {
                                            entity.update(cx, |this, cx| {
                                                range
                                                    .map(|ix| this.choice_pair_row(ix, cx))
                                                    .collect()
                                            })
                                        },
                                    )
                                    .with_sizing_behavior(ListSizingBehavior::Infer)
                                    .track_scroll(&self.scroll)
                                    .min_h_0()
                                    .max_h(px(320.))
                                    .pr_1(),
                                )
                            })
                            .when(self.choices.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_3()
                                        .text_size(px(12.))
                                        .text_color(content(0.45))
                                        .child(SharedString::from(if self.loading {
                                            "Loading…".to_owned()
                                        } else {
                                            self.error
                                                .clone()
                                                .unwrap_or_else(|| "No matches".into())
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .mt_1()
                                    .px_2()
                                    .pt_1p5()
                                    .pb_1()
                                    .border_t_1()
                                    .border_color(content(0.07))
                                    .text_size(px(10.))
                                    .text_color(content(0.35))
                                    .child("↑ ↓ navigate    ↵ / Tab select    Esc dismiss"),
                            ),
                    ),
            );
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        ScrollDelta, ScrollWheelEvent, TestAppContext, TouchPhase, VisualTestContext, WindowHandle,
        point,
    };
    fn window(cx: &mut TestAppContext) -> WindowHandle<Completion> {
        let window = cx.update(|cx| {
            input::bind(cx);
            bind(cx);
            crate::popover::bind(cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let input = cx.new(input::Input::new);
                    let mut completion = Completion::new(input, "/not-a-real-project".into(), cx);
                    completion.loaded = Some(Instant::now());
                    completion
                })
            })
            .unwrap()
        });
        window
            .update(cx, |v, w, cx| w.focus(&v.input.focus_handle(cx), cx))
            .unwrap();
        cx.run_until_parked();
        window
    }
    #[gpui::test]
    fn slash_picker_scrolls_to_and_inserts_skills_beyond_sixty(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, _, cx| {
                view.inline_field = true;
                view.skills = (0..80)
                    .map(|index| DiscoveredSkill {
                        name: format!("skill-{index:02}"),
                        description: "Example skill".into(),
                        path: format!("/skills/skill-{index:02}/SKILL.md"),
                        scope: monocode_core::skills::GLOBAL_SCOPE.into(),
                        source: "monocode".into(),
                    })
                    .collect();
                view.input
                    .update(cx, |input, cx| input.set_text("/".into(), cx));
            })
            .unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let (index, viewport) = window
            .update(visual, |view, _, _| {
                assert!(view.native_commands.is_empty());
                let last = view.choices.len() - 1;
                assert_eq!(view.choices[last].insertion, "/skill-79");
                (last, view.scroll.0.borrow().base_handle.bounds())
            })
            .unwrap();
        let last = format!("completion-row-{index}").leak();
        assert!(viewport.size.height > px(0.));
        assert!(visual.debug_bounds(last).is_none());
        visual.simulate_event(ScrollWheelEvent {
            position: viewport.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-6000.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
        });
        visual.run_until_parked();
        let row = visual.debug_bounds(last).expect("last skill is visible");
        visual.simulate_click(row.center(), Default::default());
        window
            .update(visual, |view, _, cx| {
                assert_eq!(view.input.read(cx).content.as_str(), "/skill-79 ");
            })
            .unwrap();
    }

    #[test]
    fn delegate_stage_detection_walks_provider_model_task() {
        let stage = delegate_stage_for("/delegate ", 10).expect("provider stage");
        assert_eq!(stage.kind, DelegateStageKind::Provider);
        assert_eq!(stage.token.query, "");
        let stage = delegate_stage_for("/delegate co", 12).expect("provider typing");
        assert_eq!(stage.kind, DelegateStageKind::Provider);
        assert_eq!(stage.token.query, "co");
        let stage = delegate_stage_for("/delegate codex ", 16).expect("model stage");
        assert_eq!(stage.kind, DelegateStageKind::Model);
        assert_eq!(stage.first_arg.as_deref(), Some("codex"));
        assert_eq!(stage.token.query, "");
        let stage =
            delegate_stage_for("/delegate @review-kiro gp", 25).expect("preset model stage");
        assert_eq!(stage.kind, DelegateStageKind::Model);
        assert_eq!(stage.first_arg.as_deref(), Some("@review-kiro"));
        assert_eq!(stage.token.query, "gp");
        // Past the model, /delegate offers the mode step while the next
        // word still looks like a mode prefix...
        let stage = delegate_stage_for("/delegate codex gpt-5 ", 22).expect("mode stage");
        assert_eq!(stage.kind, DelegateStageKind::Mode);
        assert_eq!(stage.model_arg.as_deref(), Some("gpt-5"));
        let stage = delegate_stage_for("/delegate codex gpt-5 sha", 25).expect("mode typing");
        assert_eq!(stage.kind, DelegateStageKind::Mode);
        assert_eq!(stage.token.query, "sha");
        // ...and the free-text task once the word is not a mode prefix.
        assert!(delegate_stage_for("/delegate codex gpt-5 do it", 27).is_none());
        assert!(delegate_stage_for("/delegate codex gpt-5 shared do it", 31).is_none());
        // /review skips the mode step entirely.
        assert!(delegate_stage_for("/review codex gpt-5 ", 20).is_none());
        // Not delegate/review commands.
        assert!(delegate_stage_for("/del", 4).is_none());
        assert!(delegate_stage_for("/other x", 8).is_none());
        assert!(delegate_stage_for("hello /delegate codex ", 22).is_none());
    }

    #[gpui::test]
    fn delegate_picker_walks_provider_then_model(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, window, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/delegate ".into(), cx));
                view.sync(cx);
                assert_eq!(
                    view.delegate_stage.as_ref().map(|stage| stage.kind.clone()),
                    Some(DelegateStageKind::Provider)
                );
                assert!(
                    view.choices.iter().any(|choice| choice.label == "Codex"),
                    "{:?}",
                    view.choices
                        .iter()
                        .map(|choice| choice.label.as_str())
                        .collect::<Vec<_>>()
                );
                assert!(
                    view.choices
                        .iter()
                        .any(|choice| choice.label.starts_with('@')),
                    "preset choices expected"
                );
                let codex = view
                    .choices
                    .iter()
                    .position(|choice| choice.insertion == "/delegate codex")
                    .expect("codex choice");
                view.pick(codex, window, cx);
                assert_eq!(view.input.read(cx).content, "/delegate codex ");
                // Seed the model cache the background load would fill.
                view.delegate_models = Some((
                    "codex".to_string(),
                    vec![monocode_core::catalog::Model {
                        id: "gpt-test".to_string(),
                        name: "GPT Test".to_string(),
                        alias_target: None,
                        efforts: Vec::new(),
                        default_effort: None,
                        fast: false,
                        thinking: false,
                        default: true,
                        tiers: Vec::new(),
                        controls: Vec::new(),
                        metadata: None,
                    }],
                ));
                view.sync(cx);
                assert_eq!(
                    view.delegate_stage.as_ref().map(|stage| stage.kind.clone()),
                    Some(DelegateStageKind::Model)
                );
                let model = view
                    .choices
                    .iter()
                    .position(|choice| choice.label == "GPT Test")
                    .expect("model choice");
                view.pick(model, window, cx);
                assert_eq!(view.input.read(cx).content, "/delegate codex gpt-test ");
                // Mode step: choices appear, picking Shared completes the prefix.
                view.sync(cx);
                assert_eq!(
                    view.delegate_stage.as_ref().map(|stage| stage.kind.clone()),
                    Some(DelegateStageKind::Mode)
                );
                let shared = view
                    .choices
                    .iter()
                    .position(|choice| choice.insertion == "/delegate codex gpt-test shared")
                    .expect("shared mode choice");
                view.pick(shared, window, cx);
                assert_eq!(
                    view.input.read(cx).content,
                    "/delegate codex gpt-test shared "
                );
                assert!(view.delegate_stage.is_none(), "task stage has no picker");
            })
            .unwrap();
    }

    #[gpui::test]
    fn session_picker_searches_titles_and_inserts_stable_ids(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, _, cx| {
                let store =
                    monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
                let mut session = store.create("codex", "/fixture").unwrap();
                session.title = "Database migration".into();
                view.sessions = vec![session.clone()];
                view.input.update(cx, |input, cx| {
                    input.set_text("@session/migration".into(), cx)
                });
                view.sync(cx);
                assert_eq!(view.choices.len(), 1);
                assert_eq!(view.choices[0].label, "Database migration");
                assert_eq!(
                    view.choices[0].insertion,
                    format!("@session/{}", session.id)
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn bare_slash_prioritizes_local_modes_and_typing_filters_skills(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, _, cx| {
                view.skills = ["zebra", "alpha"]
                    .into_iter()
                    .map(|name| DiscoveredSkill {
                        name: name.into(),
                        description: String::new(),
                        path: format!("/skills/{name}/SKILL.md"),
                        scope: "project".into(),
                        source: "codex".into(),
                    })
                    .collect();
                view.input
                    .update(cx, |input, cx| input.set_text("/".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let commands: Vec<_> = view.choices.iter().map(|c| c.insertion.as_str()).collect();
                assert_eq!(
                    commands,
                    [
                        "/draft",
                        "/orchestrator",
                        "/operator",
                        "/plan",
                        "/btw",
                        "/compact",
                        "/goal",
                        "/retry",
                        "/add-to-folder",
                        "/mcp",
                        "/stage",
                        "/commit",
                        "/visualize",
                        "/export",
                        "/delegate",
                        "/review",
                        "/add-tasks",
                        "/promote-queue",
                        "/add-agent",
                        "/captain",
                        "/send-at",
                        "/send-list",
                        "/send-cancel",
                        "/alpha",
                        "/zebra",
                    ]
                );
                view.input
                    .update(cx, |input, cx| input.set_text("/alpha".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.choices.len(), 1);
                assert_eq!(view.choices[0].insertion, "/alpha");
            })
            .unwrap();
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/o".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.choices[0].insertion, "/operator");
                assert_eq!(view.choices[1].insertion, "/orchestrator");
            })
            .unwrap();
    }
    #[gpui::test]
    fn a_users_skill_wins_over_the_git_command_of_its_name(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, _, cx| {
                assert!(!view.has_user_command("commit"));
                view.skills = vec![DiscoveredSkill {
                    name: "commit".into(),
                    description: "My own commit flow".into(),
                    path: "/skills/commit/SKILL.md".into(),
                    scope: "project".into(),
                    source: "claude".into(),
                }];
                assert!(view.has_user_command("Commit"));
                assert!(!view.has_user_command("stage"));
                view.input
                    .update(cx, |input, cx| input.set_text("/commit".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                let commit: Vec<_> = view
                    .choices
                    .iter()
                    .filter(|c| c.insertion == "/commit")
                    .map(|c| c.detail.as_str())
                    .collect();
                assert_eq!(commit, ["My own commit flow"]);
            })
            .unwrap();
    }
    #[gpui::test]
    fn slash_accept_keeps_input_focus_and_does_not_submit(cx: &mut TestAppContext) {
        let window = window(cx);
        let submitted = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = submitted.clone();
        let _submission = window
            .update(cx, |v, _, cx| {
                cx.subscribe(&v.input, move |_, _, _: &input::Submitted, _| {
                    count.set(count.get() + 1)
                })
            })
            .unwrap();
        window
            .update(cx, |v, _, cx| {
                v.input.update(cx, |i, cx| i.set_text("/pla".into(), cx))
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |v, w, cx| {
                assert_eq!(v.input.read(cx).content, "/plan ");
                assert!(v.token.is_none());
                assert!(v.input.focus_handle(cx).is_focused(w));
            })
            .unwrap();
        assert_eq!(submitted.get(), 0);
    }
    #[gpui::test]
    fn visualize_completion_inserts_a_command_without_selecting_a_mode(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/vis".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.choices[0].insertion, "/visualize");
                assert_eq!(view.choices[0].mode, None);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.input.read(cx).content, "/visualize ");
            })
            .unwrap();
    }
    #[gpui::test]
    fn compact_completion_inserts_a_local_command_without_mode_selection(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/comp".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.input.read(cx).content, "/compact ")
            })
            .unwrap();
    }
    #[gpui::test]
    fn mcp_selection_replaces_the_command_and_only_present_tags_add_context(
        cx: &mut TestAppContext,
    ) {
        let window = window(cx);
        window
            .update(cx, |view, window, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/mcp".into(), cx));
                view.loading = true;
                view.mcp = vec![monocode_core::mcp::McpConnection {
                    provider: "codex".into(),
                    name: "docs".into(),
                    scope: "project".into(),
                    config_path: "/repo/config.toml".into(),
                    transport: "stdio".into(),
                    enabled: true,
                }];
                view.open_mcp(cx);
                view.pick(0, window, cx);
                assert_eq!(view.input.read(cx).content, "@mcp/docs ");
                assert!(
                    view.prepare_prompt("Use @mcp/docs.")
                        .starts_with("MCP context: Use the configured server ")
                );
                assert_eq!(
                    view.prepare_prompt("Use @mcp/docs-extra"),
                    "Use @mcp/docs-extra"
                );
                assert_eq!(view.prepare_prompt("Ordinary request"), "Ordinary request");
                assert_eq!(view.prepare_prompt("> Use @mcp/docs"), "> Use @mcp/docs");
                assert_eq!(
                    view.prepare_prompt("Quote:\n  > @mcp/docs\nOrdinary request"),
                    "Quote:\n  > @mcp/docs\nOrdinary request"
                );
            })
            .unwrap();
    }
    #[gpui::test]
    fn ime_composition_does_not_open_a_picker_or_send(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let window = window(cx);
        window
            .update(cx, |v, w, cx| {
                v.input.update(cx, |i, cx| {
                    i.replace_and_mark_text_in_range(None, "/pla", None, w, cx)
                })
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |v, _, cx| {
                assert!(v.input.read(cx).is_composing());
                assert!(v.token.is_none());
                assert_eq!(v.input.read(cx).content, "/pla");
            })
            .unwrap();
    }
    #[gpui::test]
    fn mention_accept_replaces_only_the_caret_token_and_escape_dismisses(cx: &mut TestAppContext) {
        let window = window(cx);
        window
            .update(cx, |v, _, cx| {
                v.files = vec![ProjectFile {
                    name: "my file.rs".into(),
                    relative: "src/my file.rs".into(),
                    path: "/repo/src/my file.rs".into(),
                }];
                v.input.update(cx, |i, cx| {
                    i.set_text("Use @my trailing".into(), cx);
                    i.select_range(7..7, cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "tab");
        cx.run_until_parked();
        window
            .update(cx, |v, _, cx| {
                assert_eq!(v.input.read(cx).content, "Use @\"src/my file.rs\" trailing");
                v.input.update(cx, |i, cx| i.set_text("@my".into(), cx));
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "escape");
        cx.run_until_parked();
        window
            .update(cx, |v, _, cx| {
                assert_eq!(v.input.read(cx).content, "@my");
                assert!(v.token.is_none());
            })
            .unwrap();
    }
    #[gpui::test]
    fn unique_file_names_insert_short_and_expand_on_send(cx: &mut TestAppContext) {
        let window = window(cx);
        let file = |relative: &str| ProjectFile {
            name: relative.rsplit('/').next().unwrap().into(),
            relative: relative.into(),
            path: format!("/repo/{relative}"),
        };
        window
            .update(cx, |v, _, cx| {
                v.files = vec![
                    file("app/apps/README.md"),
                    file("src/mod.rs"),
                    file("lib/mod.rs"),
                ];
                v.short_mentions = catalog::short_mentions(&v.files);
                v.input.update(cx, |i, cx| {
                    i.set_text("@READ".into(), cx);
                    i.select_range(5..5, cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "tab");
        cx.run_until_parked();
        window
            .update(cx, |v, _, cx| {
                assert_eq!(v.input.read(cx).content.trim_end(), "@README.md");
                assert_eq!(v.mention_label(&v.files[1]), "@src/mod.rs");
                assert_eq!(
                    v.expand_mentions("see @README.md and @src/mod.rs\n> @README.md"),
                    "see @app/apps/README.md and @src/mod.rs\n> @README.md"
                );
            })
            .unwrap();
    }
}
