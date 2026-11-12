//! Explicit connection to a user-provided DevTools endpoint. Page execution,
//! HTTP, WebSocket, DNS and loopback stay on that browser's host. Only rendered
//! frames, bounded observations and user/agent inputs cross this connection.
use serde_json::{json, Value};
use std::{
    net::TcpStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};

pub fn endpoint_url(endpoint: &str) -> Result<url::Url, url::ParseError> {
    url::Url::parse(endpoint)
}
pub struct Remote {
    commands: async_channel::Sender<Command>,
    pub frames: async_channel::Receiver<Result<Value, String>>,
    stop: Arc<AtomicBool>,
    connection: Arc<std::sync::Mutex<Option<TcpStream>>>,
}
struct Command {
    input: Value,
    reply: async_channel::Sender<Result<Value, String>>,
}
impl Remote {
    pub fn connect(endpoint: &str, script: &str) -> Result<Self, String> {
        let url = url::Url::parse(endpoint).map_err(|e| e.to_string())?;
        if !matches!(url.scheme(), "ws" | "wss") {
            return Err("Provide a ws:// or wss:// DevTools endpoint".into());
        }
        if url.scheme() == "ws"
            && !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"))
        {
            return Err(
                "Use wss:// for remote endpoints, or forward the endpoint to localhost with SSH"
                    .into(),
            );
        }
        let endpoint = endpoint.to_owned();
        let script = script.to_owned();
        let (commands, rx) = async_channel::bounded::<Command>(32);
        let (tx, frames) = async_channel::bounded(8);
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        let connection = Arc::new(std::sync::Mutex::new(None));
        let socket_control = connection.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let parsed = url::Url::parse(&endpoint).map_err(|e| e.to_string())?;
                let host = parsed.host_str().ok_or("Endpoint has no host")?;
                let port = parsed
                    .port_or_known_default()
                    .ok_or("Endpoint has no port")?;
                use std::net::ToSocketAddrs;
                let address = (host, port)
                    .to_socket_addrs()
                    .map_err(|e| e.to_string())?
                    .next()
                    .ok_or("Endpoint could not be resolved")?;
                let tcp = TcpStream::connect_timeout(&address, Duration::from_secs(10))
                    .map_err(|e| e.to_string())?;
                if running.load(Ordering::SeqCst) {
                    return Err("Remote browser stopped".into());
                }
                *socket_control
                    .lock()
                    .map_err(|_| "Remote socket unavailable")? =
                    Some(tcp.try_clone().map_err(|e| e.to_string())?);
                tcp.set_read_timeout(Some(Duration::from_secs(8)))
                    .map_err(|e| e.to_string())?;
                tcp.set_write_timeout(Some(Duration::from_secs(8)))
                    .map_err(|e| e.to_string())?;
                let (socket, _) = tungstenite::client_tls_with_config(
                    &endpoint,
                    tcp,
                    Some(
                        tungstenite::protocol::WebSocketConfig::default()
                            .max_message_size(Some(24 * 1024 * 1024)),
                    ),
                    None,
                )
                .map_err(|_| {
                    "Remote browser handshake failed; verify the endpoint and its access policy"
                        .to_owned()
                })?;
                let mut client = Client {
                    socket,
                    id: 0,
                    session: None,
                    target: None,
                    script,
                    stop: running.clone(),
                };
                if parsed.path().contains("/devtools/browser/") {
                    let targets = client.call("Target.getTargets", json!({}))?;
                    let target = targets["targetInfos"]
                        .as_array()
                        .and_then(|v| v.iter().find(|v| v["type"] == "page"))
                        .and_then(|v| v["targetId"].as_str())
                        .ok_or("Remote browser has no page target")?;
                    let attach = client.call(
                        "Target.attachToTarget",
                        json!({"targetId":target,"flatten":true}),
                    )?;
                    client.session = attach["sessionId"].as_str().map(str::to_owned);
                    client.target = Some(target.to_owned());
                }
                client.call("Page.enable", json!({}))?;
                client.call("Runtime.enable", json!({}))?;
                client.call(
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({"source":client.script}),
                )?;
                client.inject()?;
                let _ = tx.try_send(Ok(json!({"connected":true})));
                let mut next_frame = Instant::now();
                while !running.load(Ordering::SeqCst) {
                    while let Ok(command) = rx.try_recv() {
                        if running.load(Ordering::SeqCst) {
                            let _ = command.reply.try_send(Err("Remote browser stopped".into()));
                            break;
                        }
                        let result = client.action(command.input);
                        let _ = command.reply.try_send(result);
                    }
                    if next_frame <= Instant::now() {
                        let frame = client.call(
                            "Page.captureScreenshot",
                            json!({"format":"jpeg","quality":65,"captureBeyondViewport":false}),
                        );
                        match frame {
                            Ok(frame) => {
                                let mut status = client
                                    .action(json!({"action":"status"}))
                                    .unwrap_or(Value::Null);
                                if client.target.is_some() {
                                    if let Ok(targets) =
                                        client.browser_call("Target.getTargets", json!({}))
                                    {
                                        status["chromeTargets"] = targets["targetInfos"].clone();
                                        status["chromeSelected"] = json!(client.target);
                                    }
                                }
                                let _ =
                                    tx.try_send(Ok(json!({"frame":frame["data"],"status":status})));
                            }
                            Err(e) => {
                                let _ = tx.try_send(Err(e));
                            }
                        }
                        next_frame = Instant::now() + Duration::from_millis(400);
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                let _ = client.socket.close(None);
                Ok::<_, String>(())
            })();
            if let Err(e) = result {
                let _ = tx.try_send(Err(e));
            }
        });
        Ok(Self {
            commands,
            frames,
            stop,
            connection,
        })
    }
    pub fn execute(&self, input: Value) -> async_channel::Receiver<Result<Value, String>> {
        let (tx, rx) = async_channel::bounded(1);
        if input.to_string().len() > super::MAX_WIRE {
            let _ = tx.try_send(Err("Remote request exceeds 4 MB".into()));
            return rx;
        }
        if self
            .commands
            .try_send(Command {
                input,
                reply: tx.clone(),
            })
            .is_err()
        {
            let _ = tx.try_send(Err("Remote browser queue is full or closed".into()));
        }
        rx
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.commands.close();
        if let Ok(connection) = self.connection.lock() {
            if let Some(socket) = connection.as_ref() {
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        self.stop();
    }
}
struct Client {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    id: u64,
    session: Option<String>,
    target: Option<String>,
    script: String,
    stop: Arc<AtomicBool>,
}
impl Client {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        if self.stop.load(Ordering::SeqCst) {
            return Err("Remote browser stopped".into());
        }
        self.id += 1;
        let id = self.id;
        let mut wire = json!({"id":id,"method":method,"params":params});
        if let Some(session) = &self.session {
            wire["sessionId"] = session.clone().into();
        }
        self.socket
            .send(Message::Text(wire.to_string().into()))
            .map_err(|_| "Remote browser disconnected")?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            let message = self
                .socket
                .read()
                .map_err(|e| format!("Remote browser read failed: {e}"))?;
            if let Message::Text(text) = message {
                let value: Value =
                    serde_json::from_str(&text).map_err(|_| "Remote browser sent invalid JSON")?;
                if value["id"].as_u64() == Some(id) {
                    if value["error"].is_object() {
                        return Err(value["error"]["message"]
                            .as_str()
                            .unwrap_or("Remote command failed")
                            .into());
                    }
                    return Ok(value["result"].clone());
                }
            }
        }
        Err("Remote browser command timed out".into())
    }
    fn browser_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let session = self.session.take();
        let result = self.call(method, params);
        self.session = session;
        result
    }
    fn select_target(&mut self, target: &str) -> Result<Value, String> {
        let available = self.browser_call("Target.getTargets", json!({}))?;
        if !available["targetInfos"].as_array().is_some_and(|v| {
            v.iter()
                .any(|t| t["targetId"] == target && t["type"] == "page")
        }) {
            return Err("Unknown browser page target".into());
        }
        if let Some(old) = self.session.take() {
            let _ = self.browser_call("Target.detachFromTarget", json!({"sessionId":old}));
        }
        let attached = self.browser_call(
            "Target.attachToTarget",
            json!({"targetId":target,"flatten":true}),
        )?;
        self.session = attached["sessionId"].as_str().map(str::to_owned);
        self.target = Some(target.into());
        self.call("Page.enable", json!({}))?;
        self.call("Runtime.enable", json!({}))?;
        self.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source":self.script}),
        )?;
        self.inject()?;
        Ok(json!({"selected":target}))
    }
    fn inject(&mut self) -> Result<(), String> {
        let script = self.script.clone();
        self.call(
            "Runtime.evaluate",
            json!({"expression":script,"returnByValue":true}),
        )?;
        Ok(())
    }
    fn action(&mut self, input: Value) -> Result<Value, String> {
        match input["action"].as_str().unwrap_or_default() {
            "tabs" => {
                let all = self.browser_call("Target.getTargets", json!({}))?;
                Ok(
                    json!({"tabs":all["targetInfos"].as_array().map(|v|v.iter().filter(|t|t["type"]=="page").cloned().collect::<Vec<_>>()).unwrap_or_default(),"selected":self.target}),
                )
            }
            "select-tab" => {
                self.select_target(input["target"].as_str().ok_or("Provide a page target")?)
            }
            "new-tab" => {
                let url = super::address(input["url"].as_str().unwrap_or("about:blank"))?;
                let created = self.browser_call("Target.createTarget", json!({"url":url}))?;
                self.select_target(
                    created["targetId"]
                        .as_str()
                        .ok_or("Chromium did not create a page")?,
                )
            }
            "close-tab" => {
                let target = input["target"]
                    .as_str()
                    .or(self.target.as_deref())
                    .ok_or("No selected page")?
                    .to_owned();
                let all = self.browser_call("Target.getTargets", json!({}))?;
                let mut rest = all["targetInfos"]
                    .as_array()
                    .map(|v| {
                        v.iter()
                            .filter(|t| t["type"] == "page" && t["targetId"] != target)
                            .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if rest.is_empty() {
                    let new =
                        self.browser_call("Target.createTarget", json!({"url":"about:blank"}))?;
                    if let Some(id) = new["targetId"].as_str() {
                        rest.push(id.into());
                    }
                }
                self.browser_call("Target.closeTarget", json!({"targetId":target}))?;
                if self.target.as_deref() == Some(&target) {
                    self.select_target(&rest[0])?;
                }
                Ok(json!({"closed":target}))
            }
            "navigate" => {
                let url = super::address(input["url"].as_str().unwrap_or_default())?;
                self.call("Page.navigate", json!({"url":url}))
            }
            "reload" | "hard-reload" => self.call(
                "Page.reload",
                json!({"ignoreCache":input["action"]=="hard-reload"}),
            ),
            "back" | "forward" => {
                let h = self.call("Page.getNavigationHistory", json!({}))?;
                let current = h["currentIndex"].as_i64().unwrap_or(0);
                let at = current + if input["action"] == "back" { -1 } else { 1 };
                if at < 0 {
                    return Err("No previous page".into());
                }
                let entry = h["entries"].get(at as usize).ok_or("No history entry")?;
                self.call(
                    "Page.navigateToHistoryEntry",
                    json!({"entryId":entry["id"]}),
                )
            }
            "screenshot" => {
                let mut params = json!({"format":"png","captureBeyondViewport":false});
                if input["clip"].is_object() {
                    params["clip"] = input["clip"].clone();
                }
                self.call("Page.captureScreenshot", params)
            }
            "pdf" => self.call("Page.printToPDF", json!({"printBackground":true})),
            "pointer" => {
                let x = input["x"].as_f64().unwrap_or(0.);
                let y = input["y"].as_f64().unwrap_or(0.);
                self.call(
                    "Input.dispatchMouseEvent",
                    json!({"type":"mousePressed","x":x,"y":y,"button":"left","clickCount":1}),
                )?;
                self.call(
                    "Input.dispatchMouseEvent",
                    json!({"type":"mouseReleased","x":x,"y":y,"button":"left","clickCount":1}),
                )
            }
            "insert-text" => self.call("Input.insertText", json!({"text":input["text"]})),
            "key" => {
                self.call(
                    "Input.dispatchKeyEvent",
                    json!({"type":"keyDown","key":input["key"],"code":input["key"]}),
                )?;
                self.call(
                    "Input.dispatchKeyEvent",
                    json!({"type":"keyUp","key":input["key"],"code":input["key"]}),
                )
            }
            "viewport" => {
                let width = input["width"].as_u64().unwrap_or(1280);
                self.call("Emulation.setDeviceMetricsOverride",json!({"width":width,"height":input["height"].as_u64().unwrap_or(800),"deviceScaleFactor":1,"mobile":width<600}))
            }
            _ => {
                self.inject()?;
                let expression=format!("JSON.stringify((()=>{{try{{return {{result:window.__monocodeBrowser.run({input})}}}}catch(e){{return {{error:String(e.message||e)}}}}}})())");
                let result = self.call(
                    "Runtime.evaluate",
                    json!({"expression":expression,"returnByValue":true}),
                )?;
                if result["exceptionDetails"].is_object() {
                    return Err("Remote page script failed".into());
                }
                let value: Value = serde_json::from_str(
                    result["result"]["value"]
                        .as_str()
                        .ok_or("Remote page did not return a value")?,
                )
                .map_err(|e| e.to_string())?;
                if let Some(e) = value["error"].as_str() {
                    return Err(e.into());
                }
                Ok(value["result"].clone())
            }
        }
    }
}
