//! Loopback capability server + MCP stdio bridge for delegation tools.
//! Mirrors the proven room bridge: a per-turn secret token scopes the
//! capability to one conversation; credentials never enter storage or prompts.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

pub struct Call {
    pub actor: String,
    pub id: String,
    pub action: String,
    pub input: Value,
    pub reply: mpsc::Sender<Result<Value, String>>,
}

pub struct Server {
    endpoint: String,
    secret: Arc<String>,
    stop: Arc<AtomicBool>,
}

fn token(secret: &str, actor: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{secret}:{actor}")))
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.endpoint);
    }
}

fn wait_for(action: &str) -> Duration {
    match action {
        // Editing workers may legitimately run for many minutes.
        "delegate_task" => Duration::from_secs(1800),
        "steer_task" => Duration::from_secs(30),
        "message_agent" => Duration::from_secs(30),
        "plan_create" | "plan_status" | "plan_complete" | "project_tasks" | "delegate_async" => {
            Duration::from_secs(30)
        }
        _ => Duration::from_secs(600),
    }
}

impl Server {
    pub fn start() -> Result<(Self, mpsc::Receiver<Call>), String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let endpoint = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let secret = Arc::new(format!(
            "{}{}",
            crate::mono::new_id(),
            crate::mono::new_id()
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let (send, receive) = mpsc::sync_channel(16);
        let key = secret.clone();
        let stopped = stop.clone();
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else { break };
                if active.fetch_add(1, Ordering::Relaxed) >= 16 {
                    active.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let send = send.clone();
                let key = key.clone();
                let active = active.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1805)));
                    let result = (|| -> Result<Value, String> {
                        let mut raw = String::new();
                        BufReader::new((&stream).take(256 * 1024))
                            .read_line(&mut raw)
                            .map_err(|e| e.to_string())?;
                        let wire: Value =
                            serde_json::from_str(&raw).map_err(|_| "Invalid delegation request")?;
                        let actor = wire["actor"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.len() <= 128)
                            .ok_or("Missing delegation identity")?;
                        if wire["token"].as_str() != Some(token(&key, actor).as_str()) {
                            return Err("Delegation capability expired".into());
                        }
                        let id = wire["id"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.len() <= 128)
                            .ok_or("Missing request ID")?;
                        let action = wire["action"].as_str().ok_or("Missing action")?;
                        let (reply, result) = mpsc::channel();
                        send.try_send(Call {
                            actor: actor.into(),
                            id: id.into(),
                            action: action.into(),
                            input: wire["input"].clone(),
                            reply,
                        })
                        .map_err(|_| "MonoCode is busy; retry the delegation")?;
                        result
                            .recv_timeout(wait_for(action))
                            .map_err(|_| "Delegation was not answered in time; inspect the worker's session before retrying".to_string())?
                    })();
                    let value = match result {
                        Ok(value) => json!({"ok":true,"result":value}),
                        Err(error) => json!({"ok":false,"error":error}),
                    };
                    let _ = writeln!(stream, "{value}");
                    active.fetch_sub(1, Ordering::Relaxed);
                });
            }
        });
        Ok((
            Self {
                endpoint,
                secret,
                stop,
            },
            receive,
        ))
    }

    pub fn environment(&self, actor: &str, executable: &str) -> HashMap<String, String> {
        [
            ("MONOCODE_DELEGATE_ENDPOINT", self.endpoint.clone()),
            ("MONOCODE_DELEGATE_TOKEN", token(&self.secret, actor)),
            ("MONOCODE_DELEGATE_ACTOR", actor.into()),
            ("MONOCODE_DELEGATE_EXE", executable.into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v))
        .collect()
    }
}

