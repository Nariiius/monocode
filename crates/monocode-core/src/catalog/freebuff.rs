//! Live Freebuff catalog. Persist stable keys, never account-bound model handles.
use super::*;

pub(super) fn models() -> Result<Vec<Model>, String> {
    let config = std::env::var_os("FREEBUFF_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| crate::accounts::home().map(|home| home.join(".config/manicode")))
        .ok_or("Cannot locate Freebuff settings")?;
    let token = token(&config)?;
    let response = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(10))
        .build()
        .get("https://www.codebuff.com/api/v1/freebuff/models")
        .set("Authorization", &format!("Bearer {token}"))
        .set("x-freebuff-catalog-protocol", "1")
        .set("x-freebuff-client", "cli")
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(code, _) => format!("Freebuff model catalog returned HTTP {code}"),
            ureq::Error::Transport(error) => format!(
                "Cannot connect to the Freebuff model catalog: {}",
                error.kind()
            ),
        })?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the Freebuff model catalog")?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("Freebuff model catalog is too large".into());
    }
    let catalog: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Freebuff returned an invalid model catalog")?;
    parse(&catalog, crate::time::now_ms())
}

pub(crate) fn token(config: &std::path::Path) -> Result<String, String> {
    let credentials_path = config.join("credentials.json");
    let credentials: Value = std::fs::read(&credentials_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let token = if let Some(token) = credentials["default"]["authToken"].as_str() {
        token.to_owned()
    } else if credentials["default"]["tokenStore"] == "keychain" {
        #[cfg(target_os = "macos")]
        {
            let output = Command::new("/usr/bin/security")
                .args(["find-generic-password", "-s", "freebuff-cli", "-a"])
                .arg(&credentials_path)
                .arg("-w")
                .output()
                .map_err(|_| "Cannot read Freebuff sign-in from Keychain")?;
            if !output.status.success() {
                return Err("Cannot read Freebuff sign-in from Keychain".into());
            }
            String::from_utf8(output.stdout)
                .map_err(|_| "Freebuff sign-in is unreadable")?
                .trim()
                .to_owned()
        }
        #[cfg(not(target_os = "macos"))]
        return Err("Freebuff Keychain sign-in requires macOS".into());
    } else {
        std::env::var("CODEBUFF_API_KEY").map_err(|_| "Sign in with Freebuff to load its models")?
    };
    Ok(token)
}

fn parse(catalog: &Value, now: u64) -> Result<Vec<Model>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut models: Vec<Model> = catalog["rows"]
        .as_array()
        .ok_or("Freebuff model catalog has no rows")?
        .iter()
        .filter(|row| row["access"] == "open" && row["opensAt"].as_u64().is_none_or(|at| at <= now))
        .filter_map(|row| {
            let id = row["key"].as_str().filter(|key| {
                key.starts_with("m-") && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })?;
            if !seen.insert(id) {
                return None;
            }
            let name = row["displayName"]
                .as_str()
                .filter(|name| !name.trim().is_empty())?;
            let mut model = super::model(id, name);
            model.efforts = row["efforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            model.default_effort = row["defaultEffort"]
                .as_str()
                .filter(|effort| model.efforts.iter().any(|value| value == effort))
                .map(str::to_owned);
            model.thinking = !model.efforts.is_empty() || row["reasoningEffort"].is_string();
            model.default = catalog["recommendedKey"] == id;
            model.metadata = Some(insights::ModelMetadata {
                limits: row["contextWindow"].as_u64().map(|context| ModelLimits {
                    context: Some(context),
                    output: None,
                }),
                ..Default::default()
            });
            Some(model)
        })
        .collect();
    if models.is_empty() {
        return Err("Freebuff has no available models for this account".into());
    }
    if !models.iter().any(|model| model.default) {
        let fallback = models
            .iter()
            .position(|model| catalog["fallbackKey"] == model.id)
            .unwrap_or(0);
        models[fallback].default = true;
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uses_stable_keys_and_account_availability_without_retaining_handles() {
        let models = parse(&json!({"recommendedKey":"m-slow","rows":[
            {"key":"m-fast","handle":"fbm1.private","displayName":"Fast","access":"open","efforts":["low","high","max"],"defaultEffort":"high","contextWindow":1048576},
            {"key":"m-slow","displayName":"Slow","access":"open"},
            {"key":"m-paid","displayName":"Paid","access":"locked"},
            {"key":"m-future","displayName":"Future","access":"open","opensAt":2000},
            {"key":"fbm1.not-a-key","displayName":"Invalid","access":"open"},
            {"key":"m-fast","displayName":"Duplicate","access":"open"}
        ]}), 1000).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].efforts, ["low", "high", "max"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("high"));
        assert_eq!(
            models[0]
                .metadata
                .as_ref()
                .unwrap()
                .limits
                .as_ref()
                .unwrap()
                .context,
            Some(1048576)
        );
        assert!(models[1].default);
        assert!(!serde_json::to_string(&models).unwrap().contains("fbm1"));
    }
    #[test]
    fn falls_back_only_to_an_available_model_and_rejects_empty_catalogs() {
        let models = parse(
            &json!({"recommendedKey":"m-locked","fallbackKey":"m-b","rows":[
                {"key":"m-a","displayName":"A","access":"open"},
                {"key":"m-b","displayName":"B","access":"open"}
            ]}),
            0,
        )
        .unwrap();
        assert!(!models[0].default);
        assert!(models[1].default);
        assert!(parse(&json!({"rows":[]}), 0).is_err());
    }
}
