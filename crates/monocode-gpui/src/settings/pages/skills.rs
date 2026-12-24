use crate::{
    settings::{
        SettingsView,
        management::Target,
        skill_availability::AvailabilityEditor,
        widgets::{icon_action, note, page_header, primary_button, secondary_button},
    },
    theme::*,
};
use gpui::{
    AnyElement, ClipboardItem, Context, Focusable, PathPromptOptions, Role, SharedString, div,
    prelude::*, px,
};
use monocode_core::skills::GLOBAL_SCOPE;
use std::path::PathBuf;

impl SettingsView {
    fn choose_skill_folder(&mut self, cx: &mut Context<Self>) {
        if self.skill_installing || self.management.as_ref().is_some_and(|editor| editor.busy) {
            return;
        }
        self.skill_installing = true;
        self.skill_install_error = None;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a skill folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = prompt.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.skill_installing = false;
                if this.section == crate::settings::Section::Skills {
                    match chosen {
                        Ok(Ok(Some(paths))) => {
                            if let Some(path) = paths.into_iter().next() {
                                this.open_management(Target::Skill(Some(path)), window, cx);
                            }
                        }
                        Ok(Err(error)) => this.skill_install_error = Some(error.to_string()),
                        _ => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn skill_create_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.management.as_ref().expect("open skill form");
        let Target::Skill(source) = &editor.target else {
            unreachable!("skill form requires a skill target");
        };
        let name = editor.name.clone();
        let busy = editor.busy;
        let raw = name.read(cx).content.to_string();
        let valid_name = source.is_some()
            || monocode_core::skills::is_valid_skill_name(&monocode_core::skills::slug_name(&raw));
        let valid = valid_name && editor.skill_availability.valid();
        let submit = if busy {
            "Saving…"
        } else if source.is_some() {
            "Import skill"
        } else {
            "Create skill"
        };
        name.update(cx, |input, _| input.set_read_only(busy));
        div()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(13.)).child(if source.is_some() {
                "Import skill"
            } else {
                "New skill"
            }))
            .when_some(source.as_ref(), |d, path| {
                d.child(note(path.display().to_string()))
            })
            .when(source.is_none(), |d| {
                d.child(
                    div()
                        .px_2()
                        .py(px(6.))
                        .rounded_md()
                        .bg(content(0.1))
                        .child(name),
                )
            })
            .child(self.skill_scope_fields(
                &editor.skill_availability,
                false,
                busy,
                |this| {
                    this.management
                        .as_mut()
                        .map(|editor| &mut editor.skill_availability)
                },
                cx,
            ))
            .when_some(editor.error.clone(), |d, error| d.child(note(error)))
            .when(!raw.trim().is_empty() && !valid_name, |d| {
                d.child(note(
                    "Use a name with up to 64 lowercase letters, numbers, or hyphens.",
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(
                        secondary_button("cancel-skill", "Cancel", false, busy)
                            .child("Cancel")
                            .when(!busy, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.close_management(window, cx)
                                }))
                            }),
                    )
                    .child(
                        primary_button("create-skill", submit, busy || !valid)
                            .child(submit)
                            .when(!busy && valid, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| this.submit_management(cx)))
                            }),
                    ),
            )
            .into_any_element()
    }

    pub(in crate::settings) fn preview_skill(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.skill_availability_editor = None;
        self.skill_preview = Some(path.clone());
        self.skill_preview_text = None;
        self.skill_documents.clear();
        self.skill_preview_generation += 1;
        let generation = self.skill_preview_generation;
        let work = cx.background_executor().spawn(async move {
            let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            if size > 8 * 1024 * 1024 {
                return Err("SKILL.md is too large to preview.".into());
            }
            std::fs::read_to_string(path)
                .map(super::super::skill_document::DocumentData::new)
                .map_err(|e| format!("Could not read SKILL.md. {e}"))
        });
        self.skill_preview_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.skill_preview_generation == generation {
                    this.skill_preview_text = Some(result);
                    this.skill_documents.clear();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
    pub(super) fn skills_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let query = self.skill_query.trim().to_lowercase();
        let skills = self
            .discovery
            .skills
            .iter()
            .filter(|skill| {
                let path = skill.path.to_string_lossy();
                let rule = self.skill_rule(skill);
                let project =
                    skill.scope == "project" || rule.is_some_and(|rule| rule.projects.is_some());
                let provider = rule.is_some_and(|rule| rule.providers.is_some());
                match self.skill_scope_filter.as_str() {
                    "global" => skill.availability.is_ok() && !project && !provider,
                    "project" => project,
                    "provider" => provider,
                    "disabled" => self
                        .prefs
                        .disabled_skill_paths
                        .iter()
                        .any(|key| key == &*path),
                    _ => true,
                }
            })
            .filter(|s| {
                format!(
                    "{} {} {} {} {}",
                    s.name,
                    s.description,
                    s.path.display(),
                    s.provider,
                    s.scope
                )
                .to_lowercase()
                .contains(&query)
            })
            .cloned()
            .collect::<Vec<_>>();
        let adding = self
            .management
            .as_ref()
            .is_some_and(|e| matches!(e.target, Target::Skill(_)));
        let busy = self.management.as_ref().is_some_and(|e| e.busy);
        let preview_open = self
            .skill_preview
            .as_ref()
            .is_some_and(|p| self.discovery.skills.iter().any(|s| &s.path == p));
        let split = self
            .skill_surface
            .get()
            .is_some_and(|b| b.size.width >= px(768.));
        let mut list = div()
            .mx_auto()
            .w_full()
            .max_w(px(1024.))
            .py_8()
            .map(|d| if preview_open { d.px_4() } else { d.px_8() })
            .child(page_header(
                "Skills",
                "Choose which projects and providers can use each skill.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .pb_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(content(0.4))
                                    .flex_shrink_0()
                                    .child(if self.discovery_loading {
                                        "…".into()
                                    } else {
                                        format!(
                                            "{} {}",
                                            skills.len(),
                                            if skills.len() == 1 { "skill" } else { "skills" }
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .h(px(28.))
                                    .max_w(px(208.))
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(content(0.1))
                                    .px_2()
                                    .child(icon("search-01", 14.))
                                    .child(
                                        div().min_w_0().flex_1().child(self.skill_filter.clone()),
                                    ),
                            )
                            .child(
                                icon_action(
                                    "refresh-skills",
                                    "Refresh skills",
                                    "refresh-cw",
                                    24.,
                                    14.,
                                    0.45,
                                    self.discovery_loading,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if !this.discovery_loading {
                                            this.refresh(cx);
                                        }
                                    },
                                )),
                            ),
                    )
                    .child(
                        self.select(
                            "skill-scope-filter",
                            "Filter by availability",
                            &self.skill_scope_filter,
                            [
                                ("all", "All skills"),
                                ("global", "All projects and providers"),
                                ("project", "Limited by project"),
                                ("provider", "Limited by provider"),
                                ("disabled", "Disabled"),
                            ]
                            .into_iter()
                            .map(|(key, label)| (key.into(), label.into(), None))
                            .collect(),
                            None,
                            cx,
                            |this, filter, cx| {
                                this.skill_scope_filter = filter;
                                cx.notify();
                            },
                        ),
                    )
                    .when(!self.ctx.projects.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(content(0.55))
                                        .child("Project files from"),
                                )
                                .child(self.project_picker(cx)),
                        )
                    })
                    .child(
                        secondary_button(
                            "import-skill",
                            "Import skill folder",
                            false,
                            busy || self.skill_installing,
                        )
                        .debug_selector(|| "settings-import-skill".into())
                        .child("Import folder")
                        .on_click(cx.listener(|this, _, _, cx| this.choose_skill_folder(cx))),
                    )
                    .child(
                        secondary_button(
                            "add-skill",
                            if adding {
                                "Close skill form"
                            } else {
                                "Add skill"
                            },
                            false,
                            busy,
                        )
                        .debug_selector(|| "settings-add-skill".into())
                        .child(if adding { "Close" } else { "Add skill" })
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this
                                .management
                                .as_ref()
                                .is_some_and(|e| matches!(e.target, Target::Skill(_)))
                            {
                                this.close_management(window, cx);
                            } else {
                                this.open_management(Target::Skill(None), window, cx);
                            }
                        })),
                    ),
            );
        if let Some(error) = &self.skill_install_error {
            list = list.child(note(error.clone()));
        }
        if adding {
            list = list.child(
                div()
                    .debug_selector(|| "settings-skill-form".into())
                    .mb_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(content(0.1))
                    .bg(content(0.03))
                    .child(self.skill_create_form(cx)),
            );
        }
        if self.discovery_loading {
            list = list.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(content(0.45))
                    .child("Loading skills…"),
            );
        } else {
            let mut rows = Vec::new();
            if skills.is_empty() {
                rows.push(
                    div()
                        .px_3()
                        .py_3()
                        .text_size(px(12.))
                        .text_color(content(0.45))
                        .child(if self.discovery.skills.is_empty() {
                            "No skills yet."
                        } else {
                            "No matching skills"
                        })
                        .into_any_element(),
                );
            }
            let count = skills.len();
            for (ix, skill) in skills.into_iter().enumerate() {
                let path = skill.path.clone();
                let skill_path = path.display().to_string();
                let enabled = !self.prefs.disabled_skill_paths.contains(&skill_path);
                let global = skill.scope == GLOBAL_SCOPE;
                let install = path.parent().map(PathBuf::from);
                let preview = path.clone();
                let copy = path.clone();
                let reveal = path.clone();
                let edit = path.clone();
                let name = skill.name.clone();
                let availability = path.clone();
                let rule = self.skill_rule(&skill);
                let scope_label =
                    match (skill.scope.as_str(), rule.and_then(|r| r.projects.as_ref())) {
                        ("project", _) => "This project".to_owned(),
                        (_, Some(projects)) if projects.len() == 1 => "1 project".into(),
                        (_, Some(projects)) => format!("{} projects", projects.len()),
                        (GLOBAL_SCOPE, _) if skill.availability.is_err() => {
                            "Availability error".into()
                        }
                        _ => "All projects".into(),
                    };
                let provider_label = match rule.and_then(|r| r.providers.as_ref()) {
                    Some(ids) if ids.len() == 1 => monocode_core::provider::Kind::parse(&ids[0])
                        .map_or_else(|| ids[0].clone(), |kind| kind.label().to_owned()),
                    Some(ids) => format!("{} providers", ids.len()),
                    None => "All providers".into(),
                };
                rows.push(
                    div()
                        .id(SharedString::from(format!("settings-skill-{ix}")))
                        .debug_selector(move || format!("settings-skill-{ix}"))
                        .when(!enabled, |d| d.opacity(0.5))
                        .when(self.skill_preview.as_ref() == Some(&path), |d| {
                            d.bg(content(0.05))
                        })
                        .when(ix + 1 < count, |d| {
                            d.border_b_1().border_color(content(0.05))
                        })
                        .px_3()
                        .py_2()
                        .line_height(px(16.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id("preview-name")
                                        .role(Role::Button)
                                        .aria_label(format!("Preview {}", skill.name))
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(12.))
                                        .cursor_pointer()
                                        .child(skill.name.clone())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.preview_skill(preview.clone(), cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(content(0.1))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .text_size(px(10.))
                                        .text_color(content(0.6))
                                        .child(scope_label),
                                )
                                .child(
                                    div()
                                        .w(px(80.))
                                        .flex_shrink_0()
                                        .truncate()
                                        .text_right()
                                        .text_size(px(11.))
                                        .text_color(content(0.4))
                                        .child(provider_label),
                                )
                                .child(self.toggle(
                                    "include-skill",
                                    format!("Enable {} in Monocode", skill.name),
                                    enabled,
                                    false,
                                    cx,
                                    move |this, on, cx| {
                                        this.update(cx, |p| {
                                            p.disabled_skill_paths.retain(|p| p != &skill_path);
                                            if !on {
                                                p.disabled_skill_paths.push(skill_path.clone());
                                            }
                                        })
                                    },
                                )),
                        )
                        .when(!skill.description.is_empty(), |d| {
                            d.child(
                                div()
                                    .mt(px(2.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(content(0.55))
                                    .child(skill.description),
                            )
                        })
                        .child(
                            div()
                                .mt(px(2.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    secondary_button(
                                        "skill-availability",
                                        format!("Edit availability for {name}"),
                                        false,
                                        busy || adding,
                                    )
                                    .py(px(1.))
                                    .text_size(px(11.))
                                    .child("Availability")
                                    .debug_selector(|| "skill-availability-action".into())
                                    .when(
                                        !busy && !adding,
                                        |d| {
                                            d.on_click(cx.listener(move |this, _, _, cx| {
                                                let Some(skill) = this
                                                    .discovery
                                                    .skills
                                                    .iter()
                                                    .find(|skill| skill.path == availability)
                                                else {
                                                    return;
                                                };
                                                let rule = this
                                                    .skill_rule(skill)
                                                    .cloned()
                                                    .unwrap_or_default();
                                                let library = skill.scope == GLOBAL_SCOPE;
                                                let error =
                                                    skill.availability.as_ref().err().cloned();
                                                this.preview_skill(availability.clone(), cx);
                                                this.skill_availability_editor =
                                                    Some(AvailabilityEditor {
                                                        path: availability.clone(),
                                                        rule,
                                                        library,
                                                        busy: false,
                                                        error,
                                                    });
                                                cx.notify();
                                            }))
                                        },
                                    ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(content(0.35))
                                        .child(path.display().to_string()),
                                )
                                .when_some(install.filter(|_| !global), |d, source| {
                                    d.child(
                                        icon_action(
                                            "add-skill-to-library",
                                            format!("Add {name} to library"),
                                            "folder-add",
                                            20.,
                                            12.,
                                            0.4,
                                            busy,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_management(
                                                    Target::Skill(Some(source.clone())),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    icon_action(
                                        "skill-preview",
                                        format!("Preview skill {name}"),
                                        "eye",
                                        20.,
                                        12.,
                                        0.4,
                                        false,
                                    )
                                    .debug_selector(|| "skill-preview-action".into())
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.preview_skill(path.clone(), cx);
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    icon_action(
                                        "skill-copy",
                                        format!("Copy path of {name}"),
                                        "copy",
                                        20.,
                                        12.,
                                        0.4,
                                        false,
                                    )
                                    .debug_selector(|| "skill-copy-action".into())
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.display().to_string(),
                                            ))
                                        },
                                    ),
                                )
                                .child(
                                    icon_action(
                                        "skill-edit",
                                        format!("Edit {name}"),
                                        "pencil-edit",
                                        20.,
                                        12.,
                                        0.4,
                                        false,
                                    )
                                    .debug_selector(|| "skill-edit-action".into())
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_management(
                                                Target::EditFile(edit.clone()),
                                                window,
                                                cx,
                                            )
                                        },
                                    )),
                                )
                                .child(
                                    icon_action(
                                        "skill-reveal",
                                        format!("Reveal {name} in file explorer"),
                                        "folder-open",
                                        20.,
                                        12.,
                                        0.4,
                                        false,
                                    )
                                    .debug_selector(|| "skill-reveal-action".into())
                                    .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                                ),
                        )
                        .into_any_element(),
                );
            }
            list = list.child(
                div()
                    .overflow_hidden()
                    .rounded_lg()
                    .border_1()
                    .border_color(content(0.1))
                    .children(rows),
            );
        }
        list = list.child(
            div()
                .pt_3()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(content(0.4))
                .child("The / picker shows enabled skills available to the current project and provider."),
        );
        let surface = self.skill_surface.clone();
        let view = cx.weak_entity();
        let mut layout = div()
            .id("skills-surface")
            .debug_selector(|| "skills-surface".into())
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .when(!split, |d| d.flex_col())
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        let split = bounds.size.width >= px(768.);
                        let changed = surface
                            .get()
                            .is_none_or(|old| (old.size.width >= px(768.)) != split);
                        surface.set(Some(bounds));
                        if changed {
                            let view = view.clone();
                            window.on_next_frame(move |_, cx| {
                                let _ = view.update(cx, |_, cx| cx.notify());
                            });
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .id("skills-list-scroll")
                    .debug_selector(|| "skills-list-scroll".into())
                    .min_w_0()
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(list),
            );
        if let Some(skill) = self
            .skill_preview
            .as_ref()
            .and_then(|p| self.discovery.skills.iter().find(|s| &s.path == p))
            .cloned()
        {
            let availability = self
                .skill_availability_editor
                .as_ref()
                .filter(|editor| editor.path == skill.path);
            let source = self
                .prefs
                .skill_source_paths
                .contains(&skill.path.display().to_string());
            let document = self
                .skill_preview_text
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .cloned()
                .map(|data| {
                    self.skill_documents
                        .entry((skill.path.clone(), source))
                        .or_insert_with(|| {
                            cx.new(|_| {
                                super::super::skill_document::SkillDocument::new(data, source)
                            })
                        })
                        .clone()
                });
            layout = layout.child(
                div()
                    .id("skill-preview-pane")
                    .debug_selector(|| "skill-preview-pane".into())
                    .role(Role::Region)
                    .aria_label("Skill preview")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(split, |d| d.max_w(px(720.)).border_l_1())
                    .when(!split, |d| d.border_t_1())
                    .border_color(content(0.1))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_4()
                            .pt_4()
                            .pb_2()
                            .flex_shrink_0()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(16.))
                                    .line_height(px(24.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(skill.name),
                            )
                            .child(
                                icon_action(
                                    "close-skill-preview",
                                    "Close skill preview",
                                    "x",
                                    24.,
                                    14.,
                                    0.45,
                                    false,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.skill_preview = None;
                                        this.skill_availability_editor = None;
                                        this.select_open = None;
                                        window.focus(
                                            &this.skill_filter.read(cx).focus_handle(cx),
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .px_4()
                            .pt_1()
                            .pb_3()
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(content(0.1))
                            .when(availability.is_none(), |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .line_height(px(16.))
                                        .text_color(content(0.5))
                                        .child(skill.path.display().to_string()),
                                )
                                .child(
                                    div()
                                        .mt_3()
                                        .flex()
                                        .justify_end()
                                        .child(self.skill_mode_toggle(source, cx)),
                                )
                            }),
                    )
                    .child(div().min_w_0().min_h_0().flex_1().child(
                        if let Some(editor) = availability {
                            self.skill_availability_form(editor, skill.scope == "project", cx)
                        } else if let Some(Err(error)) = &self.skill_preview_text {
                            div()
                                .px_4()
                                .py_5()
                                .id("skill-read-error")
                                .role(Role::Alert)
                                .text_size(px(12.))
                                .text_color(gpui::rgb(0xf87171))
                                .child(error.clone())
                                .into_any_element()
                        } else if let Some(document) = document {
                            document.into_any_element()
                        } else {
                            note("Loading skill…")
                        },
                    )),
            );
        }
        vec![layout.into_any_element()]
    }
    fn skill_mode_toggle(&self, source: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("skill-document-mode")
            .role(Role::TabList)
            .aria_label("Markdown view")
            .flex()
            .rounded_md()
            .border_1()
            .border_color(content(0.1))
            .bg(content(0.1))
            .p(px(2.))
            .children(
                [(false, "Preview"), (true, "Source")]
                    .into_iter()
                    .map(|(value, label)| {
                        div()
                            .id(label)
                            .debug_selector(move || {
                                format!("settings-skill-document-{}", label.to_lowercase())
                            })
                            .role(Role::Tab)
                            .aria_label(label)
                            .aria_selected(source == value)
                            .rounded(px(4.))
                            .px_2()
                            .py(px(2.))
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .text_color(content(if source == value { 1. } else { 0.45 }))
                            .when(source == value, |d| d.bg(content(0.12)))
                            .cursor_pointer()
                            .hover(|s| s.text_color(content(0.8)))
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(path) = &this.skill_preview {
                                    let path = path.display().to_string();
                                    this.update(cx, |p| {
                                        p.skill_source_paths.retain(|s| s != &path);
                                        if value {
                                            p.skill_source_paths.push(path);
                                        }
                                    });
                                }
                            }))
                    }),
            )
            .into_any_element()
    }
}
