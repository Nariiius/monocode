//! Failure classification, bounded retry, resume-at-reset scheduling, and
//! the cross-session attention queue (FR-019/020, FR-030/031; NFR-002/003/014).
//!
//! Rules that matter: account-restriction and revoked-auth failures hard-stop
//! immediately and are never retried (retrying a TOS flag escalates it);
//! rate limits resume only after the provider's reset time plus jitter;
//! transient failures retry with a bounded exponential backoff.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailureClass {
    /// Never retry: TOS restriction, revoked auth, banned account.
    HardStop { reason: String, message: String },
    /// Quota/rate limit: wait for the provider-reported reset.
    RateLimited {
        reset_at_ms: Option<i64>,
        message: String,
    },
    /// Network/startup hiccup: bounded exponential backoff applies.
    Transient { message: String },
    /// Unrecognized: bounded retry applies, labelled honestly as unknown.
    Unknown { message: String },
}
impl FailureClass {
    pub fn is_hard_stop(&self) -> bool {
        matches!(self, Self::HardStop { .. })
    }
    pub fn message(&self) -> &str {
        match self {
            Self::HardStop { message, .. }
            | Self::RateLimited { message, .. }
            | Self::Transient { message }
            | Self::Unknown { message } => message,
        }
    }
}

/// Extract a plausible unix reset timestamp (seconds 10 digits or ms 13
/// digits) appearing near the word "reset" in provider text.
fn parse_reset_ms(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    let mut best: Option<i64> = None;
    for (idx, _) in lower.match_indices("reset") {
        let window = &lower[idx..(idx + 240).min(lower.len())];
        let mut digits = String::new();
        for ch in window.chars() {
            if ch.is_ascii_digit() {
                digits.push(ch);
            } else if !digits.is_empty() {
                break;
            }
        }
        // The first digit-run after "reset" may be a time like "14:32";
        // keep scanning the window's digit runs for an epoch-shaped one.
        for run in window.split(|c: char| !c.is_ascii_digit()) {
            if run.len() == 13 {
                if let Ok(v) = run.parse::<i64>() {
                    if v > 1_577_836_800_000 {
                        best = Some(v);
                        break;
                    }
                }
            } else if run.len() == 10 {
                if let Ok(v) = run.parse::<i64>() {
                    if v > 1_577_836_800 {
                        best = Some(v * 1000);
                        break;
                    }
                }
            }
        }
        let _ = digits;
        if best.is_some() {
            break;
        }
    }
    best
}

/// Classify a provider failure from its raw text (stdout/stderr/error).
/// Order matters: hard stops win over everything else, because a restricted
/// account must never be retried into a worse flag.
pub fn classify_failure(text: &str) -> FailureClass {
    let message = text.trim().to_string();
    if let Some(restriction) = crate::provider::google_account_restriction(text) {
        return FailureClass::HardStop {
            reason: "tos_violation".into(),
            message: restriction,
        };
    }
    let upper = text.to_ascii_uppercase();
    let lower = text.to_ascii_lowercase();
    if upper.contains("TOS_VIOLATION")
        && (upper.contains("PERMISSION_DENIED") || upper.contains("403"))
    {
        return FailureClass::HardStop {
            reason: "tos_violation".into(),
            message,
        };
    }
    let revoked = lower.contains("invalid_grant")
        || lower.contains("access_token_revoked")
        || lower.contains("token revoked")
        || lower.contains("revoked token")
        || lower.contains("authentication revoked")
        || lower.contains("account disabled")
        || lower.contains("account has been disabled");
    let unauthorized =
        lower.contains("401") && (lower.contains("unauthorized") || lower.contains("invalid"));
    if revoked || unauthorized {
        return FailureClass::HardStop {
            reason: "auth_revoked".into(),
            message,
        };
    }
    let rate_limited = upper.contains("429")
        || lower.contains("rate_limit")
        || lower.contains("rate limit")
        || lower.contains("rate-limited")
        || lower.contains("quota exceeded")
        || upper.contains("QUOTA_EXCEEDED")
        || lower.contains("insufficient_quota")
        || lower.contains("usage limit")
        || lower.contains("limit reached");
    if rate_limited {
        return FailureClass::RateLimited {
            reset_at_ms: parse_reset_ms(text),
            message,
        };
    }
    let transient = lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection reset")
        || lower.contains("connection refused")
        || lower.contains("temporarily unavailable")
        || lower.contains("service unavailable")
        || lower.contains("overloaded")
        || lower.contains("network")
        || upper.contains("503")
        || upper.contains("502");
    if transient {
        return FailureClass::Transient { message };
    }
    FailureClass::Unknown { message }
}

