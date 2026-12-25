use super::*;
use crate::agent::AccessMode;
use std::path::Path;

fn stores() -> [Store; 2] {
    [
        Store::open(Path::new(":memory:")).unwrap(),
        Store::open_monocode(Path::new(":memory:")).unwrap(),
    ]
}
fn settings(model: &str) -> Settings {
    Settings {
        model: Some(model.into()),
        effort: Some("low".into()),
        ..Default::default()
    }
}
fn setup(store: &Store, provider: &str) -> (Session, State) {
    let session = store.create("codex", "/project").unwrap();
    let state = store
        .add_room_actor(
            &session,
            settings("gpt-6-luna"),
            provider,
            "Reviewer",
            settings("openrouter/free"),
        )
        .unwrap();
    (session, state)
}
#[test]
fn mentioned_actor_finds_earliest_plain_mention_excerpt() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let (session, mut state) = setup(&store, "omp");
    // setup adds "Reviewer" (omp) beside the primary codex actor.
    let primary = state
        .actors
        .iter()
        .find(|actor| actor.id != state.recipient)
        .map(|actor| actor.id.clone())
        .expect("primary actor");
    let reviewer = state.recipient.clone();
    let answer = format!("Done. @{reviewer} please check the diff, then @primary ship it.");
    let (target, excerpt) = mentioned_actor(&state, &primary, &answer).expect("mention handoff");
    assert_eq!(target, reviewer);
    assert!(excerpt.contains("please check the diff"), "{excerpt}");
    // Self-mentions are ignored.
    let self_answer = format!("@{primary} did it myself");
    assert!(mentioned_actor(&state, &primary, &self_answer).is_none());
    // No mentions.
    assert!(mentioned_actor(&state, &primary, "plain answer").is_none());
    // Unknown names ignored.
    assert!(mentioned_actor(&state, &primary, "@Nobody here").is_none());
    let _ = &mut state;
    let _ = session;
}

fn row(role: &str, text: &str) -> Row {
    Row {
        role: role.into(),
        text: text.into(),
        first: true,
        sent_at: None,
    }
}

#[test]
fn participant_switch_restores_its_own_model_account_and_session() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        let other = state.recipient;
        let mut current = settings("gpt-6-luna");
        current.access = AccessMode::ReadOnly;
        current.account.id = "lead-account".into();
        let (_, mut selected, id) = store
            .activate_room_actor(session.id, &other, current, Some("codex-thread".into()))
            .unwrap();
        assert_eq!(selected.model.as_deref(), Some("openrouter/free"));
        assert_ne!(selected.account.id, "lead-account");
        assert_eq!(selected.access, AccessMode::ReadOnly);
        assert_eq!(id, None);
        selected.account.id = "review-account".into();
        let (_, restored, id) = store
            .activate_room_actor(session.id, "primary", selected, Some("omp-session".into()))
            .unwrap();
        assert_eq!(restored.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(restored.account.id, "lead-account");
        assert_eq!(id.as_deref(), Some("codex-thread"));
        let (_, restored, id) = store
            .activate_room_actor(session.id, &other, restored, id)
            .unwrap();
        assert_eq!(restored.account.id, "review-account");
        assert_eq!(id.as_deref(), Some("omp-session"));
    }
}

#[test]
fn web_catch_up_attributes_all_public_prose_and_omits_private_rows() {
    for provider in ["claude-web"] {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let (_, mut state) = setup(&store, provider);
        let id = state.recipient.clone();
        let rows = [
            row("user", "Please check retries"),
            row("assistant", "The retry can duplicate"),
            row("reasoning", "PRIVATE_THOUGHT"),
            row("tool", "PRIVATE_TOOL"),
        ];
        let context = state.context(&id, &rows, false).unwrap();
        assert!(context.contains("me: Please check retries"));
        assert!(context.contains("independent reviewer (gpt-6-luna): The retry can duplicate"));
        assert!(!context.contains("PRIVATE_"));
        state
            .actors
            .iter_mut()
            .find(|a| a.id == id)
            .unwrap()
            .seen_rows = 2;
        let next = state.context(&id, &rows, false).unwrap();
        assert!(!next.contains("Please check retries"));
        assert!(!next.contains("The retry can duplicate"));
        assert!(state
            .context(&id, &rows, true)
            .unwrap()
            .contains("The retry can duplicate"));
        assert!(!state
            .side_context(&id, &rows)
            .unwrap()
            .contains("$MONOCODE_ROOM_EXE"));
    }
}

