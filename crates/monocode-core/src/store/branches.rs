//! Local conversation branch family and lineage tree across harnesses.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// Persisted sidecar metadata for a fork child stored at key `fork-source:{child_id}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForkSourceMeta {
    #[serde(alias = "session")]
    pub source_id: i64,
    #[serde(rename = "copiedRows", alias = "copied_rows", default)]
    pub copied_rows: usize,
    #[serde(default)]
    pub portable: bool,
}

/// A node in a local conversation lineage tree.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BranchNode {
    pub session_id: i64,
    /// Detailed session metadata if still present in the store; None if parent was removed.
    pub session: Option<Session>,
    /// Parent session id from `fork-source:{session_id}`, if this session was created as a branch.
    pub parent_id: Option<i64>,
    /// How many rows were copied from the parent at fork time (exact parent/copy boundary).
    pub copied_rows: Option<usize>,
    /// Whether this is a portable context-copy branch vs native branch.
    pub portable: bool,
    /// Child session ids in this family.
    pub children: Vec<i64>,
    /// Whether this node is the active/queried conversation.
    pub is_active: bool,
    /// Depth relative to the family root (root = 0).
    pub depth: usize,
}

/// A connected family of conversation branches rooted at their common ancestor.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BranchFamily {
    pub active_id: i64,
    pub root_id: i64,
    pub nodes: HashMap<i64, BranchNode>,
    /// Depth-first display order, keeping each subtree beside its parent.
    pub display_order: Vec<i64>,
}

impl BranchFamily {
    pub fn root(&self) -> Option<&BranchNode> {
        self.nodes.get(&self.root_id)
    }

    pub fn active(&self) -> Option<&BranchNode> {
        self.nodes.get(&self.active_id)
    }

    pub fn total_branches(&self) -> usize {
        self.nodes.len()
    }
}

/// User prompt boundary for branching before a specific prompt.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptBoundary {
    pub user_index: usize,
    pub row_index: usize,
    pub preview: String,
    pub timestamp: Option<u64>,
}

impl Store {
    /// Read the persisted `fork-source:{child_id}` sidecar metadata if present.
    pub fn fork_source(&self, child_id: i64) -> Result<Option<ForkSourceMeta>, String> {
        let key = format!("fork-source:{child_id}");
        let raw = match self.setting(&key)? {
            Some(r) => r,
            None => return Ok(None),
        };
        let meta = serde_json::from_str::<ForkSourceMeta>(&raw)
            .map_err(|e| format!("Invalid fork-source metadata for {child_id}: {e}"))?;
        Ok(Some(meta))
    }

    /// Read prompt boundaries in a conversation's history for prompt-level branching.
    pub fn prompt_boundaries(&self, id: i64) -> Result<Vec<PromptBoundary>, String> {
        let transcript = self.load(id)?;
        let mut boundaries = Vec::new();
        let mut user_index = 0usize;
        for (row_index, row) in transcript.rows.iter().enumerate() {
            if row.first && row.role == "user" {
                let preview = row.text.lines().next().unwrap_or("").trim();
                let snippet = if preview.chars().count() > 80 {
                    format!("{}…", preview.chars().take(79).collect::<String>())
                } else if preview.is_empty() {
                    "(empty prompt)".to_string()
                } else {
                    preview.to_string()
                };
                boundaries.push(PromptBoundary {
                    user_index,
                    row_index,
                    preview: snippet,
                    timestamp: row.sent_at,
                });
                user_index += 1;
            }
        }
        Ok(boundaries)
    }

