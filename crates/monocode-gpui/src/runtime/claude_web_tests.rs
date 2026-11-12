//! The normal conversation worker must retain website bindings and carry
//! context without promising CLI tools to a web-only chat.
use super::*;
use monocode_core::{accounts::Profile, agent::Handoff, provider::claude_web};
use std::{path::PathBuf, time::Instant};

// Each fixture replaces the application's single Claude Web host bridge.
static WEB_HOST: Mutex<()> = Mutex::new(());

#[test]
fn web_threads_reuse_context_and_account_handoffs_keep_the_local_conversation() {
    let _host = WEB_HOST.lock().unwrap_or_else(|error| error.into_inner());
    let root = std::env::temp_dir().join(format!(
        "monocode-web-context-{}",
        monocode_core::mono::new_id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let instruction = root.join("project-instructions.md");
    std::fs::write(&instruction, "WEB_CONTEXT_SENTINEL").unwrap();
    let mut policy = monocode_core::diagnostics::Policy::default();
    policy
        .instruction_files
        .insert("*".into(), vec![instruction]);
    monocode_core::diagnostics::save_policy(&root, &root, &policy).unwrap();
    let store = Store::open_monocode(&root.join("app.db")).unwrap();
    let mut book = monocode_core::accounts::Book::default();
    for (id, label) in [
        ("account-c4f11eac-dbb4-419f-8ba9-463eb2abeb1e", "Personal"),
        ("account-728d13ec-d696-434e-b992-f77049b7ed7d", "Work"),
    ] {
        book.accounts.push(monocode_core::accounts::Account {
            id: id.into(),
            label: label.into(),
            provider: "claude-web".into(),
        });
    }
    store.save_provider_accounts(&book).unwrap();
    let initial = store.create("claude-web", root.to_str().unwrap()).unwrap();
    let id = initial.id;
    let db = Arc::new(Mutex::new(store));
    let calls = claude_web::connect();
    let mut carried = None;
    let mut previous_binding = None;
    for turn in 0..3 {
        let account = if turn == 2 {
            "account-728d13ec-d696-434e-b992-f77049b7ed7d"
        } else {
            "account-c4f11eac-dbb4-419f-8ba9-463eb2abeb1e"
        };
        if turn == 2 {
            let store = locked(&db).unwrap();
            carried = Some(Handoff {
                from: "claude-web".into(),
                brief: monocode_core::response::handoff(&store.load(id).unwrap().rows),
            });
            store.reset_provider_id(id).unwrap();
        }
        let summary = locked(&db)
            .unwrap()
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        let prompt = format!("User question {}", turn + 1);
        let expected_prompt = prompt.clone();
        let settings = Settings {
            account: Profile::new(account, &root),
            handoff: carried.take(),
            ..Default::default()
        };
        let (tx, rx) = async_channel::bounded(128);
        let (_controls, controls) = std::sync::mpsc::channel();
        let worker_db = db.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker = std::thread::spawn(move || {
            run_turn_using(
                TurnInput {
                    summary,
                    prompt,
                    settings,
                },
                controls,
                worker_db,
                worker_cancel,
                tx,
                |_| Some(PathBuf::from("/not-a-cli")),
            );
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let call = loop {
            if let Ok(call) = calls.try_recv() {
                break call;
            }
            if worker.is_finished() || Instant::now() >= deadline {
                cancel.store(true, Ordering::Release);
                worker.join().unwrap();
                let mut statuses = Vec::new();
                while let Ok(update) = rx.try_recv() {
                    statuses.push(update.status);
                }
                panic!("The conversation worker never reached the website host: {statuses:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(call.request.settings.account.id, account);
        assert!(call.request.prompt.contains(&expected_prompt));
        assert_eq!(
            call.request.prompt.contains("WEB_CONTEXT_SENTINEL"),
            turn != 1
        );
        for unsupported in [
            "<monocode_automation>",
            "<monocode_tasks>",
            "visual check",
            "visual show",
        ] {
            assert!(!call.request.prompt.contains(unsupported), "{unsupported}");
        }
        assert!(
            !call
                .request
                .settings
                .environment
                .keys()
                .any(|key| key.starts_with("MONOCODE_VISUAL") || key.starts_with("MONOCODE_TASK"))
        );
        if turn == 1 {
            assert_eq!(call.request.provider_id, previous_binding);
        } else {
            assert!(call.request.provider_id.is_none());
        }
        if turn == 2 {
            assert!(call.request.prompt.contains("User question 1"));
            assert!(call.request.prompt.contains("Web answer 2"));
        }
        let binding = claude_web::binding(
            account,
            if turn == 2 {
                "https://claude.ai/chat/8b76a9e4-49dd-467d-ae9b-084a73164ef8"
            } else {
                "https://claude.ai/chat/5fe39414-5df1-4f2d-badb-171c24378cc0"
            },
        )
        .unwrap();
        call.events
            .send(Ok(vec![
                Event::SessionId(binding.clone()),
                Event::Ready,
                Event::BeginAssistant,
                Event::Text(format!("Web answer {}", turn + 1)),
                Event::Done,
            ]))
            .unwrap();
        drop(call);
        let mut finished = false;
        while let Ok(update) = rx.recv_blocking() {
            if update.finished {
                assert_eq!(update.status, "Ready");
                finished = true;
            }
        }
        worker.join().unwrap();
        assert!(finished);
        previous_binding = Some(binding);
    }
    let store = locked(&db).unwrap();
    let saved = store.load(id).unwrap();
    assert_eq!(
        saved.rows.iter().filter(|row| row.role == "user").count(),
        3
    );
    assert!(
        saved
            .rows
            .iter()
            .any(|row| row.text.contains("Web answer 3"))
    );
}

#[test]
fn web_research_activity_and_model_updates_preserve_the_complete_long_answer() {
    use monocode_core::tool::{ToolCall, ToolState};

    let _host = WEB_HOST.lock().unwrap_or_else(|error| error.into_inner());
    let root = std::env::temp_dir().join(format!(
        "monocode-web-research-{}",
        monocode_core::mono::new_id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let store = Store::open_monocode(&root.join("app.db")).unwrap();
    let summary = store.create("claude-web", root.to_str().unwrap()).unwrap();
    let id = summary.id;
    let db = Arc::new(Mutex::new(store));
    let calls = claude_web::connect();
    let (tx, rx) = async_channel::bounded(128);
    let (_controls, controls) = std::sync::mpsc::channel();
    let worker_db = db.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let worker = std::thread::spawn(move || {
        run_turn_using(
            TurnInput {
                summary,
                prompt: "Research this topic and return a detailed report".into(),
                settings: Settings::default(),
            },
            controls,
            worker_db,
            worker_cancel,
            tx,
            |_| Some(PathBuf::from("/not-a-cli")),
        );
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let call = loop {
        if let Ok(call) = calls.try_recv() {
            break call;
        }
        if worker.is_finished() || Instant::now() >= deadline {
            cancel.store(true, Ordering::Release);
            worker.join().unwrap();
            panic!("The research turn did not reach the Claude Web host");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let binding = claude_web::binding(
        &call.request.settings.account.id,
        "https://claude.ai/chat/6000c2ae-67e8-4977-9f13-7569cb1623d4",
    )
    .unwrap();
    let reasoning = "I will compare the published sources before writing the report.";
    let mut search = ToolCall::new("claude-web-research-search", "Web search");
    search.output = "Searching three published sources".into();
    call.events
        .send(Ok(vec![
            Event::SessionId(binding),
            Event::Ready,
            Event::Model("Observed research model".into()),
            Event::Reasoning(reasoning.into()),
            Event::Tool(search.clone()),
        ]))
        .unwrap();
    search.state = ToolState::Completed;
    search.output = "Compared three published sources".into();
    call.events
        .send(Ok(vec![Event::Tool(search.clone())]))
        .unwrap();
    let answer = format!(
        "# Research report\n\n{}\n## Conclusion\n\nFINAL_ANSWER_SENTINEL\n",
        "### Findings\n\nDetailed findings — café, 日本語, and citations [1].\n\n- First observation\n- Second observation\n\n```rust\nlet complete = true;\n```\n\n".repeat(64)
    );
    // Claude Web emits its settled DOM answer as one complete Text event.
    // A late tool refresh and model metadata must not redirect or erase it.
    call.events
        .send(Ok(vec![
            Event::BeginAssistant,
            Event::Text(answer.clone()),
            Event::Tool(search),
            Event::Model("Observed final model".into()),
            Event::Done,
        ]))
        .unwrap();
    drop(call);
    let mut live = Vec::new();
    let mut model = None;
    let mut finished = false;
    while let Ok(update) = rx.recv_blocking() {
        assert!(update.start <= live.len());
        live.truncate(update.start);
        live.extend(update.rows);
        if update.model.is_some() {
            model = update.model;
        }
        if update.finished {
            assert_eq!(update.status, "Ready");
            finished = true;
        }
    }
    worker.join().unwrap();
    assert!(finished);
    assert_eq!(model.as_deref(), Some("Observed final model"));
    let saved = locked(&db).unwrap().load(id).unwrap();
    assert_eq!(live, saved.rows, "live patches and reloaded history agree");
    assert_eq!(
        saved
            .rows
            .iter()
            .filter(|row| row.role == "assistant")
            .map(|row| row.text.as_str())
            .collect::<String>(),
        answer
    );
    assert!(
        saved
            .rows
            .iter()
            .filter(|row| row.role == "assistant")
            .count()
            > 4
    );
    assert_eq!(
        saved
            .rows
            .iter()
            .filter(|row| row.role == "reasoning")
            .map(|row| row.text.as_str())
            .collect::<String>(),
        reasoning
    );
    let tools = saved
        .rows
        .iter()
        .filter(|row| row.role == "tool")
        .collect::<Vec<_>>();
    assert_eq!(tools.len(), 1, "tool completion updates its existing row");
    let tool: ToolCall = serde_json::from_str(&tools[0].text).unwrap();
    assert_eq!(tool.state, ToolState::Completed);
    assert_eq!(tool.output, "Compared three published sources");
    let turn = saved.rows.iter().rposition(Row::is_prompt).unwrap() + 1;
    assert!(
        locked(&db)
            .unwrap()
            .agent_settings(id)
            .unwrap()
            .unwrap()
            .turns[&turn]
            .first_token_ms
            .is_some()
    );
}

#[test]
fn web_handoff_survives_failed_send_and_is_consumed_only_after_acceptance() {
    let _host = WEB_HOST.lock().unwrap_or_else(|error| error.into_inner());
    let mut store = Store::open_monocode(std::path::Path::new(":memory:")).unwrap();
    let source = store.create("claude-web", "/tmp").unwrap();
    let id = source.id;
    let file =
        std::env::temp_dir().join(format!("web-carry-{}.txt", monocode_core::mono::new_id()));
    std::fs::write(&file, "EARLIER_ATTACHMENT_BYTES").unwrap();
    struct RemoveFile(PathBuf);
    impl Drop for RemoveFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _file_cleanup = RemoveFile(file.clone());
    let mut prior = Transcript::default();
    prior.begin("user");
    prior.append("Read the attached file");
    prior.attach_files(std::slice::from_ref(&file));
    prior.begin("assistant");
    prior.append("I read it");
    store.write_rows(id, 0, &prior.rows).unwrap();
    let db = Arc::new(Mutex::new(store));
    let calls = claude_web::connect();
    for accepted in [false, true] {
        let summary = locked(&db)
            .unwrap()
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        let settings = if accepted {
            locked(&db).unwrap().agent_settings(id).unwrap().unwrap()
        } else {
            Settings {
                handoff: Some(Handoff {
                    from: "claude-web".into(),
                    brief: "CARRY_THIS_CONTEXT".into(),
                }),
                ..Default::default()
            }
        };
        let (tx, rx) = async_channel::bounded(128);
        let (_controls, controls) = std::sync::mpsc::channel();
        let worker_db = db.clone();
        let worker = std::thread::spawn(move || {
            run_turn_using(
                TurnInput {
                    summary,
                    prompt: "Continue".into(),
                    settings,
                },
                controls,
                worker_db,
                Arc::new(AtomicBool::new(false)),
                tx,
                |_| Some(PathBuf::from("/not-a-cli")),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let call = loop {
            if let Ok(call) = calls.try_recv() {
                break call;
            }
            assert!(
                Instant::now() < deadline && !worker.is_finished(),
                "worker did not reach web host"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(call.request.prompt.contains("CARRY_THIS_CONTEXT"));
        assert_eq!(call.uploads.len(), 1);
        assert_eq!(
            call.uploads[0]["name"].as_str(),
            file.file_name().unwrap().to_str()
        );
        assert!(call.request.settings.attachments.contains(&file));
        if accepted {
            let binding = claude_web::binding(
                "default",
                "https://claude.ai/chat/6000c2ae-67e8-4977-9f13-7569cb1623d4",
            )
            .unwrap();
            call.events
                .send(Ok(vec![
                    Event::SessionId(binding),
                    Event::Ready,
                    Event::BeginAssistant,
                    Event::Text("Continued".into()),
                    Event::Done,
                ]))
                .unwrap();
        } else {
            call.events
                .send(Err("Draft was not submitted".into()))
                .unwrap();
        }
        drop(call);
        while rx.recv_blocking().is_ok() {}
        worker.join().unwrap();
        assert_eq!(
            locked(&db)
                .unwrap()
                .agent_settings(id)
                .unwrap()
                .unwrap()
                .handoff
                .is_none(),
            accepted
        );
    }
}
