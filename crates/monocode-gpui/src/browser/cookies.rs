//! Explicit, domain-scoped cookie import. Google sign-in cookies are excluded.
use serde::Deserialize;
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Cookie {
    pub domain: String,
    pub name: String,
    pub value: String,
    #[serde(default = "root")]
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub expiration_date: Option<f64>,
}
fn root() -> String {
    "/".into()
}
fn google(domain: &str) -> bool {
    let domain = domain.trim_start_matches('.');
    domain == "google.com"
        || domain.ends_with(".google.com")
        || domain.starts_with("google.")
        || domain.contains(".google.")
        || domain == "accounts.youtube.com"
}
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Cookie>, String> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("Cookie file exceeds 4 MB".into());
    }
    let text=std::str::from_utf8(bytes).map_err(|_|"Select a JSON or Netscape cookie export. Encrypted browser databases cannot be imported as text.")?;
    let mut cookies: Vec<Cookie> = if text.trim_start().starts_with(['[', '{']) {
        let value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        serde_json::from_value(if value.is_array() {
            value
        } else {
            value["cookies"].clone()
        })
        .map_err(|e| e.to_string())?
    } else {
        let mut out = Vec::new();
        for line in text.lines() {
            let (http_only, line) = if let Some(line) = line.strip_prefix("#HttpOnly_") {
                (true, line)
            } else {
                (false, line)
            };
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let p: Vec<_> = line.split('\t').collect();
            if p.len() != 7 {
                return Err("Expected Netscape cookie rows with seven tab-separated fields".into());
            }
            out.push(Cookie {
                domain: p[0].into(),
                name: p[5].into(),
                value: p[6].into(),
                path: p[2].into(),
                secure: p[3] == "TRUE",
                http_only,
                expiration_date: p[4].parse().ok(),
            });
        }
        out
    };
    cookies.retain(|c| !google(&c.domain.to_ascii_lowercase()));
    if cookies.len() > 2000 {
        return Err("Import up to 2,000 cookies at a time".into());
    }
    for c in &mut cookies {
        c.domain = c.domain.to_ascii_lowercase();
        // Netscape exports encode session cookies with an expiry of zero.
        c.expiration_date = c.expiration_date.filter(|n| n.is_finite() && *n > 0.);
        if c.domain.is_empty()
            || c.name.is_empty()
            || c.domain.contains(['\r', '\n', ';', '/'])
            || c.name.contains(['\r', '\n', ';', '='])
            || c.value.contains(['\r', '\n', ';'])
            || c.path.contains(['\r', '\n', ';'])
            || !c
                .domain
                .trim_start_matches('.')
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return Err("Invalid cookie fields".into());
        }
    }
    Ok(cookies)
}
#[cfg(target_os = "macos")]
pub(super) fn apply(
    web: &objc2_web_kit::WKWebView,
    cookies: Vec<Cookie>,
    clear_google: bool,
    reply: impl FnOnce(Result<usize, String>) + 'static,
) {
    use objc2::rc::Retained;
    use objc2_foundation::{NSArray, NSDictionary, NSHTTPCookie, NSString, NSURL};
    use std::{cell::RefCell, rc::Rc};
    let store = unsafe { web.configuration().websiteDataStore().httpCookieStore() };
    let count = cookies.len();
    let imported: Vec<Retained<NSHTTPCookie>> = cookies
        .iter()
        .flat_map(|c| {
            let mut header = format!(
                "{}={}; Domain={}; Path={}",
                c.name, c.value, c.domain, c.path
            );
            if c.secure {
                header.push_str("; Secure");
            }
            if c.http_only {
                header.push_str("; HttpOnly");
            }
            if let Some(expiry) = c.expiration_date {
                let age = (expiry - chrono::Utc::now().timestamp() as f64).max(0.) as u64;
                header.push_str(&format!("; Max-Age={age}"));
            }
            let dict = NSDictionary::from_slices(
                &[&*NSString::from_str("Set-Cookie")],
                &[&*NSString::from_str(&header)],
            );
            let url = NSURL::URLWithString(&NSString::from_str(&format!(
                "https://{}/",
                c.domain.trim_start_matches('.')
            )));
            url.map(|url| {
                NSHTTPCookie::cookiesWithResponseHeaderFields_forURL(&dict, &url).to_vec()
            })
            .unwrap_or_default()
        })
        .collect();
    if imported.len() != count {
        reply(Err(
            "A cookie was rejected by WebKit. No existing cookies were replaced.".into(),
        ));
        return;
    }
    let domains: Vec<_> = cookies
        .iter()
        .map(|c| c.domain.trim_start_matches('.').to_owned())
        .collect();
    let done = Rc::new(RefCell::new(Some(reply)));
    let store_copy = store.clone();
    let callback = block2::RcBlock::new(move |all: std::ptr::NonNull<NSArray<NSHTTPCookie>>| {
        let all = unsafe { all.as_ref() };
        let deletions: Vec<_> = all
            .iter()
            .filter(|c| {
                let d = c.domain().to_string();
                let d = d.trim_start_matches('.');
                (clear_google && google(d)) || domains.iter().any(|domain| domain == d)
            })
            .collect();
        let remaining = Rc::new(std::cell::Cell::new(deletions.len()));
        let insert: Rc<dyn Fn()> = Rc::new({
            let store = store_copy.clone();
            let imported = imported.clone();
            let done = done.clone();
            move || {
                let refs: Vec<_> = imported.iter().map(|c| &**c).collect();
                let array = NSArray::from_slice(&refs);
                let done = done.clone();
                let completion = block2::RcBlock::new(move || {
                    if let Some(reply) = done.borrow_mut().take() {
                        reply(Ok(count));
                    }
                });
                unsafe {
                    store.setCookies_completionHandler(&array, Some(&completion));
                }
            }
        });
        if deletions.is_empty() {
            insert();
            return;
        }
        for cookie in deletions {
            let remaining = remaining.clone();
            let insert = insert.clone();
            let callback = block2::RcBlock::new(move || {
                remaining.set(remaining.get() - 1);
                if remaining.get() == 0 {
                    insert();
                }
            });
            unsafe {
                store_copy.deleteCookie_completionHandler(&cookie, Some(&callback));
            }
        }
    });
    unsafe {
        store.getAllCookies(&callback);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excludes_google_and_preserves_http_only() {
        let c=parse(b"#HttpOnly_.example.com\tTRUE\t/\tTRUE\t0\tsession\tx\n.google.com\tTRUE\t/\tTRUE\t0\tSID\tprivate\n").unwrap();
        assert_eq!(c.len(), 1);
        assert!(c[0].http_only);
        assert!(c[0].expiration_date.is_none());
        assert!(
            parse(b"[{\"domain\":\"example.com\",\"name\":\"x\",\"value\":\"a\\nb\"}]").is_err()
        );
    }
}
