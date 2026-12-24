//! Portable conversation export (FR-056): render a session transcript to
//! redacted Markdown or a JSON bundle that another machine can import.
//! Secrets are masked with the same redactor receipts use.
use crate::transcript::Row;
use serde_json::{json, Value};

pub const EXPORT_VERSION: u32 = 1;

fn role_label(role: &str) -> &str {
    match role {
        "user" => "User",
        "assistant" => "Assistant",
        "mono-system" => "System",
        "tool" => "Tool",
        other => other,
    }
}

/// Markdown rendering of a transcript. Consecutive rows of one message
/// (`first == false` continuations) stay in one section.
pub fn session_markdown(title: &str, provider: &str, model: Option<&str>, rows: &[Row]) -> String {
    let mut out = String::new();
    let heading_title = if title.trim().is_empty() {
        "Conversation"
    } else {
        title.trim()
    };
    out.push_str(&format!("# {heading_title}\n\n"));
    out.push_str(&format!("Provider: `{provider}`"));
    if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
        out.push_str(&format!(" · Model: `{model}`"));
    }
    out.push_str(&format!(
        " · Exported by MonoCode (format v{EXPORT_VERSION})\n"
    ));
    let mut heading: Option<String> = None;
    for row in rows {
        if row.first || heading.is_none() {
            if let Some(h) = &heading {
                out.push_str(h);
            }
            heading = Some(format!("\n## {}\n\n", role_label(&row.role)));
        }
        out.push_str(&crate::delegation::redact_secrets(&row.text));
        out.push('\n');
    }
    if let Some(h) = heading {
        out.push_str(&h);
    }
    out
}

/// JSON bundle: versioned, redacted, and carrying provider/model provenance
/// so an import can offer an exact resume or a copied-context restart.
pub fn session_bundle(
    title: &str,
    provider: &str,
    model: Option<&str>,
    session_id: Option<i64>,
    rows: &[Row],
) -> Value {
    let messages: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut message = json!({
                "role": row.role,
                "text": crate::delegation::redact_secrets(&row.text),
            });
            if let Some(sent_at) = row.sent_at {
                message["sent_at"] = json!(sent_at);
            }
            message
        })
        .collect();
    json!({
        "format": "monocode-conversation",
        "version": EXPORT_VERSION,
        "exported_at_ms": crate::time::now_ms(),
        "title": title,
        "provider": provider,
        "model": model,
        "source_session_id": session_id,
        "messages": messages,
    })
}

/// Validate a bundle produced by `session_bundle` before import.
pub fn parse_bundle(text: &str) -> Result<Value, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("Invalid export bundle: {e}"))?;
    if value.get("format").and_then(|v| v.as_str()) != Some("monocode-conversation") {
        return Err("Not a MonoCode conversation export".into());
    }
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version == 0 || version > EXPORT_VERSION as u64 {
        return Err(format!(
            "Unsupported export version {version} (this build reads v{EXPORT_VERSION})"
        ));
    }
    if !value.get("messages").is_some_and(|m| m.is_array()) {
        return Err("Export bundle has no messages array".into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Row> {
        vec![
            Row {
                role: "user".into(),
                text: "fix the login token=supersecret123".into(),
                first: true,
                sent_at: Some(1_700_000_000_000),
            },
            Row {
                role: "assistant".into(),
                text: "Done ".into(),
                first: true,
                sent_at: None,
            },
            Row {
                role: "assistant".into(),
                text: "— see diff.".into(),
                first: false,
                sent_at: None,
            },
        ]
    }

    #[test]
    fn markdown_groups_continuations_and_redacts_secrets() {
        let md = session_markdown("Login fix", "codex", Some("gpt-6-luna"), &rows());
        assert!(md.contains("# Login fix"));
        assert!(md.contains("`codex`"));
        assert!(md.contains("`gpt-6-luna`"));
        assert_eq!(md.matches("## Assistant").count(), 1, "{md}");
        assert!(md.contains("Done \n— see diff."));
        assert!(!md.contains("supersecret123"), "secret leaked: {md}");
        assert!(md.contains("token=***"));
    }

    #[test]
    fn bundle_round_trips_and_rejects_foreign_or_future_formats() {
        let bundle = session_bundle("Login fix", "kiro", Some("opus-5.6"), Some(42), &rows());
        let text = bundle.to_string();
        assert!(!text.contains("supersecret123"));
        let parsed = parse_bundle(&text).unwrap();
        assert_eq!(parsed["provider"], "kiro");
        assert_eq!(parsed["source_session_id"], 42);
        assert_eq!(parsed["messages"].as_array().unwrap().len(), 3);
        assert!(parse_bundle("{}").is_err());
        let future = json!({"format":"monocode-conversation","version":99,"messages":[]});
        assert!(parse_bundle(&future.to_string())
            .unwrap_err()
            .contains("Unsupported"));
        assert!(parse_bundle("not json").is_err());
    }
}
