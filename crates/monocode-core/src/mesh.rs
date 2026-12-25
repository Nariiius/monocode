//! Agent mesh: durable cross-session mailbox so any agent session can
//! message any other (ETA war-room model, adapted to MonoCode sessions).
//!
//! Messages are appended to `<data_dir>/agent-mail.jsonl` (with ack
//! lines). The GPUI Shell ticks delivery: pending messages whose target
//! resolves to a live session are enqueued into that conversation as a
//! follow-up and acked. Offline sessions receive their backlog on the
//! next launch tick. Routing is by `@mention` in composer text (for
//! humans) or explicit `to` queries (for agents via `message_agent`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub from_session: i64,
    pub from_label: String,
    /// Verbatim routing query: a session id ("123"), an exact title or
    /// provider label ("Codex"), or "everyone" for same-project broadcast.
    pub to_query: String,
    pub text: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Line {
    Message(Message),
    Ack { ids: Vec<String> },
}

/// Normalize an app data root: empty/`.` roots (in-memory stores) would
/// scatter the mailbox into the process cwd; use an ephemeral temp root.
pub fn resolve_root(root: &Path) -> PathBuf {
    if root.as_os_str().is_empty() || root == Path::new(".") {
        std::env::temp_dir().join("monocode-mesh-ephemeral")
    } else {
        root.to_path_buf()
    }
}

pub fn mailbox_path(root: &Path) -> PathBuf {
    root.join("agent-mail.jsonl")
}

pub fn new_message_id(now_ms: i64) -> String {
    format!("mesh-{now_ms:x}-{}", crate::mono::new_id())
}

fn append_line(root: &Path, line: &Line) -> Result<(), String> {
    let path = mailbox_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    let text = serde_json::to_string(line).map_err(|e| e.to_string())?;
    writeln!(file, "{text}").map_err(|e| e.to_string())
}

/// Queue a message for delivery (best-effort durable append).
pub fn send(root: &Path, msg: &Message) -> Result<(), String> {
    append_line(root, &Line::Message(msg.clone()))
}

/// Mark messages as delivered so they are not sent twice.
pub fn ack(root: &Path, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    append_line(root, &Line::Ack { ids: ids.to_vec() })
}

/// Unacked messages, oldest first (bounded read of the file tail).
pub fn pending(root: &Path) -> Vec<Message> {
    let Ok(text) = std::fs::read_to_string(mailbox_path(root)) else {
        return Vec::new();
    };
    let mut acked: BTreeSet<String> = BTreeSet::new();
    let mut messages: Vec<Message> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<Line>(line) {
            Ok(Line::Message(msg)) => messages.push(msg),
            Ok(Line::Ack { ids }) => acked.extend(ids),
            Err(_) => {}
        }
    }
    messages.retain(|msg| !acked.contains(&msg.id));
    if messages.len() > 1000 {
        messages.split_off(messages.len() - 1000)
    } else {
        messages
    }
}

/// One addressable session for mention routing.
#[derive(Clone, Debug)]
pub struct DirectoryEntry {
    pub session_id: i64,
    pub label: String,
    pub provider_id: String,
    pub cwd: String,
}

fn mention_name(token: &str) -> Option<String> {
    let name = token.strip_prefix('@')?;
    let name =
        name.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']'));
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Resolve `@mentions` in `text` to session ids (excluding the sender).
/// `@everyone`/`@all` broadcast to same-cwd sessions; a numeric `@123`
/// targets that session; exact label/provider matches win, then a
/// unique case-insensitive title substring.
pub fn route_mentions(text: &str, from_session: i64, directory: &[DirectoryEntry]) -> Vec<i64> {
    let sender_cwd = directory
        .iter()
        .find(|entry| entry.session_id == from_session)
        .map(|entry| entry.cwd.clone());
    let mut out: Vec<i64> = Vec::new();
    let push = |id: i64, out: &mut Vec<i64>| {
        if id != from_session && !out.contains(&id) {
            out.push(id);
        }
    };
    for token in text.split_whitespace() {
        let Some(name) = mention_name(token) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower == "everyone" || lower == "all" {
            for entry in directory {
                if sender_cwd.as_deref() == Some(entry.cwd.as_str()) {
                    push(entry.session_id, &mut out);
                }
            }
            continue;
        }
        if let Ok(id) = name.parse::<i64>() {
            if directory.iter().any(|entry| entry.session_id == id) {
                push(id, &mut out);
            }
            continue;
        }
        let exact: Vec<&DirectoryEntry> = directory
            .iter()
            .filter(|entry| {
                entry.label.eq_ignore_ascii_case(&name)
                    || entry.provider_id.eq_ignore_ascii_case(&name)
            })
            .collect();
        if !exact.is_empty() {
            for entry in exact {
                push(entry.session_id, &mut out);
            }
            continue;
        }
        let partial: Vec<&DirectoryEntry> = directory
            .iter()
            .filter(|entry| entry.label.to_lowercase().contains(&lower))
            .collect();
        if partial.len() == 1 {
            push(partial[0].session_id, &mut out);
        }
    }
    out
}