    /// Discover the complete local fork family for conversation `id`.
    ///
    /// Respects project and account isolation where set, preserves branches
    /// whose parent was removed, and guards against cycles.
    pub fn fork_family(&self, id: i64) -> Result<BranchFamily, String> {
        let all_sessions = self.sessions()?;
        let session_map: HashMap<i64, Session> =
            all_sessions.into_iter().map(|s| (s.id, s)).collect();

        let active_session = session_map.get(&id);
        let active_cwd = active_session.map(|s| s.cwd.as_str());
        let active_account = self
            .agent_settings(id)
            .ok()
            .flatten()
            .map(|s| s.account.id)
            .filter(|acc| !acc.is_empty());

        // Helper to check project / account isolation:
        // A session must match the active project (cwd) and account (if configured).
        // If a session ID is not in `session_map`, it represents a removed parent,
        // which must be preserved so child branches stay connected.
        let matches_isolation = |sid: i64| -> bool {
            if let Some(s) = session_map.get(&sid) {
                if let Some(active_dir) = active_cwd {
                    if s.cwd != active_dir {
                        return false;
                    }
                }
                if let Some(active_acc) = &active_account {
                    if let Ok(Some(s_settings)) = self.agent_settings(sid) {
                        if !s_settings.account.id.is_empty() && &s_settings.account.id != active_acc
                        {
                            return false;
                        }
                    }
                }
            }
            true
        };

        // Collect all fork-source links for sessions that match isolation
        let mut parent_of: HashMap<i64, ForkSourceMeta> = HashMap::new();
        for &sid in session_map.keys() {
            if matches_isolation(sid) {
                if let Ok(Some(meta)) = self.fork_source(sid) {
                    if matches_isolation(meta.source_id) {
                        parent_of.insert(sid, meta);
                    }
                }
            }
        }
        // Also check `id` if it wasn't in session_map
        if let std::collections::hash_map::Entry::Vacant(entry) = parent_of.entry(id) {
            if let Ok(Some(meta)) = self.fork_source(id) {
                if matches_isolation(meta.source_id) {
                    entry.insert(meta);
                }
            }
        }

        // Build inverted children map
        let mut children_of: HashMap<i64, Vec<i64>> = HashMap::new();
        for (&child_id, meta) in &parent_of {
            children_of
                .entry(meta.source_id)
                .or_default()
                .push(child_id);
        }

        // Cycle-guarded walk up to find root ancestor
        const MAX_CYCLE_GUARD: usize = 512;
        let mut curr = id;
        let mut visited_ancestors = HashSet::new();
        visited_ancestors.insert(curr);

        while let Some(meta) = parent_of.get(&curr) {
            let parent_id = meta.source_id;
            if visited_ancestors.contains(&parent_id) || visited_ancestors.len() >= MAX_CYCLE_GUARD
            {
                break;
            }
            visited_ancestors.insert(parent_id);
            curr = parent_id;
        }
        let root_id = curr;

        // Bounded depth-first traversal keeps descendants under their own
        // parent, before the next sibling's subtree.
        let mut queue = VecDeque::new();
        queue.push_back((root_id, 0usize));
        let mut visited = HashSet::new();
        visited.insert(root_id);

        let mut display_order = Vec::new();
        let mut nodes = HashMap::new();

        while let Some((node_id, depth)) = queue.pop_back() {
            if nodes.len() >= MAX_CYCLE_GUARD {
                break;
            }
            display_order.push(node_id);

            let meta = parent_of.get(&node_id);
            let parent_id = meta.map(|m| m.source_id);
            let copied_rows = meta.map(|m| m.copied_rows);
            let portable = meta.map(|m| m.portable).unwrap_or(false);

            let mut children = children_of.get(&node_id).cloned().unwrap_or_default();
            children.sort();

            for &child_id in children.iter().rev() {
                if !visited.contains(&child_id) {
                    visited.insert(child_id);
                    queue.push_back((child_id, depth + 1));
                }
            }

            let session_opt = session_map.get(&node_id).cloned();

            nodes.insert(
                node_id,
                BranchNode {
                    session_id: node_id,
                    session: session_opt,
                    parent_id,
                    copied_rows,
                    portable,
                    children,
                    is_active: node_id == id,
                    depth,
                },
            );
        }

        // Ensure active node is present even if isolated or root was detached
        if let std::collections::hash_map::Entry::Vacant(entry) = nodes.entry(id) {
            let session_opt = session_map.get(&id).cloned();
            let meta = parent_of.get(&id);
            entry.insert(BranchNode {
                session_id: id,
                session: session_opt,
                parent_id: meta.map(|m| m.source_id),
                copied_rows: meta.map(|m| m.copied_rows),
                portable: meta.map(|m| m.portable).unwrap_or(false),
                children: children_of.get(&id).cloned().unwrap_or_default(),
                is_active: true,
                depth: 0,
            });
            display_order.push(id);
        }

        Ok(BranchFamily {
            active_id: id,
            root_id,
            nodes,
            display_order,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("native.db");
        let store = Store::open(&db_path).unwrap();
        (dir, store)
    }

    #[test]
    fn single_session_without_forks_returns_single_node_family() {
        let (_dir, store) = test_store();
        let s = store.create("codex", "/tmp/project").unwrap();

        let family = store.fork_family(s.id).unwrap();
        assert_eq!(family.active_id, s.id);
        assert_eq!(family.root_id, s.id);
        assert_eq!(family.nodes.len(), 1);
        let node = family.nodes.get(&s.id).unwrap();
        assert!(node.is_active);
        assert_eq!(node.parent_id, None);
        assert_eq!(node.children.len(), 0);
        assert_eq!(node.depth, 0);
    }

    #[test]
    fn linear_lineage_and_siblings_are_discovered() {
        let (_dir, store) = test_store();
        let root = store.create("codex", "/tmp/project").unwrap();
        let child1 = store.create("codex", "/tmp/project").unwrap();
        let child2 = store.create("claude", "/tmp/project").unwrap();
        let grandchild = store.create("claude", "/tmp/project").unwrap();

        // child1 is native fork of root
        store
            .save_setting(
                &format!("fork-source:{}", child1.id),
                &json!({ "session": root.id, "copiedRows": 5, "portable": false }).to_string(),
            )
            .unwrap();

        // child2 is portable context-copy of root
        store
            .save_setting(
                &format!("fork-source:{}", child2.id),
                &json!({ "session": root.id, "copiedRows": 10, "portable": true }).to_string(),
            )
            .unwrap();

        // grandchild is fork of child1
        store
            .save_setting(
                &format!("fork-source:{}", grandchild.id),
                &json!({ "session": child1.id, "copiedRows": 8, "portable": false }).to_string(),
            )
            .unwrap();

        // Querying from grandchild should find the entire family tree
        let family = store.fork_family(grandchild.id).unwrap();
        assert_eq!(family.root_id, root.id);
        assert_eq!(family.active_id, grandchild.id);
        assert_eq!(family.nodes.len(), 4);
        assert_eq!(
            family.display_order,
            vec![root.id, child1.id, grandchild.id, child2.id]
        );

        let root_node = family.nodes.get(&root.id).unwrap();
        assert_eq!(root_node.depth, 0);
        assert_eq!(root_node.children, vec![child1.id, child2.id]);
        assert_eq!(root_node.parent_id, None);

        let c1_node = family.nodes.get(&child1.id).unwrap();
        assert_eq!(c1_node.depth, 1);
        assert_eq!(c1_node.parent_id, Some(root.id));
        assert_eq!(c1_node.copied_rows, Some(5));
        assert!(!c1_node.portable);
        assert_eq!(c1_node.children, vec![grandchild.id]);

        let c2_node = family.nodes.get(&child2.id).unwrap();
        assert_eq!(c2_node.depth, 1);
        assert_eq!(c2_node.parent_id, Some(root.id));
        assert_eq!(c2_node.copied_rows, Some(10));
        assert!(c2_node.portable);

        let gc_node = family.nodes.get(&grandchild.id).unwrap();
        assert_eq!(gc_node.depth, 2);
        assert!(gc_node.is_active);
    }

    #[test]
    fn preserves_branches_whose_parent_was_removed() {
        let (_dir, mut store) = test_store();
        let root = store.create("codex", "/tmp/project").unwrap();
        let child1 = store.create("codex", "/tmp/project").unwrap();
        let child2 = store.create("claude", "/tmp/project").unwrap();

        store
            .save_setting(
                &format!("fork-source:{}", child1.id),
                &json!({ "session": root.id, "copiedRows": 4, "portable": false }).to_string(),
            )
            .unwrap();
        store
            .save_setting(
                &format!("fork-source:{}", child2.id),
                &json!({ "session": root.id, "copiedRows": 4, "portable": true }).to_string(),
            )
            .unwrap();

        // Now remove the parent session from the store
        store.delete(root.id).unwrap();

        // Querying child1 should still find the family and preserve child2 as sibling
        let family = store.fork_family(child1.id).unwrap();
        assert_eq!(family.root_id, root.id);
        let root_node = family.nodes.get(&root.id).unwrap();
        assert!(root_node.session.is_none());
        assert_eq!(root_node.children, vec![child1.id, child2.id]);

        let c1 = family.nodes.get(&child1.id).unwrap();
        assert!(c1.session.is_some());
        assert_eq!(c1.parent_id, Some(root.id));

        let c2 = family.nodes.get(&child2.id).unwrap();
        assert!(c2.session.is_some());
        assert_eq!(c2.parent_id, Some(root.id));
    }

    #[test]
    fn cycle_in_fork_source_is_guarded() {
        let (_dir, store) = test_store();
        let s1 = store.create("codex", "/tmp/project").unwrap();
        let s2 = store.create("codex", "/tmp/project").unwrap();

        // Corrupted sidecar cycle s1 -> s2 and s2 -> s1
        store
            .save_setting(
                &format!("fork-source:{}", s1.id),
                &json!({ "session": s2.id, "copiedRows": 1, "portable": false }).to_string(),
            )
            .unwrap();
        store
            .save_setting(
                &format!("fork-source:{}", s2.id),
                &json!({ "session": s1.id, "copiedRows": 1, "portable": false }).to_string(),
            )
            .unwrap();

        // Must terminate safely and not loop indefinitely
        let family = store.fork_family(s1.id).unwrap();
        assert!(family.nodes.len() <= 2);
    }

    #[test]
    fn prompt_boundaries_extracts_user_prompts() {
        let (_dir, mut store) = test_store();
        let s = store.create("codex", "/tmp/project").unwrap();

        let rows = vec![
            Row {
                role: "user".into(),
                first: true,
                text: "First prompt from user".into(),
                sent_at: Some(1000),
            },
            Row {
                role: "assistant".into(),
                first: true,
                text: "First answer".into(),
                sent_at: Some(1001),
            },
            Row {
                role: "user".into(),
                first: true,
                text: "Second prompt from user\nwith multiple lines".into(),
                sent_at: Some(2000),
            },
        ];
        store.write_rows(s.id, 0, &rows).unwrap();

        let boundaries = store.prompt_boundaries(s.id).unwrap();
        assert_eq!(boundaries.len(), 2);
        assert_eq!(boundaries[0].user_index, 0);
        assert_eq!(boundaries[0].row_index, 0);
        assert_eq!(boundaries[0].preview, "First prompt from user");
        assert_eq!(boundaries[0].timestamp, Some(1000));

        assert_eq!(boundaries[1].user_index, 1);
        assert_eq!(boundaries[1].row_index, 2);
        assert_eq!(boundaries[1].preview, "Second prompt from user");
        assert_eq!(boundaries[1].timestamp, Some(2000));
    }
}
