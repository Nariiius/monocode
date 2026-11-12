//! Claude's normal web interface, hosted by the native app. This transport has
//! no API keys, session cookies, private endpoints, or account failover.
pub mod estimate;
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
            "Claude Web uses the model selected on its website; there is no API catalog".into(),
        );
    }
    if request.settings.text_only {
        return Err("Claude Web does not run background title or summary requests".into());
    }
    let sender = bridge()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("Open Claude Web in the native Monocode app before sending")?;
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
            "Claude Web is unavailable or its request queue is full. No message was sent."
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
                        error: "Claude Web cannot steer a response in progress. Queue this message for the next turn.".into(),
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
                return Err("Claude Web closed before the turn completed. Check the web conversation before retrying; the message may already have been sent.".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if started.elapsed() > Duration::from_secs(15 * 60) {
                    cancel.store(true, Ordering::Release);
                    return Err("Claude Web did not complete in 15 minutes. Check the web conversation before retrying; no message was resent.".into());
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
        "Claude Web conversation identity is unreadable; open its web chat before continuing"
    })?;
    if saved.version != 1 || saved.account != account {
        return Err("This Claude Web conversation belongs to another account. Switch back or start a new web conversation with a context handoff.".into());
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
        return Err("Invalid Claude Web account identity".into());
    }
    Ok(())
}

fn valid_thread(text: &str) -> Result<String, String> {
    let url = url::Url::parse(text).map_err(|_| "Invalid Claude Web conversation URL")?;
    if url.scheme() != "https"
        || url.host_str() != Some("claude.ai")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Claude Web can resume only an exact https://claude.ai/chat/ conversation URL".into(),
        );
    }
    let id = url
        .path()
        .strip_prefix("/chat/")
        .ok_or("Invalid Claude Web conversation path")?;
    let id = uuid::Uuid::parse_str(id).map_err(|_| "Invalid Claude Web conversation identifier")?;
    Ok(format!("https://claude.ai/chat/{id}"))
}

pub const PAGE_SCRIPT: &str = include_str!("claude_web_page.js");

