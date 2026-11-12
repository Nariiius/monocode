//! Owned Chromium process for extensions that need Chrome APIs/service workers.
//! Every engine directory belongs to one Monocode worktree and website profile.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub background: Option<String>,
}
fn directory(worktree: &Path, profile: &str) -> Result<PathBuf, String> {
    uuid::Uuid::parse_str(profile).map_err(|_| "Invalid website profile identity")?;
    Ok(worktree.join("chromium").join(profile))
}
pub fn extensions(worktree: &Path, profile: &str) -> Result<Vec<Extension>, String> {
    let path = directory(worktree, profile)?.join("extensions.json");
    if !path.exists() {
        return Ok(vec![]);
    }
    let all: Vec<Extension> =
        serde_json::from_slice(&crate::documents::read(&path)?).map_err(|e| e.to_string())?;
    for e in &all {
        uuid::Uuid::parse_str(&e.id).map_err(|_| "Invalid installed extension identity")?;
    }
    Ok(all)
}
/// Copy a selected unpacked extension so later source changes cannot silently
/// widen the permissions the user reviewed. Refuse links and special files.
pub fn review(source: &Path) -> Result<Value, String> {
    serde_json::from_slice(&crate::documents::read(&source.join("manifest.json"))?)
        .map_err(|e| e.to_string())
}
pub fn install(worktree: &Path, profile: &str, source: &Path) -> Result<Extension, String> {
    install_reviewed(worktree, profile, source, None)
}
pub fn install_reviewed(
    worktree: &Path,
    profile: &str,
    source: &Path,
    expected: Option<&Value>,
) -> Result<Extension, String> {
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let manifest: Value =
        serde_json::from_slice(&crate::documents::read(&source.join("manifest.json"))?)
            .map_err(|e| e.to_string())?;
    if manifest["manifest_version"] != 3 {
        return Err("Chromium extension mode requires Manifest V3. Manifest V2 is retired by current Chromium.".into());
    }
    if expected.is_some_and(|v| v != &manifest) {
        return Err("Extension manifest changed after review; select it again".into());
    }
    let name = manifest["name"]
        .as_str()
        .filter(|n| !n.trim().is_empty())
        .ok_or("Extension name is missing")?
        .to_owned();
    if manifest["version"].as_str().is_none() {
        return Err("Extension version is missing".into());
    }
    let root = directory(worktree, profile)?;
    let id = uuid::Uuid::new_v4().to_string();
    let destination = root.join("extensions").join(&id);
    let stage_parent = root.join("extensions");
    std::fs::create_dir_all(&stage_parent).map_err(|e| e.to_string())?;
    let stage = tempfile::tempdir_in(&stage_parent).map_err(|e| e.to_string())?;
    let mut budget = 64 * 1024 * 1024;
    let mut count = 0;
    copy(&source, stage.path(), &mut budget, &mut count, 0)?;
    let staged: Value = serde_json::from_slice(&crate::documents::read(
        &stage.path().join("manifest.json"),
    )?)
    .map_err(|e| e.to_string())?;
    if staged != manifest {
        return Err("Extension manifest changed while installing; select it again".into());
    }
    let permissions = [
        "permissions",
        "host_permissions",
        "optional_permissions",
        "optional_host_permissions",
    ]
    .into_iter()
    .flat_map(|k| manifest[k].as_array().into_iter().flatten())
    .filter_map(Value::as_str)
    .map(str::to_owned)
    .collect();
    let extension = Extension {
        id: id.clone(),
        name,
        permissions,
        background: manifest["background"]["service_worker"]
            .as_str()
            .map(str::to_owned),
    };
    std::fs::rename(stage.path(), &destination).map_err(|e| e.to_string())?;
    let mut all = extensions(worktree, profile)?;
    all.push(extension.clone());
    let mut file = tempfile::NamedTempFile::new_in(&root).map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.persist(root.join("extensions.json"))
        .map_err(|e| e.to_string())?;
    Ok(extension)
}
fn copy(
    source: &Path,
    dest: &Path,
    budget: &mut u64,
    count: &mut usize,
    depth: usize,
) -> Result<(), String> {
    if depth > 32 {
        return Err("Extension directory nesting exceeds 32 levels".into());
    }
    for entry in std::fs::read_dir(source).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        *count += 1;
        if *count > 10_000 {
            return Err("Extension contains more than 10,000 files".into());
        }
        let target = dest.join(entry.file_name());
        if kind.is_dir() {
            std::fs::create_dir(&target).map_err(|e| e.to_string())?;
            copy(&entry.path(), &target, budget, count, depth + 1)?;
        } else if kind.is_file() {
            let bytes = crate::documents::read(&entry.path())?;
            *budget = budget
                .checked_sub(bytes.len() as u64)
                .ok_or("Extension exceeds 64 MB")?;
            std::fs::write(target, bytes).map_err(|e| e.to_string())?;
        } else {
            return Err("Unpacked extensions cannot contain symlinks or special files".into());
        }
    }
    Ok(())
}
/// Chrome branded builds no longer accept --load-extension. Prefer the real
/// Chromium/Chrome for Testing binaries that explicitly support unpacked loads.
pub fn executable() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("MONOCODE_CHROMIUM_BINARY") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err("MONOCODE_CHROMIUM_BINARY does not name a browser executable".into());
    }
    let mut choices = vec![
        PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        PathBuf::from(
            "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ),
    ];
    if let Some(home) = crate::accounts::home() {
        let cache = home.join("Library/Caches/ms-playwright");
        if let Ok(entries) = std::fs::read_dir(cache) {
            let mut roots = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("chromium-"))
                })
                .collect::<Vec<_>>();
            roots.sort();
            roots.reverse();
            for root in roots {
                for suffix in ["chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing","chrome-mac/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing","chrome-mac-arm64/Chromium.app/Contents/MacOS/Chromium","chrome-mac/Chromium.app/Contents/MacOS/Chromium","chrome-linux/chrome","chrome-linux64/chrome"]{choices.push(root.join(suffix));}
            }
        }
    }
    choices.into_iter().find(|p|p.is_file()).ok_or_else(||"Install Chromium or Chrome for Testing, or set MONOCODE_CHROMIUM_BINARY to its executable. Your regular Chrome profile will never be used.".into())
}
struct OwnedProcess(Child);
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.0.id() as i32), libc::SIGKILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub struct Engine {
    _process: OwnedProcess,
    _lock: std::fs::File,
    pub endpoint: String,
}
impl Engine {
    pub fn start(worktree: &Path, profile: &str, initial: &str) -> Result<Self, String> {
        let root = directory(worktree, profile)?;
        let all = extensions(worktree, profile)?;
        if all.is_empty() {
            return Err(
                "Install an unpacked Chrome extension for this website profile first".into(),
            );
        }
        let data = root.join("data");
        std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        if root.to_string_lossy().contains(',') {
            return Err("Chromium extension storage paths cannot contain commas".into());
        }
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("engine.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|_| "Another Monocode Chromium engine owns this profile")?;
        // A stale endpoint can never be mistaken for this new child.
        let port_file = data.join("DevToolsActivePort");
        if port_file.exists() {
            std::fs::remove_file(&port_file).map_err(|e| e.to_string())?;
        }
        let paths = all
            .iter()
            .map(|e| root.join("extensions").join(&e.id))
            .collect::<Vec<_>>();
        if paths.iter().any(|p| !p.join("manifest.json").is_file()) {
            return Err("An installed extension is missing; reinstall it".into());
        }
        let joined = paths
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join(",");
        let mut command = Command::new(executable()?);
        command
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                "--disable-search-engine-choice-screen",
            ])
            .arg(format!("--user-data-dir={}", data.display()))
            .arg(format!("--disable-extensions-except={joined}"))
            .arg(format!("--load-extension={joined}"))
            .arg(super::address(initial)?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::process::isolate(&mut command);
        let mut process = OwnedProcess(command.spawn().map_err(|e| e.to_string())?);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if process.0.try_wait().map_err(|e| e.to_string())?.is_some() {
                return Err("Chromium exited before creating its private browser endpoint".into());
            }
            if let Ok(bytes) = std::fs::read_to_string(&port_file) {
                let mut lines = bytes.lines();
                if let (Some(port), Some(path)) = (
                    lines.next().and_then(|p| p.parse::<u16>().ok()),
                    lines.next(),
                ) {
                    if path.starts_with("/devtools/browser/") {
                        return Ok(Self {
                            _process: process,
                            _lock: lock,
                            endpoint: format!("ws://127.0.0.1:{port}{path}"),
                        });
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err("Chromium did not start within 20 seconds. Close another Monocode engine for this profile and try again.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extension_install_is_profile_scoped_immutable_and_rejects_links() {
        let root = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let a = uuid::Uuid::new_v4().to_string();
        let b = uuid::Uuid::new_v4().to_string();
        std::fs::write(src.path().join("manifest.json"),r#"{"manifest_version":3,"name":"Example","version":"1.0","permissions":["storage","tabs"],"background":{"service_worker":"worker.js"}}"#).unwrap();
        std::fs::write(
            src.path().join("worker.js"),
            "globalThis.realExtension=true",
        )
        .unwrap();
        let e = install(root.path(), &a, src.path()).unwrap();
        assert_eq!(extensions(root.path(), &a).unwrap().len(), 1);
        assert!(extensions(root.path(), &b).unwrap().is_empty());
        assert_eq!(e.background.as_deref(), Some("worker.js"));
        assert_eq!(e.permissions, vec!["storage", "tabs"]);
        std::fs::write(src.path().join("worker.js"), "changed").unwrap();
        assert_eq!(
            std::fs::read_to_string(
                directory(root.path(), &a)
                    .unwrap()
                    .join("extensions")
                    .join(e.id)
                    .join("worker.js")
            )
            .unwrap(),
            "globalThis.realExtension=true"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", src.path().join("bad")).unwrap();
            assert!(install(root.path(), &b, src.path()).is_err());
        }
        assert!(extensions(root.path(), "../outside").is_err());
    }
}
