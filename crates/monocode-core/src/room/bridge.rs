//! A capability scoped to one room participant. Credentials never enter storage
//! or prompts; the agent can use either the CLI or the native MCP tools.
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
                let Ok(mut stream) = stream else {
                    break;
                };
                if active.fetch_add(1, Ordering::Relaxed) >= 16 {
                    active.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let send = send.clone();
                let key = key.clone();
                let active = active.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                    let result = (|| {
                        let mut raw = String::new();
                        BufReader::new((&stream).take(128 * 1024))
                            .read_line(&mut raw)
                            .map_err(|e| e.to_string())?;
                        let wire: Value =
                            serde_json::from_str(&raw).map_err(|_| "Invalid room request")?;
                        let actor = wire["actor"]
                            .as_str()
                            .filter(|s| s.len() <= 128)
                            .ok_or("Missing room identity")?;
                        if wire["token"].as_str() != Some(token(&key, actor).as_str()) {
                            return Err("Room capability expired".into());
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
                        .map_err(|_| "Room is busy")?;
                        result
                            .recv_timeout(Duration::from_secs(180))
                            .map_err(|_| "The room stopped waiting; inspect its transcript")?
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
            ("MONOCODE_ROOM_ENDPOINT", self.endpoint.clone()),
            ("MONOCODE_ROOM_TOKEN", token(&self.secret, actor)),
            ("MONOCODE_ROOM_ACTOR", actor.into()),
            ("MONOCODE_ROOM_EXE", executable.into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v))
        .collect()
    }
}
pub const HELP: &str = "Monocode room tools\nUsage: monocode-gpui room ACTION --json '{...}' [--request-id ID]\nOr --input - to read JSON from stdin.\nagents {}\nhistory {}\nask {agent,question}\nreview {agent,request}\nhand_off {agent,message}\nEvery ask and reply appears in the shared conversation. Side answers are text-only and cannot edit files. hand_off queues the next editing turn; end your turn after calling it. The agent's reply comes back to you. At most three requests between user messages. Stop cancels the chain. Never print the inherited room credentials.\n";
fn request(action: &str, input: Value, id: &str) -> Result<Value, String> {
    let endpoint =
        std::env::var("MONOCODE_ROOM_ENDPOINT").map_err(|_| "No room capability for this turn")?;
    let address: std::net::SocketAddr = endpoint.parse().map_err(|_| "Invalid room endpoint")?;
    if !address.ip().is_loopback() {
        return Err("Room endpoint must be local".into());
    }
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(185)))
        .map_err(|e| e.to_string())?;
    let wire = json!({"actor": std::env::var("MONOCODE_ROOM_ACTOR").map_err(|_| "Room identity missing")?, "token":std::env::var("MONOCODE_ROOM_TOKEN").map_err(|_| "Room capability missing")?, "id":id,"action":action,"input":input});
    writeln!(stream, "{wire}").map_err(|e| e.to_string())?;
    let mut raw = String::new();
    BufReader::new(stream.take(256 * 1024))
        .read_line(&mut raw)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&raw).map_err(|_| "Invalid room reply".into())
}
pub fn client(args: &[String]) -> Result<Value, String> {
    let action = args.first().map(String::as_str).unwrap_or("help");
    if matches!(action, "help" | "--help" | "-h") {
        return Ok(json!({"ok":true,"help":HELP}));
    }
    let mut input = json!({});
    let mut id = crate::mono::new_id();
    let mut options = args[1..].chunks_exact(2);
    for pair in &mut options {
        match pair[0].as_str() {
            "--request-id" => id = pair[1].clone(),
            "--json" => input = serde_json::from_str(&pair[1]).map_err(|e| e.to_string())?,
            "--input" if pair[1] == "-" => {
                let mut raw = String::new();
                std::io::stdin()
                    .take(128 * 1024)
                    .read_to_string(&mut raw)
                    .map_err(|e| e.to_string())?;
                input = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            }
            _ => return Err("Unknown room option; run room help".into()),
        }
    }
    if !options.remainder().is_empty() {
        return Err("Room options require values".into());
    }
    request(action, input, &id)
}
pub fn mcp_server(environment: &HashMap<String, String>) -> Option<Value> {
    environment.get("MONOCODE_ROOM_ENDPOINT")?;
    Some(json!({"command":environment.get("MONOCODE_ROOM_EXE")?,"args":["room-mcp"]}))
}
pub fn acp_server(environment: &HashMap<String, String>) -> Option<Value> {
    let mut server = mcp_server(environment)?;
    server["name"] = "monocode_room".into();
    server["env"] = [
        "MONOCODE_ROOM_ENDPOINT",
        "MONOCODE_ROOM_TOKEN",
        "MONOCODE_ROOM_ACTOR",
        "MONOCODE_ROOM_EXE",
    ]
    .into_iter()
    .map(|key| json!({"name":key,"value":environment.get(key)}))
    .collect::<Vec<_>>()
    .into();
    Some(server)
}
pub fn configure_codex(command: &mut std::process::Command, environment: &HashMap<String, String>) {
    let Some(server) = mcp_server(environment) else {
        return;
    };
    for field in ["command", "args"] {
        command.args([
            "-c",
            &format!("mcp_servers.monocode_room.{field}={}", server[field]),
        ]);
    }
    command.args(["-c", "mcp_servers.monocode_room.env_vars=[\"MONOCODE_ROOM_ENDPOINT\",\"MONOCODE_ROOM_TOKEN\",\"MONOCODE_ROOM_ACTOR\",\"MONOCODE_ROOM_EXE\"]"]);
    command.args(["-c", "mcp_servers.monocode_room.tool_timeout_sec=180"]);
    // Coordination uses already-added participants. A handed-off working turn
    // retains the conversation's file and command permissions.
    command.args([
        "-c",
        "mcp_servers.monocode_room.default_tools_approval_mode=\"approve\"",
    ]);
}
pub fn mcp_stdio() -> Result<(), String> {
    for line in std::io::stdin().lock().lines() {
        let value: Value =
            serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let Some(id) = value.get("id").cloned() else {
            continue;
        };
        let result = match value["method"].as_str().unwrap_or("") {
            "initialize" => {
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"monocode_room","version":"1"}})
            }
            "tools/list" => json!({"tools": ([
                ("agents","List this room's agents and their IDs",json!({})),
                ("history","Read recent public room conversation and exchanges",json!({})),
                ("ask","Ask another room agent a question; it sees the conversation and answers without tools",json!({"agent":{"type":"string"},"question":{"type":"string"}})),
                ("review","Ask for an independent text-only review of captured changes; no room conversation is supplied",json!({"agent":{"type":"string"},"request":{"type":"string"}})),
                ("hand_off","Hand the next editing turn to another agent. End your own turn after calling this; its reply returns to you",json!({"agent":{"type":"string"},"message":{"type":"string"}}))
            ].into_iter().map(|(name,description,properties)| {
                let required=properties.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
                json!({"name":format!("room_{name}"),"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":matches!(name,"agents"|"history"),"destructiveHint":false,"openWorldHint":false}})
            }).collect::<Vec<_>>())}),
            "tools/call" => {
                let name = value["params"]["name"]
                    .as_str()
                    .unwrap_or("")
                    .strip_prefix("room_")
                    .unwrap_or("");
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
    }
    Ok(())
}
