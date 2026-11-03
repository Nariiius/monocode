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