/// Bounded exponential backoff: 10s → 30s → 2m → 10m, then capped at 10m.
/// `attempt` is 1-based (the delay before retry number `attempt`).
pub fn backoff_delay(attempt: u32) -> Duration {
    const SCHEDULE: [u64; 4] = [10, 30, 120, 600];
    let idx = attempt.saturating_sub(1).min(3) as usize;
    Duration::from_secs(SCHEDULE[idx])
}

/// Whether another attempt is allowed at all. Hard stops and rate limits
/// never use immediate retry (rate limits use resume-at-reset instead).
pub fn should_retry(class: &FailureClass, attempt: u32, max_attempts: u32) -> bool {
    match class {
        FailureClass::HardStop { .. } | FailureClass::RateLimited { .. } => false,
        FailureClass::Transient { .. } | FailureClass::Unknown { .. } => {
            attempt < max_attempts.max(1)
        }
    }
}

/// Deterministic jitter in [15s, 60s) derived from a seed, so a fleet of
/// threads cannot stampede a provider the second its quota resets (NFR-003).
pub fn jitter_ms(seed: &str) -> i64 {
    let digest = Sha256::digest(seed.as_bytes());
    let n = u64::from_be_bytes(digest[..8].try_into().unwrap());
    15_000 + (n % 45_000) as i64
}

/// The earliest safe moment to resume after a provider-reported reset.
pub fn wake_at_ms(reset_at_ms: i64, seed: &str) -> i64 {
    reset_at_ms + jitter_ms(seed)
}

/// Idempotency key for one scheduled resume: the same (session, provider,
/// reset) always maps to the same key, so desktop + daemon cannot both fire.
pub fn resume_key(session_id: i64, provider: &str, reset_at_ms: i64) -> String {
    let digest = Sha256::digest(format!("{session_id}:{provider}:{reset_at_ms}").as_bytes());
    format!("{:x}", digest)[..32].to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResumePlan {
    pub wake_at_ms: Option<i64>,
    pub idempotency_key: String,
    pub hard_stop: bool,
    pub retry_delay_ms: Option<u64>,
}

/// Plan what happens after a classified failure.
pub fn plan_resume(
    class: &FailureClass,
    session_id: i64,
    provider: &str,
    attempt: u32,
    now_ms: i64,
) -> ResumePlan {
    match class {
        FailureClass::HardStop { .. } => ResumePlan {
            wake_at_ms: None,
            idempotency_key: resume_key(session_id, provider, 0),
            hard_stop: true,
            retry_delay_ms: None,
        },
        FailureClass::RateLimited { reset_at_ms, .. } => {
            let reset = reset_at_ms.unwrap_or(now_ms + 60_000);
            let seed = format!("{session_id}:{provider}:{reset}");
            ResumePlan {
                wake_at_ms: Some(wake_at_ms(reset, &seed)),
                idempotency_key: resume_key(session_id, provider, reset),
                hard_stop: false,
                retry_delay_ms: None,
            }
        }
        FailureClass::Transient { .. } | FailureClass::Unknown { .. } => ResumePlan {
            wake_at_ms: None,
            idempotency_key: resume_key(session_id, provider, now_ms),
            hard_stop: false,
            retry_delay_ms: Some(backoff_delay(attempt).as_millis() as u64),
        },
    }
}

// ── Cross-session attention queue (FR-019/020) ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Approval,
    Question,
    Blocked,
    RateLimited,
    Failed,
    Finished,
    Running,
}
impl AttentionKind {
    /// Lower sorts first: things a human must unblock come before results.
    pub fn severity(self) -> u8 {
        match self {
            Self::Approval | Self::Question => 0,
            Self::Blocked => 1,
            Self::RateLimited => 2,
            Self::Failed => 3,
            Self::Finished => 4,
            Self::Running => 5,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Approval => "Needs approval",
            Self::Question => "Needs an answer",
            Self::Blocked => "Blocked",
            Self::RateLimited => "Waiting for limit reset",
            Self::Failed => "Failed",
            Self::Finished => "Finished",
            Self::Running => "Running",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AttentionItem {
    /// Stable id, e.g. `approval:<session>:<tool-call>` — dedupe key.
    pub id: String,
    pub kind: AttentionKind,
    pub session_id: i64,
    pub provider: String,
    pub title: String,
    pub detail: String,
    pub created_ms: i64,
    pub read: bool,
}
impl Default for AttentionItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: AttentionKind::Finished,
            session_id: 0,
            provider: String::new(),
            title: String::new(),
            detail: String::new(),
            created_ms: 0,
            read: false,
        }
    }
}