pub const HELP: &str = "Monocode delegation tools\nUsage: monocode-gpui delegate ACTION --json '{...}' [--request-id ID]\nOr --input - to read JSON from stdin.\ndelegate_task {provider,model,task,mode?,files?,account?,effort?,verify_commands?,timeout_secs?,preset?}  (model is pinned; never silently changed; blocks until the worker finishes)\ndelegate_async {provider,model,task,mode?,files?,account?,effort?,timeout_secs?}  (fire-and-forget: returns immediately, worker runs in background and messages this session when done — think and talk at the same time)\nreview_changes {provider,model,request,files?,account?,verify_commands?}  (fresh read-only reviewer; returns pass/fail/partial)\nverify_changes {commands:[{argv:[...]}],timeout_secs?}  (deterministic commands + receipt)
steer_task {call_id?,text}  (send a follow-up message to a running delegate worker; call_id from its delegate_task result context, or omit when exactly one is running)
message_agent {to,text}  (queue a message to another MonoCode session by title/provider/id, or @everyone for same-project broadcast; delivery is asynchronous)
plan_create {title?,goal,tasks:[{id?,title,kind:{kind:delegate,provider,model,mode?}|{kind:session,session_id}|{kind:manual},depends_on?}]}  (coordinator: create a dispatch plan; ready delegate tasks start automatically in the app)
plan_status {plan_id?}  (current plan board snapshot)
plan_complete {plan_id?,task_id,success?,result?}  (mark a task finished; newly unblocked tasks dispatch)\nproject_tasks {cwd?}  (everything left in a project: open beads, TODO cards, pending plan tasks — check before picking work)\nNever print the inherited delegation credentials.\n";

fn request(action: &str, input: Value, id: &str) -> Result<Value, String> {
    // Standalone CLI (no GPUI turn capability in env): execute locally
    // through the shared core engine instead of dead-ending.
    let endpoint = match std::env::var("MONOCODE_DELEGATE_ENDPOINT") {
        Ok(endpoint) => endpoint,
        Err(_) => return execute_local(action, input, id),
    };
    let address: std::net::SocketAddr = endpoint
        .parse()
        .map_err(|_| "Invalid delegation endpoint")?;
    if !address.ip().is_loopback() {
        return Err("Delegation endpoint must be local".into());
    }
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(wait_for(action) + Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let wire = json!({
        "actor": std::env::var("MONOCODE_DELEGATE_ACTOR").map_err(|_| "Delegation identity missing")?,
        "token": std::env::var("MONOCODE_DELEGATE_TOKEN").map_err(|_| "Delegation capability missing")?,
        "id": id, "action": action, "input": input,
    });
    writeln!(stream, "{wire}").map_err(|e| e.to_string())?;
    let mut raw = String::new();
    BufReader::new(stream.take(1024 * 1024))
        .read_line(&mut raw)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&raw).map_err(|_| "Invalid delegation reply".into())
}

