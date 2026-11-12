//! Background session names never join or rewrite the user's provider history.
use super::*;
use monocode_core::session_title::{TextModel, display_title};

impl Conversation {
    /// The background model picked in Settings, else this session's harness.
    /// Only the session's own provider reuses the session's account.
    pub(super) fn background_text_model(&self, cx: &gpui::App) -> TextModel {
        let kind = Kind::from_id(&self.summary.provider);
        let account = self.settings.account.clone();
        let chosen = cx
            .try_global::<crate::settings::Preferences>()
            .and_then(|p| p.background_text_model());
        let mut text = match chosen {
            Some((chosen, model)) => TextModel {
                diagnostics: None,
                account: if chosen == kind {
                    account
                } else {
                    crate::accounts::get(cx)
                        .map(|center| center.read(cx).selected(chosen, &self.summary.cwd))
                        .unwrap_or_default()
                },
                kind: chosen,
                model,
            },
            None => TextModel::automatic(kind, account),
        };
        text.diagnostics = self.diagnostic_context("naming");
        text
    }
    /// Tauri's sessionDisplayTitle: the harness prefix belongs to persistence,
    /// while every conversation headline shows only the user's title.
    pub(crate) fn display_title(&self) -> String {
        display_title(&self.summary.title, &self.summary.provider).replace('\n', " ")
    }
    pub(crate) fn rename(&mut self, title: String, cx: &mut Context<Self>) {
        self.cancel_title_generation();
        self.summary.title = title.clone();
        let store = self.store.clone();
        let id = self.summary.id;
        cx.background_executor()
            .spawn(async move {
                let _ = locked(&store).and_then(|s| s.title(id, &title));
            })
            .detach();
        cx.emit(SessionChanged);
        cx.notify();
    }
    pub(super) fn cancel_title_generation(&mut self) {
        self.title_milestone = None;
        if let Some(cancel) = self.title_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
    pub(super) fn generate_title(&mut self, message: &str, cx: &mut Context<Self>) {
        if self.settings.mono.is_some()
            || message.trim().is_empty()
            || message.trim_start().starts_with('/')
        {
            return;
        }
        let first = !self.summary.has_messages
            && self.summary.title
                == format!(
                    "New {} session",
                    Kind::from_id(&self.summary.provider).label()
                );
        self.cancel_title_generation();
        let placeholder = self.summary.title.clone();
        let seed = message
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(42)
            .collect::<String>();
        if seed.is_empty() {
            return;
        }
        if first {
            self.summary.title = seed.clone();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.title_cancel = Some(cancel.clone());
        let text = self.background_text_model(cx);
        let cwd = self
            .settings
            .worktree_cwd
            .clone()
            .unwrap_or_else(|| self.summary.cwd.clone());
        let message = message.to_owned();
        let id = self.summary.id;
        let store = self.store.clone();
        let expected = if first {
            seed.clone()
        } else {
            placeholder.clone()
        };
        let expected_ui = expected.clone();
        let flag = cancel.clone();
        let worker_cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            // Persist the fallback before generation so a fast response cannot
            // race its initial write, and never overwrite a saved manual name.
            let (titled, user_messages, context) = locked(&store)
                .and_then(|s| {
                    let history = s.load(id)?;
                    let count = history
                        .rows
                        .iter()
                        .filter(|r| r.role == "user" && r.first)
                        .count()
                        .saturating_add(1);
                    let eligible = if first {
                        s.seed_automatic_title(id, &placeholder, &expected, count)?
                    } else {
                        s.automatic_title(id)?.is_some_and(|state| {
                            monocode_core::session_title::should_refresh(
                                &state, &expected, count, &message,
                            )
                        })
                    };
                    let context = if first {
                        message.clone()
                    } else {
                        monocode_core::session_title::evolving_context(&history.rows, &message)
                    };
                    Ok((eligible, count, context))
                })
                .unwrap_or((false, 0, String::new()));
            let generated = if !titled || cfg!(test) {
                None
            } else {
                monocode_core::session_title::generate_for(text, Path::new(&cwd), &context, flag)
            };
            let generated = generated.filter(|generated| {
                !worker_cancel.load(Ordering::Relaxed)
                    && locked(&store)
                        .and_then(|s| {
                            s.replace_automatic_title(
                                id,
                                &expected,
                                &generated.title,
                                user_messages,
                            )
                        })
                        .unwrap_or(false)
            });
            // Tauri's resolveLinkedWorkItem: a pasted issue or PR links the
            // session even when a manual name kept the title. Tests never shell
            // out to `gh`, so they only see pasted URLs.
            let linked = if cfg!(test) {
                monocode_core::session_groups::parse_github_work_item(&message)
            } else {
                monocode_core::session_groups::resolve_work_item(
                    &message,
                    Path::new(&cwd),
                    generated.as_ref().and_then(|g| g.work_item.as_ref()),
                )
            };
            (generated, linked)
        });
        cx.spawn(async move |this, cx| {
            let (generated, linked) = work.await;
            let _ = this.update(cx, |this, cx| {
                if !cancel.load(Ordering::Relaxed)
                    && let Some(generated) = generated
                    && this.summary.title == expected_ui
                {
                    this.summary.title = generated.title;
                    cx.emit(SessionChanged);
                    cx.notify();
                }
                if let Some(item) = linked {
                    this.link_first_work_item(item, cx);
                }
            });
        })
        .detach();
    }
    /// Shared by every provider's task updates and successful turn completion.
    pub(super) fn refresh_milestone_title(&mut self, finished: bool, cx: &mut Context<Self>) {
        if self.settings.mono.is_some() || self.is_remote() || self.stopping {
            return;
        }
        let transcript = self.transcript.read(cx);
        let rows = transcript.source_rows();
        let start = rows
            .iter()
            .rposition(|row| row.role == "user" && row.first)
            .unwrap_or(0);
        // An old completed board must not mask a later answer without a board.
        let tasks = rows[start..]
            .iter()
            .rev()
            .filter(|row| row.role == "tool")
            .find_map(|row| {
                serde_json::from_str::<monocode_core::tool::ToolCall>(&row.text)
                    .ok()
                    .filter(crate::transcript::tasks::is_task_call)
                    .and_then(|call| crate::transcript::tasks::extract_task_list(&call))
            });
        let Some(milestone) = monocode_core::session_title::milestone_title(
            transcript.source_rows(),
            tasks.as_ref(),
            finished,
        ) else {
            return;
        };
        if self.title_milestone.as_ref() == Some(&milestone.key) {
            return;
        }
        self.cancel_title_generation();
        self.title_milestone = Some(milestone.key.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.title_cancel = Some(cancel.clone());
        let flag = cancel.clone();
        let expected = self.summary.title.clone();
        let expected_ui = expected.clone();
        let store = self.store.clone();
        let id = self.summary.id;
        let user_messages = transcript
            .source_rows()
            .iter()
            .filter(|row| row.role == "user" && row.first)
            .count();
        let text = self.background_text_model(cx);
        let cwd = self.execution_cwd().to_owned();
        let work = cx.background_executor().spawn(async move {
            let marker = format!("title-milestone:{id}");
            let eligible = locked(&store)
                .and_then(|s| {
                    Ok(s.automatic_title(id)?
                        .is_some_and(|state| state.title == expected)
                        && s.setting(&marker)?.as_deref() != Some(milestone.key.as_str()))
                })
                .unwrap_or(false);
            if !eligible || flag.load(Ordering::Relaxed) {
                return None;
            }
            let generated = if cfg!(test) {
                None
            } else {
                monocode_core::session_title::generate_for(
                    text,
                    Path::new(&cwd),
                    &milestone.context,
                    flag.clone(),
                )
            };
            let title = generated
                .map(|value| value.title)
                .unwrap_or(milestone.fallback);
            if title.is_empty() || flag.load(Ordering::Relaxed) {
                return None;
            }
            let saved = locked(&store)
                .and_then(|s| {
                    if flag.load(Ordering::Relaxed)
                        || !s.replace_automatic_title(id, &expected, &title, user_messages)?
                    {
                        return Ok(false);
                    }
                    s.save_setting(&marker, &milestone.key)?;
                    Ok(true)
                })
                .unwrap_or(false);
            saved.then_some(title)
        });
        cx.spawn(async move |this, cx| {
            let title = work.await;
            let _ = this.update(cx, |this, cx| {
                if !cancel.load(Ordering::Relaxed)
                    && this.summary.title == expected_ui
                    && let Some(title) = title
                {
                    this.summary.title = title;
                    cx.emit(SessionChanged);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Links only an unlinked session: a manual or inbox link always wins.
    fn link_first_work_item(
        &mut self,
        item: monocode_core::session_groups::WorkItem,
        cx: &mut Context<Self>,
    ) {
        if self.summary.work_item.is_some() {
            return;
        }
        self.summary.work_item = Some(item.clone());
        let store = self.store.clone();
        let id = self.summary.id;
        cx.background_executor()
            .spawn(async move {
                let _ = locked(&store).and_then(|s| s.set_work_item(id, Some(&item)));
            })
            .detach();
        cx.emit(SessionChanged);
        cx.notify();
    }
    #[cfg(test)]
    pub(super) fn apply_generated_title(
        &mut self,
        seed: &str,
        title: String,
        cx: &mut Context<Self>,
    ) {
        if self.summary.title != seed {
            return;
        }
        self.summary.title = title.clone();
        let store = self.store.clone();
        let id = self.summary.id;
        let seed = seed.to_owned();
        cx.background_executor()
            .spawn(async move {
                let _ = locked(&store).and_then(|s| s.replace_title(id, &seed, &title));
            })
            .detach();
        cx.emit(SessionChanged);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_removes_only_the_sessions_own_canonical_provider_prefix() {
        assert_eq!(display_title("codex · Fix sidebar", "codex"), "Fix sidebar");
        assert_eq!(
            display_title("claude · Fix sidebar", "claude"),
            "Fix sidebar"
        );
        assert_eq!(
            display_title("claude · Notes about Claude", "codex"),
            "claude · Notes about Claude"
        );
        assert_eq!(
            display_title("My codex · notes", "codex"),
            "My codex · notes"
        );
        assert_eq!(
            display_title("New feature proposal", "codex"),
            "New feature proposal"
        );
        for title in ["codex", "Codex", "New Codex session"] {
            assert_eq!(display_title(title, "codex"), "New session");
        }
    }
    #[gpui::test]
    fn milestones_update_every_provider_and_preserve_manual_titles(cx: &mut gpui::TestAppContext) {
        use monocode_core::tool::{
            ToolCall, ToolState,
            tasks::{Panel, TaskList},
        };
        use monocode_core::transcript::Row;
        for kind in Kind::ALL {
            let store = Arc::new(std::sync::Mutex::new(
                monocode_core::store::Store::open(Path::new(":memory:")).unwrap(),
            ));
            let mut summary = locked(&store).unwrap().create(kind.id(), "/tmp").unwrap();
            let id = summary.id;
            locked(&store)
                .unwrap()
                .seed_automatic_title(id, &summary.title, "Improve Monocode", 1)
                .unwrap();
            summary.title = "Improve Monocode".into();
            summary.has_messages = true;
            let view = cx.new(|cx| Conversation::new(summary, store.clone(), cx));
            let list = TaskList::from_value(&serde_json::json!({"items":[
                {"text":"Repair provider usage accounting", "status":"completed"},
                {"text":"Refresh dynamic session names", "status":"in_progress"}
            ]}))
            .unwrap();
            let mut call = ToolCall::new("milestone-plan", "update_plan");
            call.state = ToolState::Completed;
            call.panel = Some(Panel::Tasks(list));
            view.update(cx, |view, cx| {
                view.transcript.update(cx, |transcript, cx| {
                    transcript.patch(
                        0,
                        vec![
                            Row {
                                role: "user".into(),
                                text: "Improve the native app".into(),
                                first: true,
                                sent_at: None,
                            },
                            Row {
                                role: "tool".into(),
                                text: serde_json::to_string(&call).unwrap(),
                                first: true,
                                sent_at: None,
                            },
                        ],
                        cx,
                    )
                });
                view.refresh_milestone_title(false, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                view.read_with(cx, |view, _| view.summary.title.clone()),
                "Repair provider usage accounting",
                "{}",
                kind.id()
            );
            call.panel = Some(Panel::Tasks(
                TaskList::from_value(&serde_json::json!({"items":[
                    {"text":"Repair provider usage accounting", "status":"completed"},
                    {"text":"Refresh dynamic session names", "status":"completed"}
                ]}))
                .unwrap(),
            ));
            view.update(cx, |view, cx| {
                view.transcript.update(cx, |transcript, cx| {
                    transcript.patch(
                        1,
                        vec![Row {
                            role: "tool".into(),
                            text: serde_json::to_string(&call).unwrap(),
                            first: true,
                            sent_at: None,
                        }],
                        cx,
                    )
                });
                view.refresh_milestone_title(false, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                view.read_with(cx, |view, _| view.summary.title.clone()),
                "Refresh dynamic session names"
            );
            view.update(cx, |view, cx| {
                view.transcript.update(cx, |transcript, cx| {
                    transcript.patch(
                        2,
                        vec![
                            Row {
                                role: "user".into(),
                                text: "Now verify the sidebar titles".into(),
                                first: true,
                                sent_at: None,
                            },
                            Row {
                                role: "assistant".into(),
                                text: format!(
                                    "Native sidebar names track progress\n{}",
                                    "Verified sidebar behavior. ".repeat(20)
                                ),
                                first: true,
                                sent_at: None,
                            },
                        ],
                        cx,
                    )
                });
                view.refresh_milestone_title(true, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                view.read_with(cx, |view, _| view.summary.title.clone()),
                "Native sidebar names track progress"
            );
            let marker = locked(&store)
                .unwrap()
                .setting(&format!("title-milestone:{id}"))
                .unwrap();
            assert!(marker.is_some());
            view.update(cx, |view, cx| {
                view.rename("My chosen session name".into(), cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                view.transcript.update(cx, |transcript, cx| {
                    transcript.patch(
                        4,
                        vec![Row {
                            role: "tool".into(),
                            text: serde_json::to_string(&call).unwrap(),
                            first: true,
                            sent_at: None,
                        }],
                        cx,
                    )
                });
                view.refresh_milestone_title(false, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                view.read_with(cx, |view, _| view.summary.title.clone()),
                "My chosen session name"
            );
            assert_eq!(
                locked(&store)
                    .unwrap()
                    .setting(&format!("title-milestone:{id}"))
                    .unwrap(),
                marker
            );
            assert!(locked(&store).unwrap().load(id).unwrap().rows.is_empty());
        }
    }

    #[gpui::test]
    fn generated_title_provenance_survives_reopen_and_identical_manual_rename_disables_refresh(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(Path::new(":memory:")).unwrap(),
        ));
        let summary = locked(&store).unwrap().create("codex", "/tmp").unwrap();
        let id = summary.id;
        let view = cx.new(|cx| Conversation::new(summary, store.clone(), cx));
        view.update(cx, |v, cx| {
            v.generate_title("Repair browser navigation and split focus", cx)
        });
        cx.run_until_parked();
        let state = locked(&store)
            .unwrap()
            .automatic_title(id)
            .unwrap()
            .unwrap();
        assert_eq!(state.user_messages, 1);
        assert_eq!(
            view.read_with(cx, |v, _| v.summary.title.clone()),
            state.title
        );
        view.update(cx, |v, cx| v.rename(state.title.clone(), cx));
        cx.run_until_parked();
        assert!(
            locked(&store)
                .unwrap()
                .automatic_title(id)
                .unwrap()
                .is_none()
        );
        view.update(cx, |v, cx| {
            v.summary.has_messages = true;
            v.generate_title("Now focus on the Android permission manager", cx);
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |v, _| v.summary.title.clone()),
            state.title
        );
        assert!(
            locked(&store)
                .unwrap()
                .automatic_title(id)
                .unwrap()
                .is_none()
        );
        assert!(locked(&store).unwrap().load(id).unwrap().rows.is_empty());
    }
    #[gpui::test]
    fn late_generated_titles_preserve_manual_names_and_conversation_history(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(Path::new(":memory:")).unwrap(),
        ));
        let summary = locked(&store).unwrap().create("codex", "/tmp").unwrap();
        let id = summary.id;
        let view = cx.new(|cx| Conversation::new(summary, store.clone(), cx));
        view.update(cx, |v, cx| {
            v.summary.title = "The first prompt".into();
            v.apply_generated_title("The first prompt", "Improve session filtering".into(), cx);
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert_eq!(v.summary.title, "Improve session filtering");
            let cancelled = Arc::new(AtomicBool::new(false));
            v.title_cancel = Some(cancelled.clone());
            v.rename("My session name".into(), cx);
            assert!(cancelled.load(Ordering::Relaxed));
            v.apply_generated_title(
                "Improve session filtering",
                "Late generated title".into(),
                cx,
            );
            assert_eq!(v.summary.title, "My session name");
        });
        assert!(locked(&store).unwrap().load(id).unwrap().rows.is_empty());
    }
    #[gpui::test]
    fn first_prompts_link_a_pasted_pull_request_without_replacing_a_link(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(Path::new(":memory:")).unwrap(),
        ));
        let prompt = "hey lets review this pr\n\nhttps://github.com/acme/app/pull/1142 its for the native one";
        let fresh = |cx: &mut gpui::TestAppContext| {
            let mut summary = locked(&store).unwrap().create("codex", "/tmp").unwrap();
            summary.title = "New Codex session".into();
            locked(&store)
                .unwrap()
                .title(summary.id, &summary.title)
                .unwrap();
            cx.new(|cx| Conversation::new(summary, store.clone(), cx))
        };

        let view = fresh(cx);
        view.update(cx, |v, cx| v.generate_title(prompt, cx));
        cx.run_until_parked();
        let id = view.read_with(cx, |v, _| v.summary.id);
        let linked = view
            .read_with(cx, |v, _| v.summary.work_item.clone())
            .unwrap();
        assert_eq!((linked.kind.as_str(), linked.number), ("pr", 1142));
        assert_eq!(linked.url, "https://github.com/acme/app/pull/1142");
        let saved = locked(&store).unwrap().sessions().unwrap();
        let saved = saved.into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(saved.work_item, Some(linked));

        let view = fresh(cx);
        let manual = monocode_core::session_groups::parse_github_work_item(
            "https://github.com/a/b/issues/7",
        );
        view.update(cx, |v, cx| {
            v.summary.work_item = manual.clone();
            v.generate_title(prompt, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |v, _| v.summary.work_item.clone()),
            manual
        );
    }
}
