//! Exercise normal chat completion, beyond transport-only goal checks.
use super::*;
use monocode_core::{
    agent::TurnInfo,
    usage_history::{Ledger, UsageFilter},
};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("monocode-chat-{}", monocode_core::mono::new_id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn continued_turns_recover_the_task_from_full_local_history() {
    for mode in ["reconnect", "unbound", "legacy-copy"] {
        let fixture = Fixture::new();
        let binary = fixture.0.join("mock-context-recovery");
        executable(
            &binary,
            r#"#!/usr/bin/env python3
import json,sys
from pathlib import Path
def send(v): print(json.dumps(v),flush=True)
for line in sys.stdin:
 v=json.loads(line); method=v.get('method')
 if method=='initialize': send({'id':v['id'],'result':{}})
 elif method in ('thread/start','thread/resume'):
  Path('binding.txt').write_text(method)
  if method=='thread/resume': assert v['params']['threadId']=='saved-thread'
  send({'id':v['id'],'result':{'thread':{'id':'saved-thread'}}})
 elif method=='turn/start':
  Path('received.txt').write_text(''.join(p.get('text','') for p in v['params']['input']))
  send({'id':v['id'],'result':{'turn':{'id':'recovered-turn'}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'Continuing the Room fix'}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
  break
"#,
        );
        let mut store = Store::open_monocode(&fixture.0.join("app.db")).unwrap();
        let mut summary = store.create("codex", fixture.0.to_str().unwrap()).unwrap();
        if mode == "reconnect" {
            store.provider_id(summary.id, "saved-thread").unwrap();
            summary.provider_id = Some("saved-thread".into());
        }
        let mut history = Transcript::default();
        history.begin("user");
        history.append("Fix Room message routing and styling. TASK_TO_RECOVER");
        history.begin("assistant");
        history.append("I will fix addressed turns, then check Room regressions.");
        history.begin("reasoning");
        history.append(&"PRIVATE_REASONING".repeat(6000));
        history.begin("tool");
        history.append(
            &serde_json::json!({
                "id": "large-output", "name": "Bash", "input": "{}",
                "output": "HUGE_TOOL_PAYLOAD".repeat(6000), "state": "completed"
            })
            .to_string(),
        );
        history.begin("user");
        history.append("do");
        history.begin("error");
        history.append("Codex could not reconnect within 120 seconds. Last provider error: Reconnecting... 4/5");
        store.write_rows(summary.id, 0, &history.rows).unwrap();
        let settings = Settings {
            fork_context: (mode == "legacy-copy").then(|| "Copied conversation context from Monocode session 1.\n[Earlier exchanges omitted]\n[user]\ndo".into()),
            ..Default::default()
        };
        let id = summary.id;
        let db = Arc::new(Mutex::new(store));
        let worker_db = db.clone();
        let (tx, rx) = async_channel::bounded(128);
        let (_controls, controls) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            run_turn_using(
                TurnInput {
                    summary,
                    prompt: "do".into(),
                    settings,
                },
                controls,
                worker_db,
                Arc::new(AtomicBool::new(false)),
                tx,
                |_| Some(binary),
            );
        });
        let mut finished = false;
        while let Ok(update) = rx.recv_blocking() {
            if update.finished {
                assert_eq!(update.status, "Ready", "{mode}");
                finished = true;
            }
        }
        worker.join().unwrap();
        assert!(finished);
        let received = std::fs::read_to_string(fixture.0.join("received.txt")).unwrap();
        assert!(received.contains("TASK_TO_RECOVER"), "{mode}");
        assert!(received.contains("addressed turns"), "{mode}");
        assert!(!received.contains("PRIVATE_REASONING"), "{mode}");
        assert!(!received.contains("HUGE_TOOL_PAYLOAD"), "{mode}");
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("binding.txt")).unwrap(),
            if mode == "reconnect" {
                "thread/resume"
            } else {
                "thread/start"
            }
        );
        let saved = locked(&db).unwrap().load(id).unwrap();
        assert_eq!(
            saved
                .rows
                .iter()
                .filter(|r| r.role == "assistant" && r.text == "Continuing the Room fix")
                .count(),
            1
        );
    }
}