/// One inbox for everything waiting on the human, across all sessions,
/// projects, and providers. Reading/resolving one item syncs by stable id
/// (the same queue shape serves desktop and the mobile companion).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AttentionQueue {
    items: Vec<AttentionItem>,
}
impl AttentionQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace by id (latest write wins).
    pub fn upsert(&mut self, item: AttentionItem) {
        if item.id.is_empty() {
            return;
        }
        if let Some(existing) = self.items.iter_mut().find(|i| i.id == item.id) {
            let read = existing.read;
            *existing = item;
            existing.read = read;
        } else {
            self.items.push(item);
        }
    }

    pub fn ack(&mut self, id: &str) -> bool {
        match self.items.iter_mut().find(|i| i.id == id) {
            Some(item) => {
                item.read = true;
                true
            }
            None => false,
        }
    }

    pub fn resolve(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.id != id);
        self.items.len() != before
    }

    /// Unread items first, then severity, then oldest — the order a human
    /// scanning "what needs me?" should see.
    pub fn pending(&self) -> Vec<AttentionItem> {
        let mut items: Vec<AttentionItem> =
            self.items.iter().filter(|i| !i.read).cloned().collect();
        items.sort_by(|a, b| {
            a.kind
                .severity()
                .cmp(&b.kind.severity())
                .then(a.created_ms.cmp(&b.created_ms))
                .then(a.id.cmp(&b.id))
        });
        items
    }

    pub fn all(&self) -> Vec<AttentionItem> {
        self.items.clone()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Build a queue from items gathered from many sessions, deduped by id.
pub fn collect_attention(items: impl IntoIterator<Item = AttentionItem>) -> AttentionQueue {
    let mut queue = AttentionQueue::new();
    for item in items {
        queue.upsert(item);
    }
    queue
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOS: &str = "Cloud Code Assist API error (403): {\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\",\"details\":[{\"@type\":\"type.googleapis.com/google.rpc.ErrorInfo\",\"reason\":\"TOS_VIOLATION\",\"domain\":\"cloudcode-pa\"}]}}";

    #[test]
    fn tos_and_revoked_auth_hard_stop_and_never_retry() {
        let tos = classify_failure(TOS);
        assert!(tos.is_hard_stop(), "{tos:?}");
        assert!(!should_retry(&tos, 1, 5));
        let plan = plan_resume(&tos, 7, "antigravity", 1, 1000);
        assert!(plan.hard_stop);
        assert_eq!(plan.wake_at_ms, None);

        let revoked = classify_failure("401 Unauthorized: access_token_revoked");
        assert!(revoked.is_hard_stop());
        let rate = classify_failure("429 Too Many Requests");
        assert!(!rate.is_hard_stop());
        assert!(
            !should_retry(&rate, 1, 5),
            "rate limits resume, never spin-retry"
        );
    }

    #[test]
    fn ordinary_prose_mentioning_terms_is_not_a_hard_stop() {
        // A user discussing a provider's Terms (even with a 403 example in
        // prose) must not trip the restriction classifier without the
        // structured PERMISSION_DENIED/TOS_VIOLATION pairing.
        let prose = "The docs say violating the Terms can lead to a 403.";
        assert!(!classify_failure(prose).is_hard_stop());
    }

    #[test]
    fn rate_limit_reset_parses_and_wake_is_after_reset_with_jitter() {
        let text = "quota exceeded; resets at 1798765432000 (unix ms)";
        let class = classify_failure(text);
        let reset = match &class {
            FailureClass::RateLimited { reset_at_ms, .. } => reset_at_ms.unwrap(),
            other => panic!("expected rate limited, got {other:?}"),
        };
        assert_eq!(reset, 1_798_765_432_000);
        let wake = wake_at_ms(reset, "session:1:codex");
        assert!(wake >= reset + 15_000 && wake < reset + 60_000, "{wake}");
        // Deterministic: same seed, same wake; different seed, still in range.
        assert_eq!(wake, wake_at_ms(reset, "session:1:codex"));
        let plan = plan_resume(&class, 1, "codex", 1, reset - 1000);
        assert_eq!(
            plan.wake_at_ms,
            Some(wake_at_ms(reset, "1:codex:1798765432000"))
        );
        assert_eq!(plan.idempotency_key.len(), 32);
        // Idempotent: planning twice yields the same key.
        let again = plan_resume(&class, 1, "codex", 3, reset - 500);
        assert_eq!(plan.idempotency_key, again.idempotency_key);
        assert_eq!(plan.wake_at_ms, again.wake_at_ms);
    }

    #[test]
    fn backoff_is_bounded_and_transient_retries_stop_at_max() {
        assert_eq!(backoff_delay(1), Duration::from_secs(10));
        assert_eq!(backoff_delay(2), Duration::from_secs(30));
        assert_eq!(backoff_delay(3), Duration::from_secs(120));
        assert_eq!(backoff_delay(4), Duration::from_secs(600));
        assert_eq!(backoff_delay(99), Duration::from_secs(600));
        let transient = classify_failure("connection reset by peer");
        assert!(matches!(transient, FailureClass::Transient { .. }));
        assert!(should_retry(&transient, 1, 3));
        assert!(!should_retry(&transient, 3, 3));
        let plan = plan_resume(&transient, 5, "claude", 2, 0);
        assert_eq!(plan.retry_delay_ms, Some(30_000));
    }

    #[test]
    fn jitter_stays_in_bounds_for_many_seeds() {
        for i in 0..200 {
            let j = jitter_ms(&format!("seed-{i}"));
            assert!((15_000..60_000).contains(&j), "{j}");
        }
    }

    fn item(id: &str, kind: AttentionKind, created: i64) -> AttentionItem {
        AttentionItem {
            id: id.into(),
            kind,
            session_id: 1,
            provider: "codex".into(),
            title: id.into(),
            detail: String::new(),
            created_ms: created,
            read: false,
        }
    }

    #[test]
    fn attention_queue_dedupes_sorts_and_resolves() {
        let mut q = collect_attention([
            item("done:1", AttentionKind::Finished, 300),
            item("q:1", AttentionKind::Question, 200),
            item("a:1", AttentionKind::Approval, 100),
            item("q:1", AttentionKind::Question, 250), // duplicate id replaces
            item("b:1", AttentionKind::Blocked, 50),
        ]);
        assert_eq!(q.len(), 4);
        let pending = q.pending();
        let ids: Vec<&str> = pending.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["a:1", "q:1", "b:1", "done:1"]);
        assert_eq!(pending[1].created_ms, 250);
        assert!(q.ack("a:1"));
        assert!(!q.pending().iter().any(|i| i.id == "a:1"));
        // Re-gathering the same pending item must not un-read it.
        q.upsert(item("a:1", AttentionKind::Approval, 999));
        assert!(q.all().iter().find(|i| i.id == "a:1").unwrap().read);
        assert!(q.resolve("q:1"));
        assert!(!q.resolve("q:1"));
        assert_eq!(q.pending().len(), 2);
    }
}