/// Local execution for the standalone `delegate` CLI: same validation,
/// presets, worker engine, and reply shape as the in-turn bridge path.
fn execute_local(action: &str, input: Value, id: &str) -> Result<Value, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let now = crate::time::now_ms() as i64;
    let cancel = Arc::new(AtomicBool::new(false));
    if action == "delegate_async" {
        // Detached worker: spawn this same binary running a synchronous
        // delegate_task, then return immediately. Standalone results are
        // not meshed back (no app inbox); in-app the bridge path does.
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let spawned = std::process::Command::new(exe)
            .args(["delegate", "delegate_task", "--json", &input.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        return match spawned {
            Ok(_child) => Ok(
                json!({"ok": true, "result": {"spawned": true, "note": "Worker detached in background. In standalone CLI mode its result is not meshed back; inside MonoCode, delegate_async messages this session when done."}}),
            ),
            Err(error) => Err(format!("failed to spawn worker: {error}")),
        };
    }
    if action == "verify_changes" {
        let commands: Vec<crate::delegation::CommandSpec> =
            serde_json::from_value(input.get("commands").cloned().unwrap_or_else(|| json!([])))
                .map_err(|e| format!("Invalid verify_commands: {e}"))?;
        let probe = crate::delegation::DelegateRequest {
            provider: "codex".into(),
            model: Some("verify".into()),
            task: "verify".into(),
            verify_commands: commands.clone(),
            timeout_secs: input.get("timeout_secs").and_then(|v| v.as_u64()),
            ..Default::default()
        };
        let validated = crate::delegation::validate_delegate(&probe)?;
        let receipt = crate::delegation::run_verifier(&cwd, &commands, validated.timeout);
        return Ok(json!({
            "ok": true,
            "result": {"outcome": receipt.verdict().id(), "receipt": receipt},
        }));
    }
    if action == "message_agent" {
        let to = input
            .get("to")
            .and_then(|v| v.as_str())
            .filter(|t| !t.trim().is_empty())
            .ok_or("message_agent requires to")?
            .trim()
            .to_string();
        let text = input
            .get("text")
            .and_then(|v| v.as_str())
            .filter(|t| !t.trim().is_empty())
            .ok_or("message_agent requires text")?
            .trim()
            .to_string();
        let msg = crate::mesh::Message {
            id: crate::mesh::new_message_id(now),
            from_session: 0,
            from_label: "cli".into(),
            to_query: to.clone(),
            text,
            created_at: now,
        };
        crate::mesh::send(&cwd, &msg)?;
        return Ok(json!({
            "ok": true,
            "result": {"outcome": "queued", "message_id": msg.id, "to": to},
        }));
    }
    if action == "project_tasks" {
        let root = input
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| cwd.clone());
        return Ok(json!({"ok": true, "result": crate::orchestrate::project_tasks(&root)}));
    }
    if matches!(action, "plan_create" | "plan_status" | "plan_complete") {
        let root = crate::mesh::resolve_root(&cwd);
        let plans = crate::orchestrate::load_plans(&root);
        let find_plan = |input: &Value,
                         plans: &[crate::orchestrate::Plan]|
         -> Option<crate::orchestrate::Plan> {
            let wanted = input.get("plan_id").and_then(|v| v.as_str());
            plans
                .iter()
                .rev()
                .find(|plan| {
                    wanted.is_none_or(|want| plan.id == want)
                        || plan.tasks.iter().any(|t| {
                            Some(t.id.as_str()) == input.get("task_id").and_then(|v| v.as_str())
                        })
                })
                .cloned()
        };
        return match action {
            "plan_create" => {
                let goal = input
                    .get("goal")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let title = input
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let tasks: Vec<crate::orchestrate::PlanTask> = serde_json::from_value(
                    input.get("tasks").cloned().unwrap_or_else(|| json!([])),
                )
                .map_err(|e| format!("Invalid plan tasks: {e}"))?;
                let plan = crate::orchestrate::create_plan(
                    &root,
                    &title,
                    &goal,
                    0,
                    &cwd.to_string_lossy(),
                    tasks,
                )?;
                Ok(json!({
                    "ok": true,
                    "result": {"plan": plan, "note": "Standalone CLI created the plan; task execution runs inside the MonoCode app."},
                }))
            }
            "plan_status" => match find_plan(&input, &plans) {
                Some(plan) => Ok(json!({"ok": true, "result": {"plan": plan}})),
                None => Err("No such orchestration plan".into()),
            },
            _ => {
                // plan_complete (standalone: mark only, no dispatch)
                let task_id = input
                    .get("task_id")
                    .and_then(|v| v.as_str())
                    .ok_or("plan_complete requires task_id")?
                    .to_string();
                let mut plan = find_plan(&input, &plans).ok_or("No such orchestration plan")?;
                let success = input
                    .get("success")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let result = input
                    .get("result")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                plan.complete(&task_id, success, result);
                crate::orchestrate::update_plan(&root, &plan)?;
                Ok(json!({"ok": true, "result": {"plan": plan}}))
            }
        };
    }
    let review = action == "review_changes";
    let presets = crate::presets::load(&cwd);
    let validated = if review {
        let mut req: crate::delegation::ReviewRequest = serde_json::from_value(input)
            .map_err(|e| format!("Invalid review_changes input: {e}"))?;
        crate::presets::resolve_review(&mut req, &presets)?;
        crate::delegation::validate_review(&req)?
    } else {
        let mut req: crate::delegation::DelegateRequest = serde_json::from_value(input)
            .map_err(|e| format!("Invalid delegate_task input: {e}"))?;
        crate::presets::resolve(&mut req, &presets)?;
        crate::delegation::validate_delegate(&req)?
    };
    // Standalone timeout: cancel the worker when the budget elapses.
    let timer_cancel = cancel.clone();
    let budget = validated.timeout;
    std::thread::spawn(move || {
        std::thread::sleep(budget);
        timer_cancel.store(true, Ordering::Relaxed);
    });
    let settings = crate::delegation::worker_settings(&validated);
    let binary = crate::provider::resolve(validated.kind)
        .ok_or_else(|| validated.kind.unavailable_hint())?;
    let prompt = if review {
        String::new()
    } else {
        crate::delegation::delegate_prompt(&validated, None)
    };
    let request = crate::provider::Request {
        kind: validated.kind,
        binary,
        cwd: cwd.clone(),
        prompt,
        provider_id: None,
        model: Some(validated.model.clone()),
        settings,
    };
    let mut sink = |_: &str| {};
    match crate::delegation::execute_delegate(
        &validated, review, request, &cwd, cancel, None, &mut sink, id,
    ) {
        Ok(value) => Ok(json!({"ok": true, "result": value})),
        Err(error) => Ok(json!({"ok": false, "error": error})),
    }
}

