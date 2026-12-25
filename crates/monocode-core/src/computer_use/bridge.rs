use super::*;
use std::io::{BufRead, Read, Write};

/// A private local socket proxies requests to the running manager. A copied
/// configuration grants no permissions until its owner is enabled in the UI.
pub struct Server {
    pub endpoint: PathBuf,
    pub token_file: PathBuf,
    capability: PathBuf,
    shutdown: Arc<AtomicBool>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.endpoint);
        let _ = std::fs::remove_file(&self.token_file);
        // A new export may already have replaced this descriptor.
        if std::fs::read(&self.capability)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["endpoint"] == self.endpoint.to_string_lossy().as_ref())
        {
            let _ = std::fs::remove_file(&self.capability);
        }
    }
}
impl Controller {
    pub fn export_mcp(self: &Arc<Self>, executable: &Path) -> Result<(Server, Value), String> {
        #[cfg(unix)]
        {
            use std::os::unix::{fs::PermissionsExt, net::UnixListener};
            let directory = self.root.join("computer-use");
            std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
            let id = uuid::Uuid::new_v4().to_string();
            let endpoint =
                PathBuf::from("/tmp").join(format!("mc-cu-{}-{id}.sock", std::process::id()));
            let token_file = directory.join(format!("client-{id}.token"));
            let token = uuid::Uuid::new_v4().to_string();
            private_file(&token_file, token.as_bytes())?;
            let listener = UnixListener::bind(&endpoint).map_err(|e| e.to_string())?;
            std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let controller = Arc::downgrade(self);
            let shutdown = Arc::new(AtomicBool::new(false));
            let stopped = shutdown.clone();
            std::thread::spawn(move || {
                let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                while !stopped.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if active.load(Ordering::SeqCst) >= 8 {
                                continue;
                            }
                            active.fetch_add(1, Ordering::SeqCst);
                            let active = active.clone();
                            let stopped = stopped.clone();
                            let controller = controller.clone();
                            let token = token.clone();
                            std::thread::spawn(move || {
                                struct Count(Arc<std::sync::atomic::AtomicUsize>);
                                impl Drop for Count {
                                    fn drop(&mut self) {
                                        self.0.fetch_sub(1, Ordering::SeqCst);
                                    }
                                }
                                let _count = Count(active);
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                                let mut stream = stream;
                                let mut line = String::new();
                                let result = (|| {
                                    let mut reader = std::io::BufReader::new(&stream);
                                    reader
                                        .by_ref()
                                        .take(128 * 1024)
                                        .read_line(&mut line)
                                        .map_err(|e| e.to_string())?;
                                    let input: Value =
                                        serde_json::from_str(&line).map_err(|e| e.to_string())?;
                                    if input["token"] != token {
                                        return Err("Invalid local computer-use token".into());
                                    }
                                    if stopped.load(Ordering::SeqCst) {
                                        return Err("This computer-use endpoint was closed".into());
                                    }
                                    let controller = controller
                                        .upgrade()
                                        .ok_or("Computer-use manager is closed")?;
                                    let action: Action =
                                        serde_json::from_value(input["action"].clone())
                                            .map_err(|e| e.to_string())?;
                                    controller.execute("agent", action)
                                })();
                                let response = match result {
                                    Ok(value) => json!({"ok":value}),
                                    Err(error) => json!({"error":error}),
                                };
                                let _ = writeln!(stream, "{response}");
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(25))
                        }
                        Err(_) => break,
                    }
                }
            });
            let capability = directory.join("agent-access.json");
            let temp = directory.join(format!("client-{id}.json"));
            private_file(
                &temp,
                json!({"endpoint":endpoint,"token_file":token_file})
                    .to_string()
                    .as_bytes(),
            )?;
            std::fs::rename(&temp, &capability).map_err(|e| e.to_string())?;
            let config = json!({"mcpServers":{"monocode-computer":{"command":executable,"args":["computer-use-mcp","--endpoint",endpoint,"--token-file",token_file]}}});
            Ok((
                Server {
                    endpoint,
                    token_file,
                    capability,
                    shutdown,
                },
                config,
            ))
        }
        #[cfg(not(unix))]
        {
            let _ = executable;
            Err("Computer-use MCP export currently requires a Unix local socket".into())
        }
    }
}
pub fn mcp_stdio(args: &[String]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let option = |key: &str| {
            args.windows(2)
                .find(|p| p[0] == key)
                .map(|p| PathBuf::from(&p[1]))
                .ok_or_else(|| format!("Missing {key}"))
        };
        let endpoint = option("--endpoint")?;
        let token_file = option("--token-file")?;
        let mut token = String::new();
        std::fs::File::open(token_file)
            .map_err(|e| e.to_string())?
            .take(257)
            .read_to_string(&mut token)
            .map_err(|e| e.to_string())?;
        if token.len() > 256 {
            return Err("Invalid manager token".into());
        }
        let input = std::io::stdin();
        let mut output = std::io::stdout().lock();
        for line in input.lock().lines() {
            let line = line.map_err(|e| e.to_string())?;
            if line.len() > 128 * 1024 {
                return Err("MCP request exceeds 128 KB".into());
            }
            let request: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            let Some(id) = request.get("id") else {
                continue;
            };
            let response = match request["method"].as_str() {
                Some("initialize") => Ok(
                    json!({"protocolVersion":"2024-11-05","serverInfo":{"name":"monocode-computer-use","version":"1"},"capabilities":{"tools":{}}}),
                ),
                Some("ping") => Ok(json!({})),
                Some("tools/list") => Ok(
                    json!({"tools":[{"name":"computer_use","description":"Operate the desktop or emulator through the running Monocode manager. The user must grant Agent control for a selected application or device, or explicitly choose Full computer for all desktop apps. Device grants remain separate. Actions outside the grant are refused. Stop revokes the grant immediately. First inspect windows and then inspect a pid; accessibility node IDs are snapshot-scoped. Credentials use set_text with secret=true and are excluded from recordings. Actions: permissions, windows, inspect{pid}, screenshot{window}, press{node}, set_text{node,text,secret}, key{pid,key,modifiers}, click{pid,x,y}, scroll{pid,lines}, move_window{node,x,y,width,height}, simulator_list, simulator{device,command}, android_list, android{serial,command}, wait{milliseconds}, stop. Simulator command.type values: boot, shutdown, open_url{url}, install{path}, launch{bundle}, terminate{bundle}, screenshot, tap{x,y}, swipe{x1,y1,x2,y2,milliseconds}, text{text,secret}, button{button}, rotate{orientation}, tree. UI actions require optional Facebook idb and idb_companion; device must be the explicitly granted simulator UDID. Android command.type values: tap{x,y}, swipe{x1,y1,x2,y2,milliseconds}, text{text,secret}, key{code}, open_url{url}, install{path}, launch{component}, screenshot, tree, permission{operation:grant|revoke,package,permission}, logcat{lines,filters:[tag:priority]}. Logcat reads 1–2000 lines and exits. App paths must be absolute. Secure input stays on stdin and is excluded from recordings.","inputSchema":{"type":"object","properties":{"action":{"type":"object","description":"A tagged action object, e.g. {action:windows} or {action:inspect,pid:123}","properties":{"action":{"type":"string"}},"required":["action"]}},"required":["action"]}}]}),
                ),
                Some("tools/call") => {
                    if request["params"]["name"] != "computer_use" {
                        Err("Unknown computer-use tool".into())
                    } else {
                        let result = (|| {
                            let mut stream = UnixStream::connect(&endpoint)
                                .map_err(|_| "Monocode computer-use manager is not running")?;
                            stream
                                .set_read_timeout(Some(Duration::from_secs(40)))
                                .map_err(|e| e.to_string())?;
                            writeln!(stream,"{}",json!({"token":token,"action":request["params"]["arguments"]["action"]})).map_err(|e|e.to_string())?;
                            let mut text = String::new();
                            std::io::BufReader::new(stream)
                                .take(16 * 1024 * 1024)
                                .read_line(&mut text)
                                .map_err(|e| e.to_string())?;
                            let value: Value =
                                serde_json::from_str(&text).map_err(|e| e.to_string())?;
                            Ok::<_, String>(
                                json!({"content":[{"type":"text","text":value.to_string()}],"isError":value.get("error").is_some()}),
                            )
                        })();
                        result
                    }
                }
                _ => Err("Unknown MCP method".into()),
            };
            let response = match response {
                Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                Err(message) => {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":message}})
                }
            };
            writeln!(output, "{response}").map_err(|e| e.to_string())?;
            output.flush().map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = args;
        Err("Computer-use MCP requires a local Unix socket".into())
    }
}