/// Resolve a stored `to_query` (from an agent `message_agent` call or a
/// routed composer mention) to live session ids in `directory`.
pub fn resolve_query(query: &str, from_session: i64, directory: &[DirectoryEntry]) -> Vec<i64> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    if let Ok(id) = query.parse::<i64>() {
        return directory
            .iter()
            .filter(|entry| entry.session_id == id && entry.session_id != from_session)
            .map(|entry| entry.session_id)
            .collect();
    }
    route_mentions(&format!("@{query}"), from_session, directory)
}

/// CLI: `mesh send <to> <text...>`, `mesh pending`, `mesh ack <id...>`.
/// Uses `--root <data-dir>` (default: current directory's profile root
/// resolution is the caller's job; standalone uses `.`).
pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::path::PathBuf::from(".");
    let mut positional: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--root" {
            index += 1;
            root = args.get(index).ok_or("--root needs a path")?.clone().into();
        } else {
            positional.push(args[index].clone());
        }
        index += 1;
    }
    let now = crate::time::now_ms() as i64;
    match positional.first().map(String::as_str) {
        Some("send") => {
            let to = positional
                .get(1)
                .ok_or("usage: mesh send <to> <text...>")?
                .clone();
            let text = positional
                .get(2..)
                .map(|parts| parts.join(" "))
                .unwrap_or_default();
            if text.trim().is_empty() {
                return Err("mesh text is empty".into());
            }
            let msg = Message {
                id: new_message_id(now),
                from_session: 0,
                from_label: "cli".into(),
                to_query: to,
                text,
                created_at: now,
            };
            send(&root, &msg)?;
            println!("{} queued for {}", msg.id, msg.to_query);
        }
        Some("pending") => {
            for msg in pending(&root) {
                println!(
                    "{} from {} (session {}) to {}: {}",
                    msg.id, msg.from_label, msg.from_session, msg.to_query, msg.text
                );
            }
        }
        Some("ack") => {
            let ids: Vec<String> = positional.get(1..).unwrap_or(&[]).to_vec();
            if ids.is_empty() {
                return Err("usage: mesh ack <id...>".into());
            }
            ack(&root, &ids)?;
            println!("acked {} message(s)", ids.len());
        }
        other => return Err(format!("unknown mesh action: {other:?}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> Vec<DirectoryEntry> {
        vec![
            DirectoryEntry {
                session_id: 1,
                label: "Api v2 Launch".to_string(),
                provider_id: "claude".to_string(),
                cwd: "/repo/a".into(),
            },
            DirectoryEntry {
                session_id: 2,
                label: "Codex".to_string(),
                provider_id: "codex".to_string(),
                cwd: "/repo/a".into(),
            },
            DirectoryEntry {
                session_id: 3,
                label: "Fix tests".to_string(),
                provider_id: "codex".to_string(),
                cwd: "/repo/a".into(),
            },
            DirectoryEntry {
                session_id: 4,
                label: "Other project".to_string(),
                provider_id: "cursor".to_string(),
                cwd: "/repo/b".into(),
            },
        ]
    }

    #[test]
    fn mentions_route_by_label_provider_id_and_broadcast() {
        let d = dir();
        // Provider name fans out to both codex sessions in any cwd.
        assert_eq!(route_mentions("@Codex fix it", 1, &d), vec![2, 3]);
        // Exact title.
        assert_eq!(
            route_mentions("@Fix tests please", 1, &d),
            vec![3][..1].to_vec()
        );
        // Everyone = same project, excluding sender.
        assert_eq!(route_mentions("@everyone standup", 1, &d), vec![2, 3]);
        // Numeric id.
        assert_eq!(route_mentions("ping @4", 1, &d), vec![4]);
        // Sender excluded even when mentioned.
        assert_eq!(route_mentions("@Api @Codex hi", 1, &d), vec![2, 3]);
        // No mentions -> nobody.
        assert!(route_mentions("plain text", 1, &d).is_empty());
        // Trailing punctuation is stripped.
        assert_eq!(route_mentions("@Codex, ship it", 1, &d), vec![2, 3]);
    }

    #[test]
    fn resolve_query_handles_ids_and_names() {
        let d = dir();
        assert_eq!(resolve_query("3", 1, &d), vec![3]);
        assert_eq!(resolve_query("cursor", 1, &d), vec![4]);
        assert!(resolve_query("  ", 1, &d).is_empty());
        assert!(resolve_query("999", 1, &d).is_empty());
    }

    #[test]
    fn mailbox_round_trips_and_acks() {
        let root = tempfile::tempdir().unwrap();
        let msg = Message {
            id: "m1".into(),
            from_session: 1,
            from_label: "Lead".into(),
            to_query: "codex".into(),
            text: "hello".into(),
            created_at: 42,
        };
        send(root.path(), &msg).unwrap();
        assert_eq!(pending(root.path()), vec![msg.clone()]);
        ack(root.path(), &["m1".to_string()]).unwrap();
        assert!(pending(root.path()).is_empty());
        // Corrupt lines are skipped, pending still works.
        send(
            root.path(),
            &Message {
                id: "m2".into(),
                ..msg
            },
        )
        .unwrap();
        let path = mailbox_path(root.path());
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("not json\n");
        std::fs::write(&path, text).unwrap();
        let pending = pending(root.path());
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "m2");
    }
}