#[test]
fn routed_context_reaches_normal_requests_without_rewriting_slash_commands() {
    for (prompt, injected) in [
        ("A normal question", true),
        ("Use the browser and computer use", true),
        ("/provider-command", false),
    ] {
        let fixture = Fixture::new();
        let binary = fixture.0.join("context-provider");
        executable(
            &binary,
            r#"#!/usr/bin/env python3
import json,sys,os,socket
from pathlib import Path
def send(v): print(json.dumps(v),flush=True)
for line in sys.stdin:
 v=json.loads(line); method=v.get('method')
 if method=='initialize':send({'id':v['id'],'result':{}})
 elif method=='thread/start':send({'id':v['id'],'result':{'thread':{'id':'context-source'}}})
 elif method=='turn/start':
  received=''.join(p.get('text','') for p in v['params']['input'])
  Path('received.txt').write_text(received)
  # Only a turn that announced the task board may use it; an ambient capability from the caller's shell must not leak in.
  if '<monocode_tasks>' in received and os.environ.get('MONOCODE_TASK_ENDPOINT'):
   host,port=os.environ['MONOCODE_TASK_ENDPOINT'].rsplit(':',1)
   with socket.create_connection((host,int(port)),timeout=3) as task:
    request={'token':os.environ['MONOCODE_TASK_TOKEN'],'session':int(os.environ['MONOCODE_TASK_SESSION']),'action':'update','input':{'revision':0,'items':[{'text':'Task capability reached the transcript','status':'completed'}]}}
    task.sendall((json.dumps(request)+'\n').encode())
    reply=json.loads(task.makefile('rb').readline())
    assert reply['ok'] is True, reply
  send({'id':v['id'],'result':{'turn':{'id':'context-turn'}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'ok'}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
  break
 elif 'id' in v:send({'id':v['id'],'result':{}})
"#,
        );
        let instruction = fixture.0.join("rules.md");
        std::fs::write(&instruction, "ROUTED_CONTEXT_SENTINEL").unwrap();
        let mut policy = monocode_core::diagnostics::Policy::default();
        policy
            .instruction_files
            .insert("*".into(), vec![instruction]);
        monocode_core::diagnostics::save_policy(&fixture.0, &fixture.0, &policy).unwrap();
        let store = Store::open_monocode(&fixture.0.join("app.db")).unwrap();
        let summary = store.create("codex", fixture.0.to_str().unwrap()).unwrap();
        let id = summary.id;
        let (tx, rx) = async_channel::bounded(128);
        let (_controls, controls) = std::sync::mpsc::channel();
        let db = Arc::new(Mutex::new(store));
        let worker = std::thread::spawn(move || {
            run_turn_using(
                TurnInput {
                    summary,
                    prompt: prompt.into(),
                    settings: Settings::default(),
                },
                controls,
                db,
                Arc::new(AtomicBool::new(false)),
                tx,
                |_| Some(binary),
            )
        });
        let mut finished = false;
        while let Ok(update) = rx.recv_blocking() {
            if update.finished {
                assert_eq!(update.status, "Ready");
                finished = true;
            }
        }
        worker.join().unwrap();
        assert!(finished);
        let saved = Store::open_monocode(&fixture.0.join("app.db"))
            .unwrap()
            .load(id)
            .unwrap();
        let task_visible = saved.rows.iter().any(|row| {
            row.role == "tool"
                && serde_json::from_str::<monocode_core::tool::ToolCall>(&row.text)
                    .ok()
                    .is_some_and(|call| {
                        matches!(
                            call.panel(),
                            Some(monocode_core::tool::tasks::Panel::Tasks(_))
                        )
                    })
        });
        assert_eq!(
            task_visible, injected,
            "real scoped task updates must be persisted and rendered"
        );
        let received = std::fs::read_to_string(fixture.0.join("received.txt")).unwrap();
        assert_eq!(received.contains("ROUTED_CONTEXT_SENTINEL"), injected);
        assert!(received.contains(prompt));
        assert_eq!(received.contains("<monocode_tasks>"), injected);
        assert_eq!(received.contains("tasks update"), injected);
        assert_eq!(received.contains("browser help"), injected);
        assert_eq!(received.contains("computer-use help"), injected);
        if prompt.contains("browser") {
            assert!(received.contains("explicitly grant Agent control"));
            assert!(
                received.contains(
                    monocode_core::browser::project_directory(
                        &fixture.0,
                        fixture.0.to_str().unwrap()
                    )
                    .to_str()
                    .unwrap()
                )
            );
        }
        let row = monocode_core::diagnostics::latest_request(&fixture.0, id, "conversation")
            .unwrap()
            .unwrap();
        assert_eq!(row.state, "completed");
        assert_eq!(
            row.data["supplied_context"].as_array().unwrap().len(),
            usize::from(injected)
        );
    }
}

#[test]
fn completed_codex_tool_turn_can_be_edited_and_forked_without_reopening() {
    use monocode_core::store::{ForkBoundary, ForkTarget};
    let fixture = Fixture::new();
    let binary = fixture.0.join("mock-codex-tools");
    executable(
        &binary,
        r#"#!/usr/bin/env python3
import json,sys
def send(value): print(json.dumps(value),flush=True)
for line in sys.stdin:
 v=json.loads(line); method=v.get('method')
 if method=='initialize': send({'id':v['id'],'result':{}})
 elif method=='thread/start': send({'id':v['id'],'result':{'thread':{'id':'edit-fork-source'}}})
 elif method=='thread/resume':
  assert v['params']['threadId']=='edit-fork-source'
  send({'id':v['id'],'result':{'thread':{'id':'edit-fork-source','turns':[{'id':'tool-turn','status':'completed'}]}}})
 elif method=='thread/revert':
  assert v['params']['threadId']=='edit-fork-source'
  assert v['params']['beforeTurnId']=='tool-turn'
  send({'id':v['id'],'result':{}})
  break
 elif method=='turn/start':
  send({'id':v['id'],'result':{'turn':{'id':'tool-turn'}}})
  send({'method':'item/started','params':{'item':{'id':'tool','type':'commandExecution','command':'printf fixture','status':'inProgress'}}})
  send({'method':'item/completed','params':{'item':{'id':'tool','type':'commandExecution','command':'printf fixture','aggregatedOutput':'fixture','exitCode':0,'status':'completed'}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'Tool finished'}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
  break
 elif method=='thread/fork':
  assert v['params']['threadId']=='edit-fork-source'
  send({'id':v['id'],'result':{'thread':{'id':'edit-fork-child'}}})
  break
 elif 'id' in v: send({'id':v['id'],'result':{}})
"#,
    );
    let store = Store::open_monocode(&fixture.0.join("app.db")).unwrap();
    let summary = store.create("codex", fixture.0.to_str().unwrap()).unwrap();
    let id = summary.id;
    let db = Arc::new(Mutex::new(store));
    let (tx, rx) = async_channel::bounded(64);
    let (_controls, control_rx) = std::sync::mpsc::channel();
    let worker_db = db.clone();
    let worker_binary = binary.clone();
    let worker = std::thread::spawn(move || {
        run_turn_using(
            TurnInput {
                summary,
                prompt: "Run the fixture tool".into(),
                settings: Settings::default(),
            },
            control_rx,
            worker_db,
            Arc::new(AtomicBool::new(false)),
            tx,
            |_| Some(worker_binary),
        )
    });
    let mut visible = Vec::new();
    let mut final_update = None;
    let mut before_settlement = Vec::new();
    while let Ok(update) = rx.recv_blocking() {
        if update.finished {
            before_settlement = visible.clone();
        }
        if !update.rows.is_empty() {
            assert!(update.start <= visible.len());
            visible.truncate(update.start);
            visible.extend(update.rows.clone());
        }
        if update.finished {
            final_update = Some(update);
            break;
        }
    }
    worker.join().unwrap();
    assert_eq!(final_update.unwrap().status, "Ready");
    let store = locked(&db).unwrap();
    let saved = store.load(id).unwrap().rows;
    assert_ne!(
        before_settlement, saved,
        "the fixture must exercise the live/saved projection difference"
    );
    assert_eq!(
        visible, saved,
        "completion must reconcile the live tool projection"
    );
    assert!(visible.iter().any(|row| row.role == "tool"));
    let edit = store
        .prepare_edit_last_turn(id, &visible, Some("tool-turn"))
        .unwrap();
    assert_eq!(edit.prompt, "Run the fixture tool");
    store.validate_edit_last_turn(id, &edit).unwrap();

    let mut settings = store.agent_settings(id).unwrap().unwrap();
    settings
        .model_settings
        .extend((0..16).map(|i| (format!("control-{i}"), i.to_string())));
    store.save_agent_settings(id, &settings).unwrap();
    // Repeated deserialization randomizes HashMap order in the actual GPUI
    // feature graph, which enables serde_json/preserve_order.
    for _ in 0..8 {
        let snapshot = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
        let child = store
            .finish_session_fork(&snapshot, ForkTarget::Portable)
            .unwrap();
        assert_eq!(store.load(child.id).unwrap().rows, saved);
    }
    let snapshot = store.prepare_session_fork(id, ForkBoundary::Whole).unwrap();
    let source = store
        .sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.id == id)
        .unwrap();
    let request = Request {
        kind: Kind::Codex,
        binary: binary.clone(),
        cwd: fixture.0.clone(),
        prompt: String::new(),
        provider_id: source.provider_id,
        model: settings.model.clone(),
        settings: settings.clone(),
    };
    drop(store);
    let binding = provider::fork_session(request).unwrap();
    let store = locked(&db).unwrap();
    let child = store
        .finish_session_fork(&snapshot, ForkTarget::Native(binding))
        .unwrap();
    assert_eq!(child.provider_id.as_deref(), Some("edit-fork-child"));
    assert_eq!(
        store.load(id).unwrap().rows,
        saved,
        "forking preserves the source"
    );
    assert_eq!(store.load(child.id).unwrap().rows, saved);
    drop(store);
    let binding = provider::rewind_last_turn(
        Request {
            kind: Kind::Codex,
            binary,
            cwd: fixture.0.clone(),
            prompt: String::new(),
            provider_id: Some("edit-fork-source".into()),
            model: settings.model.clone(),
            settings,
        },
        Some("tool-turn"),
    )
    .unwrap();
    let mut store = locked(&db).unwrap();
    store.finish_edit_last_turn(id, &edit, &binding).unwrap();
    assert!(store.load(id).unwrap().rows.is_empty());
    assert_eq!(
        store.load(child.id).unwrap().rows,
        saved,
        "rewind must leave the independent fork intact"
    );
}

fn two_chats_during_import(fixture: &Fixture, binary: PathBuf, kind: Kind, live: bool) {
    let store = Store::open_monocode(&fixture.0.join("app.db")).unwrap();
    let mut summary = store
        .create(kind.id(), fixture.0.to_str().unwrap())
        .unwrap();
    let session = summary.id;
    let store = Arc::new(Mutex::new(store));
    let (entered, locked_rx) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let import = std::thread::spawn(move || {
        monocode_core::usage_import::with_accounting_lock(&AtomicBool::new(false), || {
            entered.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(300));
        });
    });
    locked_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let mut workers = Vec::new();
    let mut native_id = None;
    for number in 1..=2 {
        let prompt = if number == 1 {
            "Reply exactly CHAT_SMOKE_ONE. Do not use tools."
        } else {
            "What exact marker did I ask you to reply with in my previous message? Reply with that marker followed by CHAT_SMOKE_TWO. Do not use tools."
        };
        let (tx, rx) = async_channel::bounded(64);
        let (controls, control_rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_store = store.clone();
        let worker_summary = summary.clone();
        let cli = binary.clone();
        let worker_cancel = cancel.clone();
        workers.push(std::thread::spawn(move || {
            run_turn_using(
                TurnInput {
                    summary: worker_summary,
                    prompt: prompt.into(),
                    settings: Settings {
                        model: live.then(|| "google-antigravity/gemini-3.8-flash".into()),
                        text_only: !live,
                        turn_model: Some(TurnInfo {
                            provider: kind.id().into(),
                            model: "Chat smoke".into(),
                            started_at: Some(monocode_core::time::now_ms()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                },
                control_rx,
                worker_store,
                worker_cancel,
                tx,
                |_| Some(cli),
            );
        }));
        let deadline = std::time::Instant::now() + Duration::from_secs(if live { 150 } else { 5 });
        loop {
            if std::time::Instant::now() >= deadline {
                cancel.store(true, Ordering::Relaxed);
                panic!("Chat {number} did not settle while usage import held its lock");
            }
            match rx.try_recv() {
                Ok(update) if update.finished => {
                    assert_eq!(update.status, "Ready");
                    if number == 1 {
                        native_id = update.provider_id.clone();
                    }
                    assert!(native_id.is_some());
                    assert_eq!(update.provider_id, native_id, "resume must retain context");
                    break;
                }
                Ok(_) | Err(async_channel::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("Chat {number} closed without a final update: {error}"),
            }
        }
        drop(controls);
        assert!(
            !workers.last().unwrap().is_finished(),
            "accounting waits, not chat"
        );
        let db = locked(&store).unwrap();
        let rows = db.load(session).unwrap().rows;
        let answers = rows
            .iter()
            .filter(|row| row.role == "assistant")
            .map(|row| row.text.as_str())
            .collect::<String>();
        assert!(answers.contains("CHAT_SMOKE_ONE"));
        if number == 2 {
            assert!(answers.contains("CHAT_SMOKE_TWO"));
        }
        let settings = db.agent_settings(session).unwrap().unwrap();
        assert!(
            settings
                .turns
                .values()
                .filter(|info| info.completed_at.is_some() && info.metrics.is_some())
                .count()
                >= number
        );
        summary = db
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == session)
            .unwrap();
        assert_eq!(summary.provider_id, native_id);
    }
    drop(release);
    import.join().unwrap();
    for worker in workers {
        worker.join().unwrap();
    }
    let ledger = Ledger::open(fixture.0.join("usage-history.sqlite")).unwrap();
    assert_eq!(
        ledger.query(&UsageFilter::new()).unwrap().receipt_count,
        2,
        "accounting still completes exactly once"
    );
}

#[test]
fn consecutive_chats_settle_before_usage_import_releases_its_lock() {
    let fixture = Fixture::new();
    let binary = fixture.0.join("mock-codex");
    executable(
        &binary,
        r#"#!/usr/bin/env python3
import json,sys
def send(value): print(json.dumps(value), flush=True)
for line in sys.stdin:
 v=json.loads(line); method=v.get('method')
 if method=='initialize': send({'id':v['id'],'result':{}})
 elif method in ('thread/start','thread/resume'): send({'id':v['id'],'result':{'thread':{'id':'chat-smoke'}}})
 elif method=='turn/start':
  send({'id':v['id'],'result':{'turn':{'id': 'two' if 'CHAT_SMOKE_TWO' in str(v['params']['input']) else 'one'}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'CHAT_SMOKE_ONE CHAT_SMOKE_TWO'}})
  send({'method':'thread/tokenUsage/updated','params':{'tokenUsage':{'last':{'inputTokens':20,'outputTokens':5},'total':{'totalTokens':25}}}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
  break
"#,
    );
    two_chats_during_import(&fixture, binary, Kind::Codex, false);
}

#[test]
#[ignore = "Sends two real OMP Antigravity Gemini Flash requests in a temporary project"]
fn live_omp_chats_settle_during_import_and_resume_the_same_session() {
    let fixture = Fixture::new();
    let omp = provider::resolve(Kind::Omp).expect("OMP is installed");
    let binary = fixture.0.join("isolated-omp");
    let quote = |path: &Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
    executable(
        &binary,
        &format!(
            "#!/bin/sh\nexec {} --session-dir {} --no-extensions --no-rules --no-skills --no-title --no-tools --no-lsp --no-pty \"$@\"\n",
            quote(&omp),
            quote(&fixture.0.join("sessions"))
        ),
    );
    two_chats_during_import(&fixture, binary, Kind::Omp, true);
}
