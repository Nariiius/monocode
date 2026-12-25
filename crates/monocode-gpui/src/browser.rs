//! Monocode's Browser workspace: native chrome around project-scoped WebKit
//! tabs. Site observations are data; only explicit local agent access can act.
mod cookies;
mod motion;
pub(crate) mod page;
use crate::{
    input::{self, Input},
    popover::{Align, Anchor, AnchorSlot, popover},
    theme::*,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, Role,
    ScrollHandle, Subscription, Task, Window, div, prelude::*, px,
};
use monocode_core::browser::{self, Annotation, Profile, Tab};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(crate) enum Event {
    Annotation {
        payload: String,
        paths: Vec<PathBuf>,
    },
    /// The user picked "Lend to Agent…" in the browser menu; Shell opens
    /// the session picker anchored at the click position.
    LendRequested { position: gpui::Point<gpui::Pixels> },
}
/// Bridge payload placing numbered pins for every annotation, in tray
/// order (badge numbers match `annotations_text` numbering).
fn pins_payload(notes: &[Annotation]) -> Value {
    let pins: Vec<Value> = notes
        .iter()
        .map(|note| json!({"selector": note.selector}))
        .collect();
    json!({"action": "pins", "pins": pins})
}

pub(crate) struct Browser {
    cwd: String,
    root: PathBuf,
    directory: PathBuf,
    profiles: Vec<Profile>,
    profile: usize,
    pages: HashMap<String, Entity<page::Page>>,
    subscriptions: Vec<Subscription>,
    address: Entity<Input>,
    remote_endpoint: Entity<Input>,
    remote_text: Entity<Input>,
    remote_page: Option<Entity<page::Page>>,
    remote_identity: Option<String>,
    chromium_engine: Option<browser::chromium::Engine>,
    chromium_starting: bool,
    chromium_targets: Vec<Value>,
    chromium_selected: Option<String>,
    remote_viewport: u32,
    remote_muted: bool,
    find: Entity<Input>,
    profile_name: Entity<Input>,
    user_agent: Entity<Input>,
    note: Entity<Input>,
    intent: Entity<Input>,
    visible: bool,
    presented: bool,
    status: Option<String>,
    settings: bool,
    more_open: bool,
    more_anchor: AnchorSlot,
    tab_scroll: ScrollHandle,
    last_visible_tab: Option<(String, gpui::Pixels)>,
    bounds: AnchorSlot,
    more_motion: motion::Disclosure,
    find_motion: motion::Disclosure,
    settings_motion: motion::Disclosure,
    tray_motion: motion::Disclosure,
    tools_motion: motion::Disclosure,
    loading: bool,
    load_failed: bool,
    pending_open: Vec<(String, bool)>,
    address_edited: bool,
    tool_drag: Option<(gpui::Pixels, f32)>,
    find_open: bool,
    tools: bool,
    tool_tab: usize,
    tool_data: Value,
    tool_height: f32,
    notes: Vec<Annotation>,
    selected_note: Option<usize>,
    detail: bool,
    sending: Vec<(String, u64)>,
    tray: bool,
    picking: bool,
    downloads: Vec<Download>,
    lease: Option<(String, Instant)>,
    /// Tab lent to an agent session (owner, display label), Ghostex-style:
    /// only the user lends/takes back; the lent agent drives this tab.
    lent_to: Option<(String, String)>,
    bridge: Option<browser::Bridge>,
    bridge_task: Option<Task<()>>,
    pending: usize,
    revision: u64,
    automation_generation: u64,
    sounding: Vec<String>,
    save_queue: std::sync::mpsc::Sender<(PathBuf, Vec<Profile>, Vec<Annotation>)>,
    save_snapshot: std::cell::RefCell<Option<(PathBuf, Vec<u8>)>>,
    /// Live browser state retained per project (LRU, capped): switching
    /// projects no longer destroys webviews/tabs, it stashes them here.
    saved_projects: HashMap<String, SavedProject>,
    project_lru: Vec<String>,
    focus: FocusHandle,
    _timer: Task<()>,
    _events: Vec<Subscription>,
}
/// Stashed live browser state for one project (see `set_project`).
struct SavedProject {
    profiles: Vec<Profile>,
    profile: usize,
    notes: Vec<Annotation>,
    selected_note: Option<usize>,
    pages: HashMap<String, Entity<page::Page>>,
}

