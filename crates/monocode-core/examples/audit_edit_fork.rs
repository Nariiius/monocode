//! Offline checks against an explicitly copied database; never runs a provider.
use monocode_core::store::{ForkBoundary, ForkTarget, Store};
use std::{collections::BTreeMap, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Pass a disposable audit-monocode.db copy")?,
    )
    .canonicalize()?;
    let temporary = std::env::temp_dir().canonicalize()?;
    if path.file_name().and_then(|name| name.to_str()) != Some("audit-monocode.db")
        || !path.starts_with(temporary)
    {
        return Err(
            "Only a disposable audit-monocode.db under the temporary directory is allowed".into(),
        );
    }
    let store = Store::open_monocode(&path)?;
    let sessions = store.sessions()?;
    let mut forks = 0;
    let mut edits = 0;
    let mut guarded = BTreeMap::<String, usize>::new();
    for session in sessions
        .into_iter()
        .filter(|s| s.provider == "codex" && s.provider_id.is_some() && !s.archived)
    {
        let rows = store.load(session.id)?.rows;
        if !rows.iter().any(|row| row.first && row.role == "user") {
            continue;
        }
        match store.prepare_edit_last_turn(session.id, &rows, None) {
            Ok(edit) => {
                store.validate_edit_last_turn(session.id, &edit)?;
                edits += 1;
            }
            Err(error) => {
                *guarded.entry(format!("edit: {error}")).or_default() += 1;
            }
        }
        match store.prepare_session_fork(session.id, ForkBoundary::Whole) {
            Ok(snapshot) => match store.finish_session_fork(&snapshot, ForkTarget::Portable) {
                Ok(child) => {
                    if store.load(child.id)?.rows != rows || store.load(session.id)?.rows != rows {
                        return Err("Fork/source history differs from the saved snapshot".into());
                    }
                    forks += 1;
                }
                Err(error) => return Err(format!("Unexpected fork failure: {error}").into()),
            },
            Err(error) => {
                *guarded.entry(format!("fork: {error}")).or_default() += 1;
            }
        }
    }
    println!(
        "Copied saved Codex chats: {forks} forks verified; {edits} edit preparations verified"
    );
    for (reason, count) in guarded {
        println!("Guarded ({count}): {reason}");
    }
    Ok(())
}
