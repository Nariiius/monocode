use super::*;
use gpui::{App, KeyBinding, actions};

actions!(
    chat_navigation,
    [
        PreviousMessage,
        NextMessage,
        FirstMessage,
        LastMessage,
        CopyMessage,
        RecallMessage,
        EditMessage,
        ForkMessage,
        ExitBrowse
    ]
);

pub(crate) fn bind(cx: &mut App) {
    let session = Some(
        "(Session || TranscriptBrowse) && !Completion && !PopoverMenu && !Prompt && !CodeEditor",
    );
    cx.bind_keys([
        KeyBinding::new("alt-up", PreviousMessage, session),
        KeyBinding::new("alt-down", NextMessage, session),
        KeyBinding::new("up", PreviousMessage, Some("Session > EmptyChatComposer && !Completion && !PopoverMenu && !Prompt && !CodeEditor")),
        KeyBinding::new("down", NextMessage, Some("Session > EmptyChatComposer && !Completion && !PopoverMenu && !Prompt && !CodeEditor")),
        KeyBinding::new("up", PreviousMessage, Some("TranscriptBrowse")),
        KeyBinding::new("k", PreviousMessage, Some("TranscriptBrowse")),
        KeyBinding::new("down", NextMessage, Some("TranscriptBrowse")),
        KeyBinding::new("j", NextMessage, Some("TranscriptBrowse")),
        KeyBinding::new("home", FirstMessage, Some("TranscriptBrowse")),
        KeyBinding::new("end", LastMessage, Some("TranscriptBrowse")),
        KeyBinding::new("c", CopyMessage, Some("TranscriptBrowse")),
        KeyBinding::new("enter", EditMessage, Some("TranscriptBrowse")),
        KeyBinding::new("r", RecallMessage, Some("TranscriptBrowse")),
        KeyBinding::new("e", EditMessage, Some("TranscriptBrowse")),
        KeyBinding::new("f", ForkMessage, Some("TranscriptBrowse")),
        KeyBinding::new("escape", ExitBrowse, Some("TranscriptBrowse")),
    ]);
}

