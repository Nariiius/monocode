//! Local website usage estimates are the default. An explicit reported-usage
//! check uses this account’s WebKit session; neither path probes Claude Code.
use super::*;
use crate::accounts::{Accounts, Key};
use gpui::{AnyElement, WeakEntity};
use monocode_core::usage::{FetchError, Snapshot};

type Reply = Box<dyn FnOnce(Result<Snapshot, FetchError>, &mut App)>;
struct Job {
    nonce: String,
    started: Instant,
    in_flight: bool,
    reply: Option<Reply>,
}
#[derive(Default)]
pub(super) struct State {
    job: Option<Job>,
    last: Option<Result<Snapshot, String>>,
    pub(super) ledger: transport::estimate::Ledger,
    path: Option<PathBuf>,
}
impl State {
    pub(super) fn load(directory: &Path) -> Self {
        let path = directory.join("usage-estimates.json");
        let ledger = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            ledger,
            path: Some(path),
            ..Default::default()
        }
    }
    pub(super) fn save(&self) -> Result<(), String> {
        use std::io::Write;
        let Some(path) = &self.path else {
            return Ok(());
        };
        let next = path.with_extension("json.next");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&next).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, &self.ledger).map_err(|e| e.to_string())?;
        file.flush().map_err(|e| e.to_string())?;
        std::fs::rename(next, path).map_err(|e| e.to_string())
    }
}

fn unavailable(message: impl Into<String>) -> FetchError {
    FetchError {
        message: message.into(),
        unavailable: true,
    }
}

/// Called after the Accounts entity releases its mutable lease. Automatic
/// refresh reads only this account’s local ledger and never opens a browser or
/// requests account percentages. Reported usage has a separate explicit button.
pub(crate) fn request(
    key: Key,
    generation: u64,
    force: bool,
    center: WeakEntity<Accounts>,
    cx: &mut App,
) {
    let id = key.profile.id.clone();
    let result = cx
        .try_global::<Hub>()
        .ok_or_else(|| unavailable("Open Claude Web to initialize local usage tracking."))
        .and_then(|hub| account_directory(&hub.root, &id).map_err(unavailable))
        .map(|directory| {
            State::load(&directory)
                .ledger
                .snapshot(monocode_core::time::now_ms())
        });
    let _ = force;
    complete(&center, &key, generation, result, cx);
}

