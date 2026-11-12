//! Read-only history audit into a separate ledger; never opens a provider CLI.
use monocode_core::{session_discovery, store::Store, usage_import};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        return Err("scan_usage SOURCE_PROFILE NEW_LEDGER_PATH".into());
    }
    let source = PathBuf::from(&args[0])
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let ledger = PathBuf::from(&args[1]);
    if !ledger.is_absolute() || ledger.starts_with(&source) || ledger.exists() {
        return Err("Audit ledger must be a new absolute path outside the source profile".into());
    }
    let store = Store::read_monocode(&source.join("monocode.db"))?;
    let sources = session_discovery::default_sources(&store)?;
    println!("Configured history sources: {}", sources.len());
    let cancel = Arc::new(AtomicBool::new(false));
    let timeout = cancel.clone();
    let (finish, receive) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if receive.recv_timeout(Duration::from_secs(180)).is_err() {
            timeout.store(true, Ordering::Release);
        }
    });
    let started = Instant::now();
    let mut last = Instant::now() - Duration::from_secs(2);
    let report = usage_import::refresh_with_progress(&ledger, &sources, &cancel, |progress| {
        if last.elapsed() >= Duration::from_secs(2) {
            println!(
                "{:?}: {} files, {} imported, {} duplicates ({:.1}s)",
                progress.phase,
                progress.files_scanned,
                progress.receipts_imported,
                progress.receipts_duplicate,
                started.elapsed().as_secs_f64()
            );
            last = Instant::now();
        }
    });
    let _ = finish.send(());
    println!(
        "Completed: cancelled={}, files={}, imported={}, duplicates={}, ambiguous={}, errors={}, elapsed={:.2}s",
        report.cancelled,
        report.total_scanned,
        report.total_imported,
        report.total_duplicate,
        report.total_ambiguous,
        report.total_errors,
        started.elapsed().as_secs_f64()
    );
    if report.cancelled {
        return Err("Audit reached its deadline or was cancelled".into());
    }
    Ok(())
}