impl Conversation {
    pub(super) fn edit_message(
        &mut self,
        turn: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_edit_last_turn(turn, window, cx);
    }
    pub(super) fn has_native_rewind(&self) -> bool {
        monocode_core::provider::supports_rewind(Kind::from_id(&self.summary.provider))
            && !self.settings.text_only
            && self
                .summary
                .provider_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
    }
    pub(super) fn fork_browse(&mut self, cx: &mut Context<Self>) {
        let view = self.transcript.read(cx);
        let Some((row, role, _)) = view.browse_selected() else {
            return;
        };
        if role != "user" {
            self.status = "Select a user prompt to fork from".into();
            cx.notify();
            return;
        }
        if !view.history_complete() {
            self.status = "Load all older history before forking from a prompt".into();
            cx.notify();
            return;
        }
        let index = view.history_rows()[..row]
            .iter()
            .filter(|r| r.first && r.role == "user")
            .count();
        self.duplicate_session(
            monocode_core::store::ForkBoundary::BeforeUser { user_index: index },
            cx,
        );
    }
    pub(super) fn browse(
        &mut self,
        delta: isize,
        edge: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fork_pending
            || self.loading
            || self.input.read(cx).is_composing()
            || self.btw.is_some()
            || self.menu.is_some()
            || self.needs_history_restore()
        {
            return;
        }
        self.transcript.update(cx, |view, cx| {
            view.browse_step(delta, edge, window, cx);
        });
        cx.notify();
    }
    pub(super) fn exit_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.transcript
            .update(cx, |view, cx| view.browse_exit(true, cx));
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }
    pub(super) fn recall_browse(
        &mut self,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, role, text)) = self.transcript.read(cx).browse_selected() else {
            return;
        };
        if role != "user" {
            self.status = "Select a user message to recall or edit".into();
            cx.notify();
            return;
        }
        if !edit && (!self.input.read(cx).content.is_empty() || !self.attachments.is_empty()) {
            self.status = "Your draft is preserved; clear it before recalling a message".into();
            cx.notify();
            return;
        }
        let row = if edit {
            if self.busy || self.stopping {
                self.status = "Edit requires an idle conversation".into();
                cx.notify();
                return;
            }
            let Some(row) = self.transcript.read(cx).browse_store_row() else {
                self.status =
                    "This message is in an older read-only history page; recall its text instead"
                        .into();
                cx.notify();
                return;
            };
            row
        } else {
            0
        };
        self.transcript
            .update(cx, |view, cx| view.browse_exit(false, cx));
        if edit {
            self.edit_message(row, window, cx);
        } else {
            self.input.update(cx, |input, cx| input.set_text(text, cx));
            self.status = "Recalled message — history unchanged".into();
            window.focus(&self.input.focus_handle(cx), cx);
        }
        cx.notify();
    }
    pub(super) fn copy_browse(&self, cx: &mut Context<Self>) {
        if let Some((_, _, text)) = self.transcript.read(cx).browse_selected() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }
    pub(super) fn navigation_hint(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, role, _) = self.transcript.read(cx).browse_selected()?;
        let user = role == "user";
        let draft = !self.input.read(cx).content.is_empty() || !self.attachments.is_empty();
        let native = self.has_native_rewind();
        let edit = user
            && self.can_prepare_edit(cx)
            && self.transcript.read(cx).browse_store_row().is_some()
            && (native || self.transcript.read(cx).history_complete());
        let controls = [
            (
                "browse-previous",
                "Previous",
                "Previous message (Up / K)",
                true,
                0,
            ),
            ("browse-next", "Next", "Next message (Down / J)", true, 1),
            ("browse-copy", "Copy", "Copy selected message (C)", true, 2),
            (
                "browse-recall",
                "Recall",
                "Recall selected user prompt (requires an empty draft)",
                user && !draft,
                3,
            ),
            (
                "browse-edit",
                "Edit",
                if native {
                    "Edit selected message; sending replaces it and later turns (Enter / E)"
                } else {
                    "Edit selected message; sending creates a branch with copied context (Enter / E)"
                },
                edit,
                4,
            ),
            (
                "browse-fork",
                "Fork",
                "Fork from selected user prompt",
                user && self.can_duplicate(cx) && self.transcript.read(cx).history_complete(),
                5,
            ),
            ("browse-return", "Return", "Return to your draft", true, 6),
        ];
        Some(
            div()
                .id("chat-browse-hint")
                .w_full()
                .min_w_0()
                .role(Role::Group)
                .aria_label("Browse conversation")
                .px_4()
                .py_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .text_size(px(11.))
                .text_color(content(0.6))
                .children(
                    controls
                        .into_iter()
                        .map(|(id, label, description, enabled, action)| {
                            let glyph = [
                                "chevron-up",
                                "chevron-down",
                                "response-copy",
                                "pencil",
                                "pencil",
                                "git-branch-2",
                                "x",
                            ][action];
                            composer_button(id, glyph, label.into(), enabled)
                                .debug_selector(move || id.into())
                                .role(Role::Button)
                                .aria_label(description)
                                .aria_description(if enabled {
                                    "Available"
                                } else {
                                    "Unavailable for this selection or draft"
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !enabled {
                                        return;
                                    }
                                    match action {
                                        0 => this.browse(-1, false, window, cx),
                                        1 => this.browse(1, false, window, cx),
                                        2 => this.copy_browse(cx),
                                        3 => this.recall_browse(false, window, cx),
                                        4 => this.recall_browse(true, window, cx),
                                        5 => this.fork_browse(cx),
                                        _ => this.exit_browse(window, cx),
                                    }
                                }))
                        }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::{store::Store, transcript::Transcript};
    use std::sync::Mutex;

    #[gpui::test]
    fn paged_repeated_prompts_fork_at_the_selected_complete_history_boundary(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("omp", "/project").unwrap();
        let mut history = Transcript::default();
        for answer in ["first answer", "second answer", "third answer"] {
            history.begin("user");
            history.append("same prompt");
            history.begin("assistant");
            history.append(answer);
        }
        store.write_rows(summary.id, 0, &history.rows).unwrap();
        summary.has_messages = true;
        let source = summary.id;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        let older = history.rows[..4].to_vec();
        let pager: crate::transcript::HistoryPager = Arc::new(move |_, _| {
            Ok(monocode_core::store::HistoryPage {
                rows: older.clone(),
                turns: Default::default(),
                before: None,
            })
        });
        window
            .update(cx, |chat, window, cx| {
                chat.loaded = true;
                chat.input.update(cx, |input, cx| {
                    input.set_text("unsent source draft".into(), cx)
                });
                chat.transcript.update(cx, |view, cx| {
                    view.patch(0, history.rows[4..].to_vec(), cx);
                    view.set_history_pager(Some(4), Some(pager));
                    view.browse_step(-1, true, window, cx);
                });
                chat.fork_browse(cx);
                assert!(
                    !chat.fork_pending,
                    "incomplete history cannot yield a wrong prompt index"
                );
                assert!(chat.status.contains("Load all older history"));
                chat.transcript.update(cx, |view, cx| {
                    view.browse_step(-1, false, window, cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                {
                    let view = chat.transcript.read(cx);
                    assert!(view.history_complete());
                    assert_eq!(
                        view.older_history_cursor(),
                        Some(4),
                        "the mobile window cursor stays fixed"
                    );
                    assert_eq!(view.source_rows(), &history.rows[4..]);
                    assert_eq!(view.browse_selected().unwrap().0, 4);
                }
                chat.fork_browse(cx);
                assert!(chat.fork_pending);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, cx| {
                assert!(!chat.fork_pending);
                assert_eq!(chat.input.read(cx).content, "unsent source draft");
                let store = locked(&db).unwrap();
                let sessions = store.sessions().unwrap();
                assert_eq!(sessions.len(), 2);
                let child = sessions
                    .iter()
                    .find(|session| session.id != source)
                    .unwrap();
                assert_eq!(store.load(child.id).unwrap().rows, history.rows[..4]);
                assert_eq!(store.load(source).unwrap().rows, history.rows);
            })
            .unwrap();
    }

    #[gpui::test]
    fn browse_enter_prepares_rewind_instead_of_appending_a_recalled_prompt(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            crate::input::bind(cx);
            crate::shell::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        for kind in [Kind::Omp, Kind::Pi, Kind::OpenCode, Kind::Codex] {
            let mut store = Store::open(Path::new(":memory:")).unwrap();
            let mut summary = store.create(kind.id(), "/project").unwrap();
            store.provider_id(summary.id, "original-session").unwrap();
            summary.provider_id = Some("original-session".into());
            summary.has_messages = true;
            let mut history = Transcript::default();
            history.begin("user");
            history.append("hello");
            history.begin("assistant");
            history.append("Hello!");
            store.write_rows(summary.id, 0, &history.rows).unwrap();
            let mut settings = Settings::default();
            settings.turns.insert(
                1,
                monocode_core::agent::TurnInfo {
                    provider_turn_id: Some("exact-turn".into()),
                    ..Default::default()
                },
            );
            store.save_agent_settings(summary.id, &settings).unwrap();
            let db = Arc::new(Mutex::new(store));
            let window = cx.update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    cx.new(|cx| Conversation::new(summary, db, cx))
                })
                .unwrap()
            });
            window
                .update(cx, |chat, window, cx| {
                    chat.loaded = true;
                    chat.settings = settings.clone();
                    chat.transcript
                        .update(cx, |view, cx| view.patch(0, history.rows.clone(), cx));
                    window.focus(&chat.input.focus_handle(cx), cx);
                })
                .unwrap();
            let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            visual.refresh().unwrap();
            visual.run_until_parked();
            visual.simulate_keystrokes("alt-up enter");
            visual.run_until_parked();
            window
                .update(visual, |chat, _, cx| {
                    assert!(
                        chat.editing_last_turn.pending(),
                        "{} must prepare rewind: {}",
                        kind.id(),
                        chat.status
                    );
                    assert_eq!(chat.input.read(cx).content, "hello");
                    assert_eq!(
                        chat.summary.provider_id.as_deref(),
                        Some("original-session")
                    );
                    assert_eq!(
                        locked(&chat.store)
                            .unwrap()
                            .load(chat.summary.id)
                            .unwrap()
                            .rows,
                        history.rows
                    );
                    assert!(chat.status.contains("sending replaces"));
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn edit_submits_a_context_branch_for_other_providers_and_unbound_sessions(
        cx: &mut gpui::TestAppContext,
    ) {
        for kind in Kind::ALL {
            if monocode_core::provider::supports_rewind(kind) {
                continue;
            }
            for shared in [false, true] {
                let mut store = if shared {
                    Store::open_monocode(Path::new(":memory:")).unwrap()
                } else {
                    Store::open(Path::new(":memory:")).unwrap()
                };
                let mut summary = store.create(kind.id(), "/project").unwrap();
                store.provider_id(summary.id, "original-session").unwrap();
                summary.provider_id = Some("original-session".into());
                summary.has_messages = true;
                let mut history = Transcript::default();
                for (role, text) in [
                    ("user", "same prompt"),
                    ("assistant", "kept reply"),
                    ("user", "same prompt"),
                    ("assistant", "discarded reply"),
                ] {
                    history.begin(role);
                    history.append(text);
                }
                store.write_rows(summary.id, 0, &history.rows).unwrap();
                let source = summary.id;
                let history = store.load(source).unwrap().rows;
                let db = Arc::new(Mutex::new(store));
                let window = cx.update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| Conversation::new(summary, db.clone(), cx))
                    })
                    .unwrap()
                });
                let entity = window.update(cx, |_, _, cx| cx.entity()).unwrap();
                let created = Arc::new(Mutex::new(None));
                let captured = created.clone();
                let _events = cx.update(|cx| {
                    cx.subscribe(
                        &entity,
                        move |_, event: &super::super::session_fork::ForkCreated, _| {
                            *captured.lock().unwrap() = Some(event.clone());
                        },
                    )
                });
                window
                    .update(cx, |chat, window, cx| {
                        chat.loaded = true;
                        chat.transcript
                            .update(cx, |view, cx| view.patch(0, history.clone(), cx));
                        // Edit temporarily displaces the draft, then restores it.
                        chat.input
                            .update(cx, |input, cx| input.set_text("keep draft".into(), cx));
                        // Both the keyboard action and prompt button use this path.
                        chat.transcript.update(cx, |view, cx| {
                            view.browse_step(-1, false, window, cx);
                        });
                        chat.recall_browse(true, window, cx);
                        assert!(chat.editing_last_turn.pending(), "{}", kind.id());
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(
                    created.lock().unwrap().is_none(),
                    "Edit only prepares a draft"
                );
                assert_eq!(locked(&db).unwrap().sessions().unwrap().len(), 1);
                window
                    .update(cx, |chat, _, cx| {
                        assert_eq!(chat.input.read(cx).content, "same prompt");
                        for command in ["/goal status", "/fork", "/commit", "/visualize chart"] {
                            chat.input
                                .update(cx, |input, cx| input.set_text(command.into(), cx));
                            chat.send(cx);
                            assert!(
                                chat.status.contains("Cancel message editing"),
                                "{command}: {}",
                                chat.status
                            );
                            assert_eq!(chat.input.read(cx).content, command);
                            assert!(chat.editing_last_turn.pending());
                            assert_eq!(locked(&db).unwrap().sessions().unwrap().len(), 1);
                        }
                        chat.input
                            .update(cx, |input, cx| input.set_text("edited prompt".into(), cx));
                        chat.send(cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                window
                    .update(cx, |chat, _, cx| {
                        assert!(!chat.editing_last_turn.pending(), "{}", chat.status);
                        assert_eq!(chat.input.read(cx).content, "keep draft");
                        assert_eq!(
                            chat.summary.provider_id.as_deref(),
                            Some("original-session")
                        );
                    })
                    .unwrap();
                let event = created
                    .lock()
                    .unwrap()
                    .take()
                    .expect("Send opens the edited branch");
                assert!(event.portable);
                assert!(
                    event.draft.is_none(),
                    "The edited prompt is a submission, not another draft"
                );
                assert_eq!(event.session.provider, kind.id());
                assert!(event.session.provider_id.is_none());
                let store = locked(&db).unwrap();
                assert_eq!(store.load(source).unwrap().rows, history);
                assert_eq!(store.load(event.session.id).unwrap().rows, history[..2]);
                let queue = store.follow_ups(event.session.id).unwrap();
                assert_eq!(queue.messages.len(), 1);
                assert_eq!(queue.messages[0].text, "edited prompt");
                assert_eq!(
                    store
                        .setting(&format!("submitted-edit:{}", event.session.id))
                        .unwrap()
                        .as_deref(),
                    Some(queue.messages[0].id.as_str())
                );
                let child = cx.new(|cx| Conversation::new(event.session.clone(), db.clone(), cx));
                child.update(cx, |chat, cx| {
                    chat.follow_ups.state = queue;
                    // Release the store lock before consuming the one-shot intent.
                    assert!(chat.follow_ups.state.paused);
                    let _ = cx;
                });
                let seed = store
                    .agent_settings(event.session.id)
                    .unwrap()
                    .unwrap()
                    .fork_context
                    .unwrap();
                assert!(seed.contains("kept reply"));
                assert!(!seed.contains("discarded reply"));
            }
        }
        // Even a provider with native rewind needs a fallback before it has a binding.
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("omp", "/project").unwrap();
        summary.has_messages = true;
        let mut history = Transcript::default();
        history.begin("user");
        history.append("unbound prompt");
        store.write_rows(summary.id, 0, &history.rows).unwrap();
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, window, cx| {
                chat.loaded = true;
                chat.transcript
                    .update(cx, |view, cx| view.patch(0, history.rows.clone(), cx));
                chat.edit_message(0, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(locked(&db).unwrap().sessions().unwrap().len(), 1);
        window
            .update(cx, |chat, _, cx| {
                assert!(chat.editing_last_turn.pending());
                assert_eq!(chat.input.read(cx).content, "unbound prompt");
                assert!(chat.cancel_edit_last_turn(cx));
                assert!(chat.input.read(cx).content.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn edit_context_branch_refuses_history_that_changed_since_it_was_displayed(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("claude", "/project").unwrap();
        summary.has_messages = true;
        let mut history = Transcript::default();
        history.begin("user");
        history.append("displayed prompt");
        store.write_rows(summary.id, 0, &history.rows).unwrap();
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, window, cx| {
                chat.loaded = true;
                chat.transcript
                    .update(cx, |view, cx| view.patch(0, history.rows.clone(), cx));
                history.rows[0].text = "new prompt from another window".into();
                locked(&db)
                    .unwrap()
                    .write_rows(chat.summary.id, 0, &history.rows)
                    .unwrap();
                chat.edit_message(0, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |chat, _, _| {
                assert!(!chat.fork_pending);
                assert!(
                    chat.status.contains("Conversation changed"),
                    "{}",
                    chat.status
                );
                let store = locked(&db).unwrap();
                assert_eq!(store.sessions().unwrap().len(), 1);
                assert_eq!(store.load(chat.summary.id).unwrap().rows, history.rows);
            })
            .unwrap();
    }

    #[gpui::test]
    fn keyboard_browsing_preserves_draft_and_ime_then_returns_focus(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::input::bind(cx);
            crate::shell::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut summary = store.create("omp", "/project").unwrap();
        summary.has_messages = true;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, window, cx| {
                chat.loaded = true;
                let mut history = Transcript::default();
                history.begin("user");
                history.append("original prompt");
                history.begin("assistant");
                history.append("reply");
                chat.transcript
                    .update(cx, |view, cx| view.patch(0, history.rows, cx));
                chat.input
                    .update(cx, |input, cx| input.set_text("unsent draft".into(), cx));
                window.focus(&chat.input.focus_handle(cx), cx);
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes("up down");
        window
            .update(visual, |chat, _, cx| {
                assert!(
                    !chat.transcript.read(cx).browsing(),
                    "ordinary draft navigation stays in the input"
                );
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
            })
            .unwrap();
        visual.simulate_keystrokes("alt-up");
        visual.refresh().unwrap();
        window
            .update(visual, |chat, _, cx| {
                assert_eq!(
                    chat.transcript.read(cx).browse_selected().unwrap().2,
                    "original prompt"
                );
            })
            .unwrap();
        let next = visual.debug_bounds("browse-next").unwrap();
        visual.simulate_click(next.center(), Default::default());
        window
            .update(visual, |chat, _, cx| {
                assert_eq!(
                    chat.transcript.read(cx).browse_selected().unwrap().2,
                    "reply"
                );
            })
            .unwrap();
        visual.refresh().unwrap();
        let recall = visual.debug_bounds("browse-recall").unwrap();
        visual.simulate_click(recall.center(), Default::default());
        window
            .update(visual, |chat, _, cx| {
                assert!(chat.transcript.read(cx).browsing());
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
            })
            .unwrap();
        visual.refresh().unwrap();
        let previous = visual.debug_bounds("browse-previous").unwrap();
        visual.simulate_click(previous.center(), Default::default());
        visual.refresh().unwrap();
        let copy = visual.debug_bounds("browse-copy").unwrap();
        visual.simulate_click(copy.center(), Default::default());
        visual.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("original prompt")
            )
        });
        visual.simulate_keystrokes("j k up c escape");
        window
            .update(visual, |chat, window, cx| {
                assert!(!chat.transcript.read(cx).browsing());
                assert!(chat.input.focus_handle(cx).is_focused(window));
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
                chat.input
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
            })
            .unwrap();
        visual.refresh().unwrap();
        visual.simulate_keystrokes("up r");
        window
            .update(visual, |chat, window, cx| {
                assert!(!chat.transcript.read(cx).browsing());
                assert_eq!(chat.input.read(cx).content.as_str(), "original prompt");
                assert!(chat.input.focus_handle(cx).is_focused(window));
                chat.input
                    .update(cx, |input, cx| input.set_text("unsent draft".into(), cx));
            })
            .unwrap();
        visual.simulate_keystrokes("alt-up");
        window
            .update(visual, |chat, window, cx| {
                assert!(chat.transcript.read(cx).browsing());
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
                chat.recall_browse(false, window, cx);
                assert!(chat.transcript.read(cx).browsing());
                chat.exit_browse(window, cx);
                assert!(chat.input.focus_handle(cx).is_focused(window));
                assert_eq!(chat.input.read(cx).content.as_str(), "unsent draft");
            })
            .unwrap();
    }
}
