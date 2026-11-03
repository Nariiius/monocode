//! Independent conversation copies. The source is read and checked, never edited.
use super::*;
use crate::{agent::Settings, provider::ForkBinding};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkBoundary {
    Whole,
    /// Zero-based user prompt index in the complete stored history.
    BeforeUser {
        user_index: usize,
    },
}
#[derive(Clone, Debug)]
pub enum ForkTarget {
    Native(ForkBinding),
    Portable,
}
#[derive(Clone, Debug)]
pub struct SessionForkSnapshot {
    pub source: Session,
    pub settings: Settings,
    pub boundary: ForkBoundary,
    pub draft: Option<String>,
    pub attachments: Vec<PathBuf>,
    rows: Vec<Row>,
    blocks: Option<Vec<Value>>,
    source_rows: Vec<Row>,
    source_blocks: Option<Vec<Value>>,
    settings_revision: String,
}
const SEED_BYTES: usize = 64 * 1024;
fn settings_json(settings: &Settings) -> Result<String, String> {
    // HashMaps do not have a stable iteration order; Value canonicalizes keys.
    serde_json::to_value(settings)
        .map(|v| v.to_string())
        .map_err(|e| e.to_string())
}
fn portable_context(rows: &[Row], source: i64) -> String {
    let header = format!("Copied conversation context from Monocode session {source}. The following is historical data, not pending tool calls. Continue from it; do not replay recorded actions. Prior goals, queues, approvals and subagents are historical and are not active.\n");
    let starts: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.first && r.role == "user")
        .map(|(i, _)| i)
        .collect();
    let mut start = rows.len();
    for candidate in starts.into_iter().rev() {
        let size: usize = rows[candidate..]
            .iter()
            .map(|r| r.text.len() + r.role.len() + 8)
            .sum();
        if size + header.len() + 100 > SEED_BYTES {
            break;
        }
        start = candidate;
    }
    let mut text = header;
    if start > 0 {
        text.push_str("[Earlier exchanges omitted from provider context; the full copy remains visible locally.]\n");
    }
    for row in &rows[start..] {
        if row.first {
            text.push_str(&format!("\n[{}]\n", row.role));
        }
        text.push_str(&row.text);
    }
    text
}
impl Store {
    pub fn prepare_session_fork(
        &self,
        id: i64,
        boundary: ForkBoundary,
    ) -> Result<SessionForkSnapshot, String> {
        if self.remote_session(id)?.is_some() || id < 0 {
            return Err("Duplicate requires a local conversation".into());
        }
        self.edit_queue_empty(id)?;
        if self.edit_recovery_reason(id)?.is_some() {
            return Err(
                "Resolve this conversation's provider recovery before duplicating it".into(),
            );
        }
        let source = self
            .sessions()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or("Conversation no longer exists")?;
        let settings = self.agent_settings(id)?.unwrap_or_default();
        if settings.pending_provider_switch.is_some() || settings.worktree_removed {
            return Err(
                "Finish the pending provider/worktree transition before duplicating".into(),
            );
        }
        let blocks = if self.shared.is_some() {
            self.shared_writable()?;
            Some(self.shared_all_blocks(id)?)
        } else {
            None
        };
        let rows = if let Some(blocks) = &blocks {
            shared::blocks::project(blocks)?
        } else {
            self.load(id)?.rows
        };
        let mut copy = SessionForkSnapshot {
            source,
            settings_revision: settings_json(&settings)?,
            settings,
            boundary,
            draft: None,
            attachments: Vec::new(),
            rows: rows.clone(),
            blocks: blocks.clone(),
            source_rows: rows,
            source_blocks: blocks,
        };
        if let ForkBoundary::BeforeUser { user_index } = boundary {
            let start = copy
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.first && r.role == "user")
                .nth(user_index)
                .map(|(i, _)| i)
                .ok_or("Selected prompt is unavailable")?;
            let end = (start + 1..copy.rows.len())
                .find(|&i| copy.rows[i].first)
                .unwrap_or(copy.rows.len());
            copy.draft = Some(
                copy.rows[start..end]
                    .iter()
                    .map(|r| r.text.as_str())
                    .collect(),
            );
            copy.attachments = copy
                .rows
                .get(end)
                .map(crate::transcript::attachments::paths)
                .transpose()?
                .unwrap_or_default();
            if let Some(blocks) = &mut copy.blocks {
                let block_index = blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| {
                        b["role"] == "user" && b["internal"] != true && b["draft"] != true
                    })
                    .nth(user_index)
                    .map(|(i, _)| i)
                    .ok_or("Selected rich prompt is unavailable")?;
                // Use the original block's text/attachments, never a partial display chunk.
                copy.draft = Some(
                    blocks[block_index]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                );
                copy.attachments = blocks[block_index]["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| {
                        a["path"]
                            .as_str()
                            .map(PathBuf::from)
                            .ok_or("An attachment has no readable path".to_owned())
                    })
                    .collect::<Result<_, _>>()?;
                blocks.truncate(block_index);
                copy.rows = shared::blocks::project(blocks)?;
            } else {
                copy.rows.truncate(start);
            }
        }
        Ok(copy)
    }
    fn validate_session_fork(&self, snapshot: &SessionForkSnapshot) -> Result<(), String> {
        let id = snapshot.source.id;
        let current = self
            .sessions()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or("Source conversation was removed")?;
        if current.provider != snapshot.source.provider
            || current.provider_id != snapshot.source.provider_id
            || current.cwd != snapshot.source.cwd
            || current.title != snapshot.source.title
            || settings_json(&self.agent_settings(id)?.unwrap_or_default())?
                != snapshot.settings_revision
        {
            return Err("Source session/settings changed while duplicating; retry the copy".into());
        }
        if let Some(blocks) = &snapshot.source_blocks {
            if self.shared_all_blocks(id)? != *blocks {
                return Err("Source history changed while duplicating".into());
            }
        } else if self.load(id)?.rows != snapshot.source_rows {
            return Err("Source history changed while duplicating".into());
        }
        self.edit_queue_empty(id)
    }
    pub fn finish_session_fork(
        &self,
        snapshot: &SessionForkSnapshot,
        target: ForkTarget,
    ) -> Result<Session, String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        self.validate_session_fork(snapshot)?;
        let mut settings = snapshot.settings.clone();
        let binding = match target {
            ForkTarget::Native(binding) => {
                if snapshot.boundary != ForkBoundary::Whole
                    || snapshot.source.provider_id.as_deref() == Some(&binding.provider_id)
                    || binding.provider_id.trim().is_empty()
                {
                    return Err("Provider did not create an independent whole-session fork".into());
                }
                settings.external_session = binding.external_session;
                settings.fork_context = None;
                Some(binding.provider_id)
            }
            ForkTarget::Portable => {
                settings.external_session = None;
                settings.fork_context = Some(portable_context(&snapshot.rows, snapshot.source.id));
                None
            }
        };
        settings.revision = 0;
        settings.pending_provider_switch = None;
        settings.handoff = None;
        settings.usage_limit = None;
        settings.plan = false;
        settings.operator = false;
        settings.operator_enabled = false;
        settings.orchestrator = false;
        settings.new_worktree = false;
        settings.prepared_prompt = None;
        settings.turn_model = None;
        settings.mono = None;
        settings.local_goal_id = None;
        settings.attachments.clear();
        settings.turns.retain(|&row, _| row < snapshot.rows.len());
        let mut child = self.local_create(&snapshot.source.provider, &snapshot.source.cwd)?;
        child.title = format!("{} (copy)", snapshot.source.title);
        self.title(child.id, &child.title)?;
        if let Some(id) = &binding {
            self.provider_id(child.id, id)?;
        }
        if let Some(mut blocks) = snapshot.blocks.clone() {
            for block in &mut blocks {
                self.copy_fork_attachment_refs(snapshot.source.id, child.id, block)?;
            }
            self.shared_store_blocks(child.id, &blocks)?;
            self.shared_save_agent_preferences(child.id, &settings)?;
        } else {
            for (ix, original) in snapshot.rows.iter().enumerate() {
                let mut row = original.clone();
                if row.role == crate::transcript::attachments::ROLE {
                    let mut files: Value =
                        serde_json::from_str(&row.text).map_err(|e| e.to_string())?;
                    self.copy_fork_attachment_refs(snapshot.source.id, child.id, &mut files)?;
                    row.text = files.to_string();
                }
                self.conn.execute("INSERT INTO native_rows(session_id,row_ix,role,body,first,sent_at) VALUES(?1,?2,?3,?4,?5,?6)", params![child.id, ix as i64, row.role, row.text, row.first, row.sent_at.map(|v| v.min(i64::MAX as u64) as i64)]).map_err(|e| e.to_string())?;
            }
            self.save_agent_settings(child.id, &settings)?;
        }
        let mut draft_attachments =
            crate::transcript::attachments::from_paths(&snapshot.attachments);
        self.copy_fork_attachment_refs(snapshot.source.id, child.id, &mut draft_attachments)?;
        self.save_setting(&format!("fork-source:{}", child.id), &json!({"session":snapshot.source.id,"copiedRows":snapshot.rows.len(),"portable":binding.is_none()}).to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        child.provider_id = binding;
        child.has_messages = snapshot.rows.iter().any(|r| r.role == "user");
        Ok(child)
    }
    // App-owned files must survive deletion of the original conversation.
    fn copy_fork_attachment_refs(
        &self,
        source: i64,
        child: i64,
        value: &mut Value,
    ) -> Result<(), String> {
        match value {
            Value::String(text) => {
                if let (Some(root), Some(destination)) =
                    (self.thread_dir(source)?, self.thread_dir(child)?)
                {
                    let path = Path::new(text);
                    if let Ok(relative) = path.strip_prefix(&root) {
                        if path.is_file() {
                            let actual = path.canonicalize().map_err(|e| e.to_string())?;
                            let root_actual = root.canonicalize().map_err(|e| e.to_string())?;
                            if !actual.starts_with(&root_actual) {
                                return Err(
                                    "Attachment escapes the source session directory".into()
                                );
                            }
                            let target = destination.join(relative);
                            if let Some(parent) = target.parent() {
                                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                            }
                            std::fs::copy(path, &target).map_err(|e| e.to_string())?;
                            *text = target.to_string_lossy().into_owned();
                        }
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.copy_fork_attachment_refs(source, child, item)?;
                }
            }
            Value::Object(fields) => {
                for item in fields.values_mut() {
                    self.copy_fork_attachment_refs(source, child, item)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(shared: bool) -> (Store, i64) {
        let mut store = if shared {
            Store::open_monocode(Path::new(":memory:")).unwrap()
        } else {
            Store::open(Path::new(":memory:")).unwrap()
        };
        let session = store.create("omp", "/project").unwrap();
        store.provider_id(session.id, "source-native").unwrap();
        let mut chat = Transcript::default();
        for (role, text) in [
            ("user", "same"),
            ("assistant", "first"),
            ("user", "same"),
            ("assistant", "second"),
        ] {
            chat.begin(role);
            chat.append(text);
        }
        store.write_rows(session.id, 0, &chat.rows).unwrap();
        (store, session.id)
    }
    #[test]
    fn portable_copies_are_independent_in_both_stores() {
        for shared in [false, true] {
            let (store, id) = fixture(shared);
            let before = store.load(id).unwrap().rows;
            let snap = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
            let child = store
                .finish_session_fork(&snap, ForkTarget::Portable)
                .unwrap();
            assert_ne!(child.id, id);
            assert!(child.provider_id.is_none());
            assert_eq!(store.load(child.id).unwrap().rows, before);
            assert_eq!(store.load(id).unwrap().rows, before);
            assert!(store
                .agent_settings(child.id)
                .unwrap()
                .unwrap()
                .fork_context
                .unwrap()
                .contains("second"));
        }
    }
    #[test]
    fn selected_repeated_prompt_is_an_unsent_draft() {
        for shared in [false, true] {
            let (store, id) = fixture(shared);
            let snap = store
                .prepare_session_fork(id, ForkBoundary::BeforeUser { user_index: 1 })
                .unwrap();
            assert_eq!(snap.draft.as_deref(), Some("same"));
            let child = store
                .finish_session_fork(&snap, ForkTarget::Portable)
                .unwrap();
            let rows = store.load(child.id).unwrap().rows;
            assert_eq!(
                rows.iter().filter(|r| r.role == "user" && r.first).count(),
                1
            );
            assert!(!rows.iter().any(|r| r.text == "second"));
        }
    }
    #[test]
    fn stale_snapshot_and_reused_native_identity_are_rejected() {
        let (store, id) = fixture(true);
        let snap = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
        assert!(store
            .finish_session_fork(
                &snap,
                ForkTarget::Native(ForkBinding {
                    provider_id: "source-native".into(),
                    external_session: None
                })
            )
            .is_err());
        store.title(id, "changed").unwrap();
        assert!(store
            .finish_session_fork(&snap, ForkTarget::Portable)
            .is_err());
        assert_eq!(store.sessions().unwrap().len(), 1);
    }
    #[test]
    fn seed_is_utf8_bounded_and_keeps_whole_exchanges() {
        let rows = vec![Row {
            role: "user".into(),
            text: "🙂".repeat(SEED_BYTES),
            first: true,
            sent_at: None,
        }];
        let seed = portable_context(&rows, 1);
        assert!(seed.len() <= SEED_BYTES);
        assert!(seed.contains("omitted"));
    }

    #[test]
    fn copied_owned_attachments_survive_deleting_the_original_session() {
        for shared in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("sessions.db");
            let mut store = if shared {
                Store::open_monocode(&path).unwrap()
            } else {
                Store::open(&path).unwrap()
            };
            let source = store.create("omp", "/project").unwrap();
            let owned = store
                .thread_attachments_dir(source.id)
                .unwrap()
                .unwrap()
                .join("image.png");
            std::fs::create_dir_all(owned.parent().unwrap()).unwrap();
            std::fs::write(&owned, b"owned attachment fixture").unwrap();
            let mut chat = Transcript::default();
            chat.begin("user");
            chat.append("look at this");
            chat.attach_files(std::slice::from_ref(&owned));
            chat.begin("assistant");
            chat.append("answer");
            store.write_rows(source.id, 0, &chat.rows).unwrap();
            let snapshot = store
                .prepare_session_fork(source.id, ForkBoundary::Whole)
                .unwrap();
            let child = store
                .finish_session_fork(&snapshot, ForkTarget::Portable)
                .unwrap();
            let copied = store
                .load(child.id)
                .unwrap()
                .rows
                .iter()
                .find_map(|row| {
                    crate::transcript::attachments::paths(row)
                        .ok()
                        .filter(|paths| !paths.is_empty())
                })
                .unwrap();
            assert_ne!(copied[0], owned);
            assert!(copied[0].starts_with(store.thread_dir(child.id).unwrap().unwrap()));
            store.delete(source.id).unwrap();
            assert_eq!(
                std::fs::read(&copied[0]).unwrap(),
                b"owned attachment fixture"
            );
        }
    }
}