pub fn client(args: &[String]) -> Result<Value, String> {
    let action = args.first().map(String::as_str).unwrap_or("help");
    if matches!(action, "help" | "--help" | "-h") {
        return Ok(json!({"ok":true,"help":HELP}));
    }
    if !matches!(
        action,
        "delegate_task"
            | "review_changes"
            | "verify_changes"
            | "message_agent"
            | "plan_create"
            | "plan_status"
            | "plan_complete"
            | "project_tasks"
            | "delegate_async"
    ) {
        return Err(format!(
            "Unknown delegation action '{action}'; run `delegate help`"
        ));
    }
    let mut input = json!({});
    let mut id = crate::mono::new_id();
    let (pairs, remainder) = args[1..].as_chunks::<2>();
    for pair in pairs {
        match pair[0].as_str() {
            "--request-id" => id = pair[1].clone(),
            "--json" => input = serde_json::from_str(&pair[1]).map_err(|e| e.to_string())?,
            "--input" if pair[1] == "-" => {
                let mut raw = String::new();
                std::io::stdin()
                    .take(256 * 1024)
                    .read_to_string(&mut raw)
                    .map_err(|e| e.to_string())?;
                input = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            }
            _ => return Err("Unknown delegation option; run delegate help".into()),
        }
    }
    if !remainder.is_empty() {
        return Err("Delegation options require values".into());
    }
    request(action, input, &id)
}

/// Instructions for Pi/OMP leads, which have no MCP server registration in
/// MonoCode: the delegation env vars are inherited by the provider process,
/// so its shell tool can run the delegate CLI. Only the executable path is
/// named — endpoint/token values never enter the prompt.
pub fn pi_instructions(environment: &HashMap<String, String>) -> Option<String> {
    let exe = environment.get("MONOCODE_DELEGATE_EXE")?;
    Some(format!(
        "MonoCode delegation is available in this turn. To delegate a scoped subtask to another provider/model, ask a fresh read-only reviewer, or run deterministic verification, use your shell tool: `{exe} delegate delegate_task --json '{{...}}'`, `{exe} delegate review_changes --json '{{...}}'`, or `{exe} delegate verify_changes --json '{{...}}'`. delegate_task requires an explicit pinned model (provider + model + task) and returns the worker's report inline; review_changes never edits files. Run `{exe} delegate help` for the exact JSON shapes. Never print MONOCODE_DELEGATE_* environment values."
    ))
}

