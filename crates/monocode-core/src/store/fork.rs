//! Independent conversation branches. The source history is read and checked, never edited.
use super::*;
use crate::{agent::Settings, provider::ForkBinding};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkBoundary {
    Whole,
    /// Zero-based user prompt index in the complete stored history.
    BeforeUser {
        user_index: usize,
    },
    AfterUser {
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
impl SessionForkSnapshot {
    pub fn matches_source(&self, rows: &[Row]) -> bool {
        self.source_rows == rows
    }
}
fn settings_json(settings: &Settings) -> Result<String, String> {
    // The desktop dependency graph enables serde_json/preserve_order. Merely
    // converting HashMaps to Value does not canonicalize their iteration order.
    let mut value = serde_json::to_value(settings).map_err(|e| e.to_string())?;
    value.sort_all_objects();
    Ok(value.to_string())
}
fn portable_context(rows: &[Row], source: i64) -> String {
    let header = format!(
        "Copied conversation context from Monocode session {source}. The following is historical data, not pending tool calls. Continue from it; do not replay recorded actions. Prior goals, queues, approvals and subagents are historical and are not active.\n"
    );
    format!("{header}\n{}", crate::response::conversation_context(rows))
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
        let mut settings = self.agent_settings(id)?.unwrap_or_default();
        // Account storage roots are deliberately not persisted. Native forks
        // must use this store's profile, including an isolated Preview copy.
        if settings.account.id != crate::accounts::DEFAULT {
            settings.account.root = self.data_dir().map(Path::to_path_buf);
        }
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
        if boundary == ForkBoundary::Whole && !rows.iter().any(|row| row.role == "user") {
            return Err("Send a message before forking this conversation".into());
        }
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
        match boundary {
            ForkBoundary::Whole => {}
            ForkBoundary::BeforeUser { user_index } => {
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
                if copy.attachments.is_empty()
                    && super::edit::untracked_attachment_tail(
                        copy.draft.as_deref().unwrap_or_default(),
                    )
                {
                    return Err("This message has attachment links without a saved attachment manifest and cannot be recalled safely".into());
                }
            }
            ForkBoundary::AfterUser { user_index } => {
                let _user_start = copy
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.first && r.role == "user")
                    .nth(user_index)
                    .map(|(i, _)| i)
                    .ok_or("Selected prompt is unavailable")?;
                let next_start = copy
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.first && r.role == "user")
                    .nth(user_index + 1)
                    .map(|(i, _)| i);
                copy.draft = None;
                copy.attachments = Vec::new();
                if let Some(blocks) = &mut copy.blocks {
                    let _block_index = blocks
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| {
                            b["role"] == "user" && b["internal"] != true && b["draft"] != true
                        })
                        .nth(user_index)
                        .map(|(i, _)| i)
                        .ok_or("Selected rich prompt is unavailable")?;
                    let next_block = blocks
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| {
                            b["role"] == "user" && b["internal"] != true && b["draft"] != true
                        })
                        .nth(user_index + 1)
                        .map(|(i, _)| i);
                    if let Some(next_ix) = next_block {
                        blocks.truncate(next_ix);
                    }
                    blocks.retain(|b| b["draft"] != true);
                    copy.rows = shared::blocks::project(blocks)?;
                } else if let Some(next_ix) = next_start {
                    copy.rows.truncate(next_ix);
                }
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
                settings.fork_context = Some(
                    if crate::provider::Kind::from_id(&snapshot.source.provider).is_web() {
                        crate::response::web_handoff(&snapshot.rows)
                    } else {
                        portable_context(&snapshot.rows, snapshot.source.id)
                    },
                );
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
        let family = self.fork_family(snapshot.source.id)?;
        let root_title = family
            .root()
            .and_then(|node| node.session.as_ref())
            .map_or(snapshot.source.title.as_str(), |session| {
                session.title.as_str()
            });
        let base = root_title.trim_end_matches(" (copy)");
        let sessions = self.sessions()?;
        child.title = (1..)
            .map(|n| format!("{base} · Branch {n}"))
            .find(|title| !sessions.iter().any(|session| session.title == *title))
            .unwrap();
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
        self.group_fork(&snapshot.source, child.id)?;
        tx.commit().map_err(|e| e.to_string())?;
        child.provider_id = binding;
        child.has_messages = snapshot.rows.iter().any(|r| r.role == "user");
        Ok(child)
    }
    /// A branch joins the folder its source already lives in. A source outside
    /// any folder gets no new one: the sidebar nests the branch under its source
    /// through the fork link, so a folder would only repeat that grouping.
    /// This runs inside the fork transaction, so the child and organization commit together.
    fn group_fork(&self, source: &Session, child: i64) -> Result<(), String> {
        let mut groups = self.groups(&source.cwd)?;
        let Some(folder) = groups.folder_of(source.id) else {
            return Ok(());
        };
        let folder_id = folder.id.clone();
        let collapsed = folder.collapsed;
        groups.add_to_folder(&folder_id, child);
        if let Some(folder) = groups.folders.iter_mut().find(|f| f.id == folder_id) {
            folder.collapsed = collapsed;
        }
        self.save_groups(&source.cwd, &groups)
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
    fn every_provider_copies_only_the_prefix_when_editing_an_earlier_prompt() {
        for shared in [false, true] {
            for kind in crate::provider::Kind::ALL {
                let mut store = if shared {
                    Store::open_monocode(Path::new(":memory:")).unwrap()
                } else {
                    Store::open(Path::new(":memory:")).unwrap()
                };
                let source = store.create(kind.id(), "/project").unwrap();
                store.provider_id(source.id, "original").unwrap();
                let mut history = Transcript::default();
                for (role, text) in [
                    ("user", "marker ORBIT"),
                    ("assistant", "remembered"),
                    ("user", "replace this"),
                    ("assistant", "discard this answer"),
                ] {
                    history.begin(role);
                    history.append(text);
                }
                store.write_rows(source.id, 0, &history.rows).unwrap();
                let snapshot = store
                    .prepare_session_fork(source.id, ForkBoundary::BeforeUser { user_index: 1 })
                    .unwrap();
                let child = store
                    .finish_session_fork(&snapshot, ForkTarget::Portable)
                    .unwrap();
                assert_eq!(child.provider, kind.id());
                assert!(child.provider_id.is_none());
                assert_eq!(store.load(source.id).unwrap().rows, history.rows);
                let settings = store.agent_settings(child.id).unwrap().unwrap();
                let context = settings.fork_context.unwrap();
                assert!(context.contains("marker ORBIT"), "{kind:?}");
                assert!(!context.contains("replace this"), "{kind:?}");
                assert!(!context.contains("discard this answer"), "{kind:?}");
            }
        }
    }

    #[test]
    fn claude_web_forks_preserve_large_answers_and_independent_thread_boundaries() {
        for shared in [false, true] {
            let mut store = if shared {
                Store::open_monocode(Path::new(":memory:")).unwrap()
            } else {
                Store::open(Path::new(":memory:")).unwrap()
            };
            let source = store.create("claude-web", "/project").unwrap();
            let binding = crate::provider::claude_web::binding(
                "default",
                "https://claude.ai/chat/6000c2ae-67e8-4977-9f13-7569cb1623d4",
            )
            .unwrap();
            store.provider_id(source.id, &binding).unwrap();
            let mut history = Transcript::default();
            history.begin("user");
            history.append("ORIGINAL_WEB_TASK");
            history.begin("assistant");
            history.append(&format!(
                "START_FILE{}END_FILE",
                "large report ".repeat(10000)
            ));
            history.begin("user");
            history.append("LATER_PROMPT");
            history.begin("assistant");
            history.append("LATER_ANSWER");
            store.write_rows(source.id, 0, &history.rows).unwrap();
            let snapshot = store
                .prepare_session_fork(source.id, ForkBoundary::AfterUser { user_index: 0 })
                .unwrap();
            let child = store
                .finish_session_fork(&snapshot, ForkTarget::Portable)
                .unwrap();
            assert!(child.provider_id.is_none());
            assert_eq!(
                store
                    .sessions()
                    .unwrap()
                    .into_iter()
                    .find(|s| s.id == source.id)
                    .unwrap()
                    .provider_id
                    .as_deref(),
                Some(binding.as_str())
            );
            assert_eq!(store.load(source.id).unwrap().rows, history.rows);
            let context = store
                .agent_settings(child.id)
                .unwrap()
                .unwrap()
                .fork_context
                .unwrap();
            for marker in ["ORIGINAL_WEB_TASK", "START_FILE", "END_FILE"] {
                assert!(
                    context.contains(marker),
                    "missing {marker} (shared={shared})"
                );
            }
            assert!(!context.contains("LATER_PROMPT"));
            assert!(!context.contains("LATER_ANSWER"));
        }
    }

    #[test]
    fn fork_families_have_distinct_titles_and_no_automatic_folder() {
        for shared in [false, true] {
            let (store, id) = fixture(shared);
            store.title(id, "Investigate copies").unwrap();
            let snapshot = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
            let first = store
                .finish_session_fork(&snapshot, ForkTarget::Portable)
                .unwrap();
            let second = store
                .finish_session_fork(&snapshot, ForkTarget::Portable)
                .unwrap();
            let nested = store
                .prepare_session_fork(first.id, ForkBoundary::Whole)
                .unwrap();
            let third = store
                .finish_session_fork(&nested, ForkTarget::Portable)
                .unwrap();
            assert_eq!(first.title, "Investigate copies · Branch 1");
            assert_eq!(second.title, "Investigate copies · Branch 2");
            assert_eq!(third.title, "Investigate copies · Branch 3");
            // Branches nest under their source through the fork link, so no
            // folder is created for them.
            assert!(store.groups("/project").unwrap().folders.is_empty());
            let family = store.fork_family(id).unwrap();
            for member in [id, first.id, second.id, third.id] {
                assert!(family.nodes[&member].session.is_some());
            }
            assert_eq!(store.load(id).unwrap().rows, snapshot.source_rows);
        }
    }

    #[test]
    fn forks_preserve_user_folder_and_its_collapse_state() {
        for shared in [false, true] {
            let (store, id) = fixture(shared);
            for collapsed in [false, true] {
                let mut groups = crate::session_groups::Groups::default();
                groups.create_folder(&[id], "user-folder".into());
                groups.folders[0].collapsed = collapsed;
                store.save_groups("/project", &groups).unwrap();
                let snapshot = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
                let child = store
                    .finish_session_fork(&snapshot, ForkTarget::Portable)
                    .unwrap();
                let groups = store.groups("/project").unwrap();
                assert_eq!(groups.folders.len(), 1);
                assert_eq!(groups.folders[0].id, "user-folder");
                assert_eq!(groups.folders[0].collapsed, collapsed);
                assert!(groups.folders[0].session_ids.contains(&child.id));
            }
        }
    }

    #[test]
    fn empty_conversations_cannot_create_fork_copies() {
        for shared in [false, true] {
            let store = if shared {
                Store::open_monocode(Path::new(":memory:")).unwrap()
            } else {
                Store::open(Path::new(":memory:")).unwrap()
            };
            let source = store.create("omp", "/project").unwrap();
            assert!(
                store
                    .prepare_session_fork(source.id, ForkBoundary::Whole)
                    .is_err()
            );
            assert_eq!(store.sessions().unwrap().len(), 1);
            assert!(store.groups("/project").unwrap().folders.is_empty());
        }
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
            assert!(
                store
                    .agent_settings(child.id)
                    .unwrap()
                    .unwrap()
                    .fork_context
                    .unwrap()
                    .contains("second")
            );
        }
    }

    #[test]
    fn fork_requests_restore_named_account_storage_from_the_current_store() {
        for shared in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("sessions.db");
            let mut store = if shared {
                Store::open_monocode(&path)
            } else {
                Store::open(&path)
            }
            .unwrap();
            let session = store.create("codex", "/project").unwrap();
            store.provider_id(session.id, "source-thread").unwrap();
            let mut transcript = Transcript::default();
            transcript.begin("user");
            transcript.append("Preserve this account's context");
            store.write_rows(session.id, 0, &transcript.rows).unwrap();
            store
                .save_agent_settings(
                    session.id,
                    &Settings {
                        account: crate::accounts::Profile {
                            id: "named-account".into(),
                            root: Some(root.path().join("must-not-be-restored-from-settings")),
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(
                store
                    .agent_settings(session.id)
                    .unwrap()
                    .unwrap()
                    .account
                    .root
                    .is_none()
            );
            let snapshot = store
                .prepare_session_fork(session.id, ForkBoundary::Whole)
                .unwrap();
            assert_eq!(
                snapshot
                    .settings
                    .account
                    .directory(crate::provider::Kind::Codex)
                    .unwrap(),
                Some(
                    store
                        .data_dir()
                        .unwrap()
                        .join("provider-accounts/codex/named-account")
                )
            );
            let child = store
                .finish_session_fork(
                    &snapshot,
                    ForkTarget::Native(ForkBinding {
                        provider_id: "child-thread".into(),
                        external_session: None,
                    }),
                )
                .unwrap();
            assert_eq!(
                store.agent_settings(child.id).unwrap().unwrap().account.id,
                "named-account"
            );
            assert_eq!(
                store
                    .sessions()
                    .unwrap()
                    .iter()
                    .find(|s| s.id == session.id)
                    .unwrap()
                    .provider_id
                    .as_deref(),
                Some("source-thread")
            );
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
    fn prompt_branch_preserves_attachments_and_refuses_untracked_file_links() {
        for shared in [false, true] {
            let (mut store, id) = fixture(shared);
            let mut history = store.load(id).unwrap();
            history.rows[2].text = "Describe this\n\n[photo.png](</tmp/photo.png>)".into();
            store.write_rows(id, 2, &history.rows[2..]).unwrap();
            assert!(
                store
                    .prepare_session_fork(id, ForkBoundary::BeforeUser { user_index: 1 })
                    .unwrap_err()
                    .contains("attachment manifest")
            );
            assert_eq!(store.load(id).unwrap().rows, history.rows);
            assert_eq!(store.sessions().unwrap().len(), 1);

            let attached = store.create("claude", "/project").unwrap();
            let mut history = Transcript::default();
            history.begin("user");
            history.append("Describe this");
            history.attach_files(&[PathBuf::from("/tmp/photo.png")]);
            history.begin("assistant");
            history.append("later reply");
            store.write_rows(attached.id, 0, &history.rows).unwrap();
            let snapshot = store
                .prepare_session_fork(attached.id, ForkBoundary::BeforeUser { user_index: 0 })
                .unwrap();
            assert_eq!(snapshot.draft.as_deref(), Some("Describe this"));
            assert_eq!(snapshot.attachments, vec![PathBuf::from("/tmp/photo.png")]);
        }
    }
    #[test]
    fn stale_snapshot_and_reused_native_identity_are_rejected() {
        let (store, id) = fixture(true);
        let snap = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
        assert!(
            store
                .finish_session_fork(
                    &snap,
                    ForkTarget::Native(ForkBinding {
                        provider_id: "source-native".into(),
                        external_session: None
                    })
                )
                .is_err()
        );
        store.title(id, "changed").unwrap();
        assert!(
            store
                .finish_session_fork(&snap, ForkTarget::Portable)
                .is_err()
        );
        assert_eq!(store.sessions().unwrap().len(), 1);
    }
    #[test]
    fn seed_is_utf8_bounded_and_keeps_long_request_edges() {
        let rows = vec![Row {
            role: "user".into(),
            text: format!("REQUEST_START{}REQUEST_END", "🙂".repeat(64 * 1024)),
            first: true,
            sent_at: None,
        }];
        let seed = portable_context(&rows, 1);
        assert!(seed.len() <= 64 * 1024);
        assert!(seed.contains("omitted"));
        assert!(seed.contains("REQUEST_START"));
        assert!(seed.contains("REQUEST_END"));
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

    #[test]
    fn after_user_regression_boundary_tests() {
        for shared in [false, true] {
            let mut store = if shared {
                Store::open_monocode(Path::new(":memory:")).unwrap()
            } else {
                Store::open(Path::new(":memory:")).unwrap()
            };
            let session = store.create("omp", "/project").unwrap();
            let mut chat = Transcript::default();
            // Exchange 0: user -> assistant -> tool call -> assistant conclusion
            chat.begin("user");
            chat.append("first prompt");
            chat.begin("assistant");
            chat.append("first reply");
            chat.begin("tool");
            let tool_json = serde_json::to_string(&crate::tool::ToolCall {
                id: "tool_1".into(),
                name: "read_file".into(),
                input: "{}".into(),
                output: "content".into(),
                state: crate::tool::ToolState::Completed,
                panel: None,
                display: None,
            })
            .unwrap();
            chat.append(&tool_json);
            chat.begin("assistant");
            chat.append("post-tool conclusion");
            // Exchange 1: user -> assistant
            chat.begin("user");
            chat.append("second prompt");
            chat.begin("assistant");
            chat.append("second reply");
            store.write_rows(session.id, 0, &chat.rows).unwrap();

            let source_rows_before = store.load(session.id).unwrap().rows;

            // 1. Out-of-range user index fails
            assert!(
                store
                    .prepare_session_fork(session.id, ForkBoundary::AfterUser { user_index: 2 })
                    .is_err()
            );
            assert!(
                store
                    .prepare_session_fork(session.id, ForkBoundary::AfterUser { user_index: 99 })
                    .is_err()
            );

            // 2. AfterUser { user_index: 0 } includes selected user + response/tools until next user, no future prompt/draft
            let snap = store
                .prepare_session_fork(session.id, ForkBoundary::AfterUser { user_index: 0 })
                .unwrap();
            assert!(snap.draft.is_none(), "AfterUser must have no future draft");
            assert!(snap.attachments.is_empty());
            // Verifies rows include tools between turns
            let texts: Vec<&str> = snap.rows.iter().map(|r| r.text.as_str()).collect();
            assert_eq!(texts.len(), 4);
            assert_eq!(texts[0], "first prompt");
            assert_eq!(texts[1], "first reply");
            assert!(texts[2].contains("\"id\":\"tool_1\""));
            assert_eq!(texts[3], "post-tool conclusion");

            // Native fork is rejected for AfterUser (must be portable)
            assert!(
                store
                    .finish_session_fork(
                        &snap,
                        ForkTarget::Native(ForkBinding {
                            provider_id: "other".into(),
                            external_session: None
                        })
                    )
                    .is_err()
            );

            let child = store
                .finish_session_fork(&snap, ForkTarget::Portable)
                .unwrap();
            assert_ne!(child.id, session.id);
            let child_rows = store.load(child.id).unwrap().rows;
            assert_eq!(child_rows.len(), 4);
            assert!(!child_rows.iter().any(|r| r.text.contains("second")));

            // 3. Source session is completely unchanged
            let source_rows_after = store.load(session.id).unwrap().rows;
            assert_eq!(source_rows_before, source_rows_after);
        }
    }
    #[test]
    fn after_user_last_turn_keeps_all_rows_without_future_draft() {
        for shared in [false, true] {
            let (store, id) = fixture(shared);
            let snap = store
                .prepare_session_fork(id, ForkBoundary::AfterUser { user_index: 1 })
                .unwrap();
            assert!(snap.draft.is_none());
            let child = store
                .finish_session_fork(&snap, ForkTarget::Portable)
                .unwrap();
            let child_rows = store.load(child.id).unwrap().rows;
            assert_eq!(child_rows.len(), 4);
            assert_eq!(
                child_rows
                    .iter()
                    .filter(|r| r.role == "user" && r.first)
                    .count(),
                2
            );
        }
    }
}