#[test]
fn exchanges_are_idempotent_and_late_answers_cannot_revive_stopped_work() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        let other = state.recipient;
        let question = "é".repeat(20_000);
        let (_, exchange) = store
            .begin_room_exchange(
                session.id,
                ExchangeInput {
                    id: "request",
                    from: Some("primary"),
                    to: &other,
                    question: &question,
                    kind: "ask",
                    anchor: 0,
                },
            )
            .unwrap();
        store
            .begin_room_exchange(
                session.id,
                ExchangeInput {
                    id: "request",
                    from: Some("primary"),
                    to: &other,
                    question: &question,
                    kind: "ask",
                    anchor: 0,
                },
            )
            .unwrap();
        assert!(store
            .begin_room_exchange(
                session.id,
                ExchangeInput {
                    id: "request",
                    from: Some("primary"),
                    to: &other,
                    question: "different",
                    kind: "ask",
                    anchor: 0
                }
            )
            .is_err());
        store.stop_room(session.id, false).unwrap();
        let state = store
            .room_answer(
                session.id,
                "request",
                exchange.epoch,
                "late success",
                "completed",
            )
            .unwrap();
        assert_eq!(state.exchanges.len(), 1);
        assert_eq!(state.exchanges[0].status, "stopped");
        assert!(state.exchanges[0].answer.is_empty());
    }
}

#[test]
fn handoff_waits_durably_for_the_user_draft_then_returns_once() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        let other = state.recipient;
        store
            .queue_room_handoff(
                session.id,
                "primary",
                &other,
                "Check the implementation",
                "handoff",
            )
            .unwrap();
        let next = store
            .take_room_handoff(session.id, "lead result", false)
            .unwrap()
            .unwrap();
        assert_eq!(next.to, other);
        // A draft can prevent dispatch. Reading the waiting handoff is harmless.
        assert_eq!(
            store
                .take_room_handoff(session.id, "not the reviewer result", false)
                .unwrap()
                .unwrap()
                .to,
            other
        );
        assert!(store
            .room(session.id)
            .unwrap()
            .unwrap()
            .pending_handoff
            .is_some());
        store
            .room_prompt(session.id, &other, &next.message, Some("primary".into()))
            .unwrap();
        store
            .room_delivered(session.id, &other, None, 0, Some(0))
            .unwrap();
        let back = store
            .take_room_handoff(session.id, "Found a duplicate retry", false)
            .unwrap()
            .unwrap();
        assert!(back.returning);
        assert_eq!(back.to, "primary");
        assert!(back.message.contains("Found a duplicate retry"));
        store
            .room_prompt(session.id, "primary", &back.message, Some(other))
            .unwrap();
        store
            .room_delivered(session.id, "primary", None, 0, Some(0))
            .unwrap();
        assert!(store
            .take_room_handoff(session.id, "done", false)
            .unwrap()
            .is_none());
    }
}

#[test]
fn user_message_and_restart_clear_automatic_handoffs() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        store
            .queue_room_handoff(session.id, "primary", &state.recipient, "work", "one")
            .unwrap();
        store
            .room_prompt(session.id, "primary", "New user direction", None)
            .unwrap();
        assert!(store
            .take_room_handoff(session.id, "old answer", false)
            .unwrap()
            .is_none());
        let (_, exchange) = store
            .begin_room_exchange(
                session.id,
                ExchangeInput {
                    id: "side",
                    from: None,
                    to: &state.recipient,
                    question: "question",
                    kind: "ask",
                    anchor: 0,
                },
            )
            .unwrap();
        store.stop_room(session.id, true).unwrap();
        let state = store
            .room_answer(session.id, "side", exchange.epoch, "stale", "completed")
            .unwrap();
        assert_eq!(state.exchanges[0].status, "interrupted");
        assert!(state.pending_handoff.is_none());
    }
}

