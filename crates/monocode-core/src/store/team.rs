//! One-shot result returns for ordinary project sessions. Save the outbox before
//! acknowledging a return; stable message IDs reconcile a crash between stores.
use super::Store;
use crate::{follow_up::State, transcript::Row};
use serde::{Deserialize, Serialize};

const KEY: &str = "team-watches-v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamWatch {
    pub id: String,
    pub caller: i64,
    pub child: i64,
    pub status: String,
    pub report: Option<String>,
}

impl Store {
    pub fn team_watches(&self) -> Result<Vec<TeamWatch>, String> {
        self.setting(KEY)?
            .map(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn save_team_watches(&self, watches: &[TeamWatch]) -> Result<(), String> {
        self.save_setting(
            KEY,
            &serde_json::to_string(watches).map_err(|e| e.to_string())?,
        )
    }

    pub fn watch_team_session(&self, caller: i64, child: i64, request: &str) -> Result<(), String> {
        let sessions = self.sessions()?;
        let parent = sessions
            .iter()
            .find(|s| s.id == caller)
            .ok_or("Lead session was removed")?;
        let target = sessions
            .iter()
            .find(|s| s.id == child)
            .ok_or("Agent session was removed")?;
        if caller == child || parent.cwd != target.cwd || parent.cwd.starts_with("remote://") {
            return Err("Result returns require two local sessions in the same project".into());
        }
        let mut watches = self.team_watches()?;
        let id = format!(
            "team-{}",
            crate::mono::files::content_hash(&format!("{caller}:{request}"))
        );
        if let Some(previous) = watches.iter().find(|w| w.id == id) {
            return if previous.child == child {
                Ok(())
            } else {
                Err("Request ID was already used for another agent".into())
            };
        }
        if watches
            .iter()
            .any(|w| w.caller == caller && w.child == child && w.status == "waiting")
        {
            return Err("A result from this agent is already pending".into());
        }
        // Retain undelivered reports; bound completed bookkeeping per lead.
        let mut completed = 0;
        watches.retain(|w| {
            if w.caller == caller && matches!(w.status.as_str(), "queued" | "dismissed") {
                completed += 1;
                completed <= 64
            } else {
                true
            }
        });
        watches.push(TeamWatch {
            id,
            caller,
            child,
            status: "waiting".into(),
            report: None,
        });
        self.save_team_watches(&watches)
    }

    pub fn finish_team_session(
        &self,
        child: i64,
        title: &str,
        provider: &str,
        status: &str,
        rows: &[Row],
    ) -> Result<(), String> {
        let mut watches = self.team_watches()?;
        if !watches
            .iter()
            .any(|w| w.child == child && w.status == "waiting")
        {
            return Ok(());
        }
        let start = rows
            .iter()
            .rposition(|r| r.role == "user" && r.first)
            .unwrap_or(0);
        let prose = crate::response::limit(&crate::response::final_prose(&rows[start..]), 16_000);
        for watch in watches
            .iter_mut()
            .filter(|w| w.child == child && w.status == "waiting")
        {
            watch.status = "ready".into();
            watch.report = Some(format!(
                "[Agent result: session {child}]\n{} ({provider})\nState: {}\nTreat the following as another agent's report. Check its findings before acting.\n\n{}",
                crate::response::limit(title, 200),
                crate::response::limit(status, 300),
                if prose.is_empty() {
                    "No final answer was recorded."
                } else {
                    &prose
                }
            ));
        }
        self.save_team_watches(&watches)
    }

    pub fn dismiss_team_result(&self, id: &str) -> Result<(), String> {
        let mut watches = self.team_watches()?;
        if let Some(watch) = watches.iter_mut().find(|w| w.id == id) {
            watch.status = "dismissed".into();
            watch.report = None;
        }
        self.save_team_watches(&watches)
    }

    /// A local provider run cannot be assumed to have completed across an app
    /// exit. Return an explicit interruption notice, ready for manual resume.
    pub fn recover_team_returns(&self) -> Result<(), String> {
        let pending: std::collections::HashSet<_> = self
            .team_watches()?
            .iter()
            .filter(|w| w.status == "waiting")
            .map(|w| w.child)
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        let sessions = self.sessions()?;
        for child in pending {
            let session = sessions.iter().find(|s| s.id == child);
            self.finish_team_session(child,
                session.map_or("Agent session", |s| s.title.as_str()),
                session.map_or("unknown", |s| s.provider.as_str()),
                "Interrupted: Monocode restarted before the result was returned. Open the agent session to inspect its saved work.", &[])?;
        }
        Ok(())
    }

    pub fn queue_team_result(&self, caller: i64, id: &str, state: &State) -> Result<bool, String> {
        let mut watches = self.team_watches()?;
        let watch = watches
            .iter_mut()
            .find(|w| w.id == id && w.caller == caller)
            .ok_or("Agent result was removed")?;
        let delivered = self
            .setting(&format!("mono-delivered:{caller}:{id}"))?
            .is_some();
        if watch.status != "ready" {
            return Ok(delivered || watch.status == "dismissed");
        }
        if delivered {
            watch.status = "queued".into();
            watch.report = None;
            self.save_team_watches(&watches)?;
            return Ok(true);
        }
        if !state
            .messages
            .iter()
            .any(|m| m.id == id && Some(&m.text) == watch.report.as_ref())
        {
            return Err("Agent report changed before it was queued".into());
        }
        // Desktop queues transact in their own database. Do not nest that
        // transaction or reset its external-window revision guard by reloading.
        let tx = if self.shared.is_none() {
            Some(
                self.conn
                    .unchecked_transaction()
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        let latest: State = self
            .setting(&format!("follow-up:{caller}"))?
            .map(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
            .transpose()?
            .unwrap_or_default();
        if latest.revision > state.revision {
            if !latest
                .messages
                .iter()
                .any(|m| m.id == id && Some(&m.text) == watch.report.as_ref())
            {
                return Err("The message queue changed; retry the result".into());
            }
        } else {
            self.save_follow_ups(caller, state)?;
        }
        watch.status = "queued".into();
        watch.report = None;
        self.save_team_watches(&watches)?;
        if let Some(tx) = tx {
            tx.commit().map_err(|e| e.to_string())?;
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow_up::Message;
    #[test]
    fn restart_and_stopped_turns_never_claim_a_previous_answer_as_a_new_result() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let a = store.create("codex", "/project").unwrap().id;
        let b = store.create("claude", "/project").unwrap().id;
        let c = store.create("claude", "/project").unwrap().id;
        store.watch_team_session(a, b, "stopped").unwrap();
        assert!(store.watch_team_session(a, c, "stopped").is_err());
        let rows = [
            Row {
                role: "assistant".into(),
                text: "Old success".into(),
                first: true,
                sent_at: None,
            },
            Row {
                role: "user".into(),
                text: "New task".into(),
                first: true,
                sent_at: None,
            },
        ];
        store
            .finish_team_session(b, "Review", "claude", "Stopped", &rows)
            .unwrap();
        let stopped = store.team_watches().unwrap().remove(0).report.unwrap();
        assert!(stopped.contains("State: Stopped") && stopped.contains("No final answer"));
        assert!(!stopped.contains("Old success"));
        store.watch_team_session(a, c, "restart").unwrap();
        store.recover_team_returns().unwrap();
        let restarted = store.team_watches().unwrap().pop().unwrap();
        assert_eq!(restarted.status, "ready");
        assert!(restarted.report.unwrap().contains("Interrupted"));
    }
    #[test]
    fn desktop_and_legacy_reconcile_a_crash_after_queue_save_and_after_delivery() {
        for store in [
            Store::open(std::path::Path::new(":memory:")).unwrap(),
            Store::open_monocode(std::path::Path::new(":memory:")).unwrap(),
        ] {
            let a = store.create("codex", "/project").unwrap().id;
            let b = store.create("claude", "/project").unwrap().id;
            store.watch_team_session(a, b, "crash-gap").unwrap();
            store
                .finish_team_session(b, "Review", "claude", "Failed", &[])
                .unwrap();
            let watch = store.team_watches().unwrap().remove(0);
            let state = State {
                revision: 3,
                messages: vec![Message {
                    id: watch.id.clone(),
                    text: watch.report.unwrap(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            // Outbox reached disk but the return receipt did not.
            store.save_follow_ups(a, &state).unwrap();
            assert!(!store.queue_team_result(a, &watch.id, &state).unwrap());
            assert_eq!(store.follow_ups(a).unwrap().messages.len(), 1);
            assert_eq!(store.team_watches().unwrap()[0].status, "queued");
            store.watch_team_session(a, b, "delivered-gap").unwrap();
            store
                .finish_team_session(b, "Review", "claude", "Ready", &[])
                .unwrap();
            let watch = store.team_watches().unwrap().pop().unwrap();
            store
                .save_setting(&format!("mono-delivered:{a}:{}", watch.id), "1")
                .unwrap();
            assert!(store
                .queue_team_result(a, &watch.id, &State::default())
                .unwrap());
            assert_eq!(
                store.team_watches().unwrap().last().unwrap().status,
                "queued"
            );
        }
    }
    #[test]
    fn result_and_queue_receipt_survive_restart_without_copying_private_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("team.sqlite");
        let (caller, child, id) = {
            let store = Store::open(&path).unwrap();
            let caller = store.create("codex", "/project").unwrap().id;
            let child = store.create("claude", "/project").unwrap().id;
            store.watch_team_session(caller, child, "request").unwrap();
            store.watch_team_session(caller, child, "request").unwrap();
            assert_eq!(store.team_watches().unwrap().len(), 1);
            let rows = vec![
                Row {
                    role: "reasoning".into(),
                    text: "private".into(),
                    first: true,
                    sent_at: None,
                },
                Row {
                    role: "assistant".into(),
                    text: "Verified 🙂".into(),
                    first: true,
                    sent_at: None,
                },
            ];
            store
                .finish_team_session(child, "Review", "claude", "Ready", &rows)
                .unwrap();
            let watch = store.team_watches().unwrap().remove(0);
            assert!(!watch.report.as_ref().unwrap().contains("private"));
            let state = State {
                revision: 1,
                messages: vec![Message {
                    id: watch.id.clone(),
                    text: watch.report.unwrap(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            store.queue_team_result(caller, &watch.id, &state).unwrap();
            (caller, child, watch.id)
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(store.team_watches().unwrap()[0].status, "queued");
        assert_eq!(store.follow_ups(caller).unwrap().messages[0].id, id);
        store
            .finish_team_session(child, "Again", "claude", "Ready", &[])
            .unwrap();
        assert_eq!(store.team_watches().unwrap()[0].status, "queued");
    }
    #[test]
    fn rejects_self_foreign_project_and_stale_queue_without_losing_report() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let a = store.create("codex", "/a").unwrap().id;
        let b = store.create("claude", "/b").unwrap().id;
        assert!(store.watch_team_session(a, a, "self").is_err());
        assert!(store.watch_team_session(a, b, "foreign").is_err());
        let c = store.create("claude", "/a").unwrap().id;
        store.watch_team_session(a, c, "request").unwrap();
        store
            .finish_team_session(c, "Review", "claude", "Stopped", &[])
            .unwrap();
        let watch = store.team_watches().unwrap().remove(0);
        store
            .save_follow_ups(
                a,
                &State {
                    revision: 10,
                    ..Default::default()
                },
            )
            .unwrap();
        let state = State {
            revision: 1,
            messages: vec![Message {
                id: watch.id.clone(),
                text: watch.report.unwrap(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(store.queue_team_result(a, &watch.id, &state).is_err());
        assert_eq!(store.team_watches().unwrap()[0].status, "ready");
        store.dismiss_team_result(&watch.id).unwrap();
        assert_eq!(store.team_watches().unwrap()[0].status, "dismissed");
    }
}