struct Download {
    key: usize,
    path: PathBuf,
    state: String,
}
impl EventEmitter<Event> for Browser {}
impl Focusable for Browser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Browser {
    fn connect_remote(&mut self, cx: &mut Context<Self>) {
        if self.active_lease().is_some() {
            self.status = Some("Take control before changing the browser connection.".into());
            cx.notify();
            return;
        }
        self.automation_generation += 1;
        self.chromium_starting = false;
        if let Some(page) = self.remote_page.take() {
            page.read(cx).stop_remote();
            self.remote_identity = None;
            self.chromium_engine = None;
            self.chromium_targets.clear();
            self.chromium_selected = None;
            self.set_visible(self.visible, cx);
            self.sync_address(cx);
            self.status = Some(
                "Remote browser disconnected. Local tabs retain their own network identity.".into(),
            );
            cx.notify();
            return;
        }
        let endpoint = self.remote_endpoint.read(cx).content.to_string();
        self.attach_remote(&endpoint, url_identity(&endpoint), cx);
    }
    fn attach_remote(&mut self, endpoint: &str, identity: String, cx: &mut Context<Self>) {
        let mut result = Err("Remote browser could not be created".to_string());
        let page = cx.new(|cx| {
            match page::Page::remote(endpoint, self.directory.join("remote-captures"), cx) {
                Ok(page) => {
                    result = Ok(());
                    page
                }
                Err(e) => {
                    result = Err(e);
                    page::Page::new(
                        Tab::default(),
                        Profile::default(),
                        self.directory.join("downloads"),
                        cx,
                    )
                }
            }
        });
        match result {
            Ok(()) => {
                self.subscriptions
                    .push(cx.subscribe(&page, |this, _, event: &page::Event, cx| {
                        this.page_event("remote", event, cx)
                    }));
                self.remote_page = Some(page);
                self.remote_viewport = 0;
                self.remote_muted = false;
                self.remote_identity = Some(identity);
                self.set_visible(self.visible, cx);
                self.status=Some("Connecting to remote browser. Page traffic and loopback resolve on that browser's host.".into());
            }
            Err(e) => self.status = Some(e),
        }
        cx.notify();
    }
    pub(crate) fn emergency_stop(&mut self, cx: &mut Context<Self>) {
        self.bridge_task = None;
        self.bridge = None;
        self.lease = None;
        self.automation_generation += 1;
        self.chromium_starting = false;
        if let Some(p) = self.remote_page.take() {
            p.read(cx).stop_remote();
        }
        self.remote_identity = None;
        self.chromium_engine = None;
        self.chromium_targets.clear();
        self.chromium_selected = None;
        self.picking = false;
        self.status = Some("Browser agent access stopped; pending results will be ignored".into());
        self.update_owner(cx);
        for p in self.pages.values() {
            p.read(cx)
                .eval(json!({"action":"pick","enabled":false}), |_| {});
        }
        cx.notify();
    }
    pub(crate) fn new(cwd: String, root: PathBuf, cx: &mut Context<Self>) -> Self {
        let address =
            cx.new(|cx| Input::field("Browser address", "Search or enter URL", content(0.4), cx));
        let remote_endpoint = cx.new(|cx| {
            Input::field(
                "Remote DevTools endpoint",
                "wss://host/devtools/page/… or SSH-forwarded ws://localhost/…",
                content(0.4),
                cx,
            )
        });
        let remote_text = cx.new(|cx| {
            Input::field(
                "Text for remote page",
                "Type into the focused remote element",
                content(0.4),
                cx,
            )
        });
        let find = cx.new(|cx| Input::field("Find on page", "Find on page", content(0.4), cx));
        let profile_name =
            cx.new(|cx| Input::field("Profile name", "New profile name", content(0.4), cx));
        let user_agent = cx.new(|cx| {
            Input::field(
                "Browser user agent",
                "Default WebKit user agent",
                content(0.4),
                cx,
            )
        });
        let note =
            cx.new(|cx| Input::multiline_field("Annotation note", "Describe the change", cx));
        let intent = cx.new(|cx| Input::field("Annotation intent", "Change", content(0.4), cx));
        let events = vec![
            cx.subscribe(&address, |this, _, _: &input::Changed, cx| {
                this.address_edited = true;
                cx.notify();
            }),
            cx.subscribe(&address, |this, _, _: &input::Submitted, cx| {
                let value = this.address.read(cx).content.to_string();
                this.navigate(&value, cx);
            }),
            cx.subscribe(&find, |this, _, _: &input::Submitted, cx| {
                if let Some(p) = this.current_page() {
                    p.read(cx).eval(
                        json!({"action":"find","text":this.find.read(cx).content.to_string()}),
                        |_| {},
                    );
                }
            }),
            cx.subscribe(&note, |this, _, _: &input::Changed, cx| {
                if let Some(n) = this.selected_note.and_then(|i| this.notes.get_mut(i)) {
                    n.note = this.note.read(cx).content.to_string();
                    n.revision += 1;
                }
                this.save(cx);
            }),
            cx.subscribe(&intent, |this, _, _: &input::Changed, cx| {
                if let Some(n) = this.selected_note.and_then(|i| this.notes.get_mut(i)) {
                    n.intent = this.intent.read(cx).content.to_string();
                    n.revision += 1;
                }
                this.save(cx);
            }),
        ];
        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(750))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        let (save_queue, saves) =
            std::sync::mpsc::channel::<(PathBuf, Vec<Profile>, Vec<Annotation>)>();
        std::thread::spawn(move || {
            while let Ok((directory, profiles, notes)) = saves.recv() {
                let mut latest = std::collections::HashMap::from([(directory, (profiles, notes))]);
                for (directory, profiles, notes) in saves.try_iter() {
                    latest.insert(directory, (profiles, notes));
                }
                for (directory, (profiles, notes)) in latest {
                    let _ = browser::save(&directory, &profiles);
                    let _ = browser::save_annotations(&directory, &notes);
                }
            }
        });
        let directory = browser::project_directory(&root, &cwd);
        let mut this = Self {
            cwd: cwd.clone(),
            root,
            directory,
            profiles: vec![Profile::default()],
            profile: 0,
            pages: HashMap::new(),
            subscriptions: vec![],
            address,
            remote_endpoint,
            remote_text,
            remote_page: None,
            remote_identity: None,
            chromium_engine: None,
            chromium_starting: false,
            chromium_targets: vec![],
            chromium_selected: None,
            remote_viewport: 0,
            remote_muted: false,
            find,
            profile_name,
            user_agent,
            note,
            intent,
            visible: true,
            presented: true,
            status: None,
            settings: false,
            more_open: false,
            more_anchor: Default::default(),
            tab_scroll: ScrollHandle::new(),
            last_visible_tab: None,
            bounds: Default::default(),
            more_motion: Default::default(),
            find_motion: Default::default(),
            settings_motion: Default::default(),
            tray_motion: Default::default(),
            tools_motion: Default::default(),
            loading: true,
            load_failed: false,
            pending_open: Vec::new(),
            address_edited: false,
            tool_drag: None,
            find_open: false,
            tools: false,
            tool_tab: 0,
            tool_data: json!([]),
            tool_height: 220.,
            notes: vec![],
            selected_note: None,
            detail: true,
            sending: vec![],
            tray: false,
            picking: false,
            downloads: vec![],
            lease: None,
            lent_to: None,
            bridge: None,
            bridge_task: None,
            pending: 0,
            revision: 0,
            automation_generation: 0,
            sounding: vec![],
            save_queue,
            save_snapshot: Default::default(),
            saved_projects: HashMap::new(),
            project_lru: Vec::new(),
            focus: cx.focus_handle(),
            _timer: timer,
            _events: events,
        };
        this.load_project(cx);
        this
    }
    pub(crate) fn set_project(&mut self, cwd: String, cx: &mut Context<Self>) {
        if self.cwd == cwd {
            return;
        }
        self.save(cx);
        self.set_visible(false, cx);
        self.automation_generation += 1;
        self.chromium_starting = false;
        self.sending.clear();
        // Stash the outgoing project's live state (webviews included) so
        // switching back restores it instead of rebuilding from disk.
        let previous_cwd = std::mem::replace(&mut self.cwd, cwd.clone());
        let previous = SavedProject {
            profiles: std::mem::take(&mut self.profiles),
            profile: self.profile,
            notes: std::mem::take(&mut self.notes),
            selected_note: self.selected_note.take(),
            pages: std::mem::take(&mut self.pages),
        };
        self.saved_projects.insert(previous_cwd.clone(), previous);
        self.project_lru.retain(|p| p != &previous_cwd);
        self.project_lru.push(previous_cwd);
        // Cap retained projects: evicted pages are destroyed, but their
        // profiles already persisted via save() above.
        while self.saved_projects.len() > 3 {
            let Some(oldest) = self.project_lru.first().cloned() else {
                break;
            };
            if oldest == cwd {
                break;
            }
            self.project_lru.remove(0);
            self.saved_projects.remove(&oldest);
        }
        self.directory = browser::project_directory(&self.root, &self.cwd);
        if let Some(page) = self.remote_page.take() {
            page.read(cx).stop_remote();
        }
        self.remote_identity = None;
        self.chromium_engine = None;
        self.chromium_targets.clear();
        self.chromium_selected = None;
        self.subscriptions.clear();
        self.downloads.clear();
        self.bridge_task = None;
        self.bridge = None;
        self.lease = None;
        if let Some(saved) = self.saved_projects.remove(&cwd) {
            // Restore live state: profiles/notes/pages come back as they
            // were; page event subscriptions are re-registered because
            // set_project clears them above.
            self.profiles = saved.profiles;
            self.profile = saved.profile.min(self.profiles.len().saturating_sub(1));
            self.notes = saved.notes;
            self.selected_note = saved.selected_note;
            self.pages = saved.pages;
            let page_ids: Vec<String> = self.pages.keys().cloned().collect();
            for id in page_ids {
                let Some(page) = self.pages.get(&id).cloned() else {
                    continue;
                };
                let event_id = id.clone();
                let events = cx.subscribe(&page, move |this, _, event: &page::Event, cx| {
                    this.page_event(&event_id, event, cx)
                });
                self.subscriptions.push(events);
            }
            self.loading = false;
            self.load_failed = false;
            self.pending_open.clear();
            self.revision += 1;
            self.ensure_page(cx);
            self.sync_address(cx);
        } else {
            self.profiles = vec![Profile::default()];
            self.profile = 0;
            self.load_project(cx);
        }
    }
    /// Keep transports and the owned engine live while a minimized pane hides
    /// its native host. Presentation never revokes an automation grant.
    pub(crate) fn set_presented(&mut self, presented: bool, cx: &mut Context<Self>) {
        if self.presented == presented {
            return;
        }
        self.presented = presented;
        self.sync_presented(cx);
        cx.notify();
    }
    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible && !visible {
            self.save(cx);
        }
        self.visible = visible;
        self.sync_presented(cx);
        cx.notify();
    }
    fn sync_presented(&self, cx: &mut Context<Self>) {
        let visible = self.visible && self.presented;
        let selected = self.selected_id();
        if let Some(p) = &self.remote_page {
            p.update(cx, |p, _| p.visible(visible));
        }
        for (id, p) in &self.pages {
            p.update(cx, |p, _| {
                p.visible(visible && self.remote_page.is_none() && Some(id) == selected.as_ref())
            });
        }
    }
    pub(crate) fn acknowledge_annotation(
        &mut self,
        success: bool,
        message: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if success {
            browser::delivery_ack(&mut self.notes, &self.sending);
            self.selected_note = None;
            self.status =
                Some(message.unwrap_or_else(|| "Annotations added to the composer".into()));
        } else {
            self.status = Some(message.unwrap_or_else(|| "Annotations remain in the tray".into()));
        }
        self.sending.clear();
        self.save(cx);
        cx.notify();
    }
    pub(crate) fn project(&self) -> &str {
        &self.cwd
    }
    fn load_project(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.load_failed = false;
        self.pending_open.clear();
        self.revision += 1;
        let revision = self.revision;
        let directory = self.directory.clone();
        let work = cx.background_executor().spawn(async move {
            browser::load(&directory).map(|profiles| {
                (
                    profiles,
                    browser::load_annotations(&directory).unwrap_or_default(),
                )
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.revision != revision {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((profiles, notes)) => {
                        this.notes = notes;
                        this.selected_note = None;
                        this.profiles = profiles;
                        this.profile = 0;
                        this.ensure_page(cx);
                        this.sync_address(cx);
                    }
                    Err(e) => {
                        this.load_failed = true;
                        this.pending_open.clear();
                        this.status = Some(format!("Browser profile could not be loaded; saved state has been retained: {e}"));
                    }
                }
                for (url, new_tab) in std::mem::take(&mut this.pending_open) {
                    this.open_url(&url, new_tab, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn selected_url(&self) -> &str {
        let profile = &self.profiles[self.profile];
        &profile.tabs[profile.selected].url
    }
    fn selected_id(&self) -> Option<String> {
        self.profiles
            .get(self.profile)?
            .tabs
            .get(self.profiles[self.profile].selected)
            .map(|t| t.id.clone())
    }
    fn current_page(&self) -> Option<Entity<page::Page>> {
        if let Some(p) = &self.remote_page {
            return Some(p.clone());
        }
        self.pages.get(&self.selected_id()?).cloned()
    }
    fn sync_address(&mut self, cx: &mut Context<Self>) {
        self.address_edited = false;
        if self.remote_page.is_some() {
            return;
        }
        let profile = &self.profiles[self.profile];
        let url = profile.tabs[profile.selected].url.clone();
        self.address.update(cx, |i, cx| {
            i.set_text(
                if url == "about:blank" {
                    String::new()
                } else {
                    url
                },
                cx,
            )
        });
        let agent = profile.user_agent.clone();
        self.user_agent.update(cx, |i, cx| i.set_text(agent, cx));
        self.address_edited = false;
        self.sync_pins(cx);
    }
    fn ensure_page(&mut self, cx: &mut Context<Self>) {
        let profile = self.profiles[self.profile].clone();
        for tab in &profile.tabs {
            if self.pages.contains_key(&tab.id) {
                continue;
            }
            let id = tab.id.clone();
            let p = cx.new(|cx| {
                let page = page::Page::new(
                    tab.clone(),
                    profile.clone(),
                    self.directory.join("downloads"),
                    cx,
                );
                #[cfg(target_os = "macos")]
                let page = {
                    let mut page = page;
                    page.set_system_links(true);
                    page
                };
                page
            });
            let events = cx.subscribe(&p, move |this, _, event: &page::Event, cx| {
                this.page_event(&id, event, cx)
            });
            self.subscriptions.push(events);
            self.pages.insert(tab.id.clone(), p);
        }
        self.set_visible(self.visible, cx);
    }
    fn page_event(&mut self, id: &str, event: &page::Event, cx: &mut Context<Self>) {
        if id == "remote" && self.remote_page.is_none() {
            return;
        }
        match event {
            page::Event::Picked(capture) => self.add_capture(capture.clone(), cx),
            page::Event::PinClicked(ix) => {
                let ix = *ix;
                if ix < self.notes.len() {
                    self.selected_note = Some(ix);
                    self.tray = true;
                    self.sync_note(cx);
                    cx.notify();
                }
            }
            page::Event::Loaded { url, title } => {
                for profile in &mut self.profiles {
                    if let Some(tab) = profile.tabs.iter_mut().find(|t| t.id == id) {
                        tab.url = url.clone();
                        tab.title = title.chars().take(180).collect();
                        if !profile.history.contains(url) {
                            profile.history.push(url.clone());
                            if profile.history.len() > 300 {
                                profile.history.remove(0);
                            }
                        }
                        let scroll = tab.scroll;
                        if let Some(page) = self.pages.get(id) {
                            page.read(cx).eval(
                                json!({"action":"restore","x":scroll[0],"y":scroll[1]}),
                                |_| {},
                            );
                            page.read(cx)
                                .eval(json!({"action":"mute","muted":tab.muted}), |_| {});
                        }
                    }
                }
                if self.selected_id().as_deref() == Some(id) {
                    self.sync_address(cx);
                    self.status = None;
                }
                self.save(cx);
                if id == "remote" {
                    self.address.update(cx, |i, cx| i.set_text(url.clone(), cx));
                }
            }
            page::Event::Targets(status) => {
                self.chromium_targets = status["chromeTargets"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                self.chromium_selected = status["chromeSelected"].as_str().map(str::to_owned);
            }
            page::Event::Failed(e) => self.status = Some(e.clone()),
            page::Event::Popup(url) => {
                self.new_tab(url, cx);
            }
            page::Event::Download { key, path, state } => {
                if let Some(d) = self.downloads.iter_mut().find(|d| d.key == *key) {
                    d.state = state.clone();
                    if !path.as_os_str().is_empty() {
                        d.path = path.clone();
                    }
                } else {
                    self.downloads.push(Download {
                        key: *key,
                        path: path.clone(),
                        state: state.clone(),
                    });
                }
            }
        }
        cx.notify();
    }
    fn save(&self, _: &App) {
        if self.loading || self.load_failed {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&(&self.profiles, &self.notes)) else {
            return;
        };
        if self
            .save_snapshot
            .borrow()
            .as_ref()
            .is_some_and(|(directory, old)| directory == &self.directory && old == &bytes)
        {
            return;
        }
        if self
            .save_queue
            .send((
                self.directory.clone(),
                self.profiles.clone(),
                self.notes.clone(),
            ))
            .is_ok()
        {
            *self.save_snapshot.borrow_mut() = Some((self.directory.clone(), bytes));
        }
    }
    fn security_log(&self, event: &str, detail: &str) {
        browser::append_browser_security_log(&self.root, event, detail);
    }

    /// (title, url) of the selected tab, for the lend chat message.
    pub(crate) fn lent_tab_info(&self) -> (String, String) {
        let tab = &self.profiles[self.profile].tabs[self.profiles[self.profile].selected];
        (tab.title.clone(), tab.url.clone())
    }

    /// Lend the current tab to an agent session (user-initiated only):
    /// the session becomes lease owner and other owners are refused
    /// until the user takes the tab back.
    pub(crate) fn lend_to(&mut self, owner: String, label: String, cx: &mut Context<Self>) {
        self.lent_to = Some((owner.clone(), label.clone()));
        self.lease = Some((owner.clone(), Instant::now() + Duration::from_secs(60)));
        self.update_owner(cx);
        let (title, url) = self.lent_tab_info();
        self.security_log(
            "lend",
            &format!(
                "{label} owner={owner} tab={} url={}",
                self.selected_id().unwrap_or_default(),
                url
            ),
        );
        self.status = Some(format!("Browser lent to {label}: {title}"));
        cx.notify();
    }

    fn take_back(&mut self, cx: &mut Context<Self>) {
        let Some((owner, label)) = self.lent_to.take() else {
            return;
        };
        if self.active_lease() == Some(owner.as_str()) {
            self.lease = None;
            self.update_owner(cx);
        }
        self.security_log("takeback", &format!("{label} owner={owner}"));
        self.status = Some(format!("Browser taken back from {label}"));
        cx.notify();
    }

    fn update_owner(&self, cx: &mut Context<Self>) {
        let locked = self.active_lease().is_some() || self.tool_drag.is_some();
        if let Some(p) = &self.remote_page {
            p.update(cx, |p, _| p.lock(locked));
        }
        for p in self.pages.values() {
            p.update(cx, |p, _| p.lock(locked));
        }
    }
    pub(crate) fn open_url(&mut self, url: &str, new_tab: bool, cx: &mut Context<Self>) {
        if self.load_failed {
            self.status = Some("Reopen this Browser workspace after repairing the saved profile before opening links".into());
            cx.notify();
            return;
        }
        if self.loading {
            if self.pending_open.len() < 30 {
                self.pending_open.push((url.to_owned(), new_tab));
            }
            return;
        }
        if self.active_lease().is_some() {
            self.status = Some("Take control before opening a conversation link".into());
            cx.notify();
            return;
        }
        if self.chromium_engine.is_some() {
            self.chromium_action(
                json!({"action":if new_tab {"new-tab"}else{"navigate"},"url":url}),
                cx,
            );
            return;
        }
        if let Some(remote) = self.remote_page.take() {
            remote.read(cx).stop_remote();
            self.remote_identity = None;
            self.chromium_engine = None;
            self.chromium_targets.clear();
            self.chromium_selected = None;
        }
        if new_tab {
            self.new_tab(url, cx);
        } else {
            self.navigate(url, cx);
        }
    }
    fn navigate(&mut self, raw: &str, cx: &mut Context<Self>) {
        if self.active_lease().is_some() {
            self.status = Some("An agent owns this page. Take control before navigating.".into());
            cx.notify();
            return;
        }
        self.address_edited = false;
        match browser::address(raw) {
            Ok(url) => {
                if self.remote_page.is_none() {
                    let profile = &mut self.profiles[self.profile];
                    profile.tabs[profile.selected].url = url.clone();
                    profile.tabs[profile.selected].scroll = [0., 0.];
                }
                if let Some(page) = self.current_page() {
                    let result = page.update(cx, |page, _| page.navigate(&url));
                    if let Err(e) = result {
                        self.status = Some(e);
                    }
                }
                self.save(cx);
            }
            Err(e) => self.status = Some(e),
        }
        cx.notify();
    }
    fn new_tab(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.profiles[self.profile].tabs.len() >= 30 {
            self.status = Some("Open up to 30 tabs per profile".into());
            return;
        }
        let tab = Tab {
            url: browser::address(url).unwrap_or_else(|_| "about:blank".into()),
            ..Default::default()
        };
        let p = &mut self.profiles[self.profile];
        p.tabs.push(tab);
        p.selected = p.tabs.len() - 1;
        self.ensure_page(cx);
        self.sync_address(cx);
        self.save(cx);
        cx.notify();
    }
    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let p = &mut self.profiles[self.profile];
        if index >= p.tabs.len() {
            return;
        }
        let closed = p.tabs.remove(index);
        self.pages.remove(&closed.id);
        p.closed.push(closed);
        if p.closed.len() > 20 {
            p.closed.remove(0);
        }
        if p.tabs.is_empty() {
            p.tabs.push(Tab::default());
        }
        p.selected = p.selected.min(p.tabs.len() - 1);
        self.ensure_page(cx);
        self.sync_address(cx);
        self.save(cx);
        cx.notify();
    }
    fn active_lease(&self) -> Option<&str> {
        self.lease
            .as_ref()
            .filter(|(_, deadline)| *deadline > Instant::now())
            .map(|(owner, _)| owner.as_str())
    }
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.update_owner(cx);
        if !self.visible {
            return;
        }
        if let Some(p) = self.current_page() {
            let id = self.observation_id();
            let revision = self.revision;
            let app = cx.to_async();
            let weak = cx.entity().downgrade();
            p.read(cx).eval(json!({"action":"status"}), move |result| {
                let _ = weak.update(&mut app.clone(), |this, cx| {
                    if this.revision != revision || this.observation_id() != id {
                        return;
                    }
                    if let Ok(v) = result {
                        if let Some(tab) = this.profiles[this.profile]
                            .tabs
                            .iter_mut()
                            .find(|t| t.id == id)
                            && let Some(s) = v["scroll"].as_array()
                        {
                            tab.scroll = [
                                s.first().and_then(Value::as_f64).unwrap_or(0.),
                                s.get(1).and_then(Value::as_f64).unwrap_or(0.),
                            ];
                        }
                        this.sounding.retain(|t| t != &id);
                        if v["audio"] == true {
                            this.sounding.push(id.clone());
                        }
                        if v["pick"].is_object() {
                            this.add_capture(v["pick"].clone(), cx);
                        }
                        if let Some(pin) = v["pin"].as_u64() {
                            let ix = pin as usize;
                            if ix < this.notes.len() {
                                this.selected_note = Some(ix);
                                this.tray = true;
                                this.sync_note(cx);
                            }
                        }
                        this.save(cx);
                        if this.tools {
                            this.refresh_tools(cx);
                        }
                        cx.notify();
                    }
                });
            });
        }
    }
    /// (Re)place numbered pin badges for every annotation on the current
    /// page. Pins are document-absolute in the bridge script, so they
    /// track scrolling; elements that vanished are skipped silently.
    fn sync_pins(&self, cx: &mut Context<Self>) {
        let Some(page) = self.current_page() else {
            return;
        };
        page.read(cx).eval(pins_payload(&self.notes), |_| {});
    }

    fn observation_id(&self) -> String {
        if self.remote_page.is_some() {
            "remote".into()
        } else {
            self.selected_id().unwrap_or_default()
        }
    }
    fn add_capture(&mut self, capture: Value, cx: &mut Context<Self>) {
        let mut note = Annotation::new(&capture);
        let id = note.id.clone();
        let revision = self.revision;
        let path = self
            .directory
            .join("captures")
            .join(format!("{}.png", note.id));
        note.screenshot = None;
        self.notes.push(note);
        self.selected_note = Some(self.notes.len() - 1);
        self.picking = false;
        self.tray = true;
        self.sync_note(cx);
        self.save(cx);
        self.sync_pins(cx);
        if let Some(p) = self.current_page() {
            let app = cx.to_async();
            let weak = cx.entity().downgrade();
            p.read(cx).capture_element(path, &capture, move |r| {
                let _ = weak.update(&mut app.clone(), |this, cx| {
                    if this.revision != revision {
                        return;
                    }
                    match r {
                        Ok(path) => {
                            if let Some(note) = this.notes.iter_mut().find(|n| n.id == id) {
                                note.screenshot = Some(path);
                                note.revision += 1;
                            }
                        }
                        Err(error) => {
                            this.status =
                                Some(format!("Annotation kept without a screenshot: {error}"))
                        }
                    }
                    this.save(cx);
                    cx.notify();
                });
            });
        }
    }
    fn sync_note(&mut self, cx: &mut Context<Self>) {
        let note = self.selected_note.and_then(|i| self.notes.get(i));
        let text = note.map(|n| n.note.clone()).unwrap_or_default();
        let intent = note
            .map(|n| n.intent.clone())
            .unwrap_or_else(|| "Change".into());
        self.note.update(cx, |i, cx| i.set_text(text, cx));
        self.intent.update(cx, |i, cx| i.set_text(intent, cx));
    }
    fn refresh_tools(&mut self, cx: &mut Context<Self>) {
        let action = match self.tool_tab {
            0 => "console",
            1 => "network",
            _ => "snapshot",
        };
        let Some(page) = self.current_page() else {
            return;
        };
        let app = cx.to_async();
        let weak = cx.entity().downgrade();
        let revision = self.revision;
        let observed = self.observation_id();
        page.read(cx).eval(json!({"action":action}), move |r| {
            let _ = weak.update(&mut app.clone(), |this, cx| {
                if this.revision != revision || this.observation_id() != observed {
                    return;
                }
                if let Ok(v) = r {
                    this.tool_data = v;
                }
                cx.notify();
            });
        });
    }
    /// Starts agent access if it is off. Unlike the button, it never turns it off.
    pub(crate) fn allow_agent_access(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.bridge.is_none() {
            self.enable_bridge(cx);
        }
        if self.bridge.is_some() {
            Ok(())
        } else {
            Err(self
                .status
                .clone()
                .unwrap_or_else(|| "Could not start browser access".into()))
        }
    }
    fn enable_bridge(&mut self, cx: &mut Context<Self>) {
        if self.bridge.take().is_some() {
            self.bridge_task = None;
            self.lease = None;
            self.automation_generation += 1;
            self.update_owner(cx);
            self.status = Some("Agent access disabled".into());
            cx.notify();
            return;
        }
        match browser::Bridge::start(&self.directory) {
            Ok(bridge) => {
                let rx = bridge.calls.clone();
                self.bridge = Some(bridge);
                self.bridge_task = Some(cx.spawn(async move |this, cx| {
                    while let Ok(call) = rx.recv().await {
                        if this
                            .update(cx, |this, cx| this.execute(call.input, call.reply, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                }));
                self.status = Some("Agent access is on for this browser".into());
            }
            Err(e) => self.status = Some(e),
        }
        cx.notify();
    }
    fn execute(
        &mut self,
        input: Value,
        reply: std::sync::mpsc::Sender<Result<Value, String>>,
        cx: &mut Context<Self>,
    ) {
        let action = input["action"].as_str().unwrap_or_default();
        if self.loading || self.load_failed {
            let message = if self.loading {
                "The browser is still opening. Retry this command shortly."
            } else {
                "The browser could not load its saved profile."
            };
            let _ = reply.send(Err(message.into()));
            return;
        }
        if action == "tabs" {
            if self.chromium_engine.is_some() {
                if let Some(p) = self.current_page() {
                    p.read(cx).eval(json!({"action":"tabs"}), move |r| {
                        let _ = reply.send(r);
                    });
                }
                return;
            }
            if self.remote_page.is_some() {
                let _=reply.send(Ok(json!({"tabs":[{"id":"remote","url":self.address.read(cx).content.to_string(),"title":"Remote browser"}],"selected":"remote","network":"remote","owner":self.active_lease()})));
                return;
            }
            let _=reply.send(Ok(json!({"tabs":self.profiles[self.profile].tabs,"selected":self.selected_id(),"owner":self.active_lease()})));
            return;
        }
        let owner = input["owner"].as_str().unwrap_or_default();
        if action == "claim" {
            if owner.is_empty() || owner.len() > 128 {
                let _ = reply.send(Err("Provide an owner name up to 128 bytes".into()));
                return;
            }
            if self.active_lease().is_some_and(|v| v != owner) {
                let _ = reply.send(Err("Another worker owns this page".into()));
                return;
            }
            if let Some((lent_owner, lent_label)) = &self.lent_to {
                if lent_owner != owner {
                    let _ = reply.send(Err(format!("Browser is lent to {lent_label}")));
                    return;
                }
            }
            self.lease = Some((owner.into(), Instant::now() + Duration::from_secs(60)));
            self.update_owner(cx);
            let _ = reply.send(Ok(json!({"owner":owner,"leaseSeconds":60})));
            cx.notify();
            return;
        }
        if action == "release" {
            if self.active_lease() == Some(owner) {
                self.lease = None;
                self.update_owner(cx);
            }
            let _ = reply.send(Ok(json!({"released":true})));
            cx.notify();
            return;
        }
        let mutation = matches!(
            action,
            "open"
                | "close"
                | "navigate"
                | "click"
                | "type"
                | "select"
                | "scroll"
                | "back"
                | "forward"
                | "reload"
                | "pick"
                | "new-tab"
                | "close-tab"
                | "select-tab"
        );
        if mutation {
            if owner.is_empty() || self.active_lease() != Some(owner) {
                let _ = reply.send(Err(
                    "Claim this page with an owner before changing it".into()
                ));
                return;
            }
            self.lease = Some((owner.into(), Instant::now() + Duration::from_secs(60)));
        }
        if let Some(id) = input["tab"].as_str() {
            if self.active_lease().is_some_and(|current| current != owner) {
                let _ = reply.send(Err("Another worker owns the visible page".into()));
                return;
            }
            if self.remote_page.is_some() {
                if self.chromium_engine.is_some() {
                    if self.chromium_selected.as_deref() != Some(id) {
                        let _ = reply.send(Err(
                            "Select the Chromium page first with select-tab and target".into(),
                        ));
                        return;
                    }
                } else if id != "remote" {
                    let _ = reply.send(Err(
                        "Disconnect remote browsing before selecting a local tab".into(),
                    ));
                    return;
                }
            } else {
                if let Some(index) = self.profiles[self.profile]
                    .tabs
                    .iter()
                    .position(|t| t.id == id)
                {
                    self.profiles[self.profile].selected = index;
                    self.ensure_page(cx);
                    self.sync_address(cx);
                } else {
                    let _ = reply.send(Err("Unknown browser tab".into()));
                    return;
                }
            }
        }
        if self.chromium_engine.is_some() && matches!(action, "open" | "close") {
            if action == "open" {
                let raw = input["url"].as_str().unwrap_or("about:blank");
                match browser::address(raw) {
                    Ok(url) => {
                        self.security_log(
                            "agent-open",
                            &format!("{} {}", browser::host_of(&url), url),
                        );
                    }
                    Err(error) => {
                        self.security_log(
                            "agent-open-refused",
                            &format!("{} {error}", browser::host_of(raw)),
                        );
                        let _ = reply.send(Err(error));
                        return;
                    }
                }
            }
            let command = if action == "open" {
                json!({"action":"new-tab","url":input["url"]})
            } else {
                json!({"action":"close-tab","target":input["tab"]})
            };
            if let Some(p) = self.current_page() {
                p.read(cx).eval(command, move |r| {
                    let _ = reply.send(r);
                });
            }
            return;
        }
        if self.remote_page.is_some() && matches!(action, "open" | "close") {
            let _=reply.send(Err("Remote browsing controls one connected target. Disconnect it to open or close local tabs.".into()));
            return;
        }
        if self.pending >= 4 {
            let _ = reply.send(Err("Browser has four pending operations".into()));
            return;
        }
        match action {
            "open" | "new-tab" => {
                let raw = input["url"].as_str().unwrap_or("about:blank");
                match browser::address(raw) {
                    Ok(url) => {
                        self.security_log(
                            "agent-open",
                            &format!("{} {}", browser::host_of(&url), url),
                        );
                        self.new_tab(&url, cx);
                        let _ = reply.send(Ok(json!({"tab":self.selected_id()})));
                    }
                    Err(error) => {
                        self.security_log(
                            "agent-open-refused",
                            &format!("{} {error}", browser::host_of(raw)),
                        );
                        let _ = reply.send(Err(error));
                    }
                }
            }
            "close" => {
                let selected = self.profiles[self.profile].selected;
                self.close_tab(selected, cx);
                let _ = reply.send(Ok(json!({"closed":true})));
            }
            "navigate" => {
                let raw_url = input["url"].as_str().unwrap_or_default().to_string();
                let url = browser::address(&raw_url);
                let result = url.and_then(|url| {
                    self.current_page()
                        .ok_or("No browser page".to_owned())?
                        .update(cx, |p, _| p.navigate(&url))?;
                    // The blank native start surface is driven by this same
                    // model, including agent navigation before WebKit mounts.
                    if self.remote_page.is_none() {
                        let profile = &mut self.profiles[self.profile];
                        profile.tabs[profile.selected].url = url.clone();
                        profile.tabs[profile.selected].scroll = [0., 0.];
                    }
                    Ok(json!({"url":url}))
                });
                match &result {
                    Ok(value) => {
                        let navigated = value["url"].as_str().unwrap_or_default();
                        self.security_log(
                            "agent-navigate",
                            &format!("{} {}", browser::host_of(navigated), navigated),
                        );
                    }
                    Err(error) => {
                        self.security_log(
                            "agent-navigate-refused",
                            &format!("{} {error}", browser::host_of(&raw_url)),
                        );
                    }
                }
                let _ = reply.send(result);
            }
            "back" | "forward" | "reload" => {
                if let Some(p) = self.current_page() {
                    p.read(cx).navigation(action);
                }
                let _ = reply.send(Ok(json!({"started":true})));
            }
            "screenshot" | "pdf" => {
                let Some(p) = self.current_page() else {
                    let _ = reply.send(Err("No browser page".into()));
                    return;
                };
                let path = self.directory.join("captures").join(format!(
                    "{}-{}.{}",
                    action,
                    monocode_core::mono::new_id(),
                    if action == "pdf" { "pdf" } else { "png" }
                ));
                p.read(cx).capture(path, action == "pdf", move |r| {
                    let _ = reply.send(r.map(|p| json!({"path":p.to_string_lossy()})));
                });
            }
            "snapshot" | "click" | "type" | "select" | "scroll" | "wait" | "console"
            | "network" | "pick" => {
                let Some(p) = self.current_page() else {
                    let _ = reply.send(Err("No browser page".into()));
                    return;
                };
                self.pending += 1;
                let app = cx.to_async();
                let weak = cx.entity().downgrade();
                let wait = action == "wait";
                if wait {
                    self.wait_for(input, p, reply, cx);
                    return;
                }
                p.read(cx).eval(input, move |r| {
                    let _ = reply.send(r);
                    let _ = weak.update(&mut app.clone(), |this, cx| {
                        this.pending = this.pending.saturating_sub(1);
                        cx.notify();
                    });
                });
            }
            _ => {
                let _ = reply.send(Err("Unknown browser action".into()));
            }
        }
        cx.notify();
    }
    fn wait_for(
        &mut self,
        input: Value,
        page: Entity<page::Page>,
        reply: std::sync::mpsc::Sender<Result<Value, String>>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.automation_generation;
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            loop {
                if this
                    .update(cx, |this, _| this.automation_generation != generation)
                    .unwrap_or(true)
                {
                    let _ = reply.send(Err("Browser operation stopped".into()));
                    break;
                }
                let (tx, rx) = async_channel::bounded(1);
                let input = input.clone();
                page.update(cx, |p, _| {
                    p.eval(input, move |r| {
                        let _ = tx.try_send(r);
                    })
                });
                let result = rx
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err("Browser script cancelled".into()));
                if result.is_ok() || start.elapsed() > Duration::from_secs(30) {
                    let _ = reply.send(result);
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
            let _ = this.update(cx, |this, cx| {
                this.pending = this.pending.saturating_sub(1);
                cx.notify();
            });
        })
        .detach();
    }
    fn import_cookies(&mut self, cx: &mut Context<Self>) {
        if self.active_lease().is_some() || self.remote_page.is_some() {
            self.status = Some("Take control of a local profile before importing cookies".into());
            cx.notify();
            return;
        }
        let directory = self.directory.clone();
        let profile = self.profiles[self.profile].id.clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import JSON or Netscape cookies (Google sign-in excluded)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let work = cx
                .background_executor()
                .spawn(async move { cookies::parse(&monocode_core::documents::read(&path)?) });
            let r = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.directory != directory
                    || this.profiles[this.profile].id != profile
                    || this.active_lease().is_some()
                    || this.remote_page.is_some()
                {
                    return;
                }
                match r {
                    Ok(cookies) => {
                        let Some(p) = this.current_page() else {
                            return;
                        };
                        let app = cx.to_async();
                        let weak = cx.entity().downgrade();
                        p.read(cx).cookie_import(cookies, false, move |r| {
                            let _ = weak.update(&mut app.clone(), |this, cx| {
                                this.status = Some(match r {
                                    Ok(n) => format!(
                                        "Imported {n} cookies; Google sign-in cookies excluded"
                                    ),
                                    Err(e) => e,
                                });
                                cx.notify();
                            });
                        });
                    }
                    Err(e) => this.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn chromium_action(&mut self, action: Value, cx: &mut Context<Self>) {
        let Some(page) = self.current_page() else {
            return;
        };
        let app = cx.to_async();
        let weak = cx.weak_entity();
        page.read(cx).eval(action, move |result| {
            let _ = weak.update(&mut app.clone(), |this, cx| {
                if let Err(e) = result {
                    this.status = Some(e);
                }
                cx.notify();
            });
        });
    }
    fn start_chromium(&mut self, cx: &mut Context<Self>) {
        if self.active_lease().is_some() {
            self.status = Some("Take control before changing browser engines".into());
            cx.notify();
            return;
        }
        if self.chromium_engine.is_some() {
            if let Some(page) = self.remote_page.take() {
                page.read(cx).stop_remote();
            }
            self.chromium_engine = None;
            self.remote_identity = None;
            self.chromium_targets.clear();
            self.chromium_selected = None;
            self.set_visible(self.visible, cx);
            self.sync_address(cx);
            self.status = Some("Chromium stopped. WebKit profile restored.".into());
            cx.notify();
            return;
        }
        if self.chromium_starting {
            return;
        }
        self.chromium_starting = true;
        let directory = self.directory.clone();
        let profile = self.profiles[self.profile].id.clone();
        let generation = self.automation_generation;
        let initial = self.profiles[self.profile].tabs[self.profiles[self.profile].selected]
            .url
            .clone();
        let task_directory = directory.clone();
        let task_profile = profile.clone();
        let work = cx.background_executor().spawn(async move {
            browser::chromium::Engine::start(&task_directory, &task_profile, &initial)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.directory != directory
                    || this.profiles[this.profile].id != profile
                    || this.automation_generation != generation
                    || this.active_lease().is_some()
                {
                    return;
                }
                this.chromium_starting = false;
                match result {
                    Ok(engine) => {
                        if let Some(page) = this.remote_page.take() {
                            page.read(cx).stop_remote();
                        }
                        this.attach_remote(
                            &engine.endpoint,
                            "Local Chromium · extensions".into(),
                            cx,
                        );
                        this.chromium_engine = Some(engine);
                        this.status =
                            Some("Chromium extension mode is starting in this profile.".into());
                    }
                    Err(error) => this.status = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn install_chromium_extension(&mut self, cx: &mut Context<Self>) {
        if self.active_lease().is_some() || self.chromium_engine.is_some() || self.chromium_starting
        {
            self.status =
                Some("Stop Chromium and take control before installing an extension".into());
            cx.notify();
            return;
        }
        let directory = self.directory.clone();
        let profile = self.profiles[self.profile].id.clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select unpacked Chrome extension".into()),
        });
        cx.spawn(async move|this,cx|{
            let Ok(Ok(Some(paths)))=picker.await else{return;};let Some(path)=paths.into_iter().next()else{return;};
            let task_path=path.clone();let review=cx.background_executor().spawn(async move{browser::chromium::review(&task_path)}).await;
            let review=match review{Ok(v)=>v,Err(e)=>{let _=this.update(cx,|this,cx|{this.status=Some(e);cx.notify();});return;}};
            let permissions=["permissions","host_permissions","optional_permissions","optional_host_permissions"].into_iter().flat_map(|key|review[key].as_array().into_iter().flatten()).filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
            let text=format!("{}\nRequested permissions and hosts: {}\nExtension code runs inside this profile's Chromium browser. Install only extensions you trust.",review["name"].as_str().unwrap_or("Chrome extension"),if permissions.is_empty(){"None declared"}else{&permissions});
            let prompt=this.update_in(cx,|this,window,cx|{
                if this.directory!=directory||this.profiles[this.profile].id!=profile||this.active_lease().is_some(){return None;}
                Some(window.prompt(gpui::PromptLevel::Warning,"Install Chrome extension?",Some(&text),&["Install","Cancel"],cx))
            });let Ok(Some(prompt))=prompt else{return;};if !matches!(prompt.await,Ok(0)){return;}
            if this.update(cx,|this,_|this.directory==directory&&this.profiles[this.profile].id==profile&&this.active_lease().is_none()&&this.chromium_engine.is_none()).ok()!=Some(true){return;}
            let task_directory=directory.clone();let task_profile=profile.clone();
            let result=cx.background_executor().spawn(async move{browser::chromium::install_reviewed(&task_directory,&task_profile,&path,Some(&review))}).await;
            let _=this.update(cx,|this,cx|{if this.directory!=directory||this.profiles[this.profile].id!=profile{return;}this.status=Some(match result{Ok(e)=>format!("Installed {}. Start Chromium extension mode to run it.",e.name),Err(e)=>e});cx.notify();});
        }).detach();
    }
    fn install_extension(&mut self, cx: &mut Context<Self>) {
        if self.active_lease().is_some() || self.remote_page.is_some() {
            self.status =
                Some("Take control of a local profile before installing extensions".into());
            cx.notify();
            return;
        }
        let directory = self.directory.clone();
        let profile = self.profiles[self.profile].id.clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Install unpacked content-script extension".into()),
        });
        cx.spawn(async move|this,cx|{
            let Ok(Ok(Some(paths)))=picker.await else{return;};let Some(path)=paths.into_iter().next()else{return;};
            let work=cx.background_executor().spawn(async move{browser::install_extension(&path)});let result=work.await;
            let _=this.update(cx,|this,cx|{
                if this.directory!=directory||this.profiles[this.profile].id!=profile||this.active_lease().is_some()||this.remote_page.is_some(){return;}
                match result{Ok(extension)=>{this.profiles[this.profile].extensions.push(extension);this.pages.clear();this.subscriptions.clear();this.ensure_page(cx);this.save(cx);this.status=Some("Content scripts installed for this profile. Chrome APIs and background workers are not supported by WebKit.".into());},Err(e)=>this.status=Some(e)}cx.notify();
            });
        }).detach();
    }
    fn send_notes(&mut self, cx: &mut Context<Self>) {
        if !self.sending.is_empty() {
            return;
        }
        if self.notes.is_empty() {
            self.status = Some("Pick an element before sending annotations".into());
            return;
        }
        self.sending = self
            .notes
            .iter()
            .map(|n| (n.id.clone(), n.revision))
            .collect();
        let payload = browser::annotations_text(&self.notes, self.detail);
        let paths = self
            .notes
            .iter()
            .flat_map(|n| n.screenshot.iter().chain(n.images.iter()))
            .cloned()
            .collect();
        cx.emit(Event::Annotation { payload, paths });
        cx.notify();
    }
    fn paste_image(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.selected_note else {
            return;
        };
        let Some(clipboard) = cx.read_from_clipboard() else {
            return;
        };
        let entries = clipboard.entries;
        let directory = self.directory.join("captures");
        let work = cx.background_executor().spawn(async move {
            std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
            let mut paths = Vec::new();
            for entry in entries {
                match entry {
                    gpui::ClipboardEntry::Image(image) => {
                        if image.bytes().len() > 10 * 1024 * 1024 {
                            return Err("Pasted image exceeds 10 MB".into());
                        }
                        let path = directory.join(format!(
                            "annotation-{}.{}",
                            monocode_core::mono::new_id(),
                            image.format().extension()
                        ));
                        std::fs::write(&path, image.bytes()).map_err(|e| e.to_string())?;
                        paths.push(path);
                    }
                    gpui::ClipboardEntry::ExternalPaths(p) => {
                        for path in p.paths() {
                            if monocode_core::composer::image_mime(path).is_some() {
                                paths.push(path.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok::<_, String>(paths)
        });
        let id = self.notes[at].id.clone();
        cx.spawn(async move |this, cx| {
            let r = work.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(paths) => {
                        if let Some(n) = this.notes.iter_mut().find(|n| n.id == id) {
                            n.images.extend(paths);
                            n.revision += 1;
                        }
                    }
                    Err(e) => this.status = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
struct BrowserTooltip(&'static str);
impl gpui::Render for BrowserTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(background_base())
            .border_1()
            .border_color(content(0.18))
            .text_size(px(11.))
            .text_color(content(0.9))
            .child(self.0)
    }
}
fn browser_icon(
    id: &'static str,
    label: &'static str,
    path: &'static str,
) -> gpui::Stateful<gpui::Div> {
    icon_button(id, label, path)
        .size(px(28.))
        .tab_index(0)
        .focus_visible(|d| d.bg(accent_color().opacity(0.16)))
        .active(|d| d.bg(content(0.14)))
        .tooltip(move |_, cx| cx.new(|_| BrowserTooltip(label)).into())
}
fn tab_close(id: impl Into<gpui::ElementId>, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label("Close browser tab")
        .cursor_pointer()
        .flex_shrink_0()
        .size(px(20.))
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .text_color(content(0.55))
        .opacity(if selected { 1. } else { 0. })
        .group_hover("browser-tab", |d| d.opacity(1.))
        .hover(|d| d.bg(content(0.1)).text_color(content(1.)))
        .active(|d| d.bg(content(0.16)))
        .child(icon("close", 12.))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
}
impl Browser {
    pub(crate) fn background_status(&self) -> String {
        if self.chromium_starting {
            "Chromium · Starting"
        } else if self.chromium_engine.is_some() {
            "Chromium extensions · Running"
        } else if self.remote_page.is_some() {
            "Remote browser · Connected"
        } else if self.loading {
            "WebKit · Loading"
        } else {
            "WebKit · Session active"
        }
        .into()
    }
}
fn control(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(|d| {
            d.border_color(accent_color())
                .bg(accent_color().opacity(0.1))
        })
        .h(px(26.))
        .px_2()
        .rounded_md()
        .flex()
        .items_center()
        .text_size(px(11.))
        .text_color(content(0.6))
        .border_1()
        .border_color(content(0.))
        .hover(|d| {
            d.bg(content(0.08))
                .border_color(content(0.1))
                .text_color(content(1.))
        })
        .active(|d| d.bg(content(0.13)).text_color(content(1.)))
        .child(div().min_w_0().truncate().child(label))
}
fn browser_menu_label(label: &'static str) -> gpui::Div {
    div()
        .px_2()
        .pt_2()
        .pb_1()
        .text_size(px(11.))
        .text_color(content(0.65))
        .child(label)
}

fn browser_menu_item(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(30.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .min_w_0()
        .rounded_md()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(|d| d.bg(accent_color().opacity(0.16)))
        .text_size(px(12.))
        .text_color(content(0.88))
        .hover(|d| d.bg(content(0.08)))
        .active(|d| d.bg(content(0.12)))
        .child(icon(glyph, 14.).text_color(content(0.68)))
        .child(div().min_w_0().truncate().child(label))
}

impl gpui::Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduced = cx.reduce_motion();
        let (more_progress, more_moving) = self.more_motion.sample(self.more_open, now, reduced);
        let (find_progress, find_moving) = self.find_motion.sample(self.find_open, now, reduced);
        let (settings_progress, settings_moving) =
            self.settings_motion.sample(self.settings, now, reduced);
        let (tray_progress, tray_moving) = self.tray_motion.sample(self.tray, now, reduced);
        let (tools_progress, tools_moving) = self.tools_motion.sample(self.tools, now, reduced);
        if more_moving || find_moving || settings_moving || tray_moving || tools_moving {
            window.request_animation_frame();
        }
        let available = self.bounds.get().map_or((560., 600.), |b| {
            (b.size.width.as_f32(), b.size.height.as_f32())
        });
        let narrow = available.0 < 640.;
        let settings_height = (available.1 * 0.58).clamp(180., 360.);
        let tray_extent = if narrow {
            (available.1 * 0.45).clamp(180., 300.)
        } else {
            (available.0 * 0.38).clamp(260., 320.)
        };
        let profile = self.profiles[self.profile].clone();
        let viewport = if self.remote_page.is_some() {
            self.remote_viewport
        } else {
            profile.viewport
        };
        let muted = if self.remote_page.is_some() {
            self.remote_muted
        } else {
            profile.tabs[profile.selected].muted
        };
        let lease = self.active_lease().is_some();
        let full_toolbar = available.0 >= 520.;
        let tab_width = px(if available.0 < 420. { 126. } else { 168. });
        let selected_tab = self
            .chromium_selected
            .clone()
            .unwrap_or_else(|| profile.tabs[profile.selected].id.clone());
        let visible_tab = (selected_tab, px(available.0));
        if self.last_visible_tab.as_ref() != Some(&visible_tab) {
            let index = if self.chromium_engine.is_some() {
                self.chromium_targets
                    .iter()
                    .filter(|target| target["type"] == "page")
                    .position(|target| target["targetId"].as_str() == Some(&visible_tab.0))
            } else {
                Some(profile.selected)
            };
            if let Some(index) = index {
                self.tab_scroll.scroll_to_item(index);
            }
            self.last_visible_tab = Some(visible_tab);
        }
        let mut tabs = div()
            .id("browser-tabs")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll);
        if self.chromium_engine.is_some() {
            for (i, tab) in self
                .chromium_targets
                .iter()
                .filter(|t| t["type"] == "page")
                .enumerate()
            {
                let target = tab["targetId"].as_str().unwrap_or_default().to_owned();
                let selected = self.chromium_selected.as_ref() == Some(&target);
                let close_target = target.clone();
                let title = tab["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Chromium tab")
                    .to_owned();
                tabs =
                    tabs.child(
                        div()
                            .group("browser-tab")
                            .flex()
                            .items_center()
                            .h(px(30.))
                            .min_w_0()
                            .flex_shrink_0()
                            .w(tab_width)
                            .pr_1()
                            .rounded_md()
                            .bg(content(if selected { 0.10 } else { 0.025 }))
                            .child(
                                control(("chromium-tab", i), title)
                                    .role(Role::Tab)
                                    .aria_selected(selected)
                                    .h_full()
                                    .text_size(px(12.))
                                    .text_color(content(if selected { 0.95 } else { 0.68 }))
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.active_lease().is_none() {
                                            this.chromium_action(
                                                json!({"action":"select-tab","target":target}),
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(tab_close(("chromium-close", i), selected).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if this.active_lease().is_none() {
                                        this.chromium_action(
                                            json!({"action":"close-tab","target":close_target}),
                                            cx,
                                        );
                                    }
                                }),
                            )),
                    );
            }
        }
        for (i, tab) in profile
            .tabs
            .iter()
            .enumerate()
            .filter(|_| self.chromium_engine.is_none())
        {
            let title = if tab.title.is_empty() {
                "New tab"
            } else {
                &tab.title
            };
            tabs = tabs.child(
                div()
                    .id(("browser-tab", i))
                    .group("browser-tab")
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .min_w_0()
                    .flex_shrink_0()
                    .w(tab_width)
                    .pr_1()
                    .rounded_md()
                    .bg(content(if i == profile.selected { 0.10 } else { 0.025 }))
                    .child(
                        control(("browser-select", i), title.to_owned())
                            .role(Role::Tab)
                            .aria_selected(i == profile.selected)
                            .h_full()
                            .text_size(px(12.))
                            .text_color(content(if i == profile.selected { 0.95 } else { 0.68 }))
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.active_lease().is_some() {
                                    return;
                                }
                                if let Some(remote) = this.remote_page.take() {
                                    remote.read(cx).stop_remote();
                                    this.remote_identity = None;
                                    this.chromium_engine = None;
                                    this.chromium_targets.clear();
                                    this.chromium_selected = None;
                                }
                                this.profiles[this.profile].selected = i;
                                this.ensure_page(cx);
                                this.sync_address(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        tab_close(("browser-close", i), i == profile.selected).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if this.active_lease().is_none() {
                                    this.close_tab(i, cx);
                                }
                            }),
                        ),
                    ),
            );
        }
        let tab_bar = div()
            .id("browser-tab-bar")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .bg(content(0.035))
            .child(tabs)
            .child(
                browser_icon("browser-new", "New browser tab", "plus")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.active_lease().is_some() {
                            return;
                        }
                        if this.chromium_engine.is_some() {
                            this.chromium_action(
                                json!({"action":"new-tab","url":"about:blank"}),
                                cx,
                            );
                            window.focus(&this.address.focus_handle(cx), cx);
                            return;
                        }
                        if let Some(remote) = this.remote_page.take() {
                            remote.read(cx).stop_remote();
                            this.remote_identity = None;
                            this.chromium_engine = None;
                            this.chromium_targets.clear();
                            this.chromium_selected = None;
                        }
                        this.new_tab("about:blank", cx);
                        window.focus(&this.address.focus_handle(cx), cx);
                    }))
                    .debug_selector(|| "browser-new-tab-control".into()),
            );
        let mut toolbar = div()
            .id("browser-navigation")
            .role(Role::Toolbar)
            .aria_label("Browser navigation")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(content(0.08));
        let compact_navigation = available.0 < 360.;
        for (id, label, glyph, action) in [
            ("browser-back", "Back", "chevron-left", "back"),
            ("browser-forward", "Forward", "chevron-right", "forward"),
            ("browser-reload", "Reload page", "refresh-cw", "reload"),
        ] {
            if compact_navigation && action == "forward" {
                continue;
            }
            toolbar = toolbar.child(browser_icon(id, label, glyph).on_click(cx.listener(
                move |this, _, _, cx| {
                    if this.active_lease().is_some() {
                        this.status =
                            Some("Take control before navigating an agent-owned page".into());
                        return;
                    }
                    if let Some(p) = this.current_page() {
                        p.read(cx).navigation(action);
                    }
                },
            )));
        }
        let address = div()
            .id("browser-address-bar")
            .debug_selector(|| "browser-address-bar".into())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .h(px(32.))
            .px_2()
            .rounded_lg()
            .bg(content(0.04))
            .border_1()
            .border_color(if self.address.focus_handle(cx).is_focused(window) {
                accent_color().opacity(0.7)
            } else {
                content(0.1)
            })
            .child(icon("globe", 14.))
            .child(div().flex_1().min_w_0().ml_2().child(self.address.clone()));

        let toolbar = toolbar
            .child(address)
            .when(full_toolbar, |d| {
                d.child(
                    browser_icon(
                        "browser-external",
                        "Open in default browser",
                        "external-link",
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.open_external(cx))),
                )
                .child(
                    browser_icon("browser-find", "Find on page", "search").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.toggle_find(window, cx);
                        },
                    )),
                )
                .child(
                    browser_icon(
                        "browser-design-pick",
                        "Pick element for Design Mode",
                        "cursor.svg",
                    )
                    .when(self.picking, |d| d.bg(accent_color().opacity(0.15)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_pick(cx);
                    })),
                )
            })
            .child(
                browser_icon("browser-more", "More browser controls", "more-horizontal")
                    .when(self.more_open, |d| d.bg(content(0.1)))
                    .child(self.more_anchor.probe())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more_open = !this.more_open;
                        cx.notify();
                    })),
            );
        let mut actions = div()
            .id("browser-more-actions")
            .debug_selector(|| "browser-more-actions".into())
            .flex()
            .flex_col()
            .items_stretch()
            .p_1()
            .child(browser_menu_label("Page"))
            .when(compact_navigation, |d| d.child(
                browser_menu_item("browser-forward", "chevron-right", "Forward").on_click(cx.listener(
                    |this, _, _, cx| {
                        if this.active_lease().is_none() && let Some(page) = this.current_page() {
                            page.read(cx).navigation("forward");
                        }
                        this.more_open = false;
                        cx.notify();
                    },
                )),
            ))
            .when(!full_toolbar, |menu| {
                menu.child(browser_menu_item("browser-find", "search", "Find on page").on_click(
                    cx.listener(|this, _, window, cx| this.toggle_find(window, cx)),
                ))
                .child(browser_menu_item("browser-external", "external-link", "Open in default browser").on_click(
                    cx.listener(|this, _, _, cx| this.open_external(cx)),
                ))
            })
            .when(self.chromium_engine.is_none() && !profile.closed.is_empty(), |menu| {
                menu.child(browser_menu_item("browser-reopen", "rotate-ccw", "Reopen closed tab").on_click(
                    cx.listener(|this, _, _, cx| this.reopen_tab(cx)),
                ))
            })
            .child(browser_menu_item("browser-hard-reload", "refresh-cw", "Reload without cache").on_click(cx.listener(|this, _, _, cx| {
                if this.active_lease().is_none() && let Some(page) = this.current_page() {
                    page.read(cx).navigation("hard-reload");
                }
                this.more_open = false;
                cx.notify();
            })))
            .child(
                browser_menu_item(
                    "browser-pick",
                    "cursor.svg",
                    if self.picking {
                        "Cancel pick"
                    } else {
                        "Pick element"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_pick(cx);
                })),
            )
            .child(
                browser_menu_item(
                    "browser-annotations",
                    "note",
                    format!("Annotations ({})", self.notes.len()),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.tray = !this.tray;
                    this.more_open = false;
                    if this.tray {
                        this.sync_pins(cx);
                    }
                    cx.notify();
                })),
            )
            .child(
                browser_menu_item("browser-tools", "terminal", "Developer tools").on_click(cx.listener(|this, _, _, cx| {
                    this.tools = !this.tools;
                    this.more_open = false;
                    this.refresh_tools(cx);
                    cx.notify();
                })),
            )
            .child(
                browser_menu_item(
                    "browser-viewport",
                    "window-restore",
                    if viewport == 0 {
                        "Use phone viewport"
                    } else {
                        "Use full-width viewport"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.active_lease().is_some(){return;}
                    if let Some(page)=&this.remote_page{this.remote_viewport=if this.remote_viewport==0{390}else{0};page.read(cx).eval(json!({"action":"viewport","width":if this.remote_viewport==0{1280}else{this.remote_viewport},"height":800}),|_|{});cx.notify();return;}
                    let p = &mut this.profiles[this.profile];
                    p.viewport = if p.viewport == 0 { 390 } else { 0 };
                    this.save(cx);
                    cx.notify();
                })),
            )
            .child(
                browser_menu_item(
                    "browser-mute",
                    "bell-off",

                    if muted {
                        "Unmute tab"
                    } else {
                        "Mute tab"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.active_lease().is_some(){return;}
                    if let Some(page)=&this.remote_page{this.remote_muted = !this.remote_muted;page.read(cx).eval(json!({"action":"mute","muted":this.remote_muted}),|_|{});cx.notify();return;}
                    let p = &mut this.profiles[this.profile];
                    p.tabs[p.selected].muted = !p.tabs[p.selected].muted;
                    let muted = p.tabs[p.selected].muted;
                    if let Some(page) = this.current_page() {
                        page.read(cx)
                            .eval(json!({"action":"mute","muted":muted}), |_| {});
                    }
                    this.save(cx);
                    cx.notify();
                })),
            )
            .child(browser_menu_label("Browser"))
            .child(browser_menu_item("browser-settings", "settings", "Profiles & extensions").on_click(
                cx.listener(|this, _, _, cx| {
                    this.settings = !this.settings;
                    this.more_open = false;
                    cx.notify();
                }),
            ))
            .child(
                browser_menu_item(
                    "browser-agent",
                    "shield",
                    if self.bridge.is_some() {
                        "Agent access on"
                    } else {
                        "Agent access"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| this.enable_bridge(cx))),
            )
            .child(
                browser_menu_item(
                    "browser-lend",
                    "shield",
                    if let Some((_, label)) = &self.lent_to {
                        format!("Take back from {label}")
                    } else {
                        "Lend to Agent…".to_string()
                    },
                )
                .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                    this.more_open = false;
                    if this.lent_to.is_some() {
                        this.take_back(cx);
                    } else {
                        cx.emit(Event::LendRequested {
                            position: event.position(),
                        });
                    }
                    cx.notify();
                })),
            );
        if let Some(identity) = &self.remote_identity {
            actions = actions
                .child(browser_menu_label("Remote browser"))
                .child(div().px_2().min_w_0().truncate().text_size(px(12.)).text_color(content(0.7))
                    .child(identity.clone()))
                .child(browser_menu_item("remote-disconnect", "close", "Disconnect").on_click(
                    cx.listener(|this, _, _, cx| this.connect_remote(cx)),
                ))
                .child(div().mx_2().my_1().px_2().border_1().border_color(content(0.1)).rounded_md()
                    .child(self.remote_text.clone()))
                .child(browser_menu_item("remote-send-text", "keyboard", "Type in Remote Page").on_click(
                    cx.listener(|this, _, _, cx| {
                        if this.active_lease().is_none() && let Some(page) = &this.remote_page {
                            page.read(cx).eval(json!({"action":"insert-text","text":this.remote_text.read(cx).content.to_string()}), |_| {});
                        }
                    }),
                ))
                .child(browser_menu_item("remote-enter", "keyboard", "Send Enter").on_click(
                    cx.listener(|this, _, _, cx| {
                        if this.active_lease().is_none() && let Some(page) = &this.remote_page {
                            page.read(cx).eval(json!({"action":"key","key":"Enter"}), |_| {});
                        }
                    }),
                ));
        }
        let ownership = lease.then(|| {
            div()
                .id("browser-ownership")
                .role(Role::Status)
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1p5()
                .bg(accent_color().opacity(0.1))
                .border_b_1()
                .border_color(accent_color().opacity(0.24))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(icon("shield", 13.).text_color(accent_color()))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(content(0.9))
                                .child("Agent controls this browser"),
                        ),
                )
                .child(
                    chip_button("browser-take-control", None, "Take control", Chip::Quiet)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lease = None;
                            this.automation_generation += 1;
                            this.update_owner(cx);
                            this.status = Some("You control the browser".into());
                            cx.notify();
                        })),
                )
        });
        let picking = (self.picking && !lease).then(|| {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1()
                .bg(accent_color().opacity(0.1))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.88))
                        .child("Select an element on the page"),
                )
                .child(
                    chip_button("browser-cancel-pick", None, "Cancel", Chip::Quiet)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_pick(cx))),
                )
        });
        let blank =
            self.remote_page.is_none() && profile.tabs[profile.selected].url == "about:blank";
        if let Some(page) = self.current_page().filter(|_| self.remote_page.is_none()) {
            page.update(cx, |page, _| {
                page.visible(self.visible && self.presented && !blank)
            });
        }
        let content_view = if blank || self.current_page().is_none() {
            self.start_page(&profile, cx).into_any_element()
        } else {
            self.current_page().unwrap().into_any_element()
        };
        let body = div()
            .id("browser-content-area")
            .debug_selector(|| "browser-content-area".into())
            .flex_1()
            .min_h_0()
            .flex()
            .when(narrow, |d| d.flex_col())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(!narrow, |d| d.h_full())
                    .flex()
                    .justify_center()
                    .bg(content(0.02))
                    .child(
                        div()
                            .h_full()
                            .when(viewport > 0, |d| d.w(px(viewport as f32)).max_w_full())
                            .when(viewport == 0, |d| d.w_full())
                            .child(content_view),
                    ),
            )
            .when(tray_progress > 0., |d| {
                d.child(
                    div()
                        .id("browser-annotation-drawer")
                        .debug_selector(|| "browser-annotation-drawer".into())
                        .flex_shrink_0()
                        .overflow_hidden()
                        .opacity(tray_progress)
                        .when(narrow, |d| d.w_full().h(px(tray_extent * tray_progress)))
                        .when(!narrow, |d| d.h_full().w(px(tray_extent * tray_progress)))
                        .child(
                            div()
                                .when(narrow, |d| d.h(px(tray_extent)).w_full())
                                .when(!narrow, |d| d.w(px(tray_extent)).h_full())
                                .child(self.annotation_tray(cx)),
                        ),
                )
            });
        let mut root = div()
            .id("browser-workspace")
            .debug_selector(|| "browser-workspace".into())
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(background_base())
            .child(self.bounds.layout_probe_for(cx.weak_entity()))
            .tab_group()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && (this.more_open || this.find_open || this.settings || this.tray)
                {
                    if this.more_open {
                        this.more_open = false;
                    } else if this.find_open {
                        this.find_open = false;
                    } else if this.settings {
                        this.settings = false;
                    } else {
                        this.tray = false;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if let Some((start, height)) = this.tool_drag {
                    if event.pressed_button == Some(gpui::MouseButton::Left) {
                        this.tool_height =
                            (height + (start - event.position.y).as_f32()).clamp(120., 640.);
                    } else {
                        this.tool_drag = None;
                        this.update_owner(cx);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.tool_drag = None;
                    this.update_owner(cx);
                    cx.notify();
                }),
            )
            .child(tab_bar)
            .child(toolbar)
            .children(ownership)
            .children(picking)
            .children(
                (self.address_edited && self.address.focus_handle(cx).is_focused(window)).then(
                    || {
                        let mut suggestions =
                            div().flex().flex_col().px_3().py_1().bg(background_base());
                        for (index, url) in browser::address_suggestions(
                            &profile.history,
                            &self.address.read(cx).content,
                        )
                        .into_iter()
                        .enumerate()
                        {
                            let target = url.clone();
                            suggestions = suggestions.child(
                                control(("browser-address-suggestion", index), url)
                                    .truncate()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate(&target, cx);
                                        this.sync_address(cx);
                                    })),
                            );
                        }
                        suggestions
                    },
                ),
            )
            .when(find_progress > 0., |d| {
                d.child(
                    div()
                        .id("browser-find-drawer")
                        .debug_selector(|| "browser-find-drawer".into())
                        .h(px(42. * find_progress))
                        .overflow_hidden()
                        .opacity(find_progress)
                        .child(
                            div()
                                .h(px(42.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .child(div().flex_1().min_w_0().child(self.find.clone()))
                                .child(
                                    browser_icon("browser-close-find", "Close find", "close")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.find_open = false;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            .when(settings_progress > 0., |d| {
                d.child(
                    div()
                        .id("browser-settings-drawer")
                        .h(px(settings_height * settings_progress))
                        .overflow_hidden()
                        .opacity(settings_progress)
                        .child(
                            div()
                                .id("browser-settings-scroll")
                                .h(px(settings_height))
                                .overflow_y_scroll()
                                .child(self.profile_settings(cx)),
                        ),
                )
            })
            .child(body)
            .when(tools_progress > 0., |d| {
                d.child(
                    div()
                        .id("browser-tools-drawer")
                        .h(px(self.tool_height * tools_progress))
                        .overflow_hidden()
                        .opacity(tools_progress)
                        .child(self.tools_panel(cx)),
                )
            });
        if more_progress > 0. {
            let weak = cx.weak_entity();
            root = root.child(
                popover(
                    "browser-more-popover",
                    Anchor::Slot(self.more_anchor.clone()),
                )
                .align(Align::End)
                .width(266_f32.min((available.0 - 16.).max(1.)))
                .max_height((available.1 - 24.).clamp(60., 520.))
                .padding(0.)
                .without_animation()
                .on_dismiss(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.more_open = false;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .id("browser-more-scroll")
                        .opacity(more_progress)
                        .max_h(px((available.1 - 96.).clamp(60., 440.) * more_progress))
                        .overflow_y_scroll()
                        .child(actions),
                ),
            );
        }
        if !self.downloads.is_empty() {
            let mut shelf = div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(content(0.1))
                .id("browser-downloads")
                .flex_shrink_0()
                .overflow_x_scroll();
            for (i, d) in self.downloads.iter().enumerate() {
                let path = d.path.clone();
                let reveal = path.clone();
                let key = d.key;
                shelf =
                    shelf.child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .child(div().max_w(px(160.)).truncate().text_size(px(12.)).child(
                                format!(
                                    "{} · {}",
                                    path.file_name().unwrap_or_default().to_string_lossy(),
                                    d.state
                                ),
                            ))
                            .child(control(("download-open", i), "Open").on_click(
                                move |_, _, cx| {
                                    let path = path.clone();
                                    cx.background_executor()
                                        .spawn(async move {
                                            let _ =
                                                monocode_core::files::open_path_with_default_app(
                                                    &path,
                                                );
                                        })
                                        .detach();
                                },
                            ))
                            .child(control(("download-reveal", i), "Reveal").on_click(
                                move |_, _, cx| {
                                    let path = reveal.clone();
                                    cx.background_executor()
                                        .spawn(async move {
                                            let _ = monocode_core::files::reveal_path(&path);
                                        })
                                        .detach();
                                },
                            ))
                            .child(
                                control(("download-cancel", i), "Cancel").on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        for p in this.pages.values() {
                                            p.read(cx).cancel_download(key);
                                        }
                                    },
                                )),
                            )
                            .child(
                                tab_close(("download-dismiss", i), true).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.downloads.retain(|d| d.key != key);
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
            }
            root = root.child(shelf);
        }
        if let Some(status) = &self.status {
            root = root.child(
                div()
                    .id("browser-status")
                    .role(Role::Status)
                    .flex_shrink_0()
                    .max_h(px(64.))
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(content(0.08))
                    .px_3()
                    .py_1p5()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(content(0.7))
                    .child(status.clone()),
            );
        }
        root
    }
}
impl Browser {
    fn open_external(&mut self, cx: &mut Context<Self>) {
        let url = if self.remote_page.is_some() {
            self.address.read(cx).content.as_ref()
        } else {
            self.selected_url()
        };
        if url.starts_with("https://") || url.starts_with("http://") {
            cx.open_url(url);
        }
        self.more_open = false;
        cx.notify();
    }

    fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more_open = false;
        self.find_open = !self.find_open;
        if self.find_open {
            window.focus(&self.find.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn toggle_pick(&mut self, cx: &mut Context<Self>) {
        self.more_open = false;
        self.picking = !self.picking;
        if let Some(page) = self.current_page() {
            page.read(cx)
                .eval(json!({"action":"pick","enabled":self.picking}), |_| {});
        }
        cx.notify();
    }

    fn reopen_tab(&mut self, cx: &mut Context<Self>) {
        if self.active_lease().is_some() || self.chromium_engine.is_some() {
            return;
        }
        let profile = &mut self.profiles[self.profile];
        if let Some(tab) = profile.closed.pop() {
            profile.tabs.push(tab);
            profile.selected = profile.tabs.len() - 1;
            self.ensure_page(cx);
            self.sync_address(cx);
            self.save(cx);
        }
        self.more_open = false;
        cx.notify();
    }

    fn start_page(&self, profile: &Profile, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut recent = profile
            .history
            .iter()
            .rev()
            .filter_map(|address| {
                let url = gpui::http_client::Url::parse(address).ok()?;
                let host = url.host_str()?;
                (matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none())
                .then(|| {
                    (
                        address,
                        format!("{host}{}", url.path().trim_end_matches('/')),
                    )
                })
            })
            .take(4)
            .peekable();
        div()
            .id("browser-start-page")
            .debug_selector(|| "browser-start-page".into())
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .min_h(gpui::relative(1.))
                    .px_4()
                    .py_6()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(420.))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .size(px(36.))
                                            .flex_shrink_0()
                                            .rounded_lg()
                                            .bg(accent_color().opacity(0.12))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon("globe", 19.).text_color(accent_color())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(21.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(content(0.96))
                                            .child(if self.loading {
                                                "Opening browser…"
                                            } else {
                                                "New tab"
                                            }),
                                    ),
                            )
                            .child(
                                browser_menu_item(
                                    "browser-start-address",
                                    "search",
                                    "Search or enter a URL",
                                )
                                .h(px(40.))
                                .rounded_lg()
                                .bg(content(0.035))
                                .border_1()
                                .border_color(content(0.12))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        window.focus(&this.address.focus_handle(cx), cx);
                                    },
                                )),
                            )
                            .when(recent.peek().is_some(), |d| {
                                d.child(
                                    div()
                                        .mt_2()
                                        .flex()
                                        .flex_col()
                                        .child(browser_menu_label("Recently visited"))
                                        .children(recent.enumerate().map(|(i, (url, label))| {
                                            let url = url.clone();
                                            browser_menu_item(("browser-recent", i), "clock", label)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.navigate(&url, cx);
                                                    this.sync_address(cx);
                                                }))
                                        })),
                                )
                            }),
                    ),
            )
    }

    fn annotation_tray(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tray = div()
            .id("browser-annotations-scroll")
            .overflow_y_scroll()
            .w_full()
            .max_w_full()
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(background_base())
            .border_l_1()
            .border_color(content(0.1));
        tray = tray.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icon("note", 14.).text_color(content(0.5)))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child("Design annotations"),
                )
                .child(
                    browser_icon("browser-close-annotations", "Close annotations", "close")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.tray = false;
                            cx.notify();
                        })),
                ),
        );
        tray = tray.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(
                    control("annotation-send", "Send to chat")
                        .on_click(cx.listener(|this, _, _, cx| this.send_notes(cx))),
                )
                .child(control("annotation-copy", "Copy").on_click(cx.listener(
                    |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(browser::annotations_text(
                            &this.notes,
                            this.detail,
                        )))
                    },
                )))
                .child(
                    control(
                        "annotation-detail",
                        if self.detail { "Detailed" } else { "Brief" },
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail = !this.detail;
                        cx.notify();
                    })),
                ),
        );
        for (i, n) in self.notes.iter().enumerate() {
            tray = tray.child(
                control(
                    ("annotation-note", i),
                    format!("{} · {}", i + 1, n.selector),
                )
                .truncate()
                .when(Some(i) == self.selected_note, |d| d.bg(content(0.08)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_note = Some(i);
                    this.sync_note(cx);
                    cx.notify();
                })),
            );
        }
        if let Some(n) = self.selected_note.and_then(|i| self.notes.get(i)) {
            let id = n.id.clone();
            tray = tray
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.5))
                        .child(n.text.chars().take(300).collect::<String>()),
                )
                .child(self.intent.clone())
                .child(self.note.clone())
                .child(
                    control("annotation-paste", "Paste image")
                        .on_click(cx.listener(|this, _, _, cx| this.paste_image(cx))),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.5))
                        .child(format!(
                            "{} images",
                            n.images.len() + usize::from(n.screenshot.is_some())
                        )),
                )
                .child(
                    control("annotation-delete", "Remove annotation").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.notes.retain(|n| n.id != id);
                            this.selected_note = None;
                            this.save(cx);
                            this.sync_pins(cx);
                            cx.notify();
                        },
                    )),
                );
        } else {
            tray=tray.child(div().text_size(px(12.)).text_color(content(0.5)).child("Choose Pick element, then click the page. DOM, computed style and a screenshot stay with the note."));
        }
        tray.into_any_element()
    }
    fn profile_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut view = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .border_b_1()
            .border_color(content(0.08))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("settings", 14.).text_color(content(0.5)))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Website profiles"),
                    )
                    .child(
                        browser_icon("browser-close-settings", "Close browser settings", "close")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings = false;
                                cx.notify();
                            })),
                    ),
            );
        let mut profiles = div().flex().flex_wrap().items_center().gap_1();
        for (i, p) in self.profiles.iter().enumerate() {
            profiles = profiles.child(
                control(("browser-profile", i), p.name.clone())
                    .max_w(px(180.))
                    .when(i == self.profile, |d| d.bg(content(0.08)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.active_lease().is_some() {
                            return;
                        }
                        this.set_visible(false, cx);
                        this.profile = i;
                        this.visible = true;
                        this.ensure_page(cx);
                        this.sync_address(cx);
                        cx.notify();
                    })),
            );
        }
        view =
            view.child(profiles)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().min_w_0().flex_1().child(self.profile_name.clone()))
                        .child(control("browser-add-profile", "Create profile").on_click(
                            cx.listener(|this, _, _, cx| {
                                if this.active_lease().is_some() {
                                    return;
                                }
                                let name = this.profile_name.read(cx).content.trim().to_owned();
                                if name.is_empty() || this.profiles.len() >= 20 {
                                    return;
                                }
                                this.profiles.push(Profile {
                                    name,
                                    ..Default::default()
                                });
                                this.profile = this.profiles.len() - 1;
                                this.ensure_page(cx);
                                this.sync_address(cx);
                                this.save(cx);
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().min_w_0().flex_1().child(self.user_agent.clone()))
                        .child(control("browser-set-ua", "Apply user agent").on_click(
                            cx.listener(|this, _, _, cx| {
                                if this.active_lease().is_some() || this.remote_page.is_some() {
                                    return;
                                }
                                let agent = this.user_agent.read(cx).content.to_string();
                                this.profiles[this.profile].user_agent = agent.clone();
                                for tab in &this.profiles[this.profile].tabs {
                                    if let Some(page) = this.pages.get(&tab.id) {
                                        page.update(cx, |p, _| p.set_user_agent(agent.clone()));
                                    }
                                }
                                this.save(cx);
                                cx.notify();
                            }),
                        )),
                );
        let path = self.directory.clone();
        view=view.child(div().flex().flex_wrap().gap_1().child(control("browser-import-cookies","Import cookies…").on_click(cx.listener(|this,_,_,cx|this.import_cookies(cx)))).child(control("browser-clear-google","Clear Google cookies").on_click(cx.listener(|this,_,_,cx|{if this.active_lease().is_some()||this.remote_page.is_some(){return;}
 if let Some(p)=this.current_page(){p.read(cx).cookie_import(vec![],true,|_|{});}this.status=Some("Google sign-in cookies cleared for this profile".into());cx.notify();}))).child(control("browser-extension","Install content-script extension…").on_click(cx.listener(|this,_,_,cx|this.install_extension(cx)))).child(control("browser-copy-command","Copy agent command").on_click(move|_,_,cx|{let exe=std::env::current_exe().unwrap_or_default();cx.write_to_clipboard(ClipboardItem::new_string(format!("{} browser snapshot --profile {} --json '{{}}'",quote(&exe.to_string_lossy()),quote(&path.to_string_lossy()))));}))).child(div().text_size(px(11.)).text_color(content(0.45)).child("Profiles isolate cookies, cache and storage. Import JSON/Netscape exports from your browser; encrypted Chrome databases and Google login import are excluded. WebKit handles supported external security keys. Use Inspect Element for the system Web Inspector."));
        let engine = self.chromium_engine.is_some();
        view=view.child(div().flex().flex_wrap().gap_1()
            .child(control("browser-chrome-extension","Install Chrome extension…").on_click(cx.listener(|this,_,_,cx|this.install_chromium_extension(cx))))
            .child(control("browser-chromium-engine",if engine {"Stop Chromium"} else if self.chromium_starting {"Starting Chromium…"} else {"Start Chromium extension mode"}).on_click(cx.listener(|this,_,_,cx|this.start_chromium(cx)))))
            .child(div().text_size(px(11.)).text_color(content(0.45)).child("Chromium mode runs installed Manifest V3 extensions with real Chrome APIs and background service workers in this website profile's isolated Chromium store. Requires Chromium or Chrome for Testing. WebKit cookies and tabs remain separate. Stopping closes only Monocode's engine."));
        view=view.child(div().flex().gap_2().child(div().flex_1().min_w_0().child(self.remote_endpoint.clone())).child(control("browser-remote-connect",if self.remote_page.is_some(){"Disconnect remote"}else{"Connect remote browser"}).on_click(cx.listener(|this,_,_,cx|this.connect_remote(cx))))).child(div().text_size(px(11.)).text_color(content(0.45)).child("Remote pages stream from a user-provided Chrome DevTools page/browser endpoint. Use WSS or SSH-forwarded localhost WS. HTTP, WebSockets, DNS and localhost belong to the remote host. Endpoint credentials stay in this field and are never saved."));
        view.into_any_element()
    }
    fn open_tools_window(cx: &mut Context<Self>) {
        let browser = cx.entity();
        // open_window draws its root synchronously. Opening from a Browser
        // listener would render BrowserToolsWindow while Browser is mutably
        // borrowed and abort across the native mouse-event callback.
        cx.defer(move |cx| {
            let _ = cx.open_window(
                gpui::WindowOptions {
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("Monocode - Browser tools".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let subscription = cx.observe(&browser, |_, _, cx| cx.notify());
                        BrowserToolsWindow {
                            browser,
                            _subscription: subscription,
                        }
                    })
                },
            );
        });
    }
    fn tools_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div().flex().flex_wrap().items_center().gap_1();
        for (i, name) in ["Console", "Network", "DOM"].iter().enumerate() {
            tabs = tabs.child(
                control(("browser-tools-tab", i), *name)
                    .when(i == self.tool_tab, |d| d.bg(content(0.08)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tool_tab = i;
                        this.refresh_tools(cx);
                        cx.notify();
                    })),
            );
        }
        tabs = tabs
            .child(
                control("browser-tools-resize", "Size").on_click(cx.listener(|this, _, _, cx| {
                    this.tool_height = if this.tool_height >= 400. {
                        160.
                    } else {
                        this.tool_height + 80.
                    };
                    cx.notify();
                })),
            )
            .child(
                control("browser-tools-popout", "Open window").on_click(cx.listener(
                    |_, _, _, cx| {
                        Self::open_tools_window(cx);
                    },
                )),
            )
            .child(control("browser-tools-copy", "Copy").on_click(cx.listener(
                |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(this.tool_data.to_string()))
                },
            )));
        tabs = tabs.child(div().flex_1()).child(
            browser_icon("browser-close-tools", "Close browser tools", "close").on_click(
                cx.listener(|this, _, _, cx| {
                    this.tools = false;
                    cx.notify();
                }),
            ),
        );
        let text = serde_json::to_string_pretty(&self.tool_data).unwrap_or_default();
        div()
            .h(px(self.tool_height))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .p_2()
            .gap_2()
            .border_t_1()
            .border_color(content(0.1))
            .child(
                div()
                    .id("browser-tools-divider")
                    .h(px(5.))
                    .w_full()
                    .cursor(gpui::CursorStyle::ResizeUpDown)
                    .hover(|d| d.bg(accent_color()))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                            this.tool_drag = Some((event.position.y, this.tool_height));
                            this.update_owner(cx);
                            cx.notify();
                        }),
                    ),
            )
            .child(tabs)
            .child(
                div()
                    .id("browser-tools-output")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .text_size(px(11.))
                    .font_family(crate::fonts::mono())
                    .text_color(content(0.6))
                    .child(text),
            )
            .into_any_element()
    }
}
struct BrowserToolsWindow {
    browser: Entity<Browser>,
    _subscription: Subscription,
}
impl gpui::Render for BrowserToolsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.browser.read(cx).tool_data.clone();
        let selected = self.browser.read(cx).tool_tab;
        let mut tabs = div().flex().items_center().gap_1();
        for (index, name) in ["Console", "Network", "DOM"].into_iter().enumerate() {
            let browser = self.browser.clone();
            tabs = tabs.child(
                control(("tools-window-tab", index), name)
                    .when(index == selected, |d| d.bg(content(0.08)))
                    .on_click(move |_, _, cx| {
                        browser.update(cx, |this, cx| {
                            this.tool_tab = index;
                            this.refresh_tools(cx);
                            cx.notify();
                        })
                    }),
            );
        }
        let browser = self.browser.clone();
        tabs = tabs.child(
            control("tools-window-refresh", "Refresh")
                .on_click(move |_, _, cx| browser.update(cx, |this, cx| this.refresh_tools(cx))),
        );
        let text = serde_json::to_string_pretty(&data).unwrap_or_default();
        let copy = text.clone();
        tabs = tabs.child(
            control("tools-window-copy", "Copy").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
            }),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_3()
            .gap_2()
            .bg(background_base())
            .child(tabs)
            .child(
                div()
                    .id("tools-window-output")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .text_size(px(12.))
                    .font_family(crate::fonts::mono())
                    .text_color(content(0.7))
                    .child(text),
            )
    }
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn url_identity(endpoint: &str) -> String {
    monocode_core::browser::remote::endpoint_url(endpoint)
        .ok()
        .map(|u| {
            format!(
                "{}://{}{}",
                u.scheme(),
                u.host_str().unwrap_or("remote"),
                u.port().map(|p| format!(":{p}")).unwrap_or_default()
            )
        })
        .unwrap_or_else(|| "Remote browser".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opt-in offscreen Metal snapshots"]
    fn capture_browser_layouts() {
        use gpui::AppContext;
        for (width, light, menu, name) in [
            (320., false, false, "browser-narrow"),
            (390., true, true, "browser-menu-light"),
            (1040., false, false, "browser-wide"),
        ] {
            let mut cx = crate::ui_test::context_with_appearance(light);
            let root = std::env::temp_dir().join(format!(
                "monocode-browser-ui-{}",
                monocode_core::mono::new_id()
            ));
            let view = cx
                .open_window(gpui::size(px(width), px(680.)), |_, cx| {
                    cx.new(|cx| Browser::new("/fixture/project".into(), root, cx))
                })
                .unwrap();
            cx.run_until_parked();
            view.update(&mut cx, |browser, _, cx| {
                let profile = &mut browser.profiles[browser.profile];
                profile.tabs = [
                    "Review API documentation",
                    "Repository",
                    "Design review with a long title",
                    "New tab",
                ]
                .into_iter()
                .map(|title| Tab {
                    title: title.into(),
                    ..Tab::default()
                })
                .collect();
                profile.selected = 3;
                profile.history = vec![
                    "https://example.org/engineering".into(),
                    "https://example.com/projects/monocode/browser/review".into(),
                    "https://example.net/docs".into(),
                ];
                browser.more_open = menu;
                cx.notify();
            })
            .unwrap();
            crate::ui_test::capture(&mut cx, view.into(), name);
        }
    }

    #[gpui::test]
    fn switching_projects_retains_browser_tabs(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-retention-{}",
            monocode_core::mono::new_id()
        ));
        let browser = cx.new(|cx| Browser::new("/fixture/project-a".into(), root.clone(), cx));
        cx.run_until_parked();
        browser.update(cx, |browser, cx| {
            browser.new_tab("https://example.com/retained", cx);
            assert_eq!(browser.profiles[browser.profile].tabs.len(), 2);
            browser.set_project("/fixture/project-b".into(), cx);
        });
        cx.run_until_parked();
        browser.update(cx, |browser, cx| {
            assert_eq!(browser.cwd, "/fixture/project-b");
            browser.set_project("/fixture/project-c".into(), cx);
        });
        cx.run_until_parked();
        browser.update(cx, |browser, cx| {
            browser.set_project("/fixture/project-d".into(), cx);
        });
        cx.run_until_parked();
        browser.update(cx, |browser, cx| {
            // A is still retained (cap is 3 saved projects): its tab
            // comes back from memory, not just disk.
            browser.set_project("/fixture/project-a".into(), cx);
            let urls: Vec<&str> = browser.profiles[browser.profile]
                .tabs
                .iter()
                .map(|t| t.url.as_str())
                .collect();
            assert!(
                urls.iter().any(|u| u.contains("example.com/retained")),
                "retained tabs: {urls:?}"
            );
            assert!(browser.saved_projects.contains_key("/fixture/project-b"));
        });
    }

    #[gpui::test]
    fn compact_browser_disclosures_keep_page_geometry_and_reduced_motion(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(crate::settings::Preferences::default());
            cx.set_reduce_motion(true);
        });
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-chrome-{}",
            monocode_core::mono::new_id()
        ));
        let window = cx.add_window(|_, cx| Browser::new("/fixture/project".into(), root, cx));
        cx.run_until_parked();
        cx.simulate_window_resize(window.into(), gpui::size(px(560.), px(700.)));
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        for width in [320., 560.] {
            visual.simulate_resize(gpui::size(px(width), px(700.)));
            // Complete a measurement frame and apply the resulting pane layout.
            for _ in 0..3 {
                visual.update(|window, cx| {
                    window.refresh();
                    let _ = window.draw(cx);
                });
                visual.run_until_parked();
            }
            let address = visual.debug_bounds("browser-address-bar").unwrap();
            let new_tab = visual.debug_bounds("browser-new-tab-control").unwrap();
            assert!(
                address.size.width >= px(140.),
                "width {width}, address {address:?}"
            );
            assert!(new_tab.right() <= px(width));
        }
        let before = visual.debug_bounds("browser-content-area").unwrap();
        assert!(
            visual.debug_bounds("browser-start-page").is_some(),
            "native start page replaces raw white about:blank"
        );
        window
            .update(visual, |browser, _, cx| {
                browser.more_open = true;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert_eq!(
            visual.debug_bounds("browser-content-area").unwrap(),
            before,
            "More overlays rather than shifting the page"
        );
        assert!(visual.debug_bounds("browser-more-actions").is_some());
        window
            .update(visual, |browser, _, cx| {
                browser.more_open = false;
                browser.tray = true;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        let drawer = visual.debug_bounds("browser-annotation-drawer").unwrap();
        assert_eq!(
            drawer.size.width,
            px(560.),
            "half-pane annotations use a bottom drawer"
        );
        assert!(drawer.top() > before.top());
        window
            .update(visual, |browser, _, cx| {
                browser.tray = false;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("browser-annotation-drawer").is_none(),
            "Reduce Motion closes immediately"
        );
        assert_eq!(visual.debug_bounds("browser-content-area").unwrap(), before);
        window.update(visual,|browser,_,cx|{
            browser.ensure_page(cx);
            browser.lease=Some(("fixture".into(),Instant::now()+Duration::from_secs(60)));
            let (reply,receive)=std::sync::mpsc::channel();
            browser.execute(json!({"action":"navigate","owner":"fixture","url":"https://example.invalid/agent"}),reply,cx);
            assert!(receive.try_recv().unwrap().is_ok());
            assert_eq!(browser.profiles[browser.profile].tabs[0].url,"https://example.invalid/agent");
        }).unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("browser-start-page").is_none(),
            "agent navigation also leaves the start surface"
        );
    }
    #[gpui::test]
    fn minimized_presentation_keeps_transport_and_agent_owner_live(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-minimized-{}",
            monocode_core::mono::new_id()
        ));
        let browser = cx.new(|cx| Browser::new("/fixture/project".into(), root, cx));
        browser.update(cx, |this, cx| {
            this.lease = Some((
                "fixture-agent".into(),
                Instant::now() + Duration::from_secs(60),
            ));
            this.set_presented(false, cx);
            assert!(
                this.visible,
                "minimize retains live polling and endpoint handling"
            );
            assert!(!this.presented);
            assert_eq!(this.active_lease(), Some("fixture-agent"));
            this.set_presented(true, cx);
            assert!(this.visible && this.presented);
            assert_eq!(this.active_lease(), Some("fixture-agent"));
            this.emergency_stop(cx);
            assert!(this.active_lease().is_none());
        });
    }
    #[gpui::test]
    fn opening_tools_from_a_browser_update_does_not_reborrow_browser(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-popout-{}",
            monocode_core::mono::new_id()
        ));
        let browser = cx.new(|cx| Browser::new("/fixture/project".into(), root, cx));
        let before = cx.windows().len();
        browser.update(cx, |_, cx| Browser::open_tools_window(cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before + 1);
        // Drawing the new window reads Browser and would panic if the listener
        // still held its mutable lease during synchronous window construction.
        browser.update(cx, |this, cx| {
            this.tool_data = json!({"console":["still responsive"]});
            cx.notify();
        });
        cx.run_until_parked();
    }
    #[gpui::test]
    fn conversation_links_wait_for_profile_load_and_respect_page_ownership(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-links-{}",
            monocode_core::mono::new_id()
        ));
        let browser = cx.new(|cx| Browser::new("/fixture/project".into(), root, cx));
        browser.update(cx, |this, cx| {
            this.loading = true;
            this.open_url("https://example.invalid/old", true, cx);
            this.open_url("https://example.invalid/new", true, cx);
            assert_eq!(
                this.pending_open.last().unwrap().0,
                "https://example.invalid/new"
            );
            assert_eq!(this.profiles[0].tabs.len(), 1);
            this.loading = false;
            this.pending_open.clear();
            this.load_failed = true;
            this.open_url("https://example.invalid/not-loaded", true, cx);
            assert_eq!(this.profiles[0].tabs.len(), 1);
            this.load_failed = false;
            this.lease = Some(("worker".into(), Instant::now() + Duration::from_secs(60)));
            this.open_url("https://example.invalid/blocked", true, cx);
            assert_eq!(this.profiles[0].tabs.len(), 1);
            assert!(this.status.as_ref().unwrap().contains("Take control"));
        });
    }
    #[test]
    fn pins_payload_numbers_every_annotation_in_order() {
        let notes = vec![
            Annotation::new(&json!({"selector": "#pay", "url": "https://x.test/"})),
            Annotation::new(&json!({"selector": ".total", "url": "https://x.test/"})),
        ];
        let payload = pins_payload(&notes);
        assert_eq!(payload["action"], "pins");
        assert_eq!(payload["pins"][0]["selector"], "#pay");
        assert_eq!(payload["pins"][1]["selector"], ".total");
        assert_eq!(payload["pins"].as_array().unwrap().len(), 2);
    }

    #[gpui::test]
    fn agent_open_refuses_non_http_and_lend_blocks_other_owners(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-lend-test-{}",
            monocode_core::mono::new_id()
        ));
        let browser = cx.new(|cx| Browser::new("/fixture/project".into(), root.clone(), cx));
        cx.run_until_parked();
        browser.update(cx, |browser, cx| {
            browser.profiles = vec![Profile::default()];
            browser.profiles[0].tabs.push(Tab::default());
            let request = |browser: &mut Browser, input: Value, cx: &mut Context<Browser>| {
                let (tx, rx) = std::sync::mpsc::channel();
                browser.execute(input, tx, cx);
                rx.try_recv().unwrap()
            };
            assert!(request(browser, json!({"action":"claim","owner":"session:7"}), cx).is_ok());
            // Agent opens are scheme-restricted: file:// is refused, not
            // silently opened as a blank tab.
            let tabs_before = browser.profiles[0].tabs.len();
            assert!(
                request(
                    browser,
                    json!({"action":"open","owner":"session:7","url":"file:///etc/passwd"}),
                    cx
                )
                .is_err()
            );
            assert_eq!(browser.profiles[0].tabs.len(), tabs_before);
            assert!(
                request(
                    browser,
                    json!({"action":"open","owner":"session:7","url":"https://example.com/x"}),
                    cx
                )
                .is_ok()
            );
            // Lend to session:7, expire its lease, another owner is refused
            // with the lent message (not the generic lease message).
            browser.lend_to("session:7".into(), "Agent Seven".into(), cx);
            browser.lease = Some(("session:7".into(), Instant::now() - Duration::from_secs(1)));
            let err = request(browser, json!({"action":"claim","owner":"other"}), cx)
                .expect_err("lent claim must fail");
            assert!(err.contains("lent to Agent Seven"), "{err}");
            browser.take_back(cx);
            assert!(request(browser, json!({"action":"claim","owner":"other"}), cx).is_ok());
            // Security log recorded the refused open, the open, lend, takeback.
            let log = std::fs::read_to_string(root.join("security/browser-agents.jsonl"))
                .expect("security log");
            assert!(log.contains("agent-open-refused"), "{log}");
            assert!(log.contains("agent-open"), "{log}");
            assert!(log.contains("\"lend\""), "{log}");
            assert!(log.contains("takeback"), "{log}");
        });
    }

    #[gpui::test]
    fn agent_leases_protect_tab_selection_and_stop_revokes_ownership(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-browser-owner-test-{}",
            monocode_core::mono::new_id()
        ));
        let browser = cx.new(|cx| Browser::new("/fixture/project".into(), root, cx));
        cx.run_until_parked();
        browser.update(cx, |browser, cx| {
            browser.profiles = vec![Profile::default()];
            browser.profiles[0].tabs.push(Tab::default());
            let other = browser.profiles[0].tabs[1].id.clone();
            let before = browser.selected_id();
            let request = |browser: &mut Browser, input: Value, cx: &mut Context<Browser>| {
                let (tx, rx) = std::sync::mpsc::channel();
                browser.execute(input, tx, cx);
                rx.try_recv().unwrap()
            };
            assert!(request(browser, json!({"action":"claim","owner":"worker-a"}), cx).is_ok());
            assert!(request(browser, json!({"action":"claim","owner":"worker-b"}), cx).is_err());
            assert!(
                request(
                    browser,
                    json!({"action":"snapshot","owner":"worker-b","tab":other}),
                    cx
                )
                .is_err()
            );
            assert_eq!(browser.selected_id(), before);
            assert!(
                request(
                    browser,
                    json!({"action":"navigate","url":"https://example.invalid","owner":"worker-b"}),
                    cx
                )
                .is_err()
            );
            let generation = browser.automation_generation;
            browser.emergency_stop(cx);
            assert!(browser.active_lease().is_none());
            assert!(browser.automation_generation > generation);
            assert!(request(browser, json!({"action":"claim","owner":"worker-b"}), cx).is_ok());
        });
    }
}
