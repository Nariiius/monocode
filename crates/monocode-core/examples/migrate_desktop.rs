//! Companion to scripts/migrate-custom-data.py. Credentials stay in the OS
//! keyring and never appear in arguments, files, or this tool's output.
use monocode_core::{desktop_preferences::DesktopPreferences, store::Store};
use std::path::Path;

fn copy_entry(service: &str, from: &str, to: &str) -> Result<bool, String> {
    let source = keyring::Entry::new(service, from).map_err(|e| e.to_string())?;
    let value = match source.get_password() {
        Ok(value) => value,
        Err(keyring::Error::NoEntry) => return Ok(false),
        Err(e) => return Err(format!("Cannot read source Keychain entry: {e}")),
    };
    let target = keyring::Entry::new(service, to).map_err(|e| e.to_string())?;
    match target.get_password() {
        Ok(existing) if existing == value => return Ok(true),
        Ok(_) => {
            return Err("Destination Keychain entry already differs; refusing replacement".into())
        }
        Err(keyring::Error::NoEntry) => (),
        Err(e) => return Err(format!("Cannot check destination Keychain entry: {e}")),
    }
    target.set_password(&value).map_err(|e| e.to_string())?;
    if target.get_password().map_err(|e| e.to_string())? != value {
        return Err("Destination Keychain verification failed".into());
    }
    Ok(true)
}

fn run(mode: &str, source: &Path, destination: &Path) -> Result<(), String> {
    match mode {
        "preferences" => {
            let count = DesktopPreferences::load(source).export_snapshot(destination)?;
            let original = Store::read_monocode(&source.join("monocode.db"))?;
            let target = Store::open_monocode(&destination.join("monocode.db"))?;
            monocode_core::inbox::ViewState::load(&original).save(&target)?;
            println!("Exported {count} desktop preference keys");
        }
        "mobile-keychain" => {
            let config = source.join("mobile-access.json");
            if !config.is_file() {
                println!("No mobile configuration to transfer");
                return Ok(());
            }
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&config).map_err(|e| e.to_string())?)
                    .map_err(|_| "Invalid source mobile configuration")?;
            let paired = value["devices"].as_array().map_or(0, Vec::len);
            let copied = copy_entry(
                "com.monocode.mobile",
                &format!("desktop:{}", config.display()),
                &format!(
                    "desktop:{}",
                    destination.join("mobile-access.json").display()
                ),
            )?;
            if !copied && paired > 0 {
                return Err("Paired phone identity is absent from the source Keychain".into());
            }
            println!("Mobile identity copied and verified: {copied}; paired devices: {paired}");
        }
        "verify" => {
            let store = Store::read_monocode(&destination.join("monocode.db"))?;
            let preferences = store.desktop_preferences().ok_or("No preference reader")?;
            if !preferences.is_available() {
                return Err("Migrated preferences were not loaded".into());
            }
            let book = store.provider_accounts()?;
            let accounts: usize = book.accounts.len();
            let sessions = store.sessions()?.len();
            println!("Verified {sessions} saved conversations and {accounts} registered provider accounts");
        }
        _ => return Err("Expected preferences, mobile-keychain, or verify".into()),
    }
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("migrate_desktop MODE SOURCE_DIRECTORY DESTINATION_DIRECTORY");
        std::process::exit(2);
    }
    if let Err(error) = run(&args[1], Path::new(&args[2]), Path::new(&args[3])) {
        eprintln!("Migration helper: {error}");
        std::process::exit(1);
    }
}