/// Send one typed action over the manager's private transport. Tokens remain in
/// private files and on the local socket, never in model prompts or argv.
pub fn request(root: &Path, action: Action) -> Result<Value, String> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let directory = root.join("computer-use");
        let cap: Value = serde_json::from_slice(&crate::documents::read(
            &directory.join("agent-access.json"),
        )?)
        .map_err(|e| e.to_string())?;
        let endpoint = PathBuf::from(cap["endpoint"].as_str().ok_or("Invalid manager endpoint")?);
        if endpoint.parent() != Some(Path::new("/tmp"))
            || !endpoint
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("mc-cu-"))
        {
            return Err("Invalid local manager endpoint".into());
        }
        let token_file = PathBuf::from(
            cap["token_file"]
                .as_str()
                .ok_or("Invalid manager token path")?,
        );
        if token_file.parent() != Some(directory.as_path())
            || !token_file
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("client-"))
        {
            return Err("Manager token belongs to a different profile".into());
        }
        let token = crate::documents::read(&token_file)?;
        if token.len() > 256 {
            return Err("Invalid manager token".into());
        }
        let token = std::str::from_utf8(&token).map_err(|_| "Invalid manager token")?;
        let mut stream = UnixStream::connect(endpoint)
            .map_err(|_| "Open Computer Use in Monocode; its manager is not running")?;
        stream
            .set_read_timeout(Some(Duration::from_secs(40)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        writeln!(stream, "{}", json!({"token":token,"action":action}))
            .map_err(|e| e.to_string())?;
        let mut response = String::new();
        std::io::BufReader::new(stream)
            .take(16 * 1024 * 1024)
            .read_line(&mut response)
            .map_err(|e| e.to_string())?;
        let value: Value = serde_json::from_str(&response).map_err(|e| e.to_string())?;
        if let Some(error) = value["error"].as_str() {
            return Err(error.into());
        }
        Ok(value["ok"].clone())
    }
    #[cfg(not(unix))]
    {
        let _ = (root, action);
        Err("Computer-use requires a local Unix socket".into())
    }
}
pub fn cli(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args[0] == "help" {
        println!("{}", help());
        return Ok(());
    }
    if args[0] == "cua-probe" {
        let binary = crate::desktop_tools::detect()
            .cua_driver
            .ok_or("cua-driver not found (bundled or installed)")?;
        let mut client = crate::cua_backend::CuaClient::spawn(&binary)?;
        let result = client.call(
            "get_desktop_state",
            serde_json::json!({"metadata_only": "display"}),
        )?;
        println!(
            "{}",
            serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let profile = args
        .windows(2)
        .find(|w| w[0] == "--profile")
        .map(|w| PathBuf::from(&w[1]))
        .ok_or("Provide --profile PATH for this Monocode data directory")?;
    if args[0] == "request-access" {
        return crate::access_request::cli(&profile, crate::access_request::COMPUTER_USE, "", args);
    }
    let mut text = String::new();
    std::io::stdin()
        .take(128 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > 128 * 1024 {
        return Err("Computer-use request exceeds 128 KB".into());
    }
    let mut action: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text).map_err(|e| e.to_string())?
    };
    if !action.is_object() {
        return Err("Pass a JSON object over stdin".into());
    }
    action["action"] = args[0].clone().into();
    let action: Action = serde_json::from_value(action).map_err(|e| e.to_string())?;
    println!("{}", request(&profile, action)?);
    Ok(())
}
pub fn help() -> &'static str {
    "computer-use ACTION --profile DATA_DIRECTORY < action.json\nIf permissions shows no transport or no grant, run `computer-use request-access --profile DATA_DIRECTORY --target \"App name\" --reason \"why\"` (use --target full for every desktop app). Monocode asks the user, who approves or rejects in the app; the command prints the answer. Ask once; if denied, do not ask again unless the user asks. Without request-access, the user can open Computer Use with the top-right monitor button, select an app/window or device and enable Agent control, or choose Full computer for all desktop apps. Device grants stay separate; opening a transport does not grant control. Stop revokes access. Actions and JSON fields:\npermissions, windows, inspect{pid}, screenshot{window}, press{node}, set_text{node,text,secret}, key{pid,key,modifiers}, click{pid,x,y}, scroll{pid,lines}, move_window{node,x,y,width,height}, simulator_list, simulator{device,command}, android_list, android{serial,command}, wait{milliseconds}, stop.\nStart with permissions then windows and inspect the selected pid; node IDs are snapshot-scoped, so inspect again after navigation. Set secret=true for credentials; pass all action JSON via stdin, never credentials in argv. Simulator command.type: boot, shutdown, open_url{url}, install{path}, launch{bundle}, terminate{bundle}, screenshot, tap{x,y}, swipe{x1,y1,x2,y2,milliseconds}, text{text,secret}, button{button}, rotate{orientation}, tree. Touch/text/tree require optional idb+idb_companion. Android command.type: tap{x,y}, swipe{x1,y1,x2,y2,milliseconds}, text{text,secret}, key{code}, open_url{url}, install{path}, launch{component}, screenshot, tree, permission{operation:grant|revoke,package,permission}, logcat{lines,filters}. Use absolute app paths. Read screenshots with the model's image tool. Ask the user for missing OS permissions or a target grant; do not bypass them."
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_transport_does_not_grant_control_and_new_exports_survive_old_drop() {
        let root = tempfile::tempdir().unwrap();
        let controller = Controller::new(root.path().to_owned());
        let (old, _) = controller.export_mcp(Path::new("/test/monocode")).unwrap();
        assert!(!controller.enabled());
        assert!(request(root.path(), Action::Windows).is_err());
        let (new, _) = controller.export_mcp(Path::new("/test/monocode")).unwrap();
        drop(old);
        assert!(root.path().join("computer-use/agent-access.json").is_file());
        assert_eq!(request(root.path(), Action::Stop).unwrap()["stopped"], true);
        assert!(!controller.enabled());
        drop(new);
        assert!(!root.path().join("computer-use/agent-access.json").exists());
        assert!(request(root.path(), Action::Stop).is_err());
    }
}