pub fn mcp_server(environment: &HashMap<String, String>) -> Option<Value> {
    environment.get("MONOCODE_DELEGATE_ENDPOINT")?;
    Some(json!({"command":environment.get("MONOCODE_DELEGATE_EXE")?,"args":["delegate-mcp"]}))
}
pub fn acp_server(environment: &HashMap<String, String>) -> Option<Value> {
    let mut server = mcp_server(environment)?;
    server["name"] = "monocode_delegate".into();
    server["env"] = [
        "MONOCODE_DELEGATE_ENDPOINT",
        "MONOCODE_DELEGATE_TOKEN",
        "MONOCODE_DELEGATE_ACTOR",
        "MONOCODE_DELEGATE_EXE",
    ]
    .into_iter()
    .map(|key| json!({"name":key,"value":environment.get(key)}))
    .collect::<Vec<_>>()
    .into();
    Some(server)
}
/// OpenCode reads MCP servers from `OPENCODE_CONFIG_CONTENT` JSON. Merge the
/// delegate server into any user-supplied content instead of clobbering it.
pub fn opencode_config_content(environment: &HashMap<String, String>) -> Option<String> {
    let exe = environment.get("MONOCODE_DELEGATE_EXE")?;
    let mut content: Value = environment
        .get("OPENCODE_CONFIG_CONTENT")
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_else(|| json!({}));
    if !content.is_object() {
        content = json!({});
    }
    let mut env_obj = serde_json::Map::new();
    for key in [
        "MONOCODE_DELEGATE_ENDPOINT",
        "MONOCODE_DELEGATE_TOKEN",
        "MONOCODE_DELEGATE_ACTOR",
        "MONOCODE_DELEGATE_EXE",
    ] {
        if let Some(value) = environment.get(key) {
            env_obj.insert(key.into(), json!(value));
        }
    }
    content["mcp"]["monocode_delegate"] = json!({
        "type": "local",
        "command": [exe, "delegate-mcp"],
        "environment": env_obj,
        "enabled": true,
    });
    Some(content.to_string())
}

pub fn configure_codex(command: &mut std::process::Command, environment: &HashMap<String, String>) {
    let Some(server) = mcp_server(environment) else {
        return;
    };
    for field in ["command", "args"] {
        command.args([
            "-c",
            &format!("mcp_servers.monocode_delegate.{field}={}", server[field]),
        ]);
    }
    command.args(["-c", "mcp_servers.monocode_delegate.env_vars=[\"MONOCODE_DELEGATE_ENDPOINT\",\"MONOCODE_DELEGATE_TOKEN\",\"MONOCODE_DELEGATE_ACTOR\",\"MONOCODE_DELEGATE_EXE\"]"]);
    command.args(["-c", "mcp_servers.monocode_delegate.tool_timeout_sec=1800"]);
    command.args([
        "-c",
        "mcp_servers.monocode_delegate.default_tools_approval_mode=\"approve\"",
    ]);
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type":"object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": {
            "readOnlyHint": name == "verify_changes",
            "destructiveHint": false,
            "openWorldHint": false,
        },
    })
}

