//! Opt-in developer diagnostics for the actual signed-in account host.
//! Excluded from ordinary Preview builds; never installed into website code.
use super::*;
impl WebView {
    pub(super) fn audit_poll(&mut self, cx: &mut Context<Self>) {
        let Some(root) = std::env::var_os("MONOCODE_QWEN_AUDIT_DIR").map(PathBuf::from) else {
            return;
        };
        let Ok(bytes) = std::fs::read(root.join("request.json")) else {
            return;
        };
        if bytes.len() > 1024 * 1024 {
            return;
        }
        let Ok(input) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        let id = input["id"].as_str().unwrap_or("");
        if id.is_empty()
            || id == self.audit_last
            || id.len() > 100
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return;
        }
        if input["account"].as_str().unwrap_or(accounts::DEFAULT) != self.id {
            return;
        }
        self.audit_last = id.into();
        let path = root.join(format!("response-{id}.json"));
        let reply = move |result: Result<Value, String>| {
            let _ = std::fs::write(path, serde_json::to_vec_pretty(&result).unwrap());
        };
        if input["action"] == "host" {
            reply(Ok(
                serde_json::json!({"status":self.status,"account":self.id,"queued":self.queue.len(),"active":self.active.as_ref().map(|a|serde_json::json!({"stage":format!("{:?}",a.stage),"expected":a.expected,"bound":a.bound,"nonce":a.nonce,"elapsed":a.started.elapsed().as_secs()}))}),
            ));
        } else if input["action"] == "eval" {
            self.page
                .read(cx)
                .audit_qwen_script(input["script"].as_str().unwrap_or("return null"), reply);
        } else {
            self.page.read(cx).qwen(
                input["action"].as_str().unwrap_or("status"),
                &input["input"],
                reply,
            );
        }
    }
}
