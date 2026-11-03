//! Explicit real-provider smoke: two isolated OMP/Antigravity goal turns.
//! Uses existing CLI authentication, sends inference, and never opens app data.
use monocode_core::{
    agent::Settings,
    goal::{self, Binding, Goal, Status},
    provider::{self, Event, Kind, Request},
    store::Store,
};
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

struct Shutdown;
impl Drop for Shutdown {
    fn drop(&mut self) {
        monocode_core::process::shutdown_all();
    }
}

fn main() -> Result<(), String> {
    if std::env::args().nth(1).as_deref() != Some("--live-omp-goal") {
        return Err("Opt in with --live-omp-goal; this sends two real Antigravity Gemini Flash requests in a temporary project".into());
    }
    let directory = tempfile::Builder::new()
        .prefix("monocode-priority-smoke-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let _shutdown = Shutdown;
    let cli = provider::resolve(Kind::Omp).ok_or("OMP is not installed")?;
    let sessions = directory.path().join("provider-sessions");
    let wrapper = directory.path().join("isolated-omp");
    let quote = |path: &std::path::Path| {
        shlex::try_quote(path.to_str().unwrap())
            .unwrap()
            .into_owned()
    };
    let body = format!("#!/bin/sh\nexec {} --session-dir {} --no-extensions --no-rules --no-skills --no-title --no-lsp --no-pty --tools bash --approval-mode yolo \"$@\"\n", quote(&cli), quote(&sessions));
    std::fs::File::create(&wrapper)
        .map_err(|e| e.to_string())?
        .write_all(body.as_bytes())
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let store = Store::open_monocode(&directory.path().join("app.db"))?;
    let session = store.create("omp", directory.path().to_str().unwrap())?;
    let model = "google-antigravity/gemini-3.8-flash";
    let mut goal = Goal::create("Verify two independent arithmetic assertions in this temporary directory. Do not read any user files or modify any configuration.", Binding {
        provider: "omp".into(), account: "default".into(), cwd: directory.path().to_string_lossy().into_owned(), provider_id: None,
    })?;
    goal::save(&store, session.id, &goal)?;
    let mut binding = None;
    for turn in 1..=2 {
        let marker = if turn == 1 {
            "SMOKE_STEP_ONE"
        } else {
            "SMOKE_STEP_TWO"
        };
        let command = if turn == 1 {
            "/usr/bin/python3 -c 'assert 2+2 == 4; print(\"SMOKE_STEP_ONE\")'"
        } else {
            "/usr/bin/python3 -c 'assert 3*3 == 9; print(\"SMOKE_STEP_TWO\")'"
        };
        let status = if turn == 1 { "continue" } else { "complete" };
        let prompt = format!("{}\nFor this turn only, execute exactly this bash command: {command}. Do not run any other tools or commands. Then emit the required report with status {status:?}, goal ID {:?}, and the observed command output as evidence. This is turn {turn} of a two-turn transport/continuation check; do not combine both turns. Keep the response concise.\n", goal.prompt(), goal.id);
        let cancel = Arc::new(AtomicBool::new(false));
        let timeout_cancel = cancel.clone();
        let (finished, timeout) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if timeout.recv_timeout(Duration::from_secs(150)).is_err() {
                timeout_cancel.store(true, Ordering::Relaxed);
            }
        });
        let mut answer = String::new();
        let mut done = 0;
        let mut completed_tool = false;
        let result = provider::run(
            Request {
                kind: Kind::Omp,
                binary: PathBuf::from(&wrapper),
                cwd: directory.path().into(),
                prompt,
                provider_id: binding.clone(),
                model: Some(model.into()),
                settings: Settings {
                    local_goal_id: Some(goal.id.clone()),
                    ..Default::default()
                },
            },
            cancel,
            |events| {
                for event in events {
                    match event {
                        Event::Text(delta) => answer.push_str(&delta),
                        Event::SessionId(id) => {
                            if binding.as_ref().is_some_and(|expected| expected != &id) {
                                return Err("The provider changed the test session identity".into());
                            }
                            binding = Some(id);
                        }
                        Event::Tool(tool)
                            if tool.state == monocode_core::tool::ToolState::Completed
                                && tool.name == "bash"
                                && tool.output.contains(marker) =>
                        {
                            completed_tool = true
                        }
                        Event::Done => done += 1,
                        _ => {}
                    }
                }
                Ok(())
            },
        );
        let _ = finished.send(());
        result?;
        if done != 1 || binding.is_none() || !completed_tool {
            return Err(format!("Turn {turn}: incomplete transport, missing real tool verification, or ambiguous completion"));
        }
        goal.binding.provider_id = binding.clone();
        goal.settled(&answer, true);
        let expected = if turn == 1 {
            Status::Running
        } else {
            Status::Completed
        };
        if goal.status != expected {
            return Err(format!(
                "Turn {turn}: goal report did not satisfy the verified progress contract: {:?}",
                goal.status
            ));
        }
        goal::save(&store, session.id, &goal)?;
        goal = goal::load(&store, session.id)?.ok_or("Progress did not persist")?;
        println!("Turn {turn}: actual command completed, exact session retained, progress persisted, status={:?}", goal.status);
        if turn == 1 {
            goal.pause("Isolated pause/resume verification");
            goal::save(&store, session.id, &goal)?;
            goal = goal::load(&store, session.id)?.ok_or("Paused progress did not persist")?;
            let current = goal.binding.clone();
            goal.resume(&current)?;
            goal::save(&store, session.id, &goal)?;
        }
    }
    println!("LIVE GOAL SMOKE PASSED: two Antigravity Gemini Flash turns; pause/resume; independent command evidence; no main-app data accessed");
    Ok(())
}
