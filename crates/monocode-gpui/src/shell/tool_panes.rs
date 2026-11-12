//! Browser/computer sessions live beside the current work, and can keep running
//! without a mounted pane. Minimize changes presentation, never ownership.
use super::*;

impl Shell {
    #[cfg(feature = "ui-audit")]
    pub(crate) fn audit_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.starts_with('{') {
            self.audit_claude_action(action, window, cx);
            return;
        }
        match action {
            "claude-web" => {
                let summary = locked(&self.store)
                    .and_then(|store| store.create("claude-web", &self.workspace.project));
                if let Ok(summary) = summary {
                    let id = summary.id;
                    self.add(summary, cx);
                    self.activate_session(id, window, cx);
                }
                if let Err(error) =
                    crate::claude_web::open_account(monocode_core::accounts::DEFAULT, cx)
                {
                    self.error = Some(error);
                }
            }
            "split-terminal" => {
                self.workspace.preferences.set_terminal_placement("title");
                self.split_title_terminal(window, cx);
            }
            "pin-active" => {
                if let Some(tab) = self.active_title_tab(cx) {
                    self.toggle_pin_tab(tab, cx);
                }
            }
            "pin-visible" => {
                for tab in self.visible_tabs(cx) {
                    if !self.tab_pinned(&tab) {
                        self.toggle_pin_tab(tab, cx);
                    }
                }
            }
            "freebuff-smoke" => {
                // Explicit live-provider audit, confined to a caller-supplied fixture.
                let Some(cwd) = std::env::var_os("MONOCODE_FREEBUFF_SMOKE_CWD") else {
                    return;
                };
                let cwd = std::path::PathBuf::from(cwd);
                let result = (|| {
                    let store = locked(&self.store)?;
                    let summary = store.create("freebuff", &cwd.to_string_lossy())?;
                    store.title(summary.id, "Freebuff live verification")?;
                    Ok::<_, String>(summary)
                })();
                match result {
                    Ok(summary) => {
                        let id = summary.id;
                        self.add(summary, cx);
                        self.activate_session(id, window, cx);
                        if let Some(chat) = self.sessions.get(&id) {
                            chat.update(cx, |chat, cx| chat.quick_submit(
                                "Read smoke.txt using your file or shell tool. Explain briefly what you are checking, then report the exact marker from the file. Do not change any files.".into(),
                                monocode_core::agent::Settings::default(), cx));
                        }
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            "freebuff-follow-up" => {
                let Some(cwd) = std::env::var_os("MONOCODE_FREEBUFF_SMOKE_CWD") else {
                    return;
                };
                if let Some(chat) = self
                    .workspace
                    .active
                    .map(|pane| self.workspace.session_for_pane(pane))
                    .and_then(|id| self.sessions.get(&id))
                    .filter(|chat| {
                        let chat = chat.read(cx);
                        chat.summary.provider == "freebuff"
                            && chat.summary.cwd == cwd.to_string_lossy()
                    })
                    .cloned()
                {
                    chat.update(cx, |chat, cx| chat.quick_submit(
                        "What exact marker did you just read from smoke.txt? Answer from our conversation without using tools.".into(),
                        monocode_core::agent::Settings::default(), cx));
                }
            }
            "browser" => self.open_browser(window, cx),
            "computer" => self.open_computer_use(window, cx),
            "minimize-browser" | "minimize-computer" => {
                let view = if action == "minimize-browser" {
                    app_views::AppView::Browser
                } else {
                    app_views::AppView::ComputerUse
                };
                if let Some(pane) = self.workspace.view_pane(&TitleTab::App(view)) {
                    self.minimize_tool_pane(pane, window, cx);
                }
            }
            "context" => {
                if let Some(chat) = self
                    .workspace
                    .active
                    .and_then(|id| self.sessions.get(&id))
                    .cloned()
                {
                    chat.update(cx, |chat, cx| chat.audit_toggle_context(window, cx));
                }
            }
            "stash" => {
                let existing = self
                    .workspace
                    .active
                    .map(|pane| self.workspace.session_for_pane(pane))
                    .filter(|id| self.session_summaries.contains_key(id))
                    .or_else(|| self.session_summaries.keys().next().copied());
                let id = existing.or_else(|| {
                    // Audit fixtures use isolated data and never start inference.
                    let summary = {
                        let store = locked(&self.store).ok()?;
                        let summary = store.create("codex", &self.workspace.project).ok()?;
                        store
                            .title(summary.id, "Review browser interactions")
                            .ok()?;
                        store
                            .sessions()
                            .ok()?
                            .into_iter()
                            .find(|s| s.id == summary.id)?
                    };
                    let id = summary.id;
                    self.add(summary, cx);
                    self.order.insert(0, id);
                    Some(id)
                });
                if let Some(id) = id {
                    self.toggle_stashed_sessions(&[id], cx);
                }
            }
            "theme-light" | "theme-dark" => {
                self.workspace.preferences.theme = if action == "theme-light" {
                    "light"
                } else {
                    "dark"
                }
                .into();
                if let Some(appearance) = self
                    .workspace
                    .project_appearance
                    .get_mut(&self.workspace.project)
                {
                    appearance.theme = None;
                }
                self.apply_preferences(cx);
                self.invalidate_chrome(cx);
                cx.refresh_windows();
            }
            "close-tools" => {
                let panes: Vec<_> = self
                    .workspace
                    .mono_panes
                    .iter()
                    .filter_map(|(id, t)| {
                        matches!(
                            t,
                            TitleTab::App(
                                app_views::AppView::Browser | app_views::AppView::ComputerUse
                            )
                        )
                        .then_some(*id)
                    })
                    .collect();
                for pane in panes {
                    self.close_pane(pane, window, cx);
                }
            }
            _ => (),
        }
        cx.notify();
    }
    pub(super) fn is_background_tool(view: app_views::AppView) -> bool {
        matches!(
            view,
            app_views::AppView::Browser | app_views::AppView::ComputerUse
        )
    }
    pub(super) fn show_tool_pane(
        &mut self,
        view: app_views::AppView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut before = self.active_leaves();
        let departure = self
            .tool_departures
            .iter()
            .find_map(|(id, leaving)| (*leaving == view).then_some(*id));
        self.minimized_tools.remove(&view);
        self.tool_departures.retain(|_, leaving| *leaving != view);
        if let Some(pane) = self.workspace.view_pane(&TitleTab::App(view)) {
            self.open_view_pane(pane, window, cx);
            return;
        }
        let target = if self.app_view_open() || self.search_page() {
            self.resolve_mono_target(super::mono_panes::APP_VIEW, cx)
        } else if self.mono_active(cx) {
            self.resolve_mono_target(super::mono_panes::MONO_VIEW, cx)
        } else if let Some(pane) = self.workspace.active {
            pane
        } else {
            self.pending_tool_open = Some(view);
            self.ensure_project_session(window, cx);
            return;
        };
        self.active_app_view = None;
        if let Some(pane) = self
            .workspace
            .place_mono(TitleTab::App(view), target, Edge::Right)
        {
            if let Some(old) = departure {
                for leaf in &mut before {
                    if leaf.id == old {
                        leaf.id = pane;
                    }
                }
            }
            self.open_view_pane(pane, window, cx);
            self.begin_pane_motion(before, cx);
        }
    }
    pub(super) fn minimize_tool_pane(
        &mut self,
        pane: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(TitleTab::App(view)) = self.workspace.mono_panes.get(&pane).cloned() else {
            return;
        };
        if !Self::is_background_tool(view) {
            return;
        }
        let before = self.active_leaves();
        let next = self.workspace.tab_of(pane).and_then(|tab| {
            self.workspace
                .layout(tab)
                .leaf_ids()
                .into_iter()
                .find(|id| *id != pane)
        });
        if !self.workspace.close_pane(pane) {
            self.workspace.close(pane);
        }
        self.workspace.mono_panes.remove(&pane);
        self.minimized_tools.insert(view, next.unwrap_or(0));
        self.navigation_revision += 1;
        if !cx.reduce_motion() {
            self.tool_departures.insert(pane, view);
        }
        self.settle_mono_panes(window, cx);
        if let Some(next) = next.filter(|id| self.workspace.tab_of(*id).is_some()) {
            self.open(next, window, cx);
        } else {
            self.ensure_project_session(window, cx);
        }
        self.begin_pane_motion(before, cx);
        self.persist(cx);
        cx.notify();
    }
    pub(super) fn restore_minimized_tool(
        &mut self,
        view: app_views::AppView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .minimized_tools
            .remove(&view)
            .filter(|id| self.workspace.tab_of(*id).is_some());
        if let Some(target) = target {
            self.open(target, window, cx);
        }
        self.show_tool_pane(view, window, cx);
    }
    pub(super) fn minimized_tools_footer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target: Vec<_> = [app_views::AppView::Browser, app_views::AppView::ComputerUse]
            .into_iter()
            .filter(|v| self.minimized_tools.contains_key(v))
            .collect();
        if target.is_empty() {
            return None;
        }
        let classic = self.workspace.boxy_layout();
        let mut group = div()
            .id("background-tools-footer")
            .debug_selector(|| "background-tools-footer".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(super::terminal_dock::FOOTER_GAP))
            .when(!classic, |d| {
                d.mr(px(super::terminal_dock::FOOTER_GAP)).pb(px(2.))
            });
        for view in target {
            let label = view.label();
            let icon_name = view.icon();
            let status = match view {
                app_views::AppView::Browser => self
                    .browser
                    .as_ref()
                    .map(|b| b.read(cx).background_status()),
                app_views::AppView::ComputerUse => self
                    .computer_use
                    .as_ref()
                    .map(|v| v.read(cx).background_status()),
                _ => None,
            };
            let restore_id = SharedString::from(format!("restore-tool-{}", label));
            let close_id = SharedString::from(format!("close-minimized-tool-{}", label));
            let chip = div()
                .id(restore_id)
                .debug_selector(move || format!("restore-tool-{label}"))
                .role(Role::Button)
                .aria_label(match &status {
                    Some(s) => format!("Restore {label} ({s})"),
                    None => format!("Restore {label}"),
                })
                .h(px(20.))
                .map(|d| {
                    if classic {
                        d.px(px(6.)).rounded_md()
                    } else {
                        d.px_2().rounded_full()
                    }
                })
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(5.))
                .whitespace_nowrap()
                .cursor_pointer()
                .bg(content(0.06))
                .hover(|s| s.bg(content(0.12)))
                .child(icon(icon_name, 12.).text_color(content(0.7)))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(0.85))
                        .child(label),
                )
                .when_some(status, |d, s| {
                    d.child(
                        div()
                            .text_size(px(10.))
                            .text_color(content(0.45))
                            .child(format!("· {s}")),
                    )
                })
                .child(div().size(px(5.)).rounded_full().bg(gpui::rgb(0x4ade80)))
                .child(
                    div()
                        .id(close_id)
                        .debug_selector(move || format!("close-minimized-tool-{label}"))
                        .role(Role::Button)
                        .aria_label(format!("Close {label} and revoke agent access"))
                        .size(px(14.))
                        .flex_shrink_0()
                        .rounded(px(2.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(content(0.15)))
                        .child(icon("x", 10.).text_color(content(0.5)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.minimized_tools.remove(&view);
                            this.release_closed_view(&TitleTab::App(view), cx);
                            this.update_chat_visibility(cx);
                            this.persist(cx);
                            cx.notify();
                        })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.restore_minimized_tool(view, window, cx);
                }));
            group = group.child(chip);
        }
        Some(group.into_any_element())
    }

    #[cfg(test)]
    pub(super) fn minimized_tool_callouts(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.minimized_tools_footer(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn tool_motion_reverses_from_painted_geometry_and_minimize_keeps_the_live_entity(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{Duration, Instant};
        let (window, _, chat) = super::super::tests::window(cx);
        let root = std::env::temp_dir().join(format!(
            "monocode-tool-motion-{}",
            monocode_core::mono::new_id()
        ));
        window
            .update(cx, |shell, w, cx| {
                shell.browser = Some(cx.new(|cx| {
                    crate::browser::Browser::new(shell.workspace.project.clone(), root, cx)
                }));
                shell.open(chat, w, cx);
                shell.open_browser(w, cx);
                let pane = shell
                    .workspace
                    .view_pane(&TitleTab::App(app_views::AppView::Browser))
                    .unwrap();
                let motion = shell
                    .pane_motion
                    .as_ref()
                    .expect("opening uses the workspace spring");
                motion.slide.freeze_elapsed(Duration::from_millis(40));
                let painted = shell
                    .active_leaves()
                    .into_iter()
                    .find(|leaf| leaf.id == pane)
                    .unwrap();
                assert!(painted.rect.w > 0. && painted.rect.w < 0.5);
                let entity = shell.browser.as_ref().unwrap().entity_id();
                shell.minimize_tool_pane(pane, w, cx);
                assert_eq!(shell.browser.as_ref().unwrap().entity_id(), entity);
                assert_eq!(
                    shell.tool_departures.get(&pane),
                    Some(&app_views::AppView::Browser)
                );
                let closing = shell.pane_motion.as_ref().unwrap();
                assert!(
                    (closing
                        .leaving
                        .iter()
                        .find(|(leaf, _, _)| leaf.id == pane)
                        .unwrap()
                        .0
                        .rect
                        .w
                        - painted.rect.w)
                        .abs()
                        < 0.001
                );
                closing.slide.freeze_elapsed(Duration::from_millis(35));
                let current = shell
                    .active_leaves()
                    .into_iter()
                    .find(|leaf| leaf.id == pane)
                    .unwrap();
                shell.restore_minimized_tool(app_views::AppView::Browser, w, cx);
                let pane = shell
                    .workspace
                    .view_pane(&TitleTab::App(app_views::AppView::Browser))
                    .unwrap();
                let restored = shell.pane_motion.as_ref().unwrap();
                assert!(
                    (restored.from[&pane].w - current.rect.w).abs() < 0.001,
                    "restoring mid-close preserves drawn width"
                );
                assert_eq!(restored.slide.at(Instant::now()).0, 0.);
                assert!(shell.tool_departures.is_empty());
                assert_eq!(shell.browser.as_ref().unwrap().entity_id(), entity);
                cx.set_reduce_motion(true);
                shell.minimize_tool_pane(pane, w, cx);
                assert!(shell.pane_motion.is_none());
                assert!(shell.tool_departures.is_empty());
            })
            .unwrap();
    }
    #[gpui::test]
    fn minimized_sessions_use_a_structured_card_and_restore_without_losing_other_sessions(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (window, _, chat) = super::super::tests::window(cx);
        let root = std::env::temp_dir().join(format!(
            "monocode-tool-card-{}",
            monocode_core::mono::new_id()
        ));
        window
            .update(cx, |shell, w, cx| {
                shell.browser = Some(cx.new(|cx| {
                    crate::browser::Browser::new(shell.workspace.project.clone(), root.clone(), cx)
                }));
                shell.computer_use =
                    Some(cx.new(|cx| crate::computer_use::ComputerUse::new(root, cx)));
                for view in [app_views::AppView::Browser, app_views::AppView::ComputerUse] {
                    shell.open_title_tab(&TitleTab::App(view), w, cx);
                    let pane = shell.workspace.view_pane(&TitleTab::App(view)).unwrap();
                    shell.minimize_tool_pane(pane, w, cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let footer = visual.debug_bounds("background-tools-footer").unwrap();
        assert!(footer.size.width > px(0.));
        let browser = visual.debug_bounds("restore-tool-Browser").unwrap();
        let computer = visual.debug_bounds("restore-tool-Computer Use").unwrap();
        assert!(browser.right() <= computer.left());
        assert_eq!(browser.size.height, px(20.));
        visual.simulate_click(browser.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert!(
                    !shell
                        .minimized_tools
                        .contains_key(&app_views::AppView::Browser)
                );
                assert!(
                    shell
                        .minimized_tools
                        .contains_key(&app_views::AppView::ComputerUse)
                );
                assert!(
                    shell
                        .workspace
                        .view_pane(&TitleTab::App(app_views::AppView::Browser))
                        .is_some()
                );
                assert!(shell.workspace.tab_of(chat).is_some());
            })
            .unwrap();
        visual.refresh().unwrap();
        let minimize_button = visual.debug_bounds("minimize-tool-pane").unwrap();
        assert_eq!(minimize_button.size.width, px(20.));
        assert_eq!(minimize_button.size.height, px(20.));
        visual.simulate_click(minimize_button.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .read_with(visual, |shell, _| {
                assert!(
                    shell
                        .minimized_tools
                        .contains_key(&app_views::AppView::Browser)
                );
                assert!(
                    shell
                        .workspace
                        .view_pane(&TitleTab::App(app_views::AppView::Browser))
                        .is_none()
                );
            })
            .unwrap();
        let close_computer = visual
            .debug_bounds("close-minimized-tool-Computer Use")
            .unwrap();
        visual.simulate_click(close_computer.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert!(
                    !shell
                        .minimized_tools
                        .contains_key(&app_views::AppView::ComputerUse)
                );
                assert_eq!(shell.minimized_tools.len(), 1);
            })
            .unwrap();
    }
    #[gpui::test]
    fn minimizing_browser_preserves_a_sibling_terminal_and_unique_pane_ids(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (window, _, chat) = super::super::tests::window(cx);
        let root = std::env::temp_dir().join(format!(
            "monocode-tool-terminal-{}",
            monocode_core::mono::new_id()
        ));
        window
            .update(cx, |shell, window, cx| {
                shell.browser = Some(cx.new(|cx| {
                    crate::browser::Browser::new(shell.workspace.project.clone(), root, cx)
                }));
                shell.open(chat, window, cx);
                shell.split_title_terminal(window, cx);
                let terminal = shell.workspace.active.unwrap();
                let shell_id = shell.terminal_pane_views[&terminal].entity_id();
                shell.open(chat, window, cx);
                shell.open_browser(window, cx);
                let view = TitleTab::App(app_views::AppView::Browser);
                let browser = shell.workspace.view_pane(&view).unwrap();
                assert_ne!(browser, terminal);
                assert!(browser < 0 && terminal < 0);
                let tab = shell.workspace.tab_of(chat).unwrap();
                assert_eq!(shell.workspace.layout(tab).leaf_ids().len(), 3);
                shell.minimize_tool_pane(browser, window, cx);
                assert_eq!(shell.workspace.layout(tab).leaf_ids(), [chat, terminal]);
                assert_eq!(shell.terminal_pane_views[&terminal].entity_id(), shell_id);
                shell.restore_minimized_tool(app_views::AppView::Browser, window, cx);
                let restored = shell.workspace.view_pane(&view).unwrap();
                assert_ne!(restored, terminal);
                assert_eq!(shell.workspace.layout(tab).leaf_ids().len(), 3);
                assert_eq!(shell.terminal_pane_views[&terminal].entity_id(), shell_id);
                assert_eq!(shell.workspace.session_for_pane(terminal), chat);
            })
            .unwrap();
        cx.run_until_parked();
    }
    #[gpui::test]
    fn tools_open_right_of_chat_and_minimize_without_releasing_the_session(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (window, _, chat) = super::super::tests::window(cx);
        let root = std::env::temp_dir().join(format!(
            "monocode-tool-callout-{}",
            monocode_core::mono::new_id()
        ));
        window
            .update(cx, |shell, window, cx| {
                shell.browser = Some(cx.new(|cx| {
                    crate::browser::Browser::new(shell.workspace.project.clone(), root.clone(), cx)
                }));
                shell.computer_use =
                    Some(cx.new(|cx| crate::computer_use::ComputerUse::new(root.clone(), cx)));
                for view in [app_views::AppView::Browser, app_views::AppView::ComputerUse] {
                    shell.open(chat, window, cx);
                    let before = shell.workspace.tabs.clone();
                    shell.open_title_tab(&TitleTab::App(view), window, cx);
                    let pane = shell.workspace.view_pane(&TitleTab::App(view)).unwrap();
                    let layout = shell
                        .workspace
                        .layout(shell.workspace.tab_of(chat).unwrap());
                    let leaves = layout.leaves();
                    assert_eq!(leaves.len(), 2);
                    assert_eq!(leaves[0].id, chat);
                    assert_eq!(leaves[1].id, pane);
                    assert_eq!(leaves[1].rect.x, 0.5);
                    assert_eq!(shell.workspace.tabs, before);
                    let browser = shell.browser.as_ref().unwrap().entity_id();
                    let computer = shell.computer_use.as_ref().unwrap().entity_id();
                    shell.minimize_tool_pane(pane, window, cx);
                    assert!(shell.minimized_tools.contains_key(&view));
                    assert!(shell.workspace.view_pane(&TitleTab::App(view)).is_none());
                    assert_eq!(shell.workspace.active, Some(chat));
                    assert!(shell.minimized_tool_callouts(window, cx).is_some());
                    assert_eq!(shell.browser.as_ref().unwrap().entity_id(), browser);
                    assert_eq!(shell.computer_use.as_ref().unwrap().entity_id(), computer);
                    shell.restore_minimized_tool(view, window, cx);
                    assert!(!shell.minimized_tools.contains_key(&view));
                    let restored = shell.workspace.view_pane(&TitleTab::App(view)).unwrap();
                    shell.close_pane(restored, window, cx);
                    assert!(shell.minimized_tools.is_empty());
                }
            })
            .unwrap();
        cx.run_until_parked();
    }
}
