//! Offline smoke check: scans local histories, prints counts only, sends no prompts.
use monocode_core::{
    session_discovery::{default_sources, Library},
    store::Store,
};
use std::{path::PathBuf, sync::atomic::AtomicBool};
fn main() -> Result<(), String> {
    let root = std::env::var_os("MONOCODE_NATIVE_DATA_DIR")
        .map(PathBuf::from)
        .ok_or("Set MONOCODE_NATIVE_DATA_DIR to an isolated development directory")?;
    let store = Store::open_monocode(&root.join("monocode.db"))?;
    let sources = default_sources(&store)?;
    let mut library = Library::open(&root.join("session-search.sqlite3"))?;
    let report = library.refresh(&sources, &AtomicBool::new(false));
    println!(
        "Indexed: {}, unchanged sources: {}",
        report.indexed, report.unchanged
    );
    for (provider, count) in library.counts()? {
        println!("{provider}: {count}");
    }
    for error in report.errors {
        eprintln!("History source: {error}");
    }
    Ok(())
}
