//! A private, single-session task capability shared by ordinary harnesses.
use crate::tool::{
    tasks::{Panel, TaskList},
    ToolCall, ToolState,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
const LIMIT: u64 = 256 * 1024;
pub const HELP:&str="Monocode session tasks\nUsage: monocode-gpui tasks read\n       monocode-gpui tasks update < plan.json\nRead returns {revision,items,...}. Update requires the read revision and items [{text,status,blocker?}], explanation optional. Status: pending,in_progress,completed,blocked,abandoned,cancelled. Keep the board current for multi-step work; mark actual progress, blockers and completion. This capability addresses only the current session. Credentials come from the environment; do not print them.";
#[derive(Clone, Default, Serialize, Deserialize)]
struct Board {
    revision: u64,
    #[serde(flatten)]
    plan: TaskList,
}
pub struct Server {
    endpoint: String,
    token: String,
    session: i64,
    stop: Arc<AtomicBool>,
    updates: Arc<Mutex<Vec<ToolCall>>>,
}
impl Server {
    pub fn start(root: &Path, session: i64) -> Result<Self, String> {
        let dir = root.join("session-tasks");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{session}.json"));
        let initial = if path.exists() {
            serde_json::from_slice::<Board>(&crate::documents::read(&path)?)
                .map_err(|e| e.to_string())?
        } else {
            Board::default()
        };
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let endpoint = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let token = uuid::Uuid::new_v4().to_string() + &uuid::Uuid::new_v4().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        let key = token.clone();
        let updates = Arc::new(Mutex::new(Vec::new()));
        let events = updates.clone();
        std::thread::spawn(move || {
            let mut board = initial;
            while !running.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let result = (|| {
                            let mut line = String::new();
                            BufReader::new((&stream).take(LIMIT + 1))
                                .read_line(&mut line)
                                .map_err(|e| e.to_string())?;
                            if line.len() as u64 > LIMIT {
                                return Err("Task request exceeds 256 KiB".into());
                            }
                            let request: Value =
                                serde_json::from_str(&line).map_err(|e| e.to_string())?;
                            if request["token"] != key || request["session"] != session {
                                return Err("Task capability does not match this session".into());
                            }
                            match request["action"].as_str() {
                                Some("read") => {
                                    serde_json::to_value(&board).map_err(|e| e.to_string())
                                }
                                Some("update") => {
                                    let next = validated(&board, &request["input"])?;
                                    save(&path, &next)?;
                                    board = next;
                                    let mut tool = ToolCall::new(
                                        &format!("monocode-tasks:{session}"),
                                        "update_plan",
                                    );
                                    tool.input = serde_json::to_string(&board.plan)
                                        .map_err(|e| e.to_string())?;
                                    tool.panel = Some(Panel::Tasks(board.plan.clone()));
                                    tool.state = ToolState::Completed;
                                    if let Ok(mut e) = events.lock() {
                                        e.clear();
                                        e.push(tool);
                                    }
                                    serde_json::to_value(&board).map_err(|e| e.to_string())
                                }
                                _ => Err("Unknown task action".into()),
                            }
                        })();
                        let response = match result {
                            Ok(value) => json!({"ok":true,"result":value}),
                            Err(error) => json!({"ok":false,"error":error}),
                        };
                        let _ = writeln!(stream, "{response}");
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(30))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            endpoint,
            token,
            session,
            stop,
            updates,
        })
    }
    pub fn environment(&self) -> Vec<(String, String)> {
        vec![
            ("MONOCODE_TASK_ENDPOINT".into(), self.endpoint.clone()),
            ("MONOCODE_TASK_TOKEN".into(), self.token.clone()),
            ("MONOCODE_TASK_SESSION".into(), self.session.to_string()),
        ]
    }
    pub fn drain(&self) -> Vec<ToolCall> {
        self.updates
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}
fn validated(before: &Board, input: &Value) -> Result<Board, String> {
    if input["revision"].as_u64() != Some(before.revision) {
        return Err("Task board changed; read it again and retry with its revision".into());
    }
    let plan: TaskList = serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    if plan.items.len() > 100
        || plan.explanation.len() > 4096
        || plan.items.iter().any(|t| {
            t.text.trim().is_empty()
                || t.text.len() > 2048
                || t.blocker.as_ref().is_some_and(|s| s.len() > 2048)
        })
    {
        return Err("Task board requires at most 100 non-empty bounded tasks".into());
    }
    Ok(Board {
        revision: before
            .revision
            .checked_add(1)
            .ok_or("Task revision exhausted")?,
        plan,
    })
}
fn save(path: &Path, board: &Board) -> Result<(), String> {
    let dir = path.parent().ok_or("Task directory missing")?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    file.write_all(&serde_json::to_vec(board).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
fn board_path(root: &Path, session: i64) -> std::path::PathBuf {
    root.join("session-tasks").join(format!("{session}.json"))
}
/// The board saved for a session, read straight from disk. A running provider
/// may have updated it after the last transcript row, so the panel reads it too.
pub fn load(root: &Path, session: i64) -> Option<(u64, TaskList)> {
    let bytes = crate::documents::read(&board_path(root, session)).ok()?;
    let board: Board = serde_json::from_slice(&bytes).ok()?;
    (board.revision > 0 && !board.plan.items.is_empty()).then_some((board.revision, board.plan))
}
fn replace(root: &Path, session: i64, plan: TaskList) -> Result<(), String> {
    let path = board_path(root, session);
    let dir = path.parent().ok_or("Task directory missing")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let revision = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Board>(&bytes).ok())
        .map_or(0, |board| board.revision);
    save(
        &path,
        &Board {
            revision: revision.saturating_add(1),
            plan,
        },
    )
}
fn task(
    text: String,
    status: crate::tool::tasks::TaskStatus,
    phase: &str,
) -> crate::tool::tasks::Task {
    crate::tool::tasks::Task {
        id: None,
        text,
        status,
        blocker: None,
        details: None,
        notes: Vec::new(),
        phase: Some(phase.to_string()),
    }
}
/// Starts the board for a new goal: the objective, then one task per done
/// check. Call it only while no provider run owns the board.
pub fn seed_goal(
    root: &Path,
    session: i64,
    objective: &str,
    checks: &[String],
) -> Result<(), String> {
    use crate::tool::tasks::TaskStatus::{InProgress, Pending};
    let mut items = vec![task(objective.trim().to_string(), InProgress, "Goal")];
    items.extend(
        checks
            .iter()
            .map(|check| task(format!("Passes: {check}"), Pending, "Done checks")),
    );
    replace(
        root,
        session,
        TaskList {
            items,
            explanation: "Created from the /goal objective".into(),
            ..Default::default()
        },
    )
}
/// Records how a goal ended. `completed` marks every task done; otherwise the
/// goal task takes `fallback` (for example Blocked or Cancelled).
pub fn settle_goal(
    root: &Path,
    session: i64,
    completed: bool,
    fallback: crate::tool::tasks::TaskStatus,
) -> Result<(), String> {
    use crate::tool::tasks::TaskStatus::Completed;
    let Some((_, mut plan)) = load(root, session) else {
        return Ok(());
    };
    for item in plan.items.iter_mut() {
        if completed {
            item.status = Completed;
        } else if item.phase.as_deref() == Some("Goal") {
            item.status = fallback;
        }
    }
    replace(root, session, plan)
}
pub fn cli(args: &[String]) -> Result<(), String> {
    let action = args.first().map(String::as_str).unwrap_or("help");
    if action == "help" || action == "--help" {
        println!("{HELP}");
        return Ok(());
    }
    let input = if action == "update" {
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("Task update exceeds 256 KiB".into());
        }
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?
    } else {
        json!({})
    };
    let endpoint = std::env::var("MONOCODE_TASK_ENDPOINT")
        .map_err(|_| "No task capability for this running session")?;
    let address: std::net::SocketAddr = endpoint.parse().map_err(|_| "Invalid task endpoint")?;
    if !address.ip().is_loopback() {
        return Err("Task endpoint must be local".into());
    }
    let token = std::env::var("MONOCODE_TASK_TOKEN").map_err(|_| "Task capability missing")?;
    let session = std::env::var("MONOCODE_TASK_SESSION")
        .map_err(|_| "Task session missing")?
        .parse::<i64>()
        .map_err(|e| e.to_string())?;
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    writeln!(
        stream,
        "{}",
        json!({"token":token,"session":session,"action":action,"input":input})
    )
    .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream.take(LIMIT + 1))
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&reply).map_err(|e| e.to_string())?;
    if value["ok"] != true {
        return Err(value["error"]
            .as_str()
            .unwrap_or("Task request failed")
            .into());
    }
    println!("{}", value["result"]);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tasks_require_current_revision_and_valid_status() {
        let b = Board::default();
        let v = json!({"revision":0,"items":[{"text":"Implement","status":"in_progress"}]});
        let next = validated(&b, &v).unwrap();
        assert_eq!(next.revision, 1);
        assert!(validated(&next, &v).is_err());
        assert!(validated(
            &b,
            &json!({"revision":0,"items":[{"text":"x","status":"invented"}]})
        )
        .is_err());
    }
    #[test]
    fn task_servers_reject_other_sessions_and_publish_real_panels() {
        let dir = tempfile::tempdir().unwrap();
        let s = Server::start(dir.path(), 7).unwrap();
        let call = |session, token: &str, input: Value| {
            let mut socket = TcpStream::connect(&s.endpoint).unwrap();
            writeln!(
                socket,
                "{}",
                json!({"token":token,"session":session,"action":"update","input":input})
            )
            .unwrap();
            let mut line = String::new();
            BufReader::new(socket).read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        let plan = json!({"revision":0,"items":[{"text":"Verified","status":"completed"}]});
        assert_eq!(call(8, &s.token, plan.clone())["ok"], false);
        assert_eq!(call(7, "wrong", plan.clone())["ok"], false);
        assert_eq!(call(7, &s.token, plan)["ok"], true);
        assert!(matches!(s.drain()[0].panel, Some(Panel::Tasks(_))));
        assert!(dir.path().join("session-tasks/7.json").exists());
    }
    #[test]
    fn goal_seed_and_settle_round_trip_through_the_saved_board() {
        use crate::tool::tasks::TaskStatus;
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path(), 3).is_none());
        seed_goal(dir.path(), 3, "Fix parser", &["cargo test".into()]).unwrap();
        let (revision, plan) = load(dir.path(), 3).unwrap();
        assert_eq!(revision, 1);
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items[0].status, TaskStatus::InProgress);
        assert_eq!(plan.items[1].text, "Passes: cargo test");
        // A provider run starts from the seeded board and keeps its revision.
        let server = Server::start(dir.path(), 3).unwrap();
        drop(server);
        settle_goal(dir.path(), 3, true, TaskStatus::Blocked).unwrap();
        let (revision, plan) = load(dir.path(), 3).unwrap();
        assert_eq!(revision, 2);
        assert!(plan.items.iter().all(|t| t.status == TaskStatus::Completed));
    }
}
