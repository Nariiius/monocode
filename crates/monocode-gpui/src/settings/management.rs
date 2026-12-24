//! React Settings forms and their asynchronous actions.
use super::widgets::{note, secondary_button};
use super::*;
use monocode_core::provider::Kind;

#[derive(Clone)]
pub(super) enum Target {
    Cli(Kind),
    Mcp,
    EditFile(std::path::PathBuf),
    HermesConfig(std::path::PathBuf),
    Skill(Option<std::path::PathBuf>),
    Worktree,
    DeleteTree(data::Tree),
    ResetMono(super::MonoSetting),
}
pub(super) struct Editor {
    pub target: Target,
    pub name: Entity<Input>,
    pub body: Entity<Input>,
    pub provider: String,
    pub scope: String,
    pub base: String,
    pub existing: bool,
    pub delete_sessions: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub editing: bool,
    pub skill_availability: monocode_core::skills::Availability,
    pub inspection: Option<monocode_core::cli::Inspection>,
    file_snapshot: Option<(std::path::PathBuf, Option<String>)>,
    previous: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}
impl SettingsView {
    pub(super) fn open_management(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.management.as_ref().is_some_and(|e| e.busy) {
            return;
        }
        self.management_generation += 1;
        let (label, placeholder) = match target {
            Target::Cli(_) => ("CLI path", "Auto-detected path"),
            Target::Mcp => ("Name (optional with mcpServers)", "my-server"),
            Target::Skill(_) => ("Skill name", "skill-name"),
            _ => ("New branch name", "feature/my-task"),
        };
        let name = cx.new(|cx| {
            let mut input = Input::field(label, placeholder, content(0.35), cx);
            input.set_font_size(12.);
            input
        });
        if let Target::Cli(kind) = target {
            name.update(cx, |input, cx| {
                input.set_text(
                    self.prefs
                        .binary_paths
                        .get(kind.id())
                        .cloned()
                        .unwrap_or_default(),
                    cx,
                )
            });
        }
        if matches!(target, Target::Skill(_)) {
            self.skill_availability_editor = None;
            name.update(cx, |input, cx| {
                input.set_font_size(13.);
                input.set_text(monocode_core::skills::slug_name(&self.skill_query), cx);
            });
        }
        let file = match &target {
            Target::EditFile(path) | Target::HermesConfig(path) => Some(path.clone()),
            _ => None,
        };
        let body=cx.new(|cx|Input::multiline_field("JSON configuration", "{\"mcpServers\":{\"my-server\":{\"command\":\"npx\",\"args\":[\"-y\",\"example-mcp\"]}}}",cx));
        let subscriptions = vec![
            cx.subscribe(&name, |_, _, _: &input::Changed, cx| cx.notify()),
            cx.subscribe(&body, |_, _, _: &input::Changed, cx| cx.notify()),
            cx.subscribe(&name, |this, _, _: &input::Submitted, cx| {
                this.submit_management(cx)
            }),
        ];
        let previous = window.focused(cx);
        if matches!(
            target,
            Target::Cli(_) | Target::DeleteTree(_) | Target::ResetMono(_)
        ) {
            window.focus(&self.focus, cx);
        } else if file.is_some() {
            window.focus(&body.read(cx).focus_handle(cx), cx);
        } else {
            window.focus(&name.read(cx).focus_handle(cx), cx);
        }
        let provider = if !monocode_core::mcp::ADD_PROVIDERS
            .iter()
            .any(|(id, _)| *id == self.mcp_filter)
        {
            "claude".into()
        } else {
            self.mcp_filter.clone()
        };
        let scope = if matches!(provider.as_str(), "claude_desktop" | "codex") {
            "user"
        } else if matches!(provider.as_str(), "claude" | "devin") {
            "local"
        } else {
            "project"
        }
        .into();
        self.management = Some(Editor {
            target: target.clone(),
            name,
            body,
            provider,
            scope,
            base: "HEAD".into(),
            existing: false,
            delete_sessions: false,
            busy: file.is_some(),
            error: None,
            editing: false,
            skill_availability: Default::default(),
            inspection: None,
            file_snapshot: None,
            previous,
            _subscriptions: subscriptions,
        });
        if let Target::Cli(kind) = target {
            self.inspect_cli(kind, false, cx);
        }
        if let Some(path) = file {
            use std::io::Read;
            let can_create = matches!(target, Target::HermesConfig(_));
            let generation = self.management_generation;
            let work = cx.background_executor().spawn(async move {
                let read = || -> std::io::Result<_> {
                    let path = path.canonicalize()?;
                    let file = std::fs::File::open(&path)?;
                    let mut text = String::new();
                    file.take(2 * 1024 * 1024 + 1).read_to_string(&mut text)?;
                    Ok((path, Some(text)))
                };
                match read() {
                    Ok((_, Some(text))) if text.len() > 2 * 1024 * 1024 => {
                        Err("This file is too large to edit in Settings.".into())
                    }
                    Err(error)
                        if can_create
                            && error.kind() == std::io::ErrorKind::NotFound
                            && path.symlink_metadata().is_err() =>
                    {
                        Ok((path, None))
                    }
                    result => result.map_err(|error| error.to_string()),
                }
            });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    if this.management_generation != generation {
                        return;
                    }
                    if let Some(editor) = &mut this.management {
                        editor.busy = false;
                        match result {
                            Ok((path, text)) => {
                                editor.body.update(cx, |input, cx| {
                                    input.set_text(
                                        text.clone().unwrap_or_else(|| "mcp_servers: {}\n".into()),
                                        cx,
                                    )
                                });
                                editor.file_snapshot = Some((path, text));
                            }
                            Err(error) => editor.error = Some(error),
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }
    pub(super) fn close_management(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.management.as_ref().is_some_and(|e| e.busy) {
            return;
        }
        self.management_generation += 1;
        if let Some(focus) = self.management.take().and_then(|e| e.previous) {
            window.focus(&focus, cx);
        }
        self.select_open = None;
        cx.notify();
    }
    fn inspect_cli(&mut self, kind: Kind, save: bool, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.management else {
            return;
        };
        let draft = editor.name.read(cx).content.trim().to_owned();
        editor.busy = true;
        editor.error = None;
        let generation = self.management_generation;
        let work = cx
            .background_executor()
            .spawn(async move { monocode_core::cli::inspect(kind, Some(&draft)) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.management_generation != generation {
                    return;
                }
                if let Some(editor) = &mut this.management {
                    editor.busy = false;
                    match result {
                        Ok(inspection) => {
                            editor.inspection = Some(inspection);
                            if save {
                                let value = editor.name.read(cx).content.trim().to_owned();
                                this.update(cx, |p| {
                                    if value.is_empty() {
                                        p.binary_paths.remove(kind.id());
                                    } else {
                                        p.binary_paths.insert(kind.id().into(), value);
                                    }
                                });
                                this.management = None;
                            }
                        }
                        Err(e) => editor.error = Some(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn management_finished(
        &mut self,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &mut self.management {
            editor.busy = false;
            match result {
                Ok(()) => {
                    if let Some(editor) = &self.management
                        && let Target::DeleteTree(tree) = &editor.target
                        && monocode_core::files::is_equal_or_inside(
                            &self.selected_project,
                            &tree.tree.path,
                        )
                    {
                        self.selected_project = self.discovery.worktrees.main.clone();
                    }
                    let edited_skill = self.management.as_ref().and_then(|editor| {
                        if let Target::EditFile(path) = &editor.target
                            && self.skill_preview.as_ref() == Some(path)
                        {
                            return Some(path.clone());
                        }
                        None
                    });
                    self.management = None;
                    if let Some(path) = edited_skill {
                        self.preview_skill(path, cx);
                    }
                    self.refresh(cx);
                }
                Err(e) => editor.error = Some(e),
            }
        }
        cx.notify();
    }
    pub(super) fn submit_management(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.management else {
            return;
        };
        if editor.busy {
            return;
        }
        if let Target::Cli(kind) = editor.target {
            self.inspect_cli(kind, true, cx);
            return;
        }
        let name = editor.name.read(cx).content.trim().to_owned();
        let body = editor.body.read(cx).content.to_string();
        let cwd = self.selected_project.clone();
        let target = editor.target.clone();
        let provider = editor.provider.clone();
        let scope = editor.scope.clone();
        let base = editor.base.clone();
        let existing = editor.existing;
        let snapshot = editor.file_snapshot.clone();
        if matches!(target, Target::EditFile(_) | Target::HermesConfig(_)) && snapshot.is_none() {
            return;
        }
        if matches!(target, Target::Worktree | Target::Skill(None)) && name.is_empty() {
            return;
        }
        let skill_availability = editor.skill_availability.clone();
        if matches!(target, Target::Skill(_)) && !skill_availability.valid() {
            return;
        }
        editor.busy = true;
        editor.error = None;
        if let Target::ResetMono(mono) = target {
            cx.emit(SettingsEvent::ResetMono(mono.id));
            cx.notify();
            return;
        }
        if let Target::DeleteTree(tree) = target {
            cx.emit(SettingsEvent::RemoveWorktree {
                cwd,
                path: tree.tree.path,
                delete_sessions: editor.delete_sessions,
            });
            cx.notify();
            return;
        }
        let generation = self.management_generation;
        let profile = if matches!(target, Target::Mcp) {
            Kind::parse(&provider)
                .map(|kind| self.provider_profile(kind, cx))
                .unwrap_or_default()
        } else {
            Default::default()
        };
        let work = cx.background_executor().spawn(async move {
            let changed_provider_config = matches!(
                target,
                Target::Mcp | Target::Skill(_) | Target::EditFile(_) | Target::HermesConfig(_)
            );
            let mut skill_path = None;
            let result = match target {
                Target::Mcp => {
                    monocode_core::mcp::mcp_add(cwd, provider, scope, name, body, &profile)
                }
                Target::EditFile(path) | Target::HermesConfig(path) => {
                    let (resolved, original) = snapshot.ok_or("File was not loaded")?;
                    if original.is_some() && path.canonicalize().ok().as_ref() != Some(&resolved) {
                        return Err("The file moved on disk. Reopen it before saving.".into());
                    }
                    monocode_core::mcp::save_file_edit(&resolved, original.as_deref(), body)
                }
                Target::Skill(source) => {
                    let root = super::global_skills_root();
                    match source {
                        Some(source) => monocode_core::skills::import_library_skill(
                            &root,
                            &source,
                            &skill_availability,
                        ),
                        None => monocode_core::skills::create_library_skill(
                            &root,
                            &name,
                            &skill_availability,
                        ),
                    }
                    .map(|path| skill_path = Some(path))
                }
                Target::Worktree => monocode_core::git::create_project_worktree(
                    std::path::Path::new(&cwd),
                    &name,
                    Some(&base),
                    existing,
                )
                .map(|_| ()),
                _ => Ok(()),
            };
            if result.is_ok() && changed_provider_config {
                monocode_core::provider::configuration_changed();
            }
            result.map(|_| skill_path)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.management_generation == generation {
                    let result = result.map(|path| {
                        if let Some(path) = path {
                            this.preview_skill(path, cx);
                        }
                    });
                    this.management_finished(result, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn management_form(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(e) = &self.management else {
            return div().into_any_element();
        };
        let target = e.target.clone();
        let name = e.name.clone();
        let body = e.body.clone();
        let busy = e.busy;
        let file_loaded = e.file_snapshot.is_some();
        name.update(cx, |input, _| input.set_read_only(busy));
        body.update(cx, |input, _| input.set_read_only(busy));
        let error = e.error.clone();
        let provider = e.provider.clone();
        let scope = e.scope.clone();
        let existing = e.existing;
        let base = e.base.clone();
        let deleting = e.delete_sessions;
        let editing = e.editing;
        let inspection = e.inspection.clone();
        let mut rows = Vec::new();
        match &target {
            Target::EditFile(path) | Target::HermesConfig(path) => {
                rows.push(note(path.display().to_string()));
                if file_loaded {
                    rows.push(form_field("File contents", body, 140.));
                } else if busy {
                    rows.push(note("Reading file…"));
                }
            }
            Target::ResetMono(mono) => {
                let default = monocode_core::mono::Mono {
                    name: String::new(),
                    mascot: mono.mascot.clone(),
                    ..Default::default()
                }
                .label();
                rows.push(note(format!("Its soul goes back to the default and its name to {default}. Changes to its soul can't be recovered.")));
                rows.push(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child("Its conversation, projects, memory and habits will be kept.")
                        .into_any_element(),
                );
            }
            Target::Cli(kind) => {
                let overridden = self.prefs.binary_paths.contains_key(kind.id());
                let pending = monocode_core::cli::configured(*kind)
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    != self.prefs.binary_paths.get(kind.id()).cloned();
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .text_size(px(12.))
                        .child(format!("{} CLI", kind.label()))
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(content(0.5))
                                .child(format!(
                                    "Global path · {}",
                                    if error.is_some() {
                                        "Needs attention"
                                    } else if pending {
                                        "Restart required"
                                    } else if overridden {
                                        "Configured"
                                    } else {
                                        "Auto-detected"
                                    }
                                )),
                        )
                        .into_any_element(),
                );
                if editing {
                    rows.push(form_field("CLI path", name, 32.));
                    rows.push(note("Enter the absolute path to the CLI executable. Changes apply after restarting MonoCode."));
                } else {
                    rows.push(
                        div()
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(content(0.1))
                            .bg(content(0.03))
                            .text_size(px(10.))
                            .child(
                                div().font_family(crate::fonts::mono()).child(
                                    inspection
                                        .as_ref()
                                        .map(|i| i.path.display().to_string())
                                        .unwrap_or_else(|| {
                                            if busy {
                                                "Checking the selected CLI…".into()
                                            } else {
                                                "CLI could not be resolved".into()
                                            }
                                        }),
                                ),
                            )
                            .child(div().mt_1().text_color(content(0.4)).child(
                                inspection.map(|i| i.version).unwrap_or_else(|| {
                                    if busy {
                                        "Checking version…".into()
                                    } else {
                                        "Retry to check this CLI".into()
                                    }
                                }),
                            ))
                            .into_any_element(),
                    );
                }
            }
            Target::Mcp => {
                let available = self.scroll.bounds().size.width.as_f32();
                let column = ((if available > 0. {
                    available.min(560.)
                } else {
                    560.
                }) - 46.)
                    / 2.;
                rows.push(note(
                    "Paste a server configuration and choose where to add it.",
                ));
                rows.push(
                    div()
                        .flex()
                        .gap_3()
                        .child(labeled_control(
                            "Provider",
                            self.select(
                                "mcp-provider",
                                "Provider",
                                &provider,
                                monocode_core::mcp::ADD_PROVIDERS
                                    .iter()
                                    .copied()
                                    .map(|(id, label)| (id.into(), label.into(), None))
                                    .collect(),
                                Some(column),
                                cx,
                                |this, v, cx| {
                                    if let Some(e) = &mut this.management {
                                        e.provider = v;
                                        e.scope = match e.provider.as_str() {
                                            "claude" | "devin" => "local",
                                            "codex" | "claude_desktop" => "user",
                                            _ => "project",
                                        }
                                        .into();
                                    }
                                    cx.notify();
                                },
                            ),
                        ))
                        .child(labeled_control(
                            "Scope",
                            self.select(
                                "mcp-scope",
                                "Scope",
                                &scope,
                                monocode_core::mcp::add_scopes(&provider)
                                    .iter()
                                    .map(|s| {
                                        (
                                            s.to_string(),
                                            SharedString::from(match *s {
                                                "local" => "Local",
                                                "project" => "Project",
                                                _ => "User",
                                            }),
                                            None,
                                        )
                                    })
                                    .collect(),
                                Some(column),
                                cx,
                                |this, v, cx| {
                                    if let Some(e) = &mut this.management {
                                        e.scope = v;
                                    }
                                    cx.notify();
                                },
                            ),
                        ))
                        .into_any_element(),
                );
                rows.push(form_field("Name (optional with mcpServers)", name, 32.));
                rows.push(form_field("JSON configuration", body, 140.));
                rows.push(note("Paste one entry from an mcpServers block, or a single server object with a name above."));
            }
            Target::Skill(_) => {}
            Target::Worktree => {
                rows.push(note(format!("An independent working copy of {}. Existing uncommitted changes stay in their current working copy.",self.selected_project)));
                rows.push(self.select(
                    "worktree-type",
                    "Branch type",
                    if existing { "existing" } else { "new" },
                    vec![
                        ("new".into(), "Create a new branch".into(), None),
                        (
                            "existing".into(),
                            "Use an existing local branch".into(),
                            None,
                        ),
                    ],
                    None,
                    cx,
                    |this, v, cx| {
                        if let Some(e) = &mut this.management {
                            e.existing = v == "existing";
                            e.name.update(cx, |i, cx| i.set_text(String::new(), cx));
                        }
                        cx.notify();
                    },
                ));
                if existing {
                    let selected = name.read(cx).content.to_string();
                    rows.push(
                        self.select(
                            "worktree-branch",
                            "Existing branch",
                            &selected,
                            self.discovery
                                .worktrees
                                .branches
                                .iter()
                                .filter(|b| b.remote.is_none())
                                .map(|b| (b.name.clone(), b.name.clone().into(), None))
                                .collect(),
                            None,
                            cx,
                            |this, v, cx| {
                                if let Some(e) = &mut this.management {
                                    e.name.update(cx, |i, cx| i.set_text(v, cx));
                                }
                                cx.notify();
                            },
                        ),
                    );
                } else {
                    rows.push(form_field("New branch name", name, 36.));
                    let mut options = vec![("HEAD".into(), "Current commit".into(), None)];
                    options.extend(self.discovery.worktrees.branches.iter().map(|b| {
                        let label = b
                            .remote
                            .as_ref()
                            .map(|r| format!("{r}/{}", b.name))
                            .unwrap_or_else(|| b.name.clone());
                        (label.clone(), label.into(), None)
                    }));
                    rows.push(self.select(
                        "worktree-base",
                        "Start from",
                        &base,
                        options,
                        None,
                        cx,
                        |this, v, cx| {
                            if let Some(e) = &mut this.management {
                                e.base = v;
                            }
                            cx.notify();
                        },
                    ));
                }
                rows.push(note(format!(
                    "Created in {}",
                    self.discovery.worktrees.default_root.display()
                )));
            }
            Target::DeleteTree(tree) => {
                let count = self
                    .ctx
                    .sessions
                    .iter()
                    .filter(|(_, p, _)| {
                        monocode_core::files::is_equal_or_inside(p, &tree.tree.path)
                    })
                    .count();
                rows.push(note(
                    "This permanently deletes the working copy and everything inside it.",
                ));
                let mut consequences = div()
                    .rounded_lg()
                    .border_1()
                    .border_color(content(0.1))
                    .bg(content(0.05))
                    .p_3()
                    .text_size(px(12.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(tree.tree.path.clone());
                if count > 0 {
                    consequences = consequences.child(format!(
                        "{count} sessions using this worktree are {}",
                        if deleting {
                            "permanently deleted."
                        } else {
                            "kept. Select a branch or worktree to continue them."
                        }
                    ));
                }
                if tree.dirty != Some(false) {
                    consequences = consequences.child(
                        div()
                            .text_color(gpui::rgb(0xfbbf24))
                            .child("All uncommitted and untracked changes here are discarded."),
                    );
                }
                consequences = consequences.child(format!(
                    "The {} branch and its commits are kept.",
                    tree.tree.branch.as_deref().unwrap_or("worktree")
                ));
                if tree.unpushed > 0 {
                    consequences = consequences.child(format!(
                        "{} unpublished commits stay on the branch.",
                        tree.unpushed
                    ));
                }
                rows.push(consequences.into_any_element());
                if count > 0 {
                    rows.push(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .p_3()
                            .rounded_lg()
                            .border_1()
                            .border_color(content(0.1))
                            .text_size(px(12.5))
                            .child("Also delete associated sessions")
                            .child(self.toggle(
                                "delete-worktree-sessions",
                                "Also delete associated sessions",
                                deleting,
                                busy,
                                cx,
                                |this, on, cx| {
                                    if let Some(e) = &mut this.management {
                                        e.delete_sessions = on;
                                    }
                                    cx.notify();
                                },
                            ))
                            .into_any_element(),
                    );
                }
            }
        }
        if let Some(error) = error {
            rows.push(
                div()
                    .id("management-error")
                    .role(Role::Alert)
                    .text_size(px(11.))
                    .text_color(gpui::rgb(0xf87171))
                    .child(error)
                    .into_any_element(),
            );
        }
        let mut actions = div().flex().items_center().justify_end().gap_2();
        if let Target::Cli(kind) = target {
            if !editing {
                if self.management.as_ref().is_some_and(|e| e.error.is_some()) {
                    actions =
                        actions.child(
                            secondary_button("retry-cli", "Retry CLI inspection", false, busy)
                                .child("Retry")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.inspect_cli(kind, false, cx)
                                })),
                        );
                }
                let path = self
                    .management
                    .as_ref()
                    .and_then(|e| e.inspection.as_ref())
                    .map(|i| i.path.clone());
                actions = actions
                    .child(
                        secondary_button("reveal-cli", "Open CLI location", false, path.is_none())
                            .child("Open location")
                            .on_click(move |_, _, cx| {
                                if let Some(path) = &path {
                                    cx.reveal_path(path);
                                }
                            }),
                    )
                    .child(
                        secondary_button("edit-cli", "Edit CLI path", false, busy)
                            .child("Edit path")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(e) = &mut this.management {
                                    e.editing = true;
                                    window.focus(&e.name.read(cx).focus_handle(cx), cx);
                                }
                                cx.notify();
                            })),
                    );
                rows.push(actions.into_any_element());
                return div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(rows)
                    .into_any_element();
            } else if self.prefs.binary_paths.contains_key(kind.id()) {
                actions = actions.child(
                    secondary_button("auto-cli", "Use auto-detected path", false, busy)
                        .child("Use auto-detected path")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(e) = &mut this.management {
                                e.name.update(cx, |i, cx| i.set_text(String::new(), cx));
                            }
                            this.inspect_cli(kind, true, cx);
                        })),
                );
            }
        }
        let label = match target {
            Target::Cli(_) => "Save path",
            Target::EditFile(_) | Target::HermesConfig(_) => {
                if busy {
                    "Working…"
                } else {
                    "Save file"
                }
            }
            Target::Mcp => {
                if busy {
                    "Adding…"
                } else {
                    "Add server"
                }
            }
            Target::Skill(_) => {
                if busy {
                    "Creating…"
                } else {
                    "Create skill"
                }
            }
            Target::Worktree => "Create worktree",
            Target::ResetMono(_) => {
                if busy {
                    "Resetting…"
                } else {
                    "Reset Mono"
                }
            }
            Target::DeleteTree(_) => {
                if deleting {
                    "Delete worktree and sessions"
                } else {
                    "Delete worktree"
                }
            }
        };
        actions = actions
            .child(
                crate::modal::disabled(
                    crate::modal::ghost_button("cancel-management", "Cancel"),
                    busy,
                )
                .on_click(cx.listener(|this, _, window, cx| this.close_management(window, cx))),
            )
            .child(
                crate::modal::disabled(
                    if matches!(target, Target::DeleteTree(_) | Target::ResetMono(_)) {
                        crate::modal::danger_button("submit-management", label)
                    } else {
                        crate::modal::primary_button("submit-management", label)
                    },
                    busy || matches!(target, Target::EditFile(_) | Target::HermesConfig(_))
                        && !file_loaded,
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit_management(cx))),
            );
        rows.push(actions.into_any_element());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(rows)
            .into_any_element()
    }
    pub(super) fn management_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.management.as_ref()?.target.clone();
        if matches!(target, Target::Skill(_)) {
            return None;
        }
        let title = match target {
            Target::Cli(kind) => format!("{} CLI details", kind.label()),
            Target::Mcp => "Add MCP server".into(),
            Target::EditFile(_) | Target::HermesConfig(_) => "Edit file".into(),
            Target::Worktree => "Create worktree".into(),
            Target::DeleteTree(_) => "Delete worktree?".into(),
            Target::ResetMono(ref mono) => format!("Reset {} to its defaults?", mono.name),
            _ => String::new(),
        };
        let form = self.management_form(cx);
        if let Target::Cli(kind) = target {
            let slot = self
                .binary_anchors
                .borrow()
                .get(&kind)
                .cloned()
                .unwrap_or_default();
            return Some(
                popover("cli-details", Anchor::Slot(slot))
                    .side(Side::Bottom)
                    .align(Align::Start)
                    .width(440.)
                    .on_dismiss({
                        let weak = cx.weak_entity();
                        move |window, cx| {
                            let _ = weak.update(cx, |this, cx| this.close_management(window, cx));
                        }
                    })
                    .child(div().p_3().child(form))
                    .into_any_element(),
            );
        }
        let overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .child(crate::modal::scrim("settings-management-scrim"))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("settings-management-dialog")
                    .debug_selector(|| "settings-management-dialog".into())
                    .role(Role::Dialog)
                    .aria_label(title.clone())
                    .w(px(
                        if matches!(
                            target,
                            Target::Mcp | Target::EditFile(_) | Target::HermesConfig(_)
                        ) {
                            560.
                        } else {
                            448.
                        },
                    ))
                    .max_w_full()
                    .relative()
                    .rounded(px(crate::modal::RADIUS))
                    .border_1()
                    .border_color(content(crate::modal::BORDER))
                    .child(crate::modal::surface(crate::modal::RADIUS - 1.))
                    .child(
                        div()
                            .p_4()
                            .border_b_1()
                            .border_color(content(0.1))
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(title)
                            .child(
                                secondary_button(
                                    "close-management",
                                    "Close dialog",
                                    false,
                                    self.management.as_ref().is_some_and(|e| e.busy),
                                )
                                .border_0()
                                .size_6()
                                .p_0()
                                .justify_center()
                                .child(icon("x", 14.))
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.close_management(window, cx),
                                )),
                            ),
                    )
                    .child(div().p_4().child(form)),
            );
        Some(crate::modal::window_overlay(window, overlay).into_any_element())
    }
}
fn form_field(label: &str, input: Entity<Input>, height: f32) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(content(0.65))
        .child(label.to_owned())
        .child(
            div()
                .h(px(height))
                .px(px(10.))
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(content(0.1))
                .bg(content(0.04))
                .when(label == "JSON configuration", |d| {
                    d.font_family(crate::fonts::mono())
                })
                .child(input),
        )
        .into_any_element()
}

fn labeled_control(label: &str, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_size(px(12.))
        .text_color(content(0.65))
        .child(label.to_owned())
        .child(control)
        .into_any_element()
}
