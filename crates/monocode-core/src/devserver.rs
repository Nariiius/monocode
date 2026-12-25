//! Reviewed dev-server launch recipes (FR-050): detect how a project serves
//! itself (package-manager scripts), spawn it, and surface the ready URL.
//! Detection is read-only — nothing runs until a recipe is explicitly
//! spawned (the GPUI terminal / CLI `--run`).
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Recipe {
    pub name: String,
    pub manager: String,
    pub script: String,
    pub argv: Vec<String>,
    pub port: Option<u16>,
    /// `flag` (in the script), `env` (PORT), `default` (framework guess), `none`.
    pub port_source: String,
}
impl Default for Recipe {
    fn default() -> Self {
        Self {
            name: String::new(),
            manager: "npm".into(),
            script: String::new(),
            argv: Vec::new(),
            port: None,
            port_source: "none".into(),
        }
    }
}

const DEV_SCRIPTS: [&str; 8] = [
    "dev",
    "start",
    "serve",
    "preview",
    "develop",
    "watch",
    "storybook",
    "build-storybook",
];
const DEFAULT_PORTS: [(&str, u16); 10] = [
    ("storybook", 6006),
    ("vite preview", 4173),
    ("preview", 4173),
    ("vite", 5173),
    ("next", 3000),
    ("react-scripts", 3000),
    ("nuxt", 3000),
    ("astro", 4321),
    ("ng serve", 4200),
    ("svelte-kit", 5173),
];

fn manager(root: &Path) -> String {
    for (lock, name) in [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lockb", "bun"),
        ("bun.lock", "bun"),
    ] {
        if root.join(lock).exists() {
            return name.into();
        }
    }
    "npm".into()
}

fn port_from_tokens(tokens: &[&str]) -> Option<u16> {
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if let Some(v) = tok.strip_prefix("--port=") {
            if let Ok(p) = v.parse() {
                return Some(p);
            }
        } else if tok == "--port" || tok == "-p" {
            if let Some(next) = tokens.get(i + 1) {
                if let Ok(p) = next.parse() {
                    return Some(p);
                }
            }
        }
        i += 1;
    }
    None
}

/// Detect dev-server recipes from `package.json` scripts in `root`.
pub fn detect(root: &Path) -> Vec<Recipe> {
    let Ok(text) = std::fs::read_to_string(root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(scripts) = value.get("scripts").and_then(|s| s.as_object()) else {
        return Vec::new();
    };
    let manager = manager(root);
    let env_port = std::env::var("PORT").ok().and_then(|v| v.parse().ok());
    let mut recipes = Vec::new();
    for name in DEV_SCRIPTS {
        let Some(command) = scripts.get(name).and_then(|v| v.as_str()) else {
            continue;
        };
        let tokens: Vec<&str> = command.split_whitespace().collect();
        let (port, source) = if let Some(p) = port_from_tokens(&tokens) {
            (Some(p), "flag")
        } else if let Some(p) = env_port {
            (Some(p), "env")
        } else {
            let guessed = DEFAULT_PORTS
                .iter()
                .find(|(needle, _)| command.contains(needle))
                .map(|(_, p)| *p);
            (guessed, if guessed.is_some() { "default" } else { "none" })
        };
        recipes.push(Recipe {
            name: name.into(),
            manager: manager.clone(),
            script: command.to_string(),
            argv: vec![manager.clone(), "run".into(), name.into()],
            port,
            port_source: source.into(),
        });
    }
    recipes
}

/// Extract a ready URL from one line of server output, if present.
pub fn scan_url(line: &str) -> Option<String> {
    let start = line.find("http://").or_else(|| line.find("https://"))?;
    let rest = &line[start..];
    let url: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '"' && *c != '\'' && *c != ')')
        .collect();
    let url = url.trim_end_matches(['.', ',', ';']);
    let authority = url.split('/').nth(2)?;
    let hostport = authority.rsplit('@').next()?;
    let (host, port) = hostport.rsplit_once(':')?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    Some(url.to_string())
}

/// Spawn a recipe in `root` with piped stdout (stderr merged into stdout).
pub fn spawn(recipe: &Recipe, root: &Path) -> Result<Child, String> {
    let (program, args) = recipe
        .argv
        .split_first()
        .ok_or("Recipe has an empty command")?;
    Command::new(program)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", recipe.argv.join(" ")))
}