/// Wrap a DOM action for WebKit's existing JSON result decoder. The script
/// checks the top-level origin before inspecting or changing the page.
pub fn source(action: &str, input: &Value) -> String {
    let action = serde_json::to_string(action).expect("serialize action");
    format!(
        "JSON.stringify((()=>{{try{{const run={PAGE_SCRIPT};return {{result:run({action},{input})}}}}catch(e){{return {{error:String(e.message||e)}}}}}})())"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "https://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001";

    fn request() -> Request {
        Request {
            kind: Kind::ClaudeWeb,
            binary: PathBuf::new(),
            cwd: PathBuf::from("/fixture"),
            prompt: "A visible web request".into(),
            provider_id: None,
            model: None,
            settings: Settings::default(),
        }
    }

    #[test]
    fn page_adapter_and_native_wrapper_are_valid_javascript() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            ctx.eval::<rquickjs::Function, _>(format!("({PAGE_SCRIPT})"))
                .expect("the injected DOM adapter must parse before it can act");
            let source = source(
                "prepare",
                &json!({"prompt":"Quoted \" text\nNew line","nonce":"t1"}),
            );
            ctx.eval::<rquickjs::Function, _>(format!("()=>{{{source}}}"))
                .expect("the native JSON evaluation wrapper must parse too");
        });
    }

    #[test]
    fn conversation_bindings_are_exact_origin_and_account_scoped() {
        let saved = binding("account-abc", CHAT).unwrap();
        assert_eq!(thread_for(&saved, "account-abc").unwrap(), CHAT);
        assert!(thread_for(&saved, "account-other").is_err());
        assert!(binding("../account", CHAT).is_err());
        for invalid in [
            "http://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001",
            "https://claude.ai.evil.example/chat/52bf4993-a570-4b23-9779-310c1b2aa001",
            "https://claude.ai:1234/chat/52bf4993-a570-4b23-9779-310c1b2aa001",
            "https://user:password@claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001",
            "https://claude.ai/chat/not-a-thread",
            "https://claude.ai/new",
            "https://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001?redirect=evil",
            "https://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001#fragment",
        ] {
            assert!(binding("default", invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn native_host_events_complete_once_without_a_replayed_request() {
        let (sender, receiver) = async_channel::bounded(1);
        let worker = thread::spawn(move || {
            let call: Call = receiver.recv_blocking().unwrap();
            call.events
                .send(Ok(vec![Event::BeginAssistant, Event::Text("Hello".into())]))
                .unwrap();
            call.events.send(Ok(vec![Event::Done])).unwrap();
            assert!(receiver.try_recv().is_err());
        });
        let mut actual = Vec::new();
        run_on(
            &sender,
            request(),
            Arc::new(AtomicBool::new(false)),
            None,
            |batch| {
                actual.extend(batch);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            actual,
            vec![
                Event::BeginAssistant,
                Event::Text("Hello".into()),
                Event::Done
            ]
        );
        worker.join().unwrap();
    }

    #[test]
    fn web_upload_bridge_preserves_text_pdf_and_image_bytes() {
        use base64::Engine;
        let root = tempfile::tempdir().unwrap();
        let mut request = request();
        request.cwd = root.path().into();
        for (name, data) in [
            ("Test", b"file contents".as_slice()),
            ("document.pdf", b"%PDF-1.7".as_slice()),
            ("photo.png", &[137, 80, 78, 71]),
        ] {
            let path = root.path().join(name);
            std::fs::write(&path, data).unwrap();
            request.settings.attachments.push(path);
        }
        request.prompt = crate::composer::prepare_web_prompt(
            "Inspect",
            &root.path().to_string_lossy(),
            &request.settings.attachments,
        )
        .unwrap();
        assert_eq!(request.prompt, "Inspect");
        let (sender, receiver) = async_channel::bounded(1);
        let worker = thread::spawn(move || {
            let call: Call = receiver.recv_blocking().unwrap();
            assert_eq!(call.uploads.len(), 3);
            for (upload, (name, mime, bytes)) in call.uploads.iter().zip([
                ("Test", "text/plain", b"file contents".as_slice()),
                ("document.pdf", "application/pdf", b"%PDF-1.7".as_slice()),
                ("photo.png", "image/png", &[137, 80, 78, 71]),
            ]) {
                assert_eq!(upload["name"], name);
                assert_eq!(upload["mime"], mime);
                assert_eq!(
                    base64::engine::general_purpose::STANDARD
                        .decode(upload["data"].as_str().unwrap())
                        .unwrap(),
                    bytes
                );
            }
            call.events.send(Ok(vec![Event::Done])).unwrap();
        });
        run_on(
            &sender,
            request,
            Arc::new(AtomicBool::new(false)),
            None,
            |_| Ok(()),
        )
        .unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn closing_or_failing_the_host_never_resends_a_turn() {
        for fail in [false, true] {
            let (sender, receiver) = async_channel::bounded(1);
            let worker = thread::spawn(move || {
                let call: Call = receiver.recv_blocking().unwrap();
                if fail {
                    call.events
                        .send(Err("Submission uncertain".into()))
                        .unwrap();
                }
                drop(call);
                assert!(receiver.try_recv().is_err());
            });
            let result = run_on(
                &sender,
                request(),
                Arc::new(AtomicBool::new(false)),
                None,
                |_| Ok(()),
            );
            assert!(result.is_err());
            worker.join().unwrap();
        }
    }

    #[test]
    fn cancellation_and_emitter_failure_signal_the_web_host() {
        let (sender, receiver) = async_channel::bounded(1);
        let cancel = Arc::new(AtomicBool::new(true));
        assert!(run_on(&sender, request(), cancel, None, |_| Ok(())).is_err());
        assert!(receiver.try_recv().is_err());
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker = thread::spawn(move || {
            let call: Call = receiver.recv_blocking().unwrap();
            call.events.send(Ok(vec![Event::Ready])).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !call.cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(call.cancel.load(Ordering::Acquire));
        });
        assert!(run_on(&sender, request(), cancel, None, |_| Err("closed".into())).is_err());
        assert!(worker_cancel.load(Ordering::Acquire));
        worker.join().unwrap();
    }

    #[test]
    fn request_cannot_resume_a_different_accounts_thread() {
        let (sender, receiver) = async_channel::bounded(1);
        let mut request = request();
        request.provider_id = Some(binding("someone-else", CHAT).unwrap());
        assert!(run_on(
            &sender,
            request,
            Arc::new(AtomicBool::new(false)),
            None,
            |_| Ok(())
        )
        .is_err());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn missing_attachments_are_not_submitted() {
        let (sender, receiver) = async_channel::bounded(1);
        let mut request = request();
        request.settings.attachments = vec![PathBuf::from("/fixture/screenshot.png")];
        let error = run_on(
            &sender,
            request,
            Arc::new(AtomicBool::new(false)),
            None,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(error.contains("screenshot.png"));
        assert!(receiver.try_recv().is_err());
    }
}

/// Local conversation-length estimate using Claude-Usage-Extension's o200k × 1.4
/// method. This measures rendered text only, never billing or remaining quota.
/// Reference: https://github.com/lugia19/Claude-Usage-Extension
pub fn estimate_tokens(texts: &[String]) -> u64 {
    let tokenizer = tiktoken_rs::o200k_base_singleton();
    texts
        .iter()
        .map(|text| ((tokenizer.encode_ordinary(text).len() as f64) * 1.4).round() as u64)
        .sum()
}

#[cfg(test)]
mod token_tests {
    #[test]
    fn estimates_each_message_with_the_extension_multiplier() {
        let messages = vec![
            "Hello world!".into(),
            "日本語のテキスト 🐈".into(),
            String::new(),
        ];
        // Reference values checked against Claude Usage Extension's bundled
        // GPTTokenizer_o200k_base, including multilingual text and emoji.
        assert_eq!(super::estimate_tokens(&messages[..1]), 4);
        assert_eq!(super::estimate_tokens(&messages), 17);
        assert_eq!(super::estimate_tokens(&[]), 0);
    }
}
