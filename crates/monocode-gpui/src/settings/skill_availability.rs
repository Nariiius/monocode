use std::path::{Path, PathBuf};

use gpui::{AnyElement, Context, Role, SharedString, div, prelude::*, px};
use monocode_core::{provider::Kind, skills::Availability};

use super::{
    SettingsView,
    widgets::{note, primary_button, secondary_button},
};
use crate::theme::*;

pub(super) struct AvailabilityEditor {
    pub path: PathBuf,
    pub rule: Availability,
    pub library: bool,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy)]
enum Dimension {
    Projects,
    Providers,
}

impl Dimension {
    fn list(self, rule: &Availability) -> &Option<Vec<String>> {
        match self {
            Self::Projects => &rule.projects,
            Self::Providers => &rule.providers,
        }
    }

    fn list_mut(self, rule: &mut Availability) -> &mut Option<Vec<String>> {
        match self {
            Self::Projects => &mut rule.projects,
            Self::Providers => &mut rule.providers,
        }
    }
}

type EditRule = fn(&mut SettingsView) -> Option<&mut Availability>;

impl SettingsView {
    fn save_discovered_skill_availability(
        &mut self,
        path: &Path,
        rule: Availability,
        cx: &mut Context<Self>,
    ) {
        if !rule.valid() {
            return;
        }
        let key = path.to_string_lossy().into_owned();
        if self
            .prefs
            .skill_availability
            .get(&key)
            .cloned()
            .unwrap_or_default()
            == rule
        {
            return;
        }
        self.update(cx, |prefs| {
            if rule == Availability::default() {
                prefs.skill_availability.remove(&key);
            } else {
                prefs.skill_availability.insert(key, rule);
            }
        });
    }

