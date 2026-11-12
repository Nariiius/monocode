//! Human-facing provider notices are durable transcript data, not assistant
//! answers, user prompts, or turn-completion signals.
use super::*;
use std::hash::{Hash, Hasher};

fn text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

impl Protocol {
    pub(super) fn notice(
        &mut self,
        kind: &str,
        body: String,
        severity: Option<&str>,
        identity: Option<&str>,
        events: &mut Vec<Event>,
    ) {
        if body.trim().is_empty() || self.probe || self.command_probe {
            return;
        }
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (kind, &body, severity, identity).hash(&mut hash);
        if self.notice_keys.len() >= 1024 {
            self.notice_keys.clear();
        }
        if !self.notice_keys.insert(hash.finish()) {
            return;
        }
        events.push(Event::Interjection {
            text: body,
            custom_type: kind.into(),
            severity: severity.map(str::to_owned),
        });
        // The notice owns a transcript block. Further text from the same
        // provider message must open a new assistant block, not append to JSON.
        self.text_key = None;
    }

    pub(super) fn provider_notices(&mut self, value: &Value, events: &mut Vec<Event>) {
        match self.request.kind {
            Kind::Codex if value.get("id").is_none() => {
                let method = value["method"].as_str().unwrap_or_default();
                let params = &value["params"];
                match method {
                    "warning" | "configWarning" | "deprecationNotice" => {
                        let summary = text(&params["summary"]).or_else(|| text(&params["message"]));
                        let details = text(&params["details"]);
                        let Some(body) = summary.or(details) else {
                            return;
                        };
                        // Match the desktop adapter's diagnostic-only transport fallback.
                        if method == "warning"
                            && body
                                .strip_prefix("Falling back from WebSockets to HTTPS transport")
                                .is_some_and(|tail| tail.is_empty() || tail.starts_with(['.', ':']))
                        {
                            return;
                        }
                        let mut body = body.to_owned();
                        if let Some(details) = details.filter(|details| Some(*details) != summary) {
                            if body != details {
                                body.push_str("\n\n");
                                body.push_str(details);
                            }
                        }
                        if let Some(path) = text(&params["path"]) {
                            body.push_str("\n\n");
                            body.push_str(path);
                        }
                        self.notice(method, body, Some("concern"), None, events);
                    }
                    "model/rerouted" => {
                        if let (Some(from), Some(to)) =
                            (text(&params["fromModel"]), text(&params["toModel"]))
                        {
                            let mut body =
                                format!("Provider switched this turn from {from} to {to}.");
                            if let Some(reason) = text(&params["reason"]) {
                                body.push_str("\nReason: ");
                                body.push_str(reason);
                            }
                            self.notice(
                                "model-rerouted",
                                body,
                                None,
                                text(&params["turnId"]),
                                events,
                            );
                            events.push(Event::Model(to.into()));
                        }
                    }
                    _ => {}
                }
            }
            Kind::Claude
                if value["type"] == "system"
                    && value["parent_tool_use_id"].is_null()
                    && value["subtype"] == "status" =>
            {
                let Some(body) = text(&value["message"]) else {
                    return;
                };
                let token = body
                    .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '…'))
                    .to_lowercase();
                if matches!(
                    token.as_str(),
                    "requesting"
                        | "request"
                        | "responding"
                        | "response"
                        | "streaming"
                        | "thinking"
                        | "working"
                        | "running"
                        | "pending"
                        | "queued"
                        | "waiting"
                        | "in_progress"
                        | "tool_use"
                        | "idle"
                        | "done"
                        | "completed"
                        | "status"
                        | "compact"
                        | "compacting"
                ) {
                    return;
                }
                self.notice("provider-status", body.into(), None, None, events);
            }
            _ => {}
        }
    }
}
