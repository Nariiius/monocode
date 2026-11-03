use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn portable_context_survives_a_failed_start_and_is_not_replayed_after_acceptance() {
    let dir = std::env::temp_dir().join(format!(
        "monocode-fork-retry-{}",
        monocode_core::mono::new_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("provider");
    std::fs::write(dir.join("fail-once"), "1").unwrap();
    std::fs::write(
        &binary,
        r#"#!/usr/bin/env python3
import json, sys, pathlib
root = pathlib.Path(__file__).parent
def send(value): print(json.dumps(value), flush=True)
for line in sys.stdin:
    value = json.loads(line)
    method = value.get('method')
    if method == 'initialize': send({'id': value['id'], 'result': {}})
    elif method in ('thread/start', 'thread/resume'):
        send({'id': value['id'], 'result': {'thread': {'id': 'independent-child'}}})
    elif method == 'turn/start':
        with (root / 'requests.jsonl').open('a') as f: f.write(json.dumps(value) + '\n')
        if (root / 'fail-once').exists():
            (root / 'fail-once').unlink()
            send({'id':value['id'], 'error':{'message':'Temporary start failure'}})
        else:
            send({'id':value['id'], 'result':{'turn':{'id':'accepted-turn'}}})
            send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'Answer'}})
            send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
        break
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = Store::open_monocode(&dir.join("sessions.db")).unwrap();
    let summary = store.create("codex", dir.to_str().unwrap()).unwrap();
    let session = summary.id;
    store
        .save_agent_settings(
            session,
            &Settings {
                text_only: true,
                fork_context: Some("Historical copied context".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let db = Arc::new(Mutex::new(store));
    for attempt in 0..3 {
        let (summary, settings) = {
            let store = locked(&db).unwrap();
            (
                store
                    .sessions()
                    .unwrap()
                    .into_iter()
                    .find(|s| s.id == session)
                    .unwrap(),
                store.agent_settings(session).unwrap().unwrap(),
            )
        };
        assert_eq!(settings.fork_context.is_some(), attempt < 2);
        if attempt > 0 {
            assert_eq!(summary.provider_id.as_deref(), Some("independent-child"));
        }
        let (updates, receive) = async_channel::bounded(64);
        let (_controls, control_rx) = std::sync::mpsc::channel();
        let worker_db = db.clone();
        let worker_binary = binary.clone();
        let worker = std::thread::spawn(move || {
            run_turn_using(
                TurnInput {
                    summary,
                    settings,
                    prompt: format!("Request {attempt}"),
                },
                control_rx,
                worker_db,
                Arc::new(AtomicBool::new(false)),
                updates,
                |_| Some(worker_binary),
            )
        });
        let status = loop {
            let update = receive.recv_blocking().unwrap();
            if update.finished {
                break update.status;
            }
        };
        worker.join().unwrap();
        if attempt == 0 {
            assert!(status.contains("Temporary start failure"), "{status}");
        } else {
            assert_eq!(status, "Ready");
        }
    }
    let requests = std::fs::read_to_string(dir.join("requests.jsonl")).unwrap();
    let requests: Vec<serde_json::Value> = requests
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(requests.len(), 3);
    for (attempt, request) in requests.iter().enumerate() {
        let text = request["params"]["input"][0]["text"].as_str().unwrap();
        assert_eq!(
            text.matches("Historical copied context").count(),
            usize::from(attempt < 2)
        );
    }
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
