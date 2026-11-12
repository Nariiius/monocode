//! Opt-in real Room-tool check using the user's requested inexpensive models.
//! No personal Monocode database is opened and no project files are changed.
use monocode_core::{
    agent::{AccessMode, Settings},
    provider::{self, Event, Kind, Request},
    room,
    store::Store,
    transcript::Row,
};
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

fn main() -> Result<(), String> {
    if std::env::args().nth(1).as_deref() == Some("room-mcp") {
        return room::bridge::mcp_stdio();
    }
    let side_only = std::env::args().nth(1).as_deref() == Some("--side");
    if !side_only && std::env::args().nth(1).as_deref() != Some("--live") {
        return Err(
            "Usage: room_smoke --live (uses Codex gpt-6-luna low and OMP openrouter/free)".into(),
        );
    }
    provider::configure_idle_agents(0);
    let project = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store = Store::open_monocode(std::path::Path::new(":memory:"))?;
    let session = store.create(
        "codex",
        project.path().to_str().ok_or("Invalid test directory")?,
    )?;
    let mut settings = Settings {
        model: Some("gpt-6-luna".into()),
        effort: Some("low".into()),
        access: AccessMode::ReadOnly,
        ..Default::default()
    };
    let state = store.add_room_actor(
        &session,
        settings.clone(),
        "omp",
        "Free Models Router",
        Settings {
            model: Some("openrouter/free".into()),
            effort: Some("low".into()),
            ..Default::default()
        },
    )?;
    let reviewer = state.recipient.clone();
    let rows = vec![Row {
        role: "user".into(),
        text: "Remember the test word plum.".into(),
        first: true,
        sent_at: None,
    }];
    let context = state.context("primary", &rows, true)?;
    if side_only {
        let request = room::side_request(
            state.actor(&reviewer)?,
            project.path(),
            format!(
                "{}\nReply with the test word only. Do not use tools.",
                state.side_context(&reviewer, &rows)?
            ),
        )?;
        return provider::run(request, Arc::new(AtomicBool::new(false)), |events| {
            for event in events {
                match event {
                    Event::Text(text) => print!("{text}"),
                    Event::Tool(tool) if tool.is_compaction() => {}
                    Event::Tool(tool) => {
                        return Err(format!("Side runtime attempted tool: {}", tool.name))
                    }
                    Event::Approval(_) | Event::Question(_) => {
                        return Err("Side runtime requested input".into())
                    }
                    _ => {}
                }
            }
            Ok(())
        });
    }
    let (server, calls) = room::bridge::Server::start()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    settings.environment =
        server.environment("primary", exe.to_str().ok_or("Invalid test executable")?);
    let db = Arc::new(Mutex::new(store));
    let shared = db.clone();
    let cwd = project.path().to_owned();
    let session_id = session.id;
    let worker = std::thread::spawn(move || {
        while let Ok(call) = calls.recv() {
            let result = (|| {
                if call.actor != "primary" {
                    return Err("Wrong room actor".to_string());
                }
                match call.action.as_str() {
                    "agents" => Ok(
                        json!({"agents":[{"id":"primary","provider":"codex","model":"gpt-6-luna","working":true},{"id":reviewer,"name":"Free Models Router","provider":"omp","model":"openrouter/free","canAnswer":true}]}),
                    ),
                    "ask" => {
                        let question = call.input["question"].as_str().ok_or("Missing question")?;
                        let target = call.input["agent"].as_str().ok_or("Missing agent")?;
                        let (state, exchange) = shared.lock().unwrap().begin_room_exchange(
                            session_id,
                            room::ExchangeInput {
                                id: &call.id,
                                from: Some("primary"),
                                to: target,
                                question,
                                kind: "ask",
                                anchor: rows.len(),
                            },
                        )?;
                        let actor = state.actor(&exchange.to)?;
                        let context = state.side_context(&actor.id, &rows)?;
                        let request=room::side_request(actor,&cwd,format!("{context}\n\nQuestion from another agent:\n{question}\nAnswer directly without tools."))?;
                        let mut answer = String::new();
                        provider::run(request, Arc::new(AtomicBool::new(false)), |events| {
                            for event in events {
                                match event {
                                    Event::Text(text) => answer.push_str(&text),
                                    Event::Tool(tool) if tool.is_compaction() => {}
                                    Event::Tool(tool) => {
                                        return Err(format!(
                                            "Side runtime attempted tool: {}",
                                            tool.name
                                        ))
                                    }
                                    Event::Approval(_) | Event::Question(_) => {
                                        return Err("Side runtime requested input".into())
                                    }
                                    _ => {}
                                }
                            }
                            Ok(())
                        })?;
                        shared.lock().unwrap().room_answer(
                            session_id,
                            &call.id,
                            exchange.epoch,
                            &answer,
                            "completed",
                        )?;
                        Ok(json!({"outcome":"completed","answer":answer}))
                    }
                    _ => Err("Use room_agents then room_ask for this check".into()),
                }
            })();
            if let Err(error) = &result {
                eprintln!("Room action {} failed: {error}", call.action);
            }
            let _ = call.reply.send(result);
        }
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let deadline = cancel.clone();
    let completed = Arc::new(AtomicBool::new(false));
    let finished = completed.clone();
    let watchdog = std::thread::spawn(move || {
        for _ in 0..1800 {
            if finished.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        deadline.store(true, Ordering::Relaxed);
    });
    let mut answer = String::new();
    let result=provider::run(Request {
        kind:Kind::Codex,binary:provider::resolve(Kind::Codex).ok_or("Codex unavailable")?,cwd:project.path().into(),provider_id:None,model:settings.model.clone(),settings,
        prompt:format!("{context}\n\nUse room_agents to find the OMP participant, then actually call room_ask to ask it what test word the user asked to remember. Do not inspect or change local files. Reply exactly ROOM_NATIVE_OK followed by its answer."),
    },cancel,|events| {for event in events {if let Event::Text(text)=event {answer.push_str(&text);}} Ok(())});
    completed.store(true, Ordering::Relaxed);
    drop(server);
    worker.join().map_err(|_| "Room service failed")?;
    watchdog.join().map_err(|_| "Room deadline failed")?;
    result?;
    let store = db.lock().unwrap();
    let state = store.room(session.id)?.ok_or("Room was not saved")?;
    if state.exchanges.len() != 1
        || state.exchanges[0].status != "completed"
        || !state.exchanges[0].answer.to_lowercase().contains("plum")
        || !answer.contains("ROOM_NATIVE_OK")
        || !answer.to_lowercase().contains("plum")
    {
        return Err(format!("Room tool round trip did not complete: {answer}"));
    }
    println!("PASS: Codex gpt-6-luna low called room_ask; OMP openrouter/free answered; Codex integrated the real reply.");
    Ok(())
}