#[test]
fn side_settings_strip_capabilities_and_keep_the_selected_model() {
    for provider in ["codex", "claude", "omp", "pi", "claude-web"] {
        assert!(can_answer(provider));
    }
    assert!(!can_answer("unknown"));
    let mut original = settings("openrouter/free");
    original
        .environment
        .insert("MONOCODE_ROOM_TOKEN".into(), "must-not-leak".into());
    original.operator = true;
    original.operator_enabled = true;
    original.attachments.push("private.png".into());
    let clean = clean_settings(original);
    assert_eq!(clean.model.as_deref(), Some("openrouter/free"));
    assert!(clean.environment.is_empty());
    assert!(clean.attachments.is_empty());
    assert!(!clean.operator && !clean.operator_enabled);
}

#[test]
fn an_answer_arriving_mid_turn_is_not_marked_as_already_delivered() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        let (_, exchange) = store
            .begin_room_exchange(
                session.id,
                ExchangeInput {
                    id: "mid-turn",
                    from: None,
                    to: &state.recipient,
                    question: "Check retries",
                    kind: "ask",
                    anchor: 0,
                },
            )
            .unwrap();
        store
            .room_delivered(session.id, "primary", None, 0, Some(0))
            .unwrap();
        store
            .room_answer(
                session.id,
                "mid-turn",
                exchange.epoch,
                "Independent retry finding",
                "completed",
            )
            .unwrap();
        store
            .room_delivered(session.id, "primary", Some("thread".into()), 2, None)
            .unwrap();
        let state = store.room(session.id).unwrap().unwrap();
        assert!(state
            .context("primary", &[], false)
            .unwrap()
            .contains("Independent retry finding"));
    }
}

#[test]
#[cfg(target_os = "macos")]
fn web_side_answers_use_the_explicit_chat_bridge_with_attributed_context() {
    use crate::provider::{self, Event, Kind};
    use std::sync::{atomic::AtomicBool, Arc};
    for kind in [Kind::ClaudeWeb] {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let (_, state) = setup(&store, kind.id());
        let actor = state.actor(&state.recipient).unwrap();
        let prompt = state
            .context(
                &actor.id,
                &[
                    row("user", "Remember plum"),
                    row("assistant", "Check the retry"),
                ],
                true,
            )
            .unwrap();
        let request = side_request(actor, Path::new("/project"), prompt).unwrap();
        assert!(!request.settings.text_only);
        assert!(request.provider_id.is_none());
        assert!(request.settings.environment.is_empty());
        let flag = Arc::new(AtomicBool::new(false));
        let mut answer = String::new();
        if kind == Kind::ClaudeWeb {
            let receiver = provider::claude_web::connect();
            let host = std::thread::spawn(move || {
                let call = receiver.recv_blocking().unwrap();
                assert!(call.request.prompt.contains("me: Remember plum"));
                assert!(call
                    .request
                    .prompt
                    .contains("independent reviewer (gpt-6-luna): Check the retry"));
                assert!(call.uploads.is_empty());
                call.events
                    .send(Ok(vec![Event::Text("plum".into()), Event::Done]))
                    .unwrap();
            });
            provider::run(request, flag, |events| {
                for event in events {
                    if let Event::Text(text) = event {
                        answer.push_str(&text);
                    }
                }
                Ok(())
            })
            .unwrap();
            host.join().unwrap();
        }
        assert_eq!(answer, "plum");
    }
}

#[test]
fn addressed_queue_survives_reopen_in_both_store_schemas() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        let message = crate::follow_up::Message {
            id: "addressed".into(),
            text: "Fix the retry".into(),
            room_actor: Some(state.recipient.clone()),
            attachments: vec!["spec.png".into()],
            mode: Some("plan".into()),
            ..Default::default()
        };
        store
            .save_follow_ups(
                session.id,
                &crate::follow_up::State {
                    revision: 1,
                    messages: vec![message.clone()],
                    ..Default::default()
                },
            )
            .unwrap();
        store.select_room_actor(session.id, "primary").unwrap();
        let restored = store.follow_ups(session.id).unwrap();
        assert_eq!(restored.messages[0], message);
        assert!(!restored.messages[0].can_steer());
        assert_eq!(store.room(session.id).unwrap().unwrap().exchanges.len(), 0);
    }
}

#[test]
fn retrying_an_unaccepted_turn_replaces_attribution_and_web_handoffs_label_the_sender() {
    for store in stores() {
        let (session, state) = setup(&store, "claude-web");
        store
            .room_prompt(session.id, "primary", "Not accepted", None)
            .unwrap();
        let prompt = store
            .room_prompt(
                session.id,
                &state.recipient,
                "Review retries",
                Some("primary".into()),
            )
            .unwrap();
        let state = store.room(session.id).unwrap().unwrap();
        assert_eq!(state.turns.len(), 1);
        assert_eq!(state.turns[0].actor, state.recipient);
        assert!(prompt.ends_with("independent reviewer (gpt-6-luna):\nReview retries"));
    }
}

