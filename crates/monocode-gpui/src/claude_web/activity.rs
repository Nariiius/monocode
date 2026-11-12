//! Only the website's rendered, explicitly identified activity is projected.
use monocode_core::{
    provider::Event,
    tool::{ToolCall, ToolState},
};
use serde_json::Value;
use std::collections::HashMap;

pub(super) struct Activity {
    provider_id: &'static str,
    provider_label: &'static str,
    thinking: HashMap<String, String>,
    tools: HashMap<String, ToolCall>,
    model: Option<String>,
}
impl Default for Activity {
    fn default() -> Self {
        Self::for_provider("claude-web", "Claude Web")
    }
}
impl Activity {
    pub fn for_provider(provider_id: &'static str, provider_label: &'static str) -> Self {
        Self {
            provider_id,
            provider_label,
            thinking: HashMap::new(),
            tools: HashMap::new(),
            model: None,
        }
    }

    pub fn reported_model(&mut self, controls: &Value) -> Vec<Event> {
        let Some(model) = controls["modelLabel"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 200)
        else {
            return vec![];
        };
        let model = model.split_whitespace().collect::<Vec<_>>().join(" ");
        if self.model.as_deref() == Some(model.as_str()) {
            return vec![];
        }
        self.model = Some(model.clone());
        vec![Event::Model(model)]
    }
    pub fn update(&mut self, nonce: &str, items: &Value) -> Vec<Event> {
        let Some(items) = items.as_array() else {
            return vec![];
        };
        let mut events = vec![];
        for item in items.iter().take(100) {
            let Some(id) = item["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512)
            else {
                continue;
            };
            let key = format!("{}-{nonce}-{id}", self.provider_id);
            let text = item["text"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(65536)
                .collect::<String>();
            let state = match item["state"].as_str() {
                Some("completed") => ToolState::Completed,
                Some("failed") => ToolState::Failed,
                _ => ToolState::Running,
            };
            match item["kind"].as_str() {
                Some("thinking") if !text.trim().is_empty() => {
                    // These are visible website summaries, including progress
                    // while work runs. Polls/completion must not duplicate them.
                    let delta = match self.thinking.get(&key) {
                        Some(previous) if previous == &text => continue,
                        Some(previous) if previous.starts_with(&text) => continue,
                        Some(previous) if text.starts_with(previous) => {
                            text[previous.len()..].to_owned()
                        }
                        Some(_) => format!("\n\n{text}"),
                        None if self.thinking.is_empty() => text.clone(),
                        None => format!("\n\n{text}"),
                    };
                    self.thinking.insert(key, text);
                    if !delta.trim().is_empty() {
                        events.push(Event::Reasoning(delta));
                    }
                }
                Some("tool") => {
                    let name = item["name"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(self.provider_label)
                        .chars()
                        .take(200)
                        .collect::<String>();
                    let mut tool = ToolCall::new(&key, &name);
                    tool.output = text;
                    tool.state = state;
                    tool.display = Some(
                        serde_json::json!({"source":format!("rendered {} activity", self.provider_label),"label":name}),
                    );
                    if self.tools.get(&key) != Some(&tool) {
                        self.tools.insert(key, tool.clone());
                        events.push(Event::Tool(tool));
                    }
                }
                _ => (),
            }
        }
        events
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn qwen_activity_retains_its_provider_identity() {
        let mut activity = Activity::for_provider("qwen-web", "Qwen Web");
        let events = activity.update("request", &json!([{"id":"search","kind":"tool","name":"Web search","text":"Searching","state":"running"}]));
        assert!(
            matches!(&events[0], Event::Tool(tool) if tool.id == "qwen-web-request-search" && tool.display.as_ref().unwrap()["source"] == "rendered Qwen Web activity")
        );
    }
    #[test]
    fn reasoning_progress_and_tool_updates_preserve_their_identity() {
        let mut a = Activity::default();
        let mut items = json!([{"id":"thought","kind":"thinking","state":"running","text":"Partial"},{"id":"search","kind":"tool","state":"running","name":"Web search","text":"Query"}]);
        assert!(matches!(
            a.update("turn-a", &items).as_slice(),
            [Event::Reasoning(text), Event::Tool(_)] if text == "Partial"
        ));
        items[0]["state"] = json!("completed");
        items[0]["text"] = json!("Partial, now complete");
        items[1]["state"] = json!("failed");
        items[1]["text"] = json!("No results");
        let events = a.update("turn-a", &items);
        assert!(matches!(&events[0],Event::Reasoning(t) if t==", now complete"));
        assert!(
            matches!(&events[1],Event::Tool(t) if t.id=="claude-web-turn-a-search" && t.state==ToolState::Failed)
        );
        assert!(a.update("turn-a", &items).is_empty());
        assert!(
            matches!(Activity::default().update("turn-b",&items).as_slice(),[Event::Reasoning(_),Event::Tool(t)] if t.id=="claude-web-turn-b-search")
        );
    }
    #[test]
    fn visible_thinking_is_live_without_duplicate_polls_or_completion() {
        let mut activity = Activity::default();
        let mut items =
            json!([{"id":"thought","kind":"thinking","state":"running","text":"Searching"}]);
        assert_eq!(
            activity.update("research", &items),
            vec![Event::Reasoning("Searching".into())]
        );
        assert!(activity.update("research", &items).is_empty());
        items[0]["text"] = json!("Searching reference docs");
        assert_eq!(
            activity.update("research", &items),
            vec![Event::Reasoning(" reference docs".into())]
        );
        items[0]["text"] = json!("Searching");
        assert!(activity.update("research", &items).is_empty());
        items[0]["text"] = json!("Comparing three sources");
        assert_eq!(
            activity.update("research", &items),
            vec![Event::Reasoning("\n\nComparing three sources".into())]
        );
        items[0]["state"] = json!("completed");
        assert!(activity.update("research", &items).is_empty());
        items.as_array_mut().unwrap().push(json!({"id":"next-thought","kind":"thinking","state":"running","text":"Writing the report"}));
        assert_eq!(
            activity.update("research", &items),
            vec![Event::Reasoning("\n\nWriting the report".into())]
        );
    }
    #[test]
    fn model_metadata_uses_only_an_observed_nonempty_label() {
        let mut a = Activity::default();
        assert!(a.reported_model(&json!({})).is_empty());
        assert_eq!(
            a.reported_model(&json!({"modelLabel":"Sonnet observed"})),
            vec![Event::Model("Sonnet observed".into())]
        );
        assert!(
            a.reported_model(&json!({"modelLabel":"Sonnet observed"}))
                .is_empty()
        );
        assert_eq!(
            a.reported_model(&json!({"modelLabel":"Opus observed"})),
            vec![Event::Model("Opus observed".into())]
        );
    }
}
