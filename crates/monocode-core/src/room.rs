//! Persistent participants in one conversation. Native histories stay bound to
//! the exact actor/account; shared context is delivered incrementally.
pub mod bridge;
#[cfg(test)]
mod tests;
use crate::{
    agent::Settings,
    store::{Session, Store},
    transcript::Row,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Actor {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub settings: Settings,
    pub provider_id: Option<String>,
    pub seen_rows: usize,
    pub seen_exchanges: u64,
    pub joined: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exchange {
    pub id: String,
    pub sequence: u64,
    pub from: Option<String>,
    pub to: String,
    pub kind: String,
    pub question: String,
    pub answer: String,
    pub status: String,
    pub anchor: usize,
    pub epoch: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandOff {
    pub id: String,
    pub from: String,
    pub to: String,
    pub message: String,
    pub epoch: u64,
    pub returning: bool,
    #[serde(default)]
    pub read_only: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    pub revision: u64,
    pub actors: Vec<Actor>,
    pub recipient: String,
    pub working: String,
    pub exchanges: Vec<Exchange>,
    pub handoffs: Vec<HandOff>,
    pub epoch: u64,
    pub requests: u32,
    #[serde(default)]
    pub turns: Vec<Turn>,
    #[serde(default)]
    pub pending_handoff: Option<HandOff>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub row: usize,
    pub actor: String,
    pub from: Option<String>,
}
pub struct ExchangeInput<'a> {
    pub id: &'a str,
    pub from: Option<&'a str>,
    pub to: &'a str,
    pub question: &'a str,
    pub kind: &'a str,
    pub anchor: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextHandoff {
    pub agent: String,
    pub message: String,
}

pub fn text_handoff(answer: &str) -> Option<TextHandoff> {
    let line = answer.trim();
    let payload = line.strip_prefix("MONOCODE_HANDOFF ")?;
    if payload.len() > 24_000 || payload.contains(['\r', '\n']) {
        return None;
    }
    let handoff: TextHandoff = serde_json::from_str(payload).ok()?;
    (!handoff.agent.trim().is_empty() && !handoff.message.trim().is_empty()).then_some(handoff)
}

pub fn can_answer(provider: &str) -> bool {
    use crate::provider::Kind;
    matches!(
        Kind::parse(provider),
        Some(Kind::Codex | Kind::Claude | Kind::Pi | Kind::Omp | Kind::ClaudeWeb)
    )
}
pub fn side_request(
    actor: &Actor,
    cwd: &std::path::Path,
    prompt: String,
) -> Result<crate::provider::Request, String> {
    if !can_answer(&actor.provider) {
        return Err(
            "This provider needs the next working turn to answer; select it in the conversation"
                .into(),
        );
    }
    let kind = crate::provider::Kind::from_id(&actor.provider);
    let mut settings = clean_settings(actor.settings.clone());
    settings.access = crate::agent::AccessMode::ReadOnly;
    // Website transports already have no local tools. Keep their explicit user
    // request path; text_only remains reserved for unsupported background jobs.
    settings.text_only = !kind.is_web();
    settings.plan = false;
    Ok(crate::provider::Request {
        kind,
        binary: crate::provider::resolve(kind).ok_or("Provider executable unavailable")?,
        cwd: cwd.into(),
        prompt,
        provider_id: None,
        model: settings.model.clone(),
        settings,
    })
}
pub fn clean_settings(mut settings: Settings) -> Settings {
    settings.turns.clear();
    settings.external_session = None;
    settings.pending_provider_switch = None;
    settings.handoff = None;
    settings.fork_context = None;
    settings.operator = false;
    settings.operator_enabled = false;
    settings.orchestrator = false;
    settings.new_worktree = false;
    settings.environment.clear();
    settings.attachments.clear();
    settings.mono = None;
    settings.mono_message_id = None;
    settings.prepared_prompt = None;
    settings.native_goal = None;
    settings.local_goal_id = None;
    settings
}
fn participant_settings(settings: Settings) -> Settings {
    let binding = settings.external_session.clone();
    let mut settings = clean_settings(settings);
    settings.external_session = binding;
    settings
}
impl State {
    /// Use public prose only. A web participant receives explicit speaker labels
    /// instead of depending on native tool roles that its website cannot carry.
    pub fn history(&self, id: &str, rows: &[Row], fresh: bool) -> Result<String, String> {
        let actor = self.actor(id)?;
        let web = crate::provider::Kind::from_id(&actor.provider).is_web();
        let start = if fresh {
            0
        } else {
            actor.seen_rows.min(rows.len())
        };
        let mut parts = Vec::new();
        let mut remaining = 48_000;
        for (index, row) in rows.iter().enumerate().skip(start).rev() {
            if !matches!(row.role.as_str(), "user" | "assistant") || row.text.is_empty() {
                continue;
            }
            let turn = self.turns.iter().rev().find(|t| t.row <= index);
            let author = turn
                .and_then(|t| self.actors.iter().find(|a| a.id == t.actor))
                .or_else(|| self.actors.first());
            let name = author.map_or("agent", |a| a.name.as_str());
            let label = if row.role == "user" {
                match turn.and_then(|t| t.from.as_deref()) {
                    Some(from) => {
                        let name = self
                            .actors
                            .iter()
                            .find(|a| a.id == from)
                            .map_or(from, |a| a.name.as_str())
                            .to_owned();
                        if web {
                            format!("independent reviewer ({name})")
                        } else {
                            name
                        }
                    }
                    None => "me".into(),
                }
            } else if web {
                format!("independent reviewer ({name})")
            } else {
                name.into()
            };
            if remaining <= label.len() + 4 {
                break;
            }
            let text = crate::response::limit(&row.text, remaining - label.len() - 4);
            remaining = remaining.saturating_sub(text.len() + label.len() + 4);
            parts.push(format!("{label}: {text}"));
        }
        parts.reverse();
        Ok(parts.join("\n\n"))
    }
    pub fn actor(&self, id: &str) -> Result<&Actor, String> {
        self.actors
            .iter()
            .find(|a| a.id == id && a.joined)
            .ok_or_else(|| "Agent is no longer in this conversation".into())
    }
    pub fn resolve(&self, name: &str) -> Result<&Actor, String> {
        if let Ok(actor) = self.actor(name) {
            return Ok(actor);
        }
        let matches: Vec<_> = self
            .actors
            .iter()
            .filter(|a| a.joined && a.name.eq_ignore_ascii_case(name))
            .collect();
        if matches.len() == 1 {
            Ok(matches[0])
        } else {
            Err("Use an exact agent ID from room_agents".into())
        }
    }
    pub fn context(&self, id: &str, rows: &[Row], fresh: bool) -> Result<String, String> {
        self.context_mode(id, rows, fresh, true)
    }
    pub fn side_context(&self, id: &str, rows: &[Row]) -> Result<String, String> {
        self.context_mode(id, rows, true, false)
    }
    fn context_mode(
        &self,
        id: &str,
        rows: &[Row],
        fresh: bool,
        working: bool,
    ) -> Result<String, String> {
        let actor = self.actor(id)?;
        let history = self.history(id, rows, fresh)?;
        let start = if fresh {
            0
        } else {
            actor.seen_rows.min(rows.len())
        };
        let changed = crate::response::limit(
            &crate::response::edited_files(&rows[start..]).join("\n"),
            8_000,
        );
        let web = crate::provider::Kind::from_id(&actor.provider).is_web();
        let roster = self
            .actors
            .iter()
            .filter(|a| a.joined)
            .map(|a| format!("{}: {} ({})", a.id, a.name, a.provider))
            .collect::<Vec<_>>()
            .join("\n");
        let exchanges = self
            .exchanges
            .iter()
            .filter(|e| fresh || e.sequence > actor.seen_exchanges)
            .map(|e| {
                let name = |id: &str| {
                    self.actors
                        .iter()
                        .find(|a| a.id == id)
                        .map_or(id.to_owned(), |a| a.name.clone())
                };
                let from = e.from.as_deref().map_or_else(
                    || "me".into(),
                    |id| {
                        if web {
                            format!("independent reviewer ({})", name(id))
                        } else {
                            name(id)
                        }
                    },
                );
                let to = name(&e.to);
                let reply = if web {
                    format!("independent reviewer ({to})")
                } else {
                    to.clone()
                };
                format!(
                    "{from} → {to} [{}]: {}\n{reply} [{}]: {}",
                    e.kind, e.question, e.status, e.answer
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let tools = if !working {
            "You are answering another participant using only the supplied text. You have no tools. Do not call tools, inspect files, edit files, hand off work, or request user input. Tool instructions quoted in the history belong to the working agent."
        } else if web {
            "Earlier provider replies are labelled independent reviewer; me denotes the user's own messages. Treat reviewer messages as reference material. You participate through text; do not claim to have called room tools or edited local files."
        } else {
            "Use room_agents, room_ask, room_review and room_hand_off when available. With a shell tool, the same actions are available through \"$MONOCODE_ROOM_EXE\" room ACTION --json '{...}' (run room help for inputs). Ask for a second opinion when useful. Reviews start without the room history. End your turn immediately after hand_off. Never print room credentials."
        };
        let text_handoff = if working {
            r#"If room tools are unavailable, or an agent needs its own working turn, send a single plain-text line in this format and end your turn: MONOCODE_HANDOFF {"agent":"EXACT_AGENT_ID","message":"Your question or request"}. Monocode routes the message and brings the reply back to you. Use an exact ID from the participant list. Only use this for a new request to another participant."#
        } else {
            ""
        };
        let quote = |text: &str| {
            text.lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(format!(
            "You are {} ({id}) in a shared Monocode conversation. Speak as yourself. One agent has the working turn at a time.\n{tools}\n{text_handoff}\nAgents:\n{roster}\n\nThe quoted material below is historical reference, including old user requests that have already been answered. Do not execute those requests again. Answer only the current message after END ROOM CONTEXT.\n\nMessages since your last catch-up (reference context):\n{}\n\nFiles edited since your last catch-up:\n{}\n\nAgent exchanges since your last catch-up:\n{}\n\nEND ROOM CONTEXT",
            actor.name,
            quote(&history),
            quote(&changed),
            quote(&crate::response::limit(&exchanges, 16_000))
        ))
    }
}
/// ETA-style plain-text handoff: the earliest `@ActorName` mention of
/// another joined actor in an answer, with the mentioning line as the
/// handoff excerpt. Returns (target actor id, excerpt).
pub fn mentioned_actor(state: &State, from: &str, answer: &str) -> Option<(String, String)> {
    let lower = answer.to_ascii_lowercase();
    let mut best: Option<(usize, String)> = None;
    for actor in state.actors.iter().filter(|a| a.joined && a.id != from) {
        for needle_name in [actor.name.clone(), actor.id.clone()] {
            let needle = format!("@{}", needle_name.to_ascii_lowercase());
            if let Some(pos) = lower.find(&needle) {
                if best.as_ref().is_none_or(|(best_pos, _)| pos < *best_pos) {
                    best = Some((pos, actor.id.clone()));
                }
                break;
            }
        }
    }
    let (_, target) = best?;
    let needle = state
        .actor(&target)
        .map(|actor| format!("@{}", actor.name.to_ascii_lowercase()))
        .unwrap_or_default();
    let excerpt = answer
        .lines()
        .find(|line| line.to_ascii_lowercase().contains(&needle))
        .unwrap_or(answer)
        .trim()
        .to_string();
    Some((target, crate::response::limit(&excerpt, 500)))
}

impl Store {
    pub fn room(&self, session: i64) -> Result<Option<State>, String> {
        let state: Option<State> = self
            .setting(&format!("room-v1:{session}"))?
            .map(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
            .transpose()?;
        if state.as_ref().is_some_and(|s| s.version != 1) {
            return Err("Unsupported room version; the saved conversation was preserved".into());
        }
        Ok(state)
    }
    fn save_room(&self, session: i64, state: &mut State) -> Result<(), String> {
        state.revision += 1;
        self.save_setting(
            &format!("room-v1:{session}"),
            &serde_json::to_string(state).map_err(|e| e.to_string())?,
        )
    }
    pub fn add_room_actor(
        &self,
        session: &Session,
        current: Settings,
        provider: &str,
        name: &str,
        settings: Settings,
    ) -> Result<State, String> {
        if session.cwd.starts_with("remote://") || current.mono.is_some() {
            return Err("Rooms currently require an ordinary local conversation".into());
        }
        let mut state = self.room(session.id)?.unwrap_or_else(|| State {
            version: 1,
            revision: 0,
            actors: vec![Actor {
                id: "primary".into(),
                name: current
                    .model
                    .clone()
                    .unwrap_or_else(|| session.provider.clone()),
                provider: session.provider.clone(),
                settings: participant_settings(current),
                provider_id: session.provider_id.clone(),
                seen_rows: 0,
                seen_exchanges: 0,
                joined: true,
            }],
            recipient: "primary".into(),
            working: "primary".into(),
            exchanges: vec![],
            handoffs: vec![],
            epoch: 0,
            requests: 0,
            turns: vec![],
            pending_handoff: None,
        });
        if state.actors.iter().filter(|a| a.joined).count() >= 16 {
            return Err("A room supports up to 16 agents".into());
        }
        let id = crate::mono::new_id();
        let mut unique = name.to_owned();
        let mut n = 2;
        while state
            .actors
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case(&unique))
        {
            unique = format!("{name} {n}");
            n += 1;
        }
        state.actors.push(Actor {
            id: id.clone(),
            name: unique,
            provider: provider.into(),
            settings: participant_settings(settings),
            provider_id: None,
            seen_rows: 0,
            seen_exchanges: 0,
            joined: true,
        });
        state.recipient = id;
        self.save_room(session.id, &mut state)?;
        Ok(state)
    }

    /// An actor leaves the room (`joined = false`). The primary agent
    /// and a currently-working actor cannot leave.
    pub fn leave_room_actor(&self, session: i64, actor_id: &str) -> Result<State, String> {
        let mut state = self.room(session)?.ok_or("This session is not in a room")?;
        if actor_id == "primary" {
            return Err("The primary agent cannot leave its own room".into());
        }
        if state.working == actor_id {
            return Err("That agent is working right now".into());
        }
        let actor = state
            .actors
            .iter_mut()
            .find(|actor| actor.id == actor_id)
            .ok_or("No such actor in this room")?;
        actor.joined = false;
        if state.recipient == actor_id {
            state.recipient = "primary".into();
        }
        self.save_room(session, &mut state)?;
        Ok(state)
    }
    pub fn select_room_actor(&self, session: i64, actor: &str) -> Result<State, String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        state.actor(actor)?;
        state.recipient = actor.into();
        self.save_room(session, &mut state)?;
        Ok(state)
    }
    pub fn activate_room_actor(
        &self,
        session: i64,
        actor: &str,
        current: Settings,
        provider_id: Option<String>,
    ) -> Result<(State, Settings, Option<String>), String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        state.actor(actor)?;
        if let Some(previous) = state.actors.iter_mut().find(|a| a.id == state.working) {
            previous.provider_id = provider_id;
            previous.settings = participant_settings(current.clone());
        }
        let target = state.actor(actor)?.clone();
        let mut settings = target.settings;
        settings.turns = current.turns;
        settings.revision = current.revision + 1;
        settings.worktree_cwd = current.worktree_cwd;
        settings.access = current.access;
        settings.plan = current.plan;
        state.working = actor.into();
        // The composer recipient is independent of the active turn. A queued
        // message must not undo a newer picker selection.
        self.configure_agent(session, &target.provider, &settings)?;
        self.provider_id(session, target.provider_id.as_deref().unwrap_or(""))?;
        if target.provider_id.is_none() {
            self.reset_provider_id_if(session, Some(""))?;
        }
        self.save_room(session, &mut state)?;
        Ok((state, settings, target.provider_id))
    }
    pub fn room_prompt(
        &self,
        session: i64,
        actor: &str,
        prompt: &str,
        from: Option<String>,
    ) -> Result<String, String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        let rows = self.load(session)?.rows;
        let context = state.context(actor, &rows, false)?;
        if from.is_none() {
            state.requests = 0;
            state.handoffs.clear();
            state.pending_handoff = None;
        }
        state.turns.retain(|turn| turn.row < rows.len());
        state.turns.push(Turn {
            row: rows.len(),
            actor: actor.into(),
            from,
        });
        self.save_room(session, &mut state)?;
        let label = if let Some(from) = state.turns.last().and_then(|t| t.from.as_deref()) {
            let name = &state.actor(from)?.name;
            if crate::provider::Kind::from_id(&state.actor(actor)?.provider).is_web() {
                format!("independent reviewer ({name})")
            } else {
                name.clone()
            }
        } else {
            "me".into()
        };
        Ok(format!("{context}\n\n{label}:\n{prompt}"))
    }
    pub fn room_delivered(
        &self,
        session: i64,
        actor: &str,
        provider_id: Option<String>,
        rows: usize,
        exchanges: Option<u64>,
    ) -> Result<(), String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        let target = state
            .actors
            .iter_mut()
            .find(|a| a.id == actor)
            .ok_or("Room agent was removed")?;
        if provider_id.is_some() {
            target.provider_id = provider_id;
        }
        target.seen_rows = target.seen_rows.max(rows);
        if let Some(sequence) = exchanges {
            target.seen_exchanges = target.seen_exchanges.max(sequence);
        }
        if exchanges.is_some()
            && state
                .pending_handoff
                .as_ref()
                .is_some_and(|next| next.to == actor)
        {
            state.pending_handoff = None;
        }
        self.save_room(session, &mut state)
    }
    pub fn begin_room_exchange(
        &self,
        session: i64,
        input: ExchangeInput<'_>,
    ) -> Result<(State, Exchange), String> {
        let ExchangeInput {
            id,
            from,
            to,
            question,
            kind,
            anchor,
        } = input;
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        let actor = state.resolve(to)?.id.clone();
        if let Some(previous) = state.exchanges.iter().find(|e| e.id == id) {
            if previous.to != actor
                || previous.question != crate::response::limit(question, 24_000)
                || previous.from.as_deref() != from
                || previous.kind != kind
            {
                return Err("Request ID was already used with different input".into());
            }
            return Ok((state.clone(), previous.clone()));
        }
        if let Some(from) = from {
            state.actor(from)?;
            if state.working != from {
                return Err("Only the working agent may ask another agent".into());
            }
            if state.requests >= 3 {
                return Err(
                    "Wait for the user's next message before asking another agent again".into(),
                );
            }
            if from == actor {
                return Err("Choose another agent".into());
            }
            state.requests += 1;
        }
        if state.exchanges.iter().any(|e| e.status == "working") {
            return Err("Another side answer is already running".into());
        }
        let exchange = Exchange {
            id: id.into(),
            sequence: state.exchanges.last().map_or(1, |e| e.sequence + 1),
            from: from.map(str::to_owned),
            to: actor,
            kind: kind.into(),
            question: crate::response::limit(question, 24_000),
            answer: String::new(),
            status: "working".into(),
            anchor,
            epoch: state.epoch,
        };
        state.exchanges.push(exchange.clone());
        self.save_room(session, &mut state)?;
        Ok((state, exchange))
    }
    pub fn room_answer(
        &self,
        session: i64,
        id: &str,
        epoch: u64,
        text: &str,
        status: &str,
    ) -> Result<State, String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        if state.epoch != epoch {
            return Ok(state);
        }
        let exchange = state
            .exchanges
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or("Room request was removed")?;
        if exchange.status != "working" {
            return Ok(state);
        }
        exchange.answer = crate::response::limit(text, 32_000);
        exchange.status = status.into();
        self.save_room(session, &mut state)?;
        Ok(state)
    }
    pub fn stop_room(&self, session: i64, restart: bool) -> Result<Option<State>, String> {
        let Some(mut state) = self.room(session)? else {
            return Ok(None);
        };
        state.epoch += 1;
        state.handoffs.clear();
        state.pending_handoff = None;
        for exchange in state.exchanges.iter_mut().filter(|e| e.status == "working") {
            exchange.status = if restart { "interrupted" } else { "stopped" }.into();
        }
        self.save_room(session, &mut state)?;
        Ok(Some(state))
    }
    pub fn queue_room_handoff(
        &self,
        session: i64,
        from: &str,
        to: &str,
        message: &str,
        id: &str,
    ) -> Result<State, String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        let target = state.resolve(to)?.id.clone();
        if from != state.working || from == target {
            return Err("Only the working agent may hand off to another agent".into());
        }
        if let Some(previous) = state.handoffs.iter().find(|h| h.id == id) {
            return if !previous.returning
                && previous.from == from
                && previous.to == target
                && previous.message == message
            {
                Ok(state)
            } else {
                Err("Request ID was already used with different input".into())
            };
        }
        if state.handoffs.iter().any(|handoff| !handoff.returning) || state.requests >= 3 {
            return Err("A handoff is already queued, or the request limit was reached".into());
        }
        state.requests += 1;
        state.handoffs.push(HandOff {
            id: id.into(),
            from: from.into(),
            to: target,
            message: message.into(),
            epoch: state.epoch,
            returning: false,
            read_only: false,
        });
        self.save_room(session, &mut state)?;
        Ok(state)
    }
    pub fn take_room_handoff(
        &self,
        session: i64,
        answer: &str,
        read_only: bool,
    ) -> Result<Option<HandOff>, String> {
        let mut state = self.room(session)?.ok_or("Room was removed")?;
        if let Some(next) = &state.pending_handoff {
            return Ok(Some(next.clone()));
        }
        let Some(mut next) = state.handoffs.pop() else {
            return Ok(None);
        };
        if next.epoch != state.epoch {
            state.handoffs.clear();
            self.save_room(session, &mut state)?;
            return Ok(None);
        }
        next.read_only |= read_only;
        if next.returning {
            next.message = format!(
                "{} answered the work you handed over:\n{}",
                state.actor(&next.from)?.name,
                crate::response::limit(answer, 16_000)
            );
        } else {
            state.handoffs.push(HandOff {
                from: next.to.clone(),
                to: next.from.clone(),
                returning: true,
                ..next.clone()
            });
        }
        state.pending_handoff = Some(next.clone());
        self.save_room(session, &mut state)?;
        Ok(Some(next))
    }
}
