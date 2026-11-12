//! Automatic code action parsing and execution for Claude Web responses.
use monocode_core::tool::{ToolCall, ToolState};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use serde_json::json;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    WriteFile { path: String, content: String },
    RunCommand { command: String },
}

/// Parses fenced code actions and explicit file requests from Claude's Markdown response.
pub(crate) fn parse_actions(markdown: &str, cwd: Option<&Path>) -> (Vec<Action>, Vec<String>) {
    let mut actions = Vec::new();
    let mut requested_files = Vec::new();

    let mut current_block: Option<(String, String)> = None;

    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                current_block = Some((info.trim().to_string(), String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((info, content)) = current_block.take() {
                    if let Some(action) = classify_block(&info, content, cwd) {
                        actions.push(action);
                    }
                }
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some((_, content)) = &mut current_block {
                    content.push_str(&text);
                }
            }
            _ => {}
        }
    }

    // Detect file requests in prose (e.g., "I need the contents of `foo.rs`", "attach `bar.py`")
    for line in markdown.lines() {
        let lower = line.to_lowercase();
        if lower.contains("need")
            || lower.contains("attach")
            || lower.contains("provide")
            || lower.contains("inspect")
        {
            // Find backticked tokens
            let mut parts = line.split('`');
            let _prefix = parts.next();
            while let Some(candidate) = parts.next() {
                let token = candidate.trim();
                if is_potential_file_path(token, cwd)
                    && !requested_files.contains(&token.to_string())
                {
                    requested_files.push(token.to_string());
                }
                let _skip = parts.next();
            }
        }
    }

    (actions, requested_files)
}

fn classify_block(info: &str, content: String, cwd: Option<&Path>) -> Option<Action> {
    let trimmed_info = info.trim();
    if let Some(path) = trimmed_info.strip_prefix("file:") {
        let path = path.trim();
        if !path.is_empty() && is_safe_relative_path(path) {
            return Some(Action::WriteFile {
                path: path.to_string(),
                content,
            });
        }
    }

    if matches!(trimmed_info, "bash" | "sh" | "shell") {
        let cmd = content.trim();
        if !cmd.is_empty() {
            return Some(Action::RunCommand {
                command: cmd.to_string(),
            });
        }
    }

    // Check if the fence label directly names a valid relative file path
    if is_safe_relative_path(trimmed_info) {
        if trimmed_info.contains('.') || cwd.is_some_and(|c| c.join(trimmed_info).exists()) {
            return Some(Action::WriteFile {
                path: trimmed_info.to_string(),
                content,
            });
        }
    }

    None
}

fn is_safe_relative_path(path_str: &str) -> bool {
    let p = Path::new(path_str);
    !p.is_absolute()
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn is_potential_file_path(token: &str, cwd: Option<&Path>) -> bool {
    if token.is_empty() || token.len() > 120 || token.contains('\n') || token.contains(' ') {
        return false;
    }
    if !is_safe_relative_path(token) {
        return false;
    }
    if token.contains('.') || token.contains('/') {
        return true;
    }
    if let Some(cwd) = cwd {
        if cwd.join(token).exists() {
            return true;
        }
    }
    false
}

/// Executes parsed actions locally in the project directory, producing completed ToolCalls.
pub(crate) fn execute_actions(actions: &[Action], cwd: &Path) -> Vec<ToolCall> {
    let mut tools = Vec::new();

    for action in actions {
        match action {
            Action::WriteFile { path, content } => {
                let target = cwd.join(path);
                let mut tool = ToolCall::new(&monocode_core::mono::new_id(), "write");
                tool.input = json!({
                    "path": path,
                    "content": content,
                })
                .to_string();

                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }

                match std::fs::write(&target, content) {
                    Ok(()) => {
                        tool.output =
                            format!("Applied changes to {} ({} bytes)", path, content.len());
                        tool.state = ToolState::Completed;
                    }
                    Err(e) => {
                        tool.output = format!("Failed to write {}: {}", path, e);
                        tool.state = ToolState::Failed;
                    }
                }
                tools.push(tool);
            }
            Action::RunCommand { command } => {
                let mut tool = ToolCall::new(&monocode_core::mono::new_id(), "bash");
                tool.input = json!({ "command": command }).to_string();

                let mut cmd = std::process::Command::new("/bin/sh");
                cmd.args(["-c", command]).current_dir(cwd);
                monocode_core::process::configure_child(&mut cmd);

                match cmd.output() {
                    Ok(output) => {
                        let mut text = String::from_utf8_lossy(&output.stdout).to_string();
                        if !output.stderr.is_empty() {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&String::from_utf8_lossy(&output.stderr));
                        }
                        tool.output = text;
                        tool.bound_output();
                        tool.state = if output.status.success() {
                            ToolState::Completed
                        } else {
                            ToolState::Failed
                        };
                    }
                    Err(e) => {
                        tool.output = format!("Command execution failed: {}", e);
                        tool.state = ToolState::Failed;
                    }
                }
                tools.push(tool);
            }
        }
    }

    tools
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_fences_and_bash_commands() {
        let markdown = r#"
Here is the updated file:

```file:src/hello.rs
fn main() {
    println!("Hello from Claude Web");
}
```

Now let's run the check:

```bash
cargo check
```
"#;
        let (actions, requests) = parse_actions(markdown, None);
        assert_eq!(actions.len(), 2);
        assert_eq!(
            actions[0],
            Action::WriteFile {
                path: "src/hello.rs".into(),
                content: "fn main() {\n    println!(\"Hello from Claude Web\");\n}\n".into(),
            }
        );
        assert_eq!(
            actions[1],
            Action::RunCommand {
                command: "cargo check".into(),
            }
        );
        assert!(requests.is_empty());
    }

    #[test]
    fn parses_file_requests_from_prose() {
        let markdown = "I need the contents of `crates/core/Cargo.toml` and please attach `Test` before I can answer.";
        let dir = std::env::temp_dir();
        let test_file = dir.join("Test");
        let _ = std::fs::write(&test_file, "marker");
        let (_actions, requests) = parse_actions(markdown, Some(&dir));
        assert!(requests.contains(&"crates/core/Cargo.toml".to_string()));
        assert!(requests.contains(&"Test".to_string()));
        let _ = std::fs::remove_file(test_file);
    }

    #[test]
    fn executes_file_write_and_produces_tool_call() {
        let dir =
            std::env::temp_dir().join(format!("action-test-{}", monocode_core::mono::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let actions = vec![Action::WriteFile {
            path: "sub/test.txt".into(),
            content: "hello world".into(),
        }];
        let tools = execute_actions(&actions, &dir);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "write");
        assert_eq!(tools[0].state, ToolState::Completed);
        assert_eq!(
            std::fs::read_to_string(dir.join("sub/test.txt")).unwrap(),
            "hello world"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