    pub(super) fn skill_rule<'a>(
        &'a self,
        skill: &'a super::data::Skill,
    ) -> Option<&'a Availability> {
        if skill.scope == monocode_core::skills::GLOBAL_SCOPE {
            skill.availability.as_ref().ok()
        } else {
            self.prefs
                .skill_availability
                .get(skill.path.to_string_lossy().as_ref())
        }
    }

    fn submit_skill_availability(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.skill_availability_editor else {
            return;
        };
        if editor.busy || !editor.rule.valid() {
            return;
        }
        let path = editor.path.clone();
        let rule = editor.rule.clone();
        self.select_open = None;
        if !editor.library {
            self.skill_availability_editor = None;
            self.save_discovered_skill_availability(&path, rule, cx);
            cx.notify();
            return;
        }
        editor.busy = true;
        editor.error = None;
        let saved = path.clone();
        let work = cx.background_executor().spawn(async move {
            let result = monocode_core::skills::set_library_availability(
                &super::global_skills_root(),
                &path,
                &rule,
            );
            if result.is_ok() {
                monocode_core::provider::configuration_changed();
            }
            result.map(|()| rule)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let editing = this
                    .skill_availability_editor
                    .as_mut()
                    .filter(|editor| editor.path == saved && editor.busy);
                match result {
                    Ok(rule) => {
                        if editing.is_some() {
                            this.skill_availability_editor = None;
                        }
                        if let Some(skill) =
                            this.discovery.skills.iter_mut().find(|s| s.path == saved)
                        {
                            skill.availability = Ok(rule);
                        }
                        this.refresh(cx);
                    }
                    Err(error) => {
                        if let Some(editor) = editing {
                            editor.error = Some(error);
                            editor.busy = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn availability_projects(&self) -> Vec<(String, String)> {
        let mut projects = self
            .ctx
            .projects
            .iter()
            .chain(&self.ctx.archived_projects)
            .cloned()
            .collect::<Vec<_>>();
        if Path::new(&self.ctx.cwd).is_absolute() {
            projects.push((self.ctx.cwd.clone(), self.ctx.project_label.clone()));
        }
        projects.retain(|(path, _)| Path::new(path).is_absolute());
        projects.sort_by(|a, b| a.0.cmp(&b.0));
        projects.dedup_by(|a, b| a.0 == b.0);
        projects.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        projects
    }

    pub(super) fn skill_scope_fields(
        &self,
        rule: &Availability,
        project_file: bool,
        busy: bool,
        edit: EditRule,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(project_file, |d| {
                d.child(note("This file is available in its own project. Add it to the library to use it in other projects."))
            })
            .when(!project_file, |d| {
                d.child(self.skill_scope_dimension(
                    Dimension::Projects, rule, busy, self.availability_projects(), edit, cx,
                ))
            })
            .child(self.skill_scope_dimension(
                Dimension::Providers,
                rule,
                busy,
                Kind::ALL.into_iter().map(|kind| (kind.id().into(), kind.label().into())).collect(),
                edit,
                cx,
            ))
            .into_any_element()
    }

    fn skill_scope_dimension(
        &self,
        dimension: Dimension,
        rule: &Availability,
        busy: bool,
        choices: Vec<(String, String)>,
        edit: EditRule,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, title, all, selected, empty) = match dimension {
            Dimension::Projects => (
                "skill-projects",
                "Projects",
                "All projects",
                "Selected projects",
                "Choose at least one project.",
            ),
            Dimension::Providers => (
                "skill-providers",
                "Providers",
                "All providers",
                "Selected providers",
                "Choose at least one provider.",
            ),
        };
        let allowed = dimension.list(rule);
        let visible = allowed.is_some();
        let mut field = div().flex().flex_col().gap_2().child(self.segmented(
            id,
            title,
            if visible { "selected" } else { "all" },
            &[("all", all), ("selected", selected)],
            cx,
            move |this, value, cx| {
                if busy {
                    return;
                }
                if let Some(rule) = edit(this) {
                    let list = dimension.list_mut(rule);
                    if value == "all" {
                        *list = None;
                    } else {
                        list.get_or_insert_with(Vec::new);
                    }
                }
                cx.notify();
            },
        ));
        if let Some(allowed) = allowed {
            let mut options = choices;
            for key in allowed {
                if !options.iter().any(|(existing, _)| existing == key) {
                    options.push((key.clone(), key.clone()));
                }
            }
            field =
                field
                    .when(allowed.is_empty(), |d| {
                        d.child(note(if options.is_empty() {
                            "Open a project to add it here."
                        } else {
                            empty
                        }))
                    })
                    .child(
                        div().flex().flex_wrap().gap_1().children(
                            options
                                .into_iter()
                                .enumerate()
                                .map(|(index, (key, label))| {
                                    let checked = allowed.contains(&key);
                                    div()
                                        .id(SharedString::from(format!("{id}-choice-{key}")))
                                        .debug_selector(move || {
                                            format!("settings-{id}-choice-{index}")
                                        })
                                        .role(Role::CheckBox)
                                        .aria_label(label.clone())
                                        .aria_toggled(if checked {
                                            gpui::Toggled::True
                                        } else {
                                            gpui::Toggled::False
                                        })
                                        .flex()
                                        .min_w_0()
                                        .max_w_full()
                                        .items_center()
                                        .gap_2()
                                        .rounded_md()
                                        .bg(content(if checked { 0.14 } else { 0.06 }))
                                        .px_2()
                                        .py_1()
                                        .text_size(px(12.))
                                        .child(
                                            div()
                                                .size(px(14.))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(content(0.25))
                                                .when(checked, |d| d.child(icon("check-hi", 12.))),
                                        )
                                        .child(div().truncate().child(label))
                                        .when(!busy, |d| {
                                            d.cursor_pointer().on_click(cx.listener(
                                                move |this, _, _, cx| {
                                                    if let Some(rule) = edit(this)
                                                        && let Some(list) = dimension.list_mut(rule)
                                                    {
                                                        if list.contains(&key) {
                                                            list.retain(|item| item != &key);
                                                        } else {
                                                            list.push(key.clone());
                                                        }
                                                    }
                                                    cx.notify();
                                                },
                                            ))
                                        })
                                }),
                        ),
                    );
        }
        field.into_any_element()
    }

    pub(super) fn skill_availability_form(
        &self,
        editor: &AvailabilityEditor,
        project_file: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let valid = !editor.busy && editor.rule.valid();
        div()
            .id("skill-availability-form")
            .debug_selector(|| "settings-skill-availability-form".into())
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(13.)).child("Availability in Monocode"))
            .child(self.skill_scope_fields(
                &editor.rule,
                project_file,
                editor.busy,
                |view| {
                    view.skill_availability_editor
                        .as_mut()
                        .map(|editor| &mut editor.rule)
                },
                cx,
            ))
            .when_some(editor.error.clone(), |d, error| d.child(note(error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        secondary_button("cancel-skill-availability", "Cancel", false, editor.busy)
                            .child("Cancel")
                            .when(!editor.busy, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    this.skill_availability_editor = None;
                                    this.select_open = None;
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        primary_button("save-skill-availability", "Save availability", !valid)
                            .debug_selector(|| "settings-save-skill-availability".into())
                            .child(if editor.busy {
                                "Saving…"
                            } else {
                                "Save availability"
                            })
                            .when(valid, |d| {
                                d.on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.submit_skill_availability(cx)
                                    }),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}
