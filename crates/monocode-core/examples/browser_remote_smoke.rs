//! Runs only against a disposable test Chrome endpoint supplied by the runner.
use monocode_core::browser::remote::Remote;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
fn receive<T>(rx: &async_channel::Receiver<T>) -> Result<T, String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match rx.try_recv() {
            Ok(value) => return Ok(value),
            Err(async_channel::TryRecvError::Closed) => {
                return Err("Response channel closed".into())
            }
            Err(_) => {
                if Instant::now() > deadline {
                    return Err("Test response timed out".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().ok_or("Pass disposable CDP endpoint")?;
    let page = args.next().ok_or("Pass disposable loopback fixture URL")?;
    if !endpoint.starts_with("ws://127.0.0.1:") || !page.starts_with("http://127.0.0.1:") {
        return Err("Smoke runner accepts only disposable loopback endpoints".into());
    }
    let remote = Remote::connect(
        &endpoint,
        include_str!("../../monocode-gpui/src/browser/page.js"),
    )?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let frame = receive(&remote.frames)??;
        if frame["connected"] == true {
            break;
        }
        if Instant::now() > deadline {
            return Err("No connected event".into());
        }
    }
    let action = |v: Value| receive(&remote.execute(v)).and_then(|r| r);
    action(json!({"action":"navigate","url":page}))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(snapshot) = action(json!({"action":"snapshot"})) {
            if snapshot["elements"]
                .as_array()
                .is_some_and(|v| v.iter().any(|e| e["selector"] == "#apply"))
            {
                break;
            }
        }
        if Instant::now() > deadline {
            return Err("Fixture page did not load".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    action(json!({"action":"type","selector":"#name","text":"remote-state"}))?;
    action(json!({"action":"click","selector":"#apply"}))?;
    let snapshot = action(json!({"action":"snapshot"}))?;
    if !snapshot["text"]
        .as_str()
        .unwrap_or_default()
        .contains("remote-state")
    {
        return Err("Remote action did not update observed page".into());
    }
    use base64::Engine;
    let capture = action(json!({"action":"screenshot"}))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(capture["data"].as_str().ok_or("No screenshot")?)
        .map_err(|e| e.to_string())?;
    if !bytes.starts_with(b"\x89PNG") {
        return Err("Screenshot was not PNG".into());
    }
    let clipped = action(
        json!({"action":"screenshot","clip":{"x":0,"y":0,"width":100,"height":50,"scale":1}}),
    )?;
    let clipped_bytes = base64::engine::general_purpose::STANDARD
        .decode(clipped["data"].as_str().ok_or("No clipped screenshot")?)
        .map_err(|e| e.to_string())?;
    let clipped_image = image::load_from_memory(&clipped_bytes).map_err(|e| e.to_string())?;
    if (clipped_image.width(), clipped_image.height()) != (100, 50) {
        return Err("Remote element screenshot did not preserve its CSS clip".into());
    }
    let pdf = action(json!({"action":"pdf"}))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(pdf["data"].as_str().ok_or("No PDF")?)
        .map_err(|e| e.to_string())?;
    if !bytes.starts_with(b"%PDF") {
        return Err("PDF capture was not PDF".into());
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let frame = receive(&remote.frames)??;
        if frame["frame"].as_str().is_some_and(|s| !s.is_empty()) {
            break;
        }
        if Instant::now() > deadline {
            return Err("No streamed frame".into());
        }
    }
    remote.stop();
    if action(json!({"action":"click","selector":"#apply"})).is_ok() {
        return Err("Stopped remote browser accepted an action".into());
    }
    println!("PASS: remote CDP navigation, DOM snapshot, type/click, screenshot, clipped element screenshot, PDF, streamed frame and stop");
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
