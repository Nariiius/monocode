//! Recognize Google's explicit account restriction, never a generic HTTP 403
//! or a mention of its Terms in ordinary provider/assistant text.
use serde_json::Value;

pub(super) fn google_account_restriction(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let payload = raw
        .strip_prefix("Cloud Code Assist API error (403):")
        .map(str::trim)
        .or_else(|| raw.starts_with('{').then_some(raw))?;
    let value: Value = serde_json::from_str(payload).ok()?;
    let error = value.get("error").unwrap_or(&value);
    if error["code"] != 403 || error["status"] != "PERMISSION_DENIED" {
        return None;
    }
    let detail = error["details"].as_array()?.iter().find(|detail| {
        detail["@type"] == "type.googleapis.com/google.rpc.ErrorInfo"
            && detail["reason"] == "TOS_VIOLATION"
            && matches!(
                detail["domain"].as_str(),
                Some("cloudcode-pa" | "cloudcode-pa.googleapis.com")
            )
    })?;
    let appeal = detail["metadata"]["appeal_url"]
        .as_str()
        .and_then(|address| url::Url::parse(address).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && match url.host_str() {
                    Some("forms.gle") => url.path().len() > 1,
                    Some("docs.google.com") => url.path().starts_with("/forms/"),
                    _ => false,
                }
        });
    let mut message = "Google has disabled this account's Antigravity access for a reported Terms of Service violation (403, TOS_VIOLATION).".to_owned();
    if let Some(appeal) = appeal {
        message.push_str(" Submit an appeal to Google: ");
        message.push_str(appeal.as_str());
    } else {
        message.push_str(" Follow the appeal instructions in Google's restriction notice.");
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn restriction() -> String {
        format!(
            "Cloud Code Assist API error (403): {}",
            json!({"error":{
                "code":403,
                "message":"This service has been disabled in this account for violation of Terms of Service. Please submit an appeal to continue using this product.",
                "status":"PERMISSION_DENIED",
                "details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"TOS_VIOLATION","domain":"cloudcode-pa","metadata":{"appeal_url":"https://forms.gle/hGzM9MEUv2azZsrb9"}}]
            }})
        )
    }

    #[test]
    fn structured_google_restriction_has_concise_guidance_and_reported_appeal_link() {
        let raw = restriction();
        let message = google_account_restriction(&raw).unwrap();
        assert!(message.contains("Google has disabled this account's Antigravity access"));
        assert!(message.contains("TOS_VIOLATION"));
        assert!(message.contains("https://forms.gle/hGzM9MEUv2azZsrb9"));
        assert!(!message.contains("@type"));
        assert!(crate::usage::Limit::from_error(&message).is_none());
    }

    #[test]
    fn generic_permissions_quota_expiry_and_quoted_tos_are_unchanged() {
        let raw = restriction();
        for error in [
            "Cloud Code Assist API error (403): permission denied".to_owned(),
            raw.replace("TOS_VIOLATION", "IAM_PERMISSION_DENIED"),
            raw.replace("TOS_VIOLATION", "QUOTA_EXCEEDED"),
            raw.replace("TOS_VIOLATION", "ACCESS_TOKEN_EXPIRED"),
            raw.replace("cloudcode-pa", "unrelated.googleapis.com"),
            format!("The documentation quotes this example: {raw}"),
            serde_json::to_string(&raw).unwrap(),
            "TOS_VIOLATION is described in the Terms of Service.".to_owned(),
        ] {
            assert!(google_account_restriction(&error).is_none(), "{error}");
        }
    }

    #[test]
    fn restriction_does_not_promote_an_untrusted_or_non_https_appeal_link() {
        for url in [
            "http://forms.gle/appeal",
            "https://forms.gle.evil.example/appeal",
            "https://user@forms.gle/appeal",
            "javascript:alert(1)",
        ] {
            let raw = restriction().replace("https://forms.gle/hGzM9MEUv2azZsrb9", url);
            let message = google_account_restriction(&raw).unwrap();
            assert!(!message.contains(url));
            assert!(message.contains("Google's restriction notice"));
        }
    }
}
