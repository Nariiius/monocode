//! Qwen's normal web interface, hosted by the native app. This transport has
//! no API keys, session cookies, private endpoints, or account failover.
use super::*;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Runs against the visible, account-isolated web page on the UI thread.
/// The worker forwards the resulting ordinary provider events to its caller.
pub struct Call {
    pub uploads: Vec<Value>,
    pub request: Request,
    pub cancel: Arc<AtomicBool>,
    pub events: mpsc::Sender<Result<Vec<Event>, String>>,
}

fn bridge() -> &'static Mutex<Option<async_channel::Sender<Call>>> {
    static BRIDGE: OnceLock<Mutex<Option<async_channel::Sender<Call>>>> = OnceLock::new();
    BRIDGE.get_or_init(Default::default)
}

/// Install the native host once per application store. Replacing a host closes
/// its pending queue; a turn is never silently replayed on the replacement.
pub fn connect() -> async_channel::Receiver<Call> {
    let (sender, receiver) = async_channel::bounded(32);
    *bridge().lock().unwrap_or_else(|e| e.into_inner()) = Some(sender);
    receiver
}

pub fn connected() -> bool {
    bridge()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|sender| !sender.is_closed())
}

pub fn run(
    request: Request,
    cancel: Arc<AtomicBool>,
    controls: Option<mpsc::Receiver<Control>>,
    probe: bool,
    emit: impl FnMut(Vec<Event>) -> Result<(), String>,
) -> Result<Option<Value>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Stopped".into());
    }
    if probe {
        return Err(
            "Qwen Web uses the model selected on its website; there is no API catalog".into(),
        );
    }
    if request.settings.text_only {
        return Err("Qwen Web does not run background title or summary requests".into());
    }
    let sender = bridge()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("Open Qwen Web in the native Monocode app before sending")?;
    run_on(&sender, request, cancel, controls, emit)
}

fn run_on(
    sender: &async_channel::Sender<Call>,
    request: Request,
    cancel: Arc<AtomicBool>,
    controls: Option<mpsc::Receiver<Control>>,
    mut emit: impl FnMut(Vec<Event>) -> Result<(), String>,
) -> Result<Option<Value>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Stopped".into());
    }
    let files = crate::composer::web_attachments(
        &request.prompt,
        &request.cwd.to_string_lossy(),
        &request.settings.attachments,
    )?;
    let uploads = files.iter().map(|path| {
        Ok(json!({
            "name": path.file_name().and_then(|n| n.to_str()).ok_or("Invalid attachment filename")?,
            "mime": crate::composer::image_mime(path).unwrap_or_else(|| {
                match path.extension().and_then(|e| e.to_str()) {
                    Some("pdf") => "application/pdf",
                    Some("json") => "application/json",
                    _ => "text/plain",
                }
            }),
            "data": crate::composer::image_data(path)?
        }))
    }).collect::<Result<Vec<Value>, String>>()?;
    if let Some(id) = request.provider_id.as_deref() {
        thread_for(id, &request.settings.account.id)?;
    }
    let (events, received) = mpsc::channel();
    sender
        .try_send(Call {
            uploads,
            request,
            cancel: cancel.clone(),
            events,
        })
        .map_err(|_| {
            "Qwen Web is unavailable or its request queue is full. No message was sent."
        })?;
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Stopped".into());
        }
        if let Some(controls) = &controls {
            while let Ok(control) = controls.try_recv() {
                if let Decision::Steer(message) = control.decision {
                    emit(vec![Event::FollowUpFailed {
                        id: message.id,
                        error: "Qwen Web cannot steer a response in progress. Queue this message for the next turn.".into(),
                    }])?;
                }
            }
        }
        match received.recv_timeout(Duration::from_millis(40)) {
            Ok(Ok(events)) => {
                let done = events.iter().any(|event| matches!(event, Event::Done));
                if let Err(error) = emit(events) {
                    cancel.store(true, Ordering::Release);
                    return Err(error);
                }
                if done {
                    return Ok(None);
                }
            }
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Qwen Web closed before the turn completed. Check the web conversation before retrying; the message may already have been sent.".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if started.elapsed() > Duration::from_secs(15 * 60) {
                    cancel.store(true, Ordering::Release);
                    return Err("Qwen Web did not complete in 15 minutes. Check the web conversation before retrying; no message was resent.".into());
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u8,
    account: String,
    url: String,
}

