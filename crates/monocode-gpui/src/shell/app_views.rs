//! Application destinations share one navigation and focus boundary.
use super::*;
use crate::{automations, inbox, notes};

pub(super) use crate::workspace::AppView;

impl Shell {
    pub(super) fn open_computer_use(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        if self.computer_use.is_none() {
            let root = locked(&self.store)
                .map(|store| store.discovery_data_dir())
                .unwrap_or_else(|_| crate::data_dir());
            let view = cx.new(|cx| crate::computer_use::ComputerUse::new(root, cx));
            self.computer_use = Some(view);
        }
        self.show_app_view(AppView::ComputerUse, window, cx);
    }
    pub(super) fn open_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.minimized_tools.contains_key(&AppView::Browser) {
            self.restore_minimized_tool(AppView::Browser, window, cx);
            return;
        }
        let cwd = self
            .workspace
            .active
            .and_then(|id| self.sessions.get(&id))
            .filter(|chat| chat.read(cx).summary.cwd == self.workspace.project)
            .map(|chat| chat.read(cx).execution_cwd().to_owned())
            .unwrap_or_else(|| self.workspace.project.clone());
        self.open_browser_project(cwd, window, cx);
    }
    fn open_browser_project(&mut self, cwd: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.workspace.view_pane(&TitleTab::App(AppView::Browser))
            && self.browser.is_some()
        {
            self.open_view_pane(pane, window, cx);
            return;
        }
        self.prepare_app_view(window, cx);
        if self.browser.is_none() {
            let root = locked(&self.store)
                .map(|store| store.discovery_data_dir())
                .unwrap_or_else(|_| crate::data_dir());
            let view = cx.new(|cx| crate::browser::Browser::new(cwd.clone(), root, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, browser, event: &crate::browser::Event, _, cx| match event {
                    crate::browser::Event::Annotation { payload, paths } => {
                        this.browser_context(browser.clone(), payload.clone(), paths.clone(), cx)
                    }
                },
            ));
            self.browser = Some(view);
        }
        if let Some(browser) = &self.browser {
            browser.update(cx, |view, cx| view.set_project(cwd, cx));
        }
        self.show_app_view(AppView::Browser, window, cx);
    }
    pub(super) fn route_web_link(
        &mut self,
        action: &crate::web_links::Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lower = action.url.to_ascii_lowercase();
        if lower.starts_with("mailto:") {
            self.web_link_revision += 1;
            cx.open_url(&action.url);
            return;
        }
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return;
        }
        let Ok(url) = monocode_core::browser::address(&action.url) else {
            return;
        };
        let cwd = action.cwd.clone().unwrap_or_else(|| {
            self.workspace
                .active
                .and_then(|id| self.sessions.get(&id))
                .filter(|chat| chat.read(cx).summary.cwd == self.workspace.project)
                .map(|chat| chat.read(cx).execution_cwd().to_owned())
                .unwrap_or_else(|| self.workspace.project.clone())
        });
        let root = locked(&self.store)
            .map(|store| store.discovery_data_dir())
            .unwrap_or_else(|_| crate::data_dir());
        let revision = self.navigation_revision;
        self.web_link_revision += 1;
        let link_revision = self.web_link_revision;
        let action = action.clone();
        let work_cwd = cwd.clone();
        let work = cx.background_executor().spawn(async move {
            action.embedded.unwrap_or_else(|| {
                monocode_core::browser::link_destination(&root, &work_cwd).unwrap_or(false)
            }) ^ action.invert
        });
        cx.spawn_in(window, async move |this, cx| {
            let embedded = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.navigation_revision != revision || this.web_link_revision != link_revision {
                    return;
                }
                if embedded {
                    this.open_browser_project(cwd, window, cx);
                    if let Some(browser) = &this.browser {
                        browser.update(cx, |browser, cx| browser.open_url(url.as_str(), true, cx));
                    }
                } else {
                    cx.open_url(url.as_str());
                }
            });
        })
        .detach();
    }
    fn browser_context(
        &mut self,
        browser: Entity<crate::browser::Browser>,
        payload: String,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let project = browser.read(cx).project().to_owned();
        let session = self
            .workspace
            .active
            .and_then(|id| self.sessions.get(&id).cloned())
            .filter(|chat| chat.read(cx).execution_cwd() == project);
        let Some(session) = session else {
            browser.update(cx, |view, cx| {
                view.acknowledge_annotation(
                    false,
                    Some(
                        "Open a conversation in this browser project before sending its context."
                            .into(),
                    ),
                    cx,
                )
            });
            return;
        };
        let expected = match session.read(cx).external_context_attachments(cx) {
            Ok(paths) => paths,
            Err(e) => {
                browser.update(cx, |view, cx| {
                    view.acknowledge_annotation(false, Some(e), cx)
                });
                return;
            }
        };
        let mut all = expected.clone();
        for path in &paths {
            if !all.contains(path) {
                all.push(path.clone());
            }
        }
        let work = cx
            .background_executor()
            .spawn(async move { monocode_core::composer::validate_attachments(&all) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if browser.read(cx).project() != project {
                    return;
                }
                let result = result.and_then(|_| {
                    session.update(cx, |chat, cx| {
                        chat.accept_external_context(&project, &expected, &payload, paths, cx)
                    })
                });
                let success = result.is_ok();
                browser.update(cx, |view, cx| {
                    view.acknowledge_annotation(success, result.err(), cx)
                });
                if success {
                    let id = session.read(cx).summary.id;
                    this.open(id, window, cx);
                }
            });
        })
        .detach();
    }
    pub(super) fn app_view_open(&self) -> bool {
        self.active_app_view.is_some()
    }

    pub(super) fn app_view_label(&self) -> Option<&'static str> {
        self.active_app_view.map(|view| match view {
            AppView::Inbox => "Inbox",
            AppView::Notes => "Notes",
            AppView::Automations => "Automations",
            AppView::Usage => "Usage",
            AppView::Limits => "Limits",
            AppView::ProviderLimits => "Provider limits",
            AppView::ComputerUse => "Computer Use",
            AppView::Browser => "Browser",
        })
    }

    pub(super) fn app_title_tab(
        &self,
        view: AppView,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let active = self.active_app_view == Some(view);
        let close = active || width >= TAB_CLOSE_MIN_WIDTH;
        div()
            .id(SharedString::from(format!(
                "app-title-tab-{}",
                view.label()
            )))
            .debug_selector(move || format!("app-title-tab-{}", view.label()))
            .group("app-title-tab")
            .role(Role::Tab)
            .aria_label(view.label())
            .aria_selected(active)
            .cursor_pointer()
            .w(px(width))
            .h(px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .relative()
            .child(
                title_tab_plate(active, false)
                    .text_color(content(if active { 1. } else { 0.5 }))
                    .w_full()
                    .min_w_0()
                    .when(close && width >= TAB_CLOSE_MIN_WIDTH, |d| d.pr_7())
                    .when(width < NARROW_TAB, |d| {
                        d.px(px(((width - TAB_TILE.w) / 2.).max(0.)))
                    })
                    .gap(px(TAB_TILE_GAP))
                    .group_hover("app-title-tab", |s| {
                        s.text_color(content(1.)).bg(title_tab_fill(active, true))
                    })
                    .child(mark_tile(
                        &TAB_TILE,
                        Face::Neutral,
                        icon(view.icon(), 14.).text_color(crate::tab_tile::tile_ink()),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(TITLE_TAB_TEXT_SIZE))
                            .child(view.label()),
                    ),
            )
            .when(close, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!(
                            "close-app-tab-{}",
                            view.label()
                        )))
                        .debug_selector(move || format!("close-app-tab-{}", view.label()))
                        .role(Role::Button)
                        .aria_label(format!("Close {}", view.label()))
                        .absolute()
                        .right_1()
                        .top(px(10.))
                        .size(px(20.))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.)
                        .group_hover("app-title-tab", |s| s.opacity(1.))
                        .hover(|s| s.bg(content(0.1)))
                        .child(icon("close", 12.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_title_tabs(&[TitleTab::App(view)], None, window, cx);
                        })),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, _, cx| {
                    this.start_tab_drag(TitleTab::App(view), event, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(
                        MenuTarget::AppTab(view),
                        Anchor::Point(event.position),
                        window,
                        cx,
                    )
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_title_tabs(&[TitleTab::App(view)], None, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if std::mem::take(&mut this.skip_tab_click) {
                    return;
                }
                this.open_title_tab(&TitleTab::App(view), window, cx);
            }))
    }
    /// Reads how many notes the store holds for the sidebar's Notes row.
    pub(super) fn load_note_count(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.list_notes().map(|notes| notes.len()) });
        cx.spawn(async move |this, cx| {
            let Ok(count) = work.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.note_count != Some(count) {
                    this.note_count = Some(count);
                    this.notify_sidebar(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn leave_app_views(&mut self, cx: &mut Context<Self>) {
        if self.active_app_view == Some(AppView::Browser)
            && let Some(browser) = &self.browser
        {
            browser.update(cx, |view, cx| view.set_visible(false, cx));
        }
        if self.active_app_view == Some(AppView::ComputerUse)
            && let Some(view) = &self.computer_use
        {
            view.update(cx, |view, cx| view.set_visible(false, cx));
        }
        if self.active_app_view == Some(AppView::Notes)
            && let Some(notes) = &self.notes
        {
            notes.update(cx, |notes, cx| notes.flush(cx));
        }
        self.active_app_view = None;
        self.invalidate_chrome(cx);
    }

    pub(super) fn close_app_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_app_view.is_none()
            && let Some(pane) = self
                .workspace
                .active
                .filter(|p| matches!(self.workspace.mono_panes.get(p), Some(TitleTab::App(_))))
        {
            self.close_pane(pane, window, cx);
            return;
        }
        self.leave_app_views(cx);
        if self.workspace.active.is_none() {
            let previous = self
                .workspace
                .project_focus
                .get(&self.workspace.project)
                .copied()
                .filter(|id| self.workspace.tab_of(*id).is_some());
            if let Some(id) = previous {
                self.activate_session(id, window, cx);
            }
        }
        self.ensure_project_session(window, cx);
        self.update_chat_visibility(cx);
        self.sync_right_panel(cx);
        self.focus_active(window, cx);
        if let Some(tab) = self.active_title_tab(cx) {
            self.remember_title_tab(tab);
        }
        self.persist(cx);
        cx.notify();
    }

    fn prepare_app_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_app_search(cx);
        self.close_preview(cx);
        self.close_menu(cx);
        if self.settings.is_some() {
            self.close_settings(window, cx);
        }
        if let Some(monos) = self.monos.clone() {
            monos.update(cx, |monos, cx| monos.close(cx));
        }
        self.navigation_revision += 1;
        self.review_focused = false;
        self.pending_composer_focus = None;
    }

    fn show_app_view(&mut self, view: AppView, window: &mut Window, cx: &mut Context<Self>) {
        if Self::is_background_tool(view) {
            self.show_tool_pane(view, window, cx);
            return;
        }
        if let Some(pane) = self.workspace.view_pane(&TitleTab::App(view)) {
            self.open_view_pane(pane, window, cx);
            return;
        }
        if self.active_app_view != Some(view) {
            self.leave_app_views(cx);
        }
        self.active_app_view = Some(view);
        if view == AppView::Browser
            && let Some(browser) = &self.browser
        {
            browser.update(cx, |view, cx| view.set_visible(true, cx));
        }
        if view == AppView::ComputerUse
            && let Some(view) = &self.computer_use
        {
            view.update(cx, |view, cx| view.set_visible(true, cx));
        }
        self.remember_title_tab(TitleTab::App(view));
        self.reveal_active_tab(cx);
        self.update_chat_visibility(cx);
        self.sync_right_panel(cx);
        self.invalidate_chrome(cx);
        self.focus_app_view(window, cx);
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn app_view_body(&self) -> Option<AnyElement> {
        self.body_for_app_view(self.active_app_view?)
    }
    pub(super) fn body_for_app_view(&self, view: AppView) -> Option<AnyElement> {
        match view {
            AppView::Notes => self.notes.clone().map(IntoElement::into_any_element),
            AppView::Inbox => self.inbox.clone().map(IntoElement::into_any_element),
            AppView::Automations => self.automations.clone().map(IntoElement::into_any_element),
            AppView::Usage => self
                .usage_dashboard
                .clone()
                .map(IntoElement::into_any_element),
            AppView::Limits => self
                .limits_dashboard
                .clone()
                .map(IntoElement::into_any_element),
            AppView::ProviderLimits => self
                .provider_limits
                .clone()
                .map(IntoElement::into_any_element),
            AppView::ComputerUse => self.computer_use.clone().map(IntoElement::into_any_element),
            AppView::Browser => self.browser.clone().map(IntoElement::into_any_element),
        }
    }

    pub(super) fn focus_app_view(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.active_app_view else {
            return false;
        };
        self.focus_named_app_view(view, window, cx)
    }
    pub(super) fn focus_named_app_view(
        &self,
        view: AppView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let focus = match Some(view) {
            Some(AppView::Notes) => self.notes.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Inbox) => self.inbox.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Automations) => {
                self.automations.as_ref().map(|view| view.focus_handle(cx))
            }
            Some(AppView::Usage) => self
                .usage_dashboard
                .as_ref()
                .map(|view| view.focus_handle(cx)),
            Some(AppView::Limits) => self
                .limits_dashboard
                .as_ref()
                .map(|view| view.focus_handle(cx)),
            Some(AppView::ProviderLimits) => self
                .provider_limits
                .as_ref()
                .map(|view| view.focus_handle(cx)),
            Some(AppView::ComputerUse) => {
                self.computer_use.as_ref().map(|view| view.focus_handle(cx))
            }
            Some(AppView::Browser) => self.browser.as_ref().map(|view| view.focus_handle(cx)),
            None => return false,
        };
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        true
    }

    pub(super) fn open_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        if self.notes.is_none() {
            let view = cx.new(|cx| notes::Notes::new(self.store.clone(), cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &notes::Event, window, cx| match event {
                    notes::Event::Close => this.close_app_view(window, cx),
                    notes::Event::OpenSource(id) => this.open(*id, window, cx),
                    notes::Event::AddToChat(note) => this.note_to_chat(note.clone(), window, cx),
                },
            ));
            self.app_view_events
                .push(cx.observe(&view, |this, notes, cx| {
                    if let Some(count) = notes.read(cx).count()
                        && this.note_count != Some(count)
                    {
                        this.note_count = Some(count);
                        this.notify_sidebar(cx);
                    }
                }));
            self.notes = Some(view);
        }
        if let Some(notes) = &self.notes {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            notes.update(cx, |notes, cx| {
                notes.set_appearances(self.workspace.project_appearance.clone(), cx);
                notes.set_context(cwd, projects, cx);
                notes.refresh(cx);
            });
        }
        self.show_app_view(AppView::Notes, window, cx);
    }

    pub(super) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_background_inbox(window, cx);
        if let Some(inbox) = &self.inbox {
            inbox.update(cx, |inbox, cx| inbox.refresh(cx));
        }
        self.show_app_view(AppView::Inbox, window, cx);
    }

    pub(super) fn ensure_background_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.is_none() {
            let projects = self.workspace.projects.iter().map(Into::into).collect();
            let cwd = self.workspace.project.clone().into();
            let view = cx.new(|cx| inbox::Inbox::new(self.store.clone(), projects, cwd, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &inbox::Event, window, cx| match event {
                    inbox::Event::Close => this.close_app_view(window, cx),
                    inbox::Event::OpenSession(id) => this.open(*id, window, cx),
                    inbox::Event::StartSession { item, prompt } => {
                        this.start_inbox_session(item.as_ref().clone(), prompt.clone(), cx);
                    }
                    inbox::Event::ItemsChanged(items) => {
                        this.inbox_automation_events(items.clone(), cx)
                    }
                },
            ));
            self.app_view_events
                .push(cx.observe(&view, |this, inbox, cx| {
                    if let Some(automations) = &this.automations {
                        let connections = inbox
                            .read(cx)
                            .connection_statuses()
                            .into_iter()
                            .map(|(provider, (connected, _))| (provider, connected))
                            .collect();
                        automations
                            .update(cx, |view, cx| view.set_trigger_connections(connections, cx));
                    }
                    this.invalidate_chrome(cx);
                    this.sync_settings(cx);
                    cx.notify();
                }));
            self.inbox = Some(view);
        }
        if let Some(inbox) = &self.inbox {
            let projects = self.workspace.projects.iter().map(Into::into).collect();
            let cwd = self.workspace.project.clone().into();
            inbox.update(cx, |inbox, cx| {
                inbox.set_appearances(self.workspace.project_appearance.clone(), cx);
                inbox.set_context(projects, cwd, cx);
            });
        }
    }

    pub(super) fn open_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.automation_state.service.clone() else {
            self.automation_state.open_requested = Some(self.navigation_revision);
            self.initialize_automations(cx);
            return;
        };
        self.prepare_app_view(window, cx);
        if self.automations.is_none() {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            let view = cx.new(|cx| automations::Automations::new(service, cwd, projects, cx));
            view.update(cx, |view, cx| view.set_database(self.store.clone(), cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &automations::Event, window, cx| match event {
                    automations::Event::Close => this.close_app_view(window, cx),
                    automations::Event::Launch(run) => {
                        this.launch_automation(run.as_ref().clone(), true, cx)
                    }
                    automations::Event::OpenSession(id) => {
                        let native = locked(&this.store)
                            .ok()
                            .and_then(|store| store.resolve_existing_session_id(id));
                        if let Some(id) = native {
                            this.open(id, window, cx);
                        }
                    }
                },
            ));
            self.automations = Some(view);
        }
        if let Some(view) = &self.automations {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            view.update(cx, |view, cx| {
                view.set_appearances(self.workspace.project_appearance.clone(), cx);
                let connections = self
                    .inbox
                    .as_ref()
                    .map(|inbox| inbox.read(cx).connection_statuses())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(provider, (connected, _))| (provider, connected))
                    .collect();
                view.set_trigger_connections(connections, cx);
                view.set_context(cwd, projects, cx);
                view.refresh(cx);
            });
        }
        self.show_app_view(AppView::Automations, window, cx);
    }

    pub(super) fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        let history_path = locked(&self.store)
            .ok()
            .map(|store| store.discovery_data_dir().join("usage-history.sqlite"));
        let sources = locked(&self.store)
            .ok()
            .and_then(|store| monocode_core::session_discovery::default_sources(&store).ok())
            .unwrap_or_default();
        if self.usage_dashboard.is_none() {
            let view = cx.new(|cx| {
                let mut view = crate::usage_dashboard::UsageDashboardView::new(
                    history_path.clone(),
                    self.workspace.project.clone(),
                    cx,
                );
                view.set_sources(sources.clone(), cx);
                view
            });
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &crate::usage_dashboard::Event, window, cx| match event {
                    crate::usage_dashboard::Event::Close => this.close_app_view(window, cx),
                },
            ));
            self.usage_dashboard = Some(view);
        }
        if let Some(dashboard) = &self.usage_dashboard {
            let cwd = self.workspace.project.clone();
            dashboard.update(cx, |dashboard, cx| {
                if let Some(path) = history_path {
                    dashboard.set_history_path(path, cx);
                }
                dashboard.set_project(cwd, cx);
                dashboard.set_sources(sources, cx);
                dashboard.open_initialize_scan(cx);
            });
        }
        self.show_app_view(AppView::Usage, window, cx);
    }

    pub(super) fn open_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        let history_path = locked(&self.store)
            .ok()
            .map(|store| store.discovery_data_dir().join("usage-history.sqlite"));
        let sources = locked(&self.store)
            .ok()
            .and_then(|store| monocode_core::session_discovery::default_sources(&store).ok())
            .unwrap_or_default();
        if self.limits_dashboard.is_none() {
            let view = cx.new(|cx| {
                let mut view = crate::limits_dashboard::LimitsDashboardView::new(
                    history_path.clone(),
                    self.workspace.project.clone(),
                    cx,
                );
                view.set_sources(sources.clone(), cx);
                view
            });
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &crate::limits_dashboard::Event, window, cx| match event {
                    crate::limits_dashboard::Event::Close => this.close_app_view(window, cx),
                },
            ));
            self.limits_dashboard = Some(view);
        }
        if let Some(dashboard) = &self.limits_dashboard {
            let cwd = self.workspace.project.clone();
            dashboard.update(cx, |dashboard, cx| {
                if let Some(path) = history_path {
                    dashboard.set_history_path(path, cx);
                }
                dashboard.set_project(cwd, cx);
                dashboard.set_sources(sources, cx);
                dashboard.refresh(cx);
            });
        }
        self.show_app_view(AppView::Limits, window, cx);
    }

    /// The footer's provider limits, in a tab. Reopening it moves the tab to the
    /// provider of the footer that asked.
    pub(super) fn open_provider_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        let origin = self.usage_footer.read(cx).limits_origin();
        match &self.provider_limits {
            Some(view) => view.update(cx, |view, cx| view.set_origin(origin, cx)),
            None => {
                self.provider_limits =
                    Some(cx.new(|cx| crate::usage_footer::ProviderLimitsView::new(origin, cx)));
            }
        }
        self.show_app_view(AppView::ProviderLimits, window, cx);
    }

    fn note_to_chat(
        &mut self,
        note: monocode_core::notes::Note,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = note
            .source_cwd
            .clone()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| self.workspace.project.clone());
        let choice = self.new_chat_choice(&cwd);
        let kind = choice.kind;
        let store = self.store.clone();
        let settings = monocode_core::agent::Settings {
            model: choice.model,
            effort: crate::conversation::preferred_effort(kind.id(), cx),
            access: self
                .workspace
                .preferences
                .default_access
                .as_deref()
                .map(monocode_core::agent::AccessMode::from_id)
                .unwrap_or_default(),
            account: crate::accounts::get(cx)
                .map(|accounts| accounts.read(cx).selected(kind, &cwd))
                .unwrap_or_default(),
            ..Default::default()
        };
        self.leave_app_views(cx);
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let mut summary = store.create(kind.id(), &cwd)?;
            if !note.title.trim().is_empty() {
                store.title(summary.id, &note.title)?;
                summary.title = note.title.clone();
            }
            store.save_agent_settings(summary.id, &settings)?;
            Ok::<_, String>((summary, settings, note))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings, note)) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    this.sessions[&id].update(cx, |view, cx| {
                        view.seed_new_settings(settings, cx);
                        view.input.update(cx, |input, cx| {
                            input.set_text(format!("@note/{} ", note.slug), cx)
                        });
                    });
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    }
                    this.persist(cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
        self.update_chat_visibility(cx);
        self.focus_active(window, cx);
    }

    fn start_inbox_session(
        &mut self,
        item: monocode_core::inbox::Item,
        prompt: String,
        cx: &mut Context<Self>,
    ) {
        let cwd = if item.project_path.is_empty() {
            self.workspace.project.clone()
        } else {
            item.project_path.clone()
        };
        let choice = self.new_chat_choice(&cwd);
        let kind = choice.kind;
        let settings = monocode_core::agent::Settings {
            model: choice.model,
            effort: crate::conversation::preferred_effort(kind.id(), cx),
            access: self
                .workspace
                .preferences
                .default_access
                .as_deref()
                .map(monocode_core::agent::AccessMode::from_id)
                .unwrap_or_default(),
            account: crate::accounts::get(cx)
                .map(|accounts| accounts.read(cx).selected(kind, &cwd))
                .unwrap_or_default(),
            ..Default::default()
        };
        let store = self.store.clone();
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            if !std::path::Path::new(&cwd).is_dir() {
                return Err("Choose a project folder before starting work on this item".into());
            }
            let store = locked(&store)?;
            let mut summary = store.create(kind.id(), &cwd)?;
            summary.title = format!("{} · {}", item.reference(), item.title);
            summary.work_item = Some(item.work_item());
            store.title(summary.id, &summary.title)?;
            store.set_work_item(summary.id, summary.work_item.as_ref())?;
            store.save_agent_settings(summary.id, &settings)?;
            Ok::<_, String>((summary, settings, prompt))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings, prompt)) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    this.sessions[&id]
                        .update(cx, |view, cx| view.quick_submit(prompt, settings, cx));
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    }
                    this.persist(cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tool_navigation_tests {
    use super::*;
    #[gpui::test]
    fn footer_limits_button_opens_a_tab_and_reuses_it(cx: &mut gpui::TestAppContext) {
        let (window, _, active) = crate::shell::tests::window(cx);
        let footer = window
            .update(cx, |shell, _, _| shell.usage_footer.clone())
            .unwrap();
        footer.update(cx, |_, cx| cx.emit(crate::usage_footer::OpenProviderLimits));
        cx.run_until_parked();
        window
            .update(cx, |shell, window, cx| {
                assert_eq!(shell.active_app_view, Some(AppView::ProviderLimits));
                assert!(
                    shell
                        .workspace
                        .title_order
                        .contains(&TitleTab::App(AppView::ProviderLimits))
                );
                assert!(shell.body_for_app_view(AppView::ProviderLimits).is_some());
                let first = shell.provider_limits.clone().unwrap();
                shell.open_provider_limits(window, cx);
                assert_eq!(shell.provider_limits.clone().unwrap(), first);
                shell.close_app_view(window, cx);
                assert_eq!(shell.workspace.active, Some(active));
            })
            .unwrap();
    }
    #[gpui::test]
    fn browser_and_computer_use_follow_title_navigation_without_replacing_chats(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, active) = crate::shell::tests::window(cx);
        let root = std::env::temp_dir().join(format!(
            "monocode-tool-navigation-{}-{}",
            std::process::id(),
            monocode_core::mono::new_id()
        ));
        window
            .update(cx, |shell, window, cx| {
                shell.browser = Some(cx.new(|cx| {
                    crate::browser::Browser::new(shell.workspace.project.clone(), root.clone(), cx)
                }));
                shell.computer_use =
                    Some(cx.new(|cx| crate::computer_use::ComputerUse::new(root.clone(), cx)));
                let tabs = shell.workspace.tabs.clone();
                shell.open_browser(window, cx);
                let browser = shell
                    .workspace
                    .view_pane(&TitleTab::App(AppView::Browser))
                    .unwrap();
                assert_eq!(shell.active_app_view, None);
                assert_eq!(shell.workspace.active, Some(browser));
                assert_eq!(shell.workspace.tabs, tabs);
                let tab = shell.workspace.tab_of(active).unwrap();
                assert_eq!(
                    shell.workspace.layout(tab).leaf_ids(),
                    vec![active, browser]
                );
                shell.open_computer_use(window, cx);
                assert!(
                    shell
                        .workspace
                        .view_pane(&TitleTab::App(AppView::ComputerUse))
                        .is_some()
                );
                shell.close_app_view(window, cx);
                shell.close_app_view(window, cx);
                assert_eq!(shell.workspace.active, Some(active));
                assert_eq!(shell.workspace.tabs, tabs);
            })
            .unwrap();
        cx.run_until_parked();
    }
    #[gpui::test]
    fn web_links_discard_superseded_and_departed_requests(cx: &mut gpui::TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        let request = |url: &str| crate::web_links::Open {
            url: url.into(),
            cwd: None,
            invert: false,
            embedded: Some(false),
        };
        window
            .update(cx, |shell, window, cx| {
                shell.route_web_link(&request("https://first.example"), window, cx);
                shell.route_web_link(&request("HTTPS://latest.example"), window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.opened_url().as_deref(), Some("https://latest.example/"));
        window
            .update(cx, |shell, window, cx| {
                shell.route_web_link(&request("https://departed.example"), window, cx);
                shell.navigation_revision += 1;
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.opened_url().as_deref(), Some("https://latest.example/"));
        window
            .update(cx, |shell, window, cx| {
                shell.route_web_link(&request("https://superseded.example"), window, cx);
                shell.route_web_link(&request("MAILTO:test@example.com"), window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.opened_url().as_deref(), Some("MAILTO:test@example.com"));
    }
}
