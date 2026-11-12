//! Keep the first Rust panic when a native callback subsequently aborts.
pub(crate) fn install() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Avoid request text, credentials and payloads in persistent reports.
        // The source location and stack retain the actionable native failure.
        if let Some(home) = std::env::var_os("HOME") {
            let root = std::path::PathBuf::from(home).join("Library/Logs/Monocode Preview");
            let _ = std::fs::create_dir_all(&root);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
            }
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let path = root.join(format!("panic-{}-{stamp}.txt", std::process::id()));
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_default();
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Ok(mut file) = options.open(path) {
                use std::io::Write;
                let trace = std::backtrace::Backtrace::force_capture().to_string();
                let _ = writeln!(
                    file,
                    "Monocode {}\nPanic at {location}\n{}",
                    env!("CARGO_PKG_VERSION"),
                    trace.chars().take(128 * 1024).collect::<String>()
                );
            }
        }
        original(info);
    }));
}