pub fn mcp_stdio() -> Result<(), String> {
    for line in std::io::stdin().lock().lines() {
        let value: Value =
            serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let Some(id) = value.get("id").cloned() else {
            continue;
        };
        let provider_ids = [
            "codex",
            "claude",
            "cursor",
            "antigravity",
            "kiro",
            "omp",
            "pi",
            "opencode",
            "grok",
            "devin",
            "hermes",
            "fx",
        ];
        let result = match value["method"].as_str().unwrap_or("") {
            "initialize" => {
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"monocode_delegate","version":"1"}})
            }
            "tools/list" => json!({"tools": [
                tool(
                    "delegate_task",
                    "Run a scoped subtask on another provider/model/account inside MonoCode and get its structured report back. The model is pinned exactly as given and never silently changed. mode: shared (default, edits same checkout), worktree (isolated checkout), read_only (inspection only, cannot edit).",
                    json!({
                        "provider":{"type":"string","enum":provider_ids,"description":"Provider CLI that runs the worker"},
                        "model":{"type":"string","description":"Exact model id to pin for the worker"},
                        "account":{"type":"string","description":"Optional named account on that provider"},
                        "effort":{"type":"string"},
                        "mode":{"type":"string","enum":["read_only","shared","worktree"]},
                        "task":{"type":"string","description":"Complete, self-contained subtask instructions"},
                        "files":{"type":"array","items":{"type":"string"},"description":"Project-relative file scopes the worker may touch"},
                        "verify_commands":{"type":"array","items":{"type":"object","properties":{"argv":{"type":"array","items":{"type":"string"}}},"required":["argv"],"additionalProperties":false},"description":"Deterministic commands run after the worker; receipt attached"},
                        "timeout_secs":{"type":"integer","minimum":10,"maximum":1800},
                        "preset":{"type":"string","description":"Named delegation preset supplying provider/model/mode defaults (explicit fields win). Builtins: review-kiro, worker-cursor, worker-codex, explore-opencode; project presets live in .monocode/delegation-presets.json"},
                    }),
                    &["provider", "model", "task"],
                ),
                tool(
                    "review_changes",
                    "Spawn a fresh read-only reviewer (optionally on another provider) to check current changes against a request. Returns pass/fail/partial with file:line findings and what could not be checked. The reviewer cannot edit files.",
                    json!({
                        "provider":{"type":"string","enum":provider_ids},
                        "model":{"type":"string","description":"Exact model id to pin for the reviewer"},
                        "account":{"type":"string"},
                        "effort":{"type":"string"},
                        "request":{"type":"string","description":"What the author was asked to do"},
                        "files":{"type":"array","items":{"type":"string"}},
                        "verify_commands":{"type":"array","items":{"type":"object","properties":{"argv":{"type":"array","items":{"type":"string"}}},"required":["argv"],"additionalProperties":false},"description":"Deterministic commands run before the reviewer; a failure forces FAIL"},
                        "timeout_secs":{"type":"integer","minimum":10,"maximum":1800},
                        "preset":{"type":"string","description":"Named delegation preset supplying provider/model defaults (explicit fields win)"},
                    }),
                    &["provider", "model", "request"],
                ),
                tool(
                    "delegate_async",
                    "Fire-and-forget delegation: same input as delegate_task, but returns immediately while the worker runs in the background. When it finishes, its result is delivered into this session as a message — delegate parallel work and keep working meanwhile.",
                    json!({
                        "provider":{"type":"string"},
                        "model":{"type":"string"},
                        "task":{"type":"string"},
                        "mode":{"type":"string","enum":["shared","worktree","read_only"]},
                        "files":{"type":"array","items":{"type":"string"}},
                        "account":{"type":"string"},
                        "effort":{"type":"string"},
                        "timeout_secs":{"type":"integer","minimum":10,"maximum":1800},
                    }),
                    &["provider", "model", "task"],
                ),
                tool(
                    "steer_task",
                    "Send a follow-up message to a running delegated worker (it is applied at the worker's next step; text-only workers may only see it afterwards). Use the call_id returned with the delegation, or omit it when exactly one delegation is running.",
                    json!({
                        "call_id":{"type":"string","description":"The running delegate_task call id to steer"},
                        "text":{"type":"string","description":"Follow-up instructions for the worker"},
                    }),
                    &["text"],
                ),
                tool(
                    "message_agent",
                    "Send a message to another MonoCode session (agent mesh). The target session receives it as a follow-up message from you; delivery is asynchronous and the reply only confirms queueing. `to` is a session title, a provider name/id (all sessions on that provider), a numeric session id, or @everyone for same-project broadcast.",
                    json!({
                        "to":{"type":"string","description":"Target session title, provider name/id, numeric id, or @everyone"},
                        "text":{"type":"string","description":"Message text delivered to the target session"},
                    }),
                    &["to", "text"],
                ),
                tool(
                    "plan_create",
                    "Coordinator: create an orchestration plan from a goal. Tasks dispatch automatically when their dependencies finish (delegate tasks run as workers; session tasks are messaged). Returns the plan snapshot.",
                    json!({
                        "title":{"type":"string"},
                        "goal":{"type":"string"},
                        "tasks":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"title":{"type":"string"},"kind":{"type":"string","enum":["delegate","session","manual"]},"provider":{"type":"string"},"model":{"type":"string"},"mode":{"type":"string","enum":["shared","worktree","read_only"]},"session_id":{"type":"integer"},"depends_on":{"type":"array","items":{"type":"string"}}},"required":["title"]}},
                    }),
                    &["goal", "tasks"],
                ),
                tool(
                    "plan_status",
                    "Coordinator: read the current orchestration plan board (task states, dependencies, results).",
                    json!({"plan_id":{"type":"string"}}),
                    &[],
                ),
                tool(
                    "plan_complete",
                    "Coordinator: mark a plan task finished (session/manual tasks complete here; delegate tasks complete automatically). Newly unblocked tasks dispatch immediately.",
                    json!({
                        "plan_id":{"type":"string"},
                        "task_id":{"type":"string"},
                        "success":{"type":"boolean"},
                        "result":{"type":"string"},
                    }),
                    &["task_id"],
                ),
                tool(
                    "project_tasks",
                    "List everything left in a project: open beads, TODO cards, and pending Captain-plan tasks for the cwd. Call this before picking work so sessions auto-discover what remains.",
                    json!({"cwd":{"type":"string"}}),
                    &[],
                ),
                tool(
                    "verify_changes",
                    "Run deterministic verification commands (no model involved) in the current checkout and return a receipt: each argv, exit code, bounded redacted output tails, duration, commit, and a sha256 digest.",
                    json!({
                        "commands":{"type":"array","items":{"type":"object","properties":{"argv":{"type":"array","items":{"type":"string"}}},"required":["argv"],"additionalProperties":false}},
                        "timeout_secs":{"type":"integer","minimum":1,"maximum":1800,"description":"Per-command timeout"},
                    }),
                    &["commands"],
                ),
            ]}),
            "tools/call" => {
                let name = value["params"]["name"].as_str().unwrap_or("");
                let response = request(
                    name,
                    value["params"]["arguments"].clone(),
                    &crate::mono::new_id(),
                );
                match response {
                    Ok(response) => {
                        json!({"content":[{"type":"text","text":response.to_string()}],"isError":response["ok"]!=true})
                    }
                    Err(error) => json!({"content":[{"type":"text","text":error}],"isError":true}),
                }
            }
            _ => json!({}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
        let _ = std::io::stdout().flush();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delegation::{CommandSpec, DelegateRequest, Mode};

    #[test]
    fn bridge_rejects_wrong_token_and_unknown_sessions() {
        let (server, calls) = Server::start().unwrap();
        let env = server.environment("session:7", "/usr/bin/monocode-gpui");
        assert_eq!(env["MONOCODE_DELEGATE_ACTOR"], "session:7");
        assert!(mcp_server(&env).is_some());
        assert!(acp_server(&env).is_some());
        // Wrong token must not reach the GPUI handler.
        let address: std::net::SocketAddr = env["MONOCODE_DELEGATE_ENDPOINT"].parse().unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        writeln!(
            stream,
            "{}",
            json!({"actor":"session:7","token":"wrong","id":"1","action":"delegate_task","input":{}})
        )
        .unwrap();
        let mut raw = String::new();
        BufReader::new(&stream).read_line(&mut raw).unwrap();
        let reply: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(reply["ok"], false);
        assert!(calls.try_recv().is_err());
    }

    #[test]
    fn bridge_round_trips_a_validated_delegate_call() {
        let (server, calls) = Server::start().unwrap();
        let env = server.environment("session:9", "/usr/bin/monocode-gpui");
        let address: std::net::SocketAddr = env["MONOCODE_DELEGATE_ENDPOINT"].parse().unwrap();
        let thread = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(address).unwrap();
            writeln!(
                stream,
                "{}",
                json!({"actor":"session:9","token":env_token(&env),"id":"req-1","action":"delegate_task","input":{"provider":"cursor","model":"muse-ember-1.1","task":"do it"}})
            )
            .unwrap();
            let mut raw = String::new();
            BufReader::new(&stream).read_line(&mut raw).unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()
        });
        fn env_token(env: &HashMap<String, String>) -> String {
            env["MONOCODE_DELEGATE_TOKEN"].clone()
        }
        let call = calls.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(call.actor, "session:9");
        assert_eq!(call.action, "delegate_task");
        let req: DelegateRequest = serde_json::from_value(call.input.clone()).unwrap();
        let v = crate::delegation::validate_delegate(&req).unwrap();
        assert_eq!(v.mode, Mode::ReadOnly);
        assert_eq!(v.model, "muse-ember-1.1");
        call.reply
            .send(Ok(json!({"outcome":"completed","provider":"cursor"})))
            .unwrap();
        let reply = thread.join().unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["result"]["outcome"], "completed");
        let _ = CommandSpec::new(&["true"]);
    }

    /// Live round-trip: bridge client -> capability server -> a handler that
    /// runs a real Codex worker via `provider::run` (the same call the GPUI
    /// handler makes) -> structured reply. Opt-in because it spends a real
    /// subscription turn: `cargo test -p monocode-core live_codex_delegate -- --ignored`
    #[test]
    #[ignore = "live provider: spends a real Codex subscription turn"]
    fn live_codex_delegate_round_trip() {
        use crate::provider::{Event, Kind, Request};
        use std::sync::{atomic::AtomicBool, Arc};
        let model = std::env::var("MONOCODE_CODEX_MODEL").unwrap_or_else(|_| "gpt-6-luna".into());
        let (server, calls) = Server::start().unwrap();
        let env = server.environment("session:live", "/usr/bin/monocode-gpui");
        let address: std::net::SocketAddr = env["MONOCODE_DELEGATE_ENDPOINT"].parse().unwrap();
        let token = env["MONOCODE_DELEGATE_TOKEN"].clone();
        let handler_model = model.clone();
        let handler = std::thread::spawn(move || {
            let call = calls.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(call.action, "delegate_task");
            let req: DelegateRequest = serde_json::from_value(call.input.clone()).unwrap();
            let v = crate::delegation::validate_delegate(&req).unwrap();
            assert_eq!(v.kind, Kind::Codex);
            let settings = crate::agent::Settings {
                access: crate::agent::AccessMode::ReadOnly,
                text_only: true,
                ..Default::default()
            };
            let request = Request {
                kind: v.kind,
                binary: crate::provider::resolve(v.kind).expect("codex installed"),
                cwd: std::env::temp_dir(),
                prompt: crate::delegation::delegate_prompt(&v, None),
                provider_id: None,
                model: Some(handler_model),
                settings,
            };
            let mut answer = String::new();
            let result =
                crate::provider::run(request, Arc::new(AtomicBool::new(false)), |events| {
                    for event in events {
                        if let Event::Text(text) = event {
                            answer.push_str(&text);
                        }
                    }
                    Ok(())
                });
            let reply = match result {
                Ok(()) => Ok(json!({"outcome":"completed","provider":"codex","answer":answer})),
                Err(error) => Err(error),
            };
            let _ = call.reply.send(reply);
        });
        let mut stream = TcpStream::connect(address).unwrap();
        writeln!(
            stream,
            "{}",
            json!({"actor":"session:live","token":token,"id":"live-1","action":"delegate_task","input":{"provider":"codex","model":model,"mode":"read_only","task":"Reply with exactly: DELEGATE_OK"}})
        )
        .unwrap();
        let mut raw = String::new();
        BufReader::new(&stream)
            .take(1024 * 1024)
            .read_line(&mut raw)
            .unwrap();
        handler.join().unwrap();
        let reply: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["result"]["outcome"], "completed");
        let answer = reply["result"]["answer"].as_str().unwrap_or("");
        assert!(answer.contains("DELEGATE_OK"), "worker answer: {answer}");
    }
}
