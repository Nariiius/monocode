//! Disposable real-MV3 integration: never uses a normal browser profile.
use monocode_core::browser::{chromium, remote::Remote};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
fn receive<T>(rx: &async_channel::Receiver<T>) -> Result<T, String> {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        match rx.try_recv() {
            Ok(v) => return Ok(v),
            Err(async_channel::TryRecvError::Closed) => return Err("CDP channel closed".into()),
            Err(_) => {
                if Instant::now() > end {
                    return Err("CDP timed out".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
fn run() -> Result<(), String> {
    let storage = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = tempfile::tempdir().map_err(|e| e.to_string())?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let url = format!(
        "http://{}/fixture",
        listener.local_addr().map_err(|e| e.to_string())?
    );
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stopped = Arc::new(AtomicBool::new(false));
    let stop = stopped.clone();
    let server = std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let mut input = [0; 8192];
                    let _ = stream.read(&mut input);
                    let body="<!doctype html><title>Extension fixture</title><main>Loopback fixture</main>";
                    let _=write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });
    struct Stop(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
            if let Some(t) = self.1.take() {
                let _ = t.join();
            }
        }
    }
    let _server = Stop(stopped, Some(server));
    std::fs::write(source.path().join("manifest.json"),json!({"manifest_version":3,"name":"Monocode disposable MV3 fixture","version":"1.0","permissions":["storage","tabs"],"host_permissions":["http://127.0.0.1/*"],"background":{"service_worker":"worker.js"},"content_scripts":[{"matches":["http://127.0.0.1/*"],"js":["content.js"]}]}).to_string()).map_err(|e|e.to_string())?;
    std::fs::write(source.path().join("worker.js"),r#"chrome.runtime.onMessage.addListener((message,sender,reply)=>{if(message.type!=='fixture')return; (async()=>{await chrome.storage.local.set({marker:'real-worker-storage'});const saved=await chrome.storage.local.get('marker');const tabs=await chrome.tabs.query({});reply({marker:saved.marker,tabs:tabs.length,sender:!!sender.tab});})();return true;});"#).map_err(|e|e.to_string())?;
    std::fs::write(source.path().join("content.js"),r#"chrome.runtime.sendMessage({type:'fixture'},result=>{const node=document.createElement('p');node.id='mv3-result';node.textContent=result?.marker+' tabs='+result?.tabs+' sender='+result?.sender;document.body.appendChild(node);});"#).map_err(|e|e.to_string())?;
    let profile = uuid::Uuid::new_v4().to_string();
    chromium::install(storage.path(), &profile, source.path())?;
    let engine = chromium::Engine::start(storage.path(), &profile, &url)?;
    if chromium::Engine::start(storage.path(), &profile, &url).is_ok() {
        return Err("Same Chromium profile accepted a second owner".into());
    }
    let remote = Remote::connect(
        &engine.endpoint,
        include_str!("../../monocode-gpui/src/browser/page.js"),
    )?;
    let action = |v: Value| receive(&remote.execute(v)).and_then(|v| v);
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let event = receive(&remote.frames)??;
        if event["connected"] == true {
            break;
        }
        if Instant::now() > end {
            return Err("No Chromium connection".into());
        }
    }
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(snapshot) = action(json!({"action":"snapshot"})) {
            let text = snapshot["text"].as_str().unwrap_or_default();
            if text.contains("real-worker-storage tabs=") && text.contains("sender=true") {
                break;
            }
        }
        if Instant::now() > end {
            return Err(
                "MV3 worker/storage/tabs/runtime messaging did not reach content script".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let first = action(json!({"action":"tabs"}))?;
    let initial = first["selected"]
        .as_str()
        .ok_or("No initial selected target")?
        .to_owned();
    let second = action(json!({"action":"new-tab","url":url}))?;
    let new = second["selected"]
        .as_str()
        .ok_or("No created selected target")?
        .to_owned();
    if new == initial {
        return Err("New tab reused its old target".into());
    }
    action(json!({"action":"select-tab","target":initial}))?;
    action(json!({"action":"close-tab","target":new}))?;
    let final_tabs = action(json!({"action":"tabs"}))?;
    if final_tabs["selected"] != initial || final_tabs["tabs"].as_array().map_or(0, Vec::len) != 1 {
        return Err("Real Chromium tab selection/close did not preserve remaining target".into());
    }
    remote.stop();
    drop(remote);
    drop(engine);
    println!("PASS: actual MV3 service worker, chrome.storage, chrome.tabs, runtime messaging, content script, real CDP tab create/select/close, profile lock, owned process cleanup");
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1)
    }
}