#[test]
fn launching_a_queued_turn_does_not_change_the_composer_recipient() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        store.select_room_actor(session.id, "primary").unwrap();
        let (state, _, _) = store
            .activate_room_actor(session.id, &state.recipient, settings("gpt-6-luna"), None)
            .unwrap();
        assert_eq!(state.recipient, "primary");
        assert_ne!(state.working, "primary");
    }
}

#[test]
fn a_text_handoff_requires_an_entire_well_formed_message() {
    let good = r#"MONOCODE_HANDOFF {"agent":"primary","message":"Check this"}"#;
    assert_eq!(text_handoff(good).unwrap().agent, "primary");
    for bad in [
        format!("Here is an example: {good}"),
        format!("> {good}"),
        format!("```json\n{good}\n```"),
        format!("{good}\nEnd"),
        r#"MONOCODE_HANDOFF {"agent":"primary","message":" "}"#.into(),
    ] {
        assert!(text_handoff(&bad).is_none(), "{bad}");
    }
}

#[test]
fn nested_handoffs_return_in_order_and_preserve_read_only_mode() {
    for store in stores() {
        let (session, state) = setup(&store, "omp");
        let reviewer = state.recipient;
        let state = store
            .add_room_actor(
                &session,
                settings("gpt-6-luna"),
                "pi",
                "Verifier",
                settings("other"),
            )
            .unwrap();
        let verifier = state.recipient;
        store
            .queue_room_handoff(session.id, "primary", &reviewer, "review", "review-request")
            .unwrap();
        let next = store
            .take_room_handoff(session.id, "", true)
            .unwrap()
            .unwrap();
        assert_eq!(next.to, reviewer);
        assert!(next.read_only);
        let (_, current, binding) = store
            .activate_room_actor(session.id, &reviewer, settings("gpt-6-luna"), None)
            .unwrap();
        store
            .room_delivered(session.id, &reviewer, None, 0, Some(0))
            .unwrap();
        store
            .queue_room_handoff(session.id, &reviewer, &verifier, "verify", "verify-request")
            .unwrap();
        let next = store
            .take_room_handoff(session.id, "", true)
            .unwrap()
            .unwrap();
        assert_eq!(next.to, verifier);
        assert!(next.read_only);
        let (_, current, binding) = store
            .activate_room_actor(session.id, &verifier, current, binding)
            .unwrap();
        store
            .room_delivered(session.id, &verifier, None, 0, Some(0))
            .unwrap();
        let next = store
            .take_room_handoff(session.id, "Verified", false)
            .unwrap()
            .unwrap();
        assert_eq!(next.to, reviewer);
        assert!(next.read_only);
        assert!(next.message.contains("Verifier answered"));
        store
            .activate_room_actor(session.id, &reviewer, current, binding)
            .unwrap();
        store
            .room_delivered(session.id, &reviewer, None, 0, Some(0))
            .unwrap();
        let next = store
            .take_room_handoff(session.id, "Reviewed", false)
            .unwrap()
            .unwrap();
        assert_eq!(next.to, "primary");
        assert!(next.read_only);
    }
}

#[test]
fn leaving_actor_disables_join_and_restores_primary_recipient() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let (session, state) = setup(&store, "omp");
    let extra = state
        .actors
        .iter()
        .find(|actor| actor.id != "primary")
        .map(|actor| actor.id.clone())
        .unwrap();
    assert_eq!(state.recipient, extra);
    assert!(store.leave_room_actor(session.id, "primary").is_err());
    let after = store.leave_room_actor(session.id, &extra).unwrap();
    let actor = after.actors.iter().find(|a| a.id == extra).unwrap();
    assert!(!actor.joined);
    assert_eq!(after.recipient, "primary");
    // Persisted, not just in the returned snapshot.
    let reloaded = store.room(session.id).unwrap().unwrap();
    assert_eq!(reloaded.recipient, "primary");
    assert!(
        !reloaded
            .actors
            .iter()
            .find(|a| a.id == extra)
            .unwrap()
            .joined
    );
}