/// Read output lines until a URL appears or the timeout elapses.
pub fn wait_for_url<R: Read + Send + 'static>(reader: R, timeout: Duration) -> Option<String> {
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if let Some(url) = scan_url(&line) {
                    return Some(url);
                }
            }
            Err(_) => return None,
        }
    }
}

pub const HELP: &str = "Monocode dev-server recipes\nUsage: monocode-gpui devserver [path] [--run <script>]\nLists detected dev-server recipes from package.json (nothing runs). --run <script> starts that recipe, prints its ready URL, and stays attached until the server exits (Ctrl-C / kill to stop).\n";

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut run: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "help" | "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--run" => {
                i += 1;
                run = Some(args.get(i).ok_or("--run needs a script name")?.clone());
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown option '{other}'; run devserver help"))
            }
            other => root = Path::new(other).to_path_buf(),
        }
        i += 1;
    }
    let recipes = detect(&root);
    let Some(name) = run else {
        if recipes.is_empty() {
            println!(
                "No dev-server recipes detected in {} (looked for package.json scripts: {}).",
                root.display(),
                DEV_SCRIPTS.join(", ")
            );
            return Ok(());
        }
        for r in &recipes {
            let via = if r.port_source == "none" {
                String::new()
            } else {
                format!(" via {}", r.port_source)
            };
            println!(
                "{}: `{}` (port {}{})",
                r.name,
                r.argv.join(" "),
                r.port.map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
                via
            );
        }
        return Ok(());
    };
    let recipe = recipes.iter().find(|r| r.name == name).ok_or_else(|| {
        format!(
            "No recipe named '{name}' in {}; detected: {}",
            root.display(),
            recipes
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    let mut child = spawn(recipe, &root)?;
    let stdout = child.stdout.take().expect("piped stdout");
    match wait_for_url(stdout, Duration::from_secs(120)) {
        Some(url) => println!("{url}"),
        None => eprintln!("No URL detected within 120s; server output continues in the terminal session that launched it."),
    }
    let _ = child.wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn detect_reads_scripts_manager_and_flag_port() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("package.json"),
            r#"{"scripts":{"dev":"vite --port 5174","build":"tsc","preview":"vite preview"}}"#,
        )
        .unwrap();
        fs::write(dir.path().join("pnpm-lock.yaml"), "").unwrap();
        let recipes = detect(dir.path());
        assert_eq!(recipes.len(), 2);
        let dev = &recipes[0];
        assert_eq!(dev.name, "dev");
        assert_eq!(dev.argv, vec!["pnpm", "run", "dev"]);
        assert_eq!(dev.port, Some(5174));
        assert_eq!(dev.port_source, "flag");
        let preview = &recipes[1];
        assert_eq!(preview.port, Some(4173));
        assert_eq!(preview.port_source, "default");
    }

    #[test]
    fn detect_without_package_json_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(detect(dir.path()).is_empty());
    }

    #[test]
    fn scan_url_extracts_ready_urls_and_rejects_noise() {
        assert_eq!(
            scan_url("  ➜  Local:   http://localhost:5173/"),
            Some("http://localhost:5173/".into())
        );
        assert_eq!(
            scan_url("ready on http://127.0.0.1:3000 done"),
            Some("http://127.0.0.1:3000".into())
        );
        assert_eq!(scan_url("compiling…"), None);
        assert_eq!(scan_url("error: http:// broken"), None);
        assert_eq!(scan_url("see http://example.com/path (docs)"), None);
    }

    #[test]
    fn spawn_and_wait_for_url_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let recipe = Recipe {
            name: "fake".into(),
            manager: "python3".into(),
            script: String::new(),
            argv: vec![
                "python3".into(),
                "-c".into(),
                "import time; print('Local: http://localhost:4321/', flush=True); time.sleep(30)"
                    .into(),
            ],
            port: Some(4321),
            port_source: "flag".into(),
        };
        let mut child = spawn(&recipe, dir.path()).unwrap();
        let stdout = child.stdout.take().unwrap();
        let url = wait_for_url(stdout, Duration::from_secs(10));
        assert_eq!(url.as_deref(), Some("http://localhost:4321/"));
        let _ = child.kill();
        let _ = child.wait();
    }
}