fn complete(
    center: &WeakEntity<Accounts>,
    key: &Key,
    generation: u64,
    result: Result<Snapshot, FetchError>,
    cx: &mut App,
) {
    let key = key.clone();
    let _ = center.update(cx, |center, cx| {
        if key.profile.id != accounts::DEFAULT
            && !center.book.exists(Kind::ClaudeWeb, &key.profile.id)
        {
            return;
        }
        let Some(state) = center.usage.get_mut(&key) else {
            return;
        };
        if state.generation != generation {
            return;
        }
        let queued = std::mem::take(&mut state.queued);
        state.complete(result);
        if queued {
            center.refresh_visible(key, true, cx);
        }
        cx.notify();
    });
}
impl WebView {
    fn begin_reported_usage(&mut self, reply: Reply, cx: &mut Context<Self>) {
        if self.usage.job.is_some() {
            reply(
                Err(unavailable(
                    "A Claude Web usage refresh is already in progress.",
                )),
                cx,
            );
            return;
        }
        let nonce = monocode_core::mono::new_id();
        self.usage.job = Some(Job {
            nonce: nonce.clone(),
            started: Instant::now(),
            in_flight: true,
            reply: Some(reply),
        });
        self.issue_usage("usage-start", nonce, cx);
        cx.notify();
    }
    fn issue_usage(&self, action: &'static str, nonce: String, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        let app = cx.to_async();
        let input = json!({"nonce":nonce});
        self.page.read(cx).claude(action, &input, move |result| {
            let _ = weak.update(&mut app.clone(), |view, cx| {
                if view.usage.job.as_ref().is_none_or(|job| job.nonce != nonce) {
                    return;
                }
                view.usage.job.as_mut().unwrap().in_flight = false;
                match result {
                    Err(error) => view.finish_usage(Err(unavailable(error)), cx),
                    Ok(value) if value["pending"] == true => (),
                    Ok(value) => view.finish_usage(
                        monocode_core::provider::claude_web_usage::parse_reported(
                            &value["reported"],
                        )
                        .map_err(unavailable),
                        cx,
                    ),
                }
            });
        });
    }
    pub(super) fn poll_usage(&mut self, cx: &mut Context<Self>) {
        let Some(job) = &self.usage.job else {
            return;
        };
        if job.started.elapsed() > Duration::from_secs(15) {
            self.finish_usage(
                Err(unavailable(
                    "Claude Web usage refresh timed out. Open the account window to check sign-in.",
                )),
                cx,
            );
            return;
        }
        if job.in_flight {
            return;
        }
        let nonce = job.nonce.clone();
        self.usage.job.as_mut().unwrap().in_flight = true;
        self.issue_usage("usage-status", nonce, cx);
    }
    fn finish_usage(&mut self, result: Result<Snapshot, FetchError>, cx: &mut Context<Self>) {
        let Some(mut job) = self.usage.job.take() else {
            return;
        };
        self.usage.last = Some(result.clone().map_err(|e| e.message));
        if let Some(reply) = job.reply.take() {
            reply(result, cx);
        }
        cx.notify();
    }
    pub(super) fn cancel_usage(&mut self, reason: &str, cx: &mut Context<Self>) {
        if self.usage.job.is_some() {
            self.finish_usage(Err(unavailable(reason)), cx);
        }
        self.usage.last = None;
    }
    fn request_usage_refresh(&mut self, cx: &mut Context<Self>) {
        self.begin_reported_usage(Box::new(|_, _| {}), cx);
    }
    /// Optional metering runs only after Text and Done have been delivered.
    /// Failure, missing DOM or a stale account page cannot consume the reply.
    pub(super) fn observe_local_usage(
        &self,
        thread: String,
        nonce: String,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let app = cx.to_async();
        let model = self.controls["modelLabel"]
            .as_str()
            .unwrap_or("Website model")
            .to_owned();
        self.page.read(cx).claude(
            "usage_snapshot",
            &json!({"nonce":nonce,"expectedUrl":thread}),
            move |result| {
                let Ok(value) = result else {
                    return;
                };
                if value["url"].as_str() != Some(thread.as_str()) {
                    return;
                }
                let Ok(messages) = serde_json::from_value::<Vec<transport::estimate::Message>>(
                    value["tokenMessages"].clone(),
                ) else {
                    return;
                };
                let _ = weak.update(&mut app.clone(), |view, cx| {
                    if view.usage.ledger.record(
                        monocode_core::time::now_ms(),
                        &thread,
                        value["assistantId"]
                            .as_str()
                            .filter(|id| !id.is_empty())
                            .unwrap_or(&nonce),
                        &model,
                        &messages,
                    ) {
                        if let Err(error) = view.usage.save() {
                            log::warn!("Cannot save local Claude Web usage: {error}");
                        }
                        view.refresh_local_usage(cx);
                    }
                });
            },
        );
    }
    pub(super) fn refresh_local_usage(&mut self, cx: &mut Context<Self>) {
        if let Some(center) = crate::accounts::get(cx) {
            let key = Key::new(Kind::ClaudeWeb, center.read(cx).profile(&self.id), None);
            center.update(cx, |center, cx| center.refresh_visible(key, true, cx));
        }
        cx.notify();
    }
    pub(super) fn usage_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let local = self.usage.ledger.snapshot(monocode_core::time::now_ms());
        let tracked = local
            .native
            .as_ref()
            .and_then(|n| n.meters.iter().find(|m| m.id == "local-tracked"))
            .and_then(|m| m.used)
            .unwrap_or(0.);
        let reported = match &self.usage.last {
            Some(Ok(snapshot)) => snapshot
                .native
                .as_ref()
                .map(|n| {
                    n.meters
                        .iter()
                        .map(|m| format!("{} {:.0}% used", m.label, m.used.unwrap_or(0.)))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .unwrap_or_default(),
            Some(Err(error)) => error.clone(),
            None => String::new(),
        };
        let budget = local
            .native
            .as_ref()
            .and_then(|n| n.meters.iter().find(|m| m.id == "local-session"))
            .and_then(|m| m.window.as_ref())
            .map(|w| format!(" · ≈{:.0}% of local 5h budget left", 100. - w.used_percent))
            .unwrap_or_default();
        let message = format!(
            "Local estimate · {:.0} weighted tokens tracked · plan: {}{budget}{}",
            tracked,
            self.usage.ledger.plan.as_deref().unwrap_or("select below"),
            if self.usage.job.is_some() {
                " · checking reported usage…"
            } else {
                ""
            }
        );
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(content(0.08))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(content(0.55))
                    .child(message),
            )
            .child(
                icon_button(
                    "claude-web-refresh-usage",
                    "Check website-reported usage (optional)",
                    "refresh",
                )
                .on_click(cx.listener(|view, _, _, cx| view.request_usage_refresh(cx))),
            )
            .when(!reported.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(10.))
                        .child(format!("Website: {reported}")),
                )
            })
            .children(
                [
                    ("free", "Free"),
                    ("pro", "Pro"),
                    ("team", "Team"),
                    ("max5", "Max 5×"),
                    ("max20", "Max 20×"),
                ]
                .into_iter()
                .map(|(plan, label)| {
                    crate::settings::widgets::secondary_button(
                        gpui::SharedString::from(format!("claude-web-plan-{plan}")),
                        label,
                        false,
                        false,
                    )
                    .when(self.usage.ledger.plan.as_deref() == Some(plan), |d| {
                        d.bg(content(0.12))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.usage.ledger.plan = Some(plan.into());
                        if let Err(error) = this.usage.save() {
                            this.status = format!("Could not save usage estimate: {error}");
                        }
                        this.refresh_local_usage(cx);
                    }))
                }),
            )
            .flex_wrap()
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::{accounts::Profile, store::Store};
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::{Arc, Mutex},
    };
    fn install_center(cx: &mut App) -> Entity<Accounts> {
        crate::accounts::install(
            Arc::new(Mutex::new(Store::open(Path::new(":memory:")).unwrap())),
            cx,
        );
        crate::accounts::get(cx).unwrap()
    }
    fn snapshot() -> Snapshot {
        monocode_core::provider::claude_web_usage::parse_reported(
            &json!({"five_hour":{"utilization":12},"seven_day_opus":{"utilization":100}}),
        )
        .unwrap()
    }
    #[gpui::test]
    fn reported_usage_updates_only_the_matching_website_account_and_generation(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let center = install_center(cx);
            let web = Key::new(Kind::ClaudeWeb, Profile::default(), None);
            let cli = Key::new(Kind::Claude, Profile::default(), None);
            center.update(cx, |center, _| {
                center.usage.insert(
                    web.clone(),
                    crate::accounts::Cached {
                        generation: 2,
                        fetching: true,
                        ..Default::default()
                    },
                );
                center
                    .usage
                    .insert(cli.clone(), crate::accounts::Cached::default());
            });
            complete(&center.downgrade(), &web, 1, Ok(snapshot()), cx);
            assert!(
                center.read(cx).usage[&web].snapshot.is_none(),
                "late responses must not populate a new generation"
            );
            complete(&center.downgrade(), &web, 2, Ok(snapshot()), cx);
            let state = &center.read(cx).usage[&web];
            assert!(!state.fetching);
            assert_eq!(state.snapshot.as_ref().unwrap().headroom(0), Some(88.));
            assert!(
                center.read(cx).usage[&cli].snapshot.is_none(),
                "web quotas never enter Claude Code's cache"
            );
            assert!(
                center
                    .read(cx)
                    .status(Kind::ClaudeWeb, accounts::DEFAULT)
                    .tone
                    == crate::accounts::Tone::Ready
            );
        });
    }
    #[gpui::test]
    fn background_refresh_defers_completion_and_never_creates_a_web_account_window(
        cx: &mut TestAppContext,
    ) {
        let center = cx.update(install_center);
        let key = Key::new(Kind::ClaudeWeb, Profile::default(), None);
        center.update(cx, |center, cx| {
            center.refresh_visible(key.clone(), false, cx)
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                cx.try_global::<Hub>().is_none(),
                "background refresh cannot open or sign in a browser account"
            );
            let state = &center.read(cx).usage[&key];
            assert!(!state.fetching);
            assert!(
                state
                    .error
                    .as_ref()
                    .unwrap()
                    .message
                    .contains("Open Claude Web")
            );
            assert!(state.snapshot.is_none());
        });
    }
    #[gpui::test]
    fn local_ledger_survives_reopen_and_refreshes_without_any_browser_host(
        cx: &mut TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-web-local-{}",
            monocode_core::mono::new_id()
        ));
        let directory = account_directory(&root, accounts::DEFAULT).unwrap();
        std::fs::create_dir_all(&directory).unwrap();
        let mut state = State::load(&directory);
        state.ledger.plan = Some("pro".into());
        state.ledger.record(
            monocode_core::time::now_ms(),
            "fixture-thread",
            "fixture-reply",
            "Sonnet 4.6",
            &[
                transport::estimate::Message {
                    role: "user".into(),
                    context: "SECRET_FIXTURE_PROMPT".into(),
                    output: String::new(),
                },
                transport::estimate::Message {
                    role: "assistant".into(),
                    context: "SECRET_FIXTURE_REPLY".into(),
                    output: "SECRET_FIXTURE_REPLY".into(),
                },
            ],
        );
        state.save().unwrap();
        assert!(
            !std::fs::read_to_string(directory.join("usage-estimates.json"))
                .unwrap()
                .contains("SECRET_FIXTURE")
        );
        assert!(
            State::load(&root.join("another-account"))
                .ledger
                .plan
                .is_none()
        );
        cx.update(|cx| {
            let center = install_center(cx);
            cx.set_global(Hub {
                root: root.clone(),
                windows: HashMap::new(),
            });
            let key = Key::new(Kind::ClaudeWeb, Profile::default(), None);
            center.update(cx, |center, _| {
                center.usage.insert(
                    key.clone(),
                    crate::accounts::Cached {
                        generation: 1,
                        fetching: true,
                        ..Default::default()
                    },
                );
            });
            request(key.clone(), 1, true, center.downgrade(), cx);
            assert!(cx.global::<Hub>().windows.is_empty());
            let state = &center.read(cx).usage[&key];
            assert!(state.error.is_none());
            let snapshot = state.snapshot.as_ref().unwrap();
            assert!(
                snapshot
                    .native
                    .as_ref()
                    .unwrap()
                    .meters
                    .iter()
                    .any(|m| m.id == "local-session")
            );
            assert!(snapshot.windows.is_empty());
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn cancelled_native_refresh_finishes_once_and_discards_late_results(cx: &mut TestAppContext) {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let view = cx.update(|cx| {
            cx.new(|cx| {
                WebView::new(
                    accounts::DEFAULT.into(),
                    "Fixture".into(),
                    std::env::temp_dir().join("monocode-web-usage-fixture"),
                    monocode_core::browser::Profile::default(),
                    cx,
                )
            })
        });
        view.update(cx, |view, cx| {
            let sink = observed.clone();
            view.usage.job = Some(Job {
                nonce: "fixture".into(),
                started: Instant::now(),
                in_flight: true,
                reply: Some(Box::new(move |result, _| {
                    sink.borrow_mut().push(result.is_ok())
                })),
            });
            view.cancel_usage("Signed out", cx);
            view.finish_usage(Ok(snapshot()), cx);
            assert!(view.usage.job.is_none());
            assert!(view.usage.last.is_none());
        });
        assert_eq!(*observed.borrow(), vec![false]);
    }
}
