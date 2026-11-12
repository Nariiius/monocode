//! In-app composer driver for opt-in developer verification. No tool/API grant.
use super::*;
impl Shell {
    pub(super) fn audit_claude_action(
        &mut self,
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(input) = serde_json::from_str::<serde_json::Value>(source) else {
            return;
        };
        let Some(root) = std::env::var_os("MONOCODE_UI_AUDIT_DIR").map(std::path::PathBuf::from)
        else {
            return;
        };
        let id = input["id"].as_str().unwrap_or("audit");
        if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return;
        }
        let result = (|| -> Result<serde_json::Value, String> {
            if input["action"] == "new" {
                let cwd = input["cwd"].as_str().unwrap_or(&self.workspace.project);
                let provider = input["provider"].as_str().unwrap_or("claude-web");
                let kind = monocode_core::provider::Kind::parse(provider)
                    .filter(|kind| kind.is_web())
                    .ok_or("Audit requires a website provider")?;
                let summary = locked(&self.store)?.create(provider, cwd)?;
                let id = summary.id;
                self.add(summary, cx);
                self.activate_session(id, window, cx);
                if input["showWeb"] != false {
                    crate::web_chat::open_account(kind, monocode_core::accounts::DEFAULT, cx)?;
                }
                return Ok(serde_json::json!({"session":id}));
            }
            let session = input["session"]
                .as_i64()
                .or(self
                    .workspace
                    .active
                    .map(|p| self.workspace.session_for_pane(p)))
                .ok_or("No session")?;
            if input["action"] == "select" {
                self.activate_session(session, window, cx);
            }
            let chat = self
                .sessions
                .get(&session)
                .cloned()
                .ok_or("Session not loaded")?;
            if !monocode_core::provider::Kind::from_id(&chat.read(cx).summary.provider).is_web() {
                return Err("Audit is scoped to website providers".into());
            }
            if input["action"] == "state" {
                let chat = chat.read(cx);
                let rows = chat.transcript.read(cx).source_rows();
                let saved = locked(&self.store)?.load(session)?;
                let project = |rows: &[monocode_core::transcript::Row]| {
                    rows.iter()
                        .map(|row| serde_json::json!({"role":row.role,"text":row.text}))
                        .collect::<Vec<_>>()
                };
                return Ok(
                    serde_json::json!({"session":session,"busy":chat.busy,"visible_rows":project(rows),"saved_rows":project(&saved.rows)}),
                );
            }
            if input["action"] == "send" {
                let prompt = input["prompt"].as_str().ok_or("Missing prompt")?.to_owned();
                let mut settings = chat.read(cx).settings.clone();
                settings.attachments = input["attachments"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(std::path::PathBuf::from))
                            .collect()
                    })
                    .unwrap_or_default();
                chat.update(cx, |chat, cx| chat.quick_submit(prompt, settings, cx));
            }
            Ok(serde_json::json!({"session":session}))
        })();
        let _ = std::fs::write(
            root.join(format!("action-response-{id}.json")),
            serde_json::to_vec_pretty(&result).unwrap(),
        );
    }
}