/// Stable web conversation identity. A thread is bound to the account that
/// created it; selecting another account requires an explicit context handoff.
pub fn binding(account: &str, url: &str) -> Result<String, String> {
    validate_account(account)?;
    let url = valid_thread(url)?;
    serde_json::to_string(&Binding {
        version: 1,
        account: account.into(),
        url,
    })
    .map_err(|e| e.to_string())
}

pub fn thread_for(encoded: &str, account: &str) -> Result<String, String> {
    validate_account(account)?;
    let saved: Binding = serde_json::from_str(encoded).map_err(|_| {
        "Qwen Web conversation identity is unreadable; open its web chat before continuing"
    })?;
    if saved.version != 1 || saved.account != account {
        return Err("This Qwen Web conversation belongs to another account. Switch back or start a new web conversation with a context handoff.".into());
    }
    valid_thread(&saved.url)
}

fn validate_account(account: &str) -> Result<(), String> {
    if account.is_empty()
        || account.len() > 100
        || !account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid Qwen Web account identity".into());
    }
    Ok(())
}

fn valid_thread(text: &str) -> Result<String, String> {
    let url = url::Url::parse(text).map_err(|_| "Invalid Qwen Web conversation URL")?;
    if url.scheme() != "https"
        || url.host_str() != Some("chat.qwen.ai")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Qwen Web can resume only an exact https://chat.qwen.ai/c/ conversation URL".into(),
        );
    }
    let id = url
        .path()
        .strip_prefix("/c/")
        .ok_or("Invalid Qwen Web conversation path")?;
    let id = uuid::Uuid::parse_str(id).map_err(|_| "Invalid Qwen Web conversation identifier")?;
    Ok(format!("https://chat.qwen.ai/c/{id}"))
}

pub const PAGE_SCRIPT: &str = include_str!("qwen_web_page.js");

/// Wrap a DOM action for WebKit's existing JSON result decoder. The script
/// checks the top-level origin before inspecting or changing the page.
pub fn source(action: &str, input: &Value) -> String {
    let action = serde_json::to_string(action).expect("serialize action");
    format!(
        "JSON.stringify((()=>{{try{{const run={PAGE_SCRIPT};return {{result:run({action},{input})}}}}catch(e){{return {{error:String(e.message||e)}}}}}})())"
    )
}

pub fn estimate_tokens(texts: &[String]) -> u64 {
    let tokenizer = tiktoken_rs::o200k_base_singleton();
    texts
        .iter()
        .map(|text| tokenizer.encode_ordinary(text).len() as u64)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    const THREAD: &str = "https://chat.qwen.ai/c/6e0c431d-13fc-41e1-b2ee-e7e74616e316";
    #[test]
    fn qwen_binding_keeps_account_and_origin_boundaries() {
        let binding = binding("default", THREAD).unwrap();
        assert_eq!(thread_for(&binding, "default").unwrap(), THREAD);
        assert!(thread_for(&binding, "another-account").is_err());
        for url in [
            "https://claude.ai/chat/6e0c431d-13fc-41e1-b2ee-e7e74616e316",
            "https://chat.qwen.ai.evil.test/c/6e0c431d-13fc-41e1-b2ee-e7e74616e316",
            "https://user@chat.qwen.ai/c/6e0c431d-13fc-41e1-b2ee-e7e74616e316",
            "https://chat.qwen.ai/c/not-a-thread",
            "https://chat.qwen.ai/c/6e0c431d-13fc-41e1-b2ee-e7e74616e316?token=x",
            "http://chat.qwen.ai/c/6e0c431d-13fc-41e1-b2ee-e7e74616e316",
        ] {
            assert!(self::binding("default", url).is_err(), "{url}");
        }
        assert!(self::binding("../outside", THREAD).is_err());
    }
    #[test]
    fn qwen_adapter_and_result_wrapper_parse_without_executing_a_page() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            ctx.eval::<(), _>(format!("const adapter=({PAGE_SCRIPT});"))
                .unwrap();
            let result: String = ctx.eval(source("status", &json!({}))).unwrap();
            let result: Value = serde_json::from_str(&result).unwrap();
            assert!(result["error"].is_string());
        });
        assert!(!Kind::QwenWeb.is_acp());
        assert!(!Kind::QwenWeb.subscription_usage());
        assert!(!supports_compact(Kind::QwenWeb));
    }
}
