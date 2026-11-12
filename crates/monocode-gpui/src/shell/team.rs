use super::*;
use crate::conversation::team::Member;
use monocode_core::store::TeamWatch;

#[derive(Default)]
pub(super) struct State {
    watches: Vec<TeamWatch>,
    loading: bool,
    refresh_again: bool,
    running: HashSet<i64>,
    finishing: HashSet<i64>,
    recovered: bool,
}

impl Shell {
    fn team_root(&self, mut id: i64) -> i64 {
        let mut seen = HashSet::new();
        while seen.insert(id) {
            let Some(parent) = self
                .started_by
                .get(&id)
                .filter(|p| self.session_summaries.contains_key(p))
            else {
                break;
            };
            id = *parent;
        }
        id
    }
    pub(super) fn same_team(&self, a: i64, b: i64) -> bool {
        self.team_root(a) == self.team_root(b)
    }
    fn update_team_members(&mut self, cx: &mut Context<Self>) {
        let mut families: HashMap<i64, Vec<Member>> = HashMap::new();
        let visible_roots: HashSet<_> =
            self.sessions.keys().map(|id| self.team_root(*id)).collect();
        for &id in self.session_summaries.keys() {
            let root = self.team_root(id);
            if !visible_roots.contains(&root) {
                continue;
            }
            let metadata = self.session_metadata(id, cx);
            if metadata.summary.cwd.starts_with("remote://") {
                continue;
            }
            let state = if metadata.needs_approval() {
                "Needs input"
            } else if metadata.busy {
                "Working"
            } else if metadata.summary.archived {
                "Archived"
            } else {
                "Idle"
            };
            families.entry(root).or_default().push(Member {
                id,
                title: metadata.summary.title.clone(),
                provider: metadata.summary.provider.clone(),
                model: crate::pickers::model_name(
                    Kind::from_id(&metadata.summary.provider),
                    self.sessions
                        .get(&id)
                        .and_then(|v| v.read(cx).settings.model.as_deref())
                        .or_else(|| {
                            self.session_details
                                .get(&id)
                                .and_then(|d| d.model.as_deref())
                        }),
                )
                .to_string(),
                state: state.into(),
            });
        }
        for (&id, view) in &self.sessions {
            let root = self.team_root(id);
            let mut members = families.get(&root).cloned().unwrap_or_default();
            members.sort_by_key(|m| (m.id != root, m.id));
            view.update(cx, |v, cx| v.set_team_members(members, cx));
        }
    }
    pub(super) fn refresh_team(&mut self, recovery: bool, cx: &mut Context<Self>) {
        if self.team.loading {
            self.team.refresh_again = true;
            return;
        }
        self.team.loading = true;
        let recover = recovery && !std::mem::replace(&mut self.team.recovered, true);
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            if recover {
                store.recover_team_returns()?;
            }
            store.team_watches()
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.team.loading = false;
                match result {
                    Ok(watches) => {
                        this.team.watches = watches;
                        let ready: Vec<_> = this
                            .team
                            .watches
                            .iter()
                            .filter(|w| w.status == "ready")
                            .cloned()
                            .collect();
                        for watch in ready {
                            if this
                                .session_summaries
                                .get(&watch.caller)
                                .is_some_and(|s| !s.archived)
                                && let Some(view) = this.ensure_session(watch.caller, cx)
                            {
                                view.update(cx, |v, cx| v.receive_team_result(watch, recovery, cx));
                            }
                        }
                        this.update_team_members(cx);
                    }
                    Err(error) => {
                        this.error = Some(format!("Could not load team results: {error}"))
                    }
                }
                if std::mem::take(&mut this.team.refresh_again) {
                    this.refresh_team(recovery, cx);
                }
            });
        })
        .detach();
    }
    pub(super) fn team_session_changed(&mut self, id: i64, cx: &mut Context<Self>) {
        self.update_team_members(cx);
        let Some(view) = self.sessions.get(&id) else {
            return;
        };
        let view = view.read(cx);
        if view.busy {
            self.team.running.insert(id);
            return;
        }
        if !self.team.running.remove(&id) || !self.team.finishing.insert(id) {
            return;
        }
        // Only an observed run completion can settle a watch. Loading an old
        // transcript or briefly hiding a pane cannot manufacture a completion.
        let title = view.summary.title.clone();
        let provider = view.summary.provider.clone();
        let status = view.status.clone();
        let rows = view.transcript.read(cx).source_rows().to_vec();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            locked(&store)?.finish_team_session(id, &title, &provider, &status, &rows)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.team.finishing.remove(&id);
                if let Err(error) = result {
                    this.error = Some(format!("Could not return agent result: {error}"));
                }
                this.refresh_team(false, cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::{
        agent::Settings,
        response::{Target, TransferKind},
        store::Store,
    };

    #[gpui::test]
    #[ignore = "Run with scripts/test-native-team.py and its hermetic team-smoke-provider"]
    fn team_review_returns_to_lead_without_consuming_its_draft(cx: &mut TestAppContext) {
        let binary = std::env::var_os("MONOCODE_CODEX_BINARY")
            .map(std::path::PathBuf::from)
            .filter(|p| p.file_name().is_some_and(|n| n == "team-smoke-provider"))
            .expect("Requires the hermetic team-smoke-provider, never a real CLI");
        let project = binary.parent().unwrap().to_str().unwrap().to_owned();
        let store = Store::open_monocode(std::path::Path::new(":memory:")).unwrap();
        let parent = store.create("codex", &project).unwrap();
        let id = parent.id;
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Shell::new(db.clone(), vec![parent], project.clone(), None, cx))
            })
            .unwrap()
        });
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                shell.ensure_session(id, cx).unwrap().update(cx, |v, cx| {
                    v.install_transfer(
                        Settings {
                            model: Some("gpt-6.1-sol".into()),
                            ..Default::default()
                        },
                        Some("TEAM_MAIN_REQUEST".into()),
                        cx,
                    );
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let (settings, through) = shell.sessions[&id].update(cx, |v, cx| {
                    assert!(!v.busy, "{}", v.status);
                    v.input
                        .update(cx, |i, cx| i.set_text("Keep my draft".into(), cx));
                    (
                        v.settings.clone(),
                        v.transcript.read(cx).source_rows().to_vec(),
                    )
                });
                shell.transfer_response(
                    id,
                    Transfer {
                        kind: TransferKind::Team,
                        target: Target {
                            provider: "codex".into(),
                            model: Some("gpt-6.1-sol".into()),
                            effort: None,
                            settings: Default::default(),
                        },
                        from: "codex".into(),
                        turn: Vec::new(),
                        through,
                        cwd: project.clone(),
                        title: "Fixture work".into(),
                        settings,
                    },
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            let lead = shell.sessions[&id].read(cx);
            assert!(!lead.busy, "{}", lead.status);
            assert_eq!(lead.input.read(cx).content.as_ref(), "Keep my draft");
            assert!(lead.transcript.read(cx).source_rows().iter().any(|r| r.role == "assistant" && r.text.contains("Integrated team result")), "{}", lead.status);
            let watches = locked(&db).unwrap().team_watches().unwrap();
            assert_eq!(watches.len(), 1);
            assert_eq!(watches[0].status, "queued");
            let child = watches[0].child;
            assert_eq!(shell.started_by[&child], id);
            assert!(shell.same_team(id, child));
            assert_ne!(lead.summary.provider_id, shell.sessions[&child].read(cx).summary.provider_id);
        }).unwrap();
    }
}
