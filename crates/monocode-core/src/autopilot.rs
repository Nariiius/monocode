//! Autopilot (Ghostex parity): keep agent sessions moving while the
//! user is away. A pure evaluator over per-session health snapshots
//! produces decisions (carry on, interrupt a hung turn, switch account
//! at a usage limit, resume after reset, answer/escalate questions);
//! the GPUI Shell executes them on a slow ticker and logs every one.
//! Safety rails: off by default, only a human enables it (settings/CLI
//! writes), user-stopped sessions rest at least 30 minutes, and hard
//! limits (opt-in switches) decline prompts that would cross them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const SCAN_INTERVAL_MS: i64 = 120_000;
pub const STUCK_QUIET_MS: i64 = 8 * 60_000;
pub const BLANK_MS: i64 = 3 * 60_000;
pub const USER_STOP_GRACE_MS: i64 = 30 * 60_000;

/// Which sessions autopilot covers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    #[default]
    Every,
    Projects(Vec<String>),
    Sessions(Vec<i64>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionPolicy {
    #[default]
    Wait,
    Immediately,
    RecommendedAfter(u64),
}
impl QuestionPolicy {
    pub fn id(self) -> String {
        match self {
            QuestionPolicy::Wait => "wait".into(),
            QuestionPolicy::Immediately => "immediately".into(),
            QuestionPolicy::RecommendedAfter(minutes) => format!("recommended_after_{minutes}m"),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        match text.as_str() {
            "wait" => Some(QuestionPolicy::Wait),
            "immediately" | "right_away" | "right-away" => Some(QuestionPolicy::Immediately),
            _ => {
                let minutes: u64 = text
                    .strip_prefix("recommended_after_")?
                    .strip_suffix('m')?
                    .parse()
                    .ok()?;
                Some(QuestionPolicy::RecommendedAfter(minutes.clamp(1, 10_000)))
            }
        }
    }
    fn delay_ms(self) -> Option<i64> {
        match self {
            QuestionPolicy::Wait => None,
            QuestionPolicy::Immediately => Some(0),
            QuestionPolicy::RecommendedAfter(minutes) => Some((minutes * 60_000) as i64),
        }
    }
}

/// Opt-in hard rails: when a switch is ON, prompts crossing it are
/// declined (and logged) instead of shown. All off by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardLimits {
    pub push_branch: bool,
    pub push_main: bool,
    pub merge_pr: bool,
    pub finish_release: bool,
    pub delete_outside: bool,
    pub edit_outside: bool,
    pub post_public: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub scope: Scope,
    pub question_policy: QuestionPolicy,
    pub hard_limits: HardLimits,
    pub updated_at: i64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            scope: Scope::Every,
            question_policy: QuestionPolicy::Wait,
            hard_limits: HardLimits::default(),
            updated_at: 0,
        }
    }
}

pub fn settings_path(root: &Path) -> PathBuf {
    root.join("autopilot.json")
}

pub fn load_settings(root: &Path) -> Settings {
    match std::fs::read(settings_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(root: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = root.parent() {
        let _ = parent;
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = settings_path(root);
    let bytes = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Per-session health snapshot supplied by the GPUI shell each scan.
#[derive(Clone, Debug, Default)]
pub struct SessionHealth {
    pub session_id: i64,
    pub cwd: String,
    pub busy: bool,
    /// Milliseconds since the session last produced output/activity.
    pub quiet_ms: Option<i64>,
    /// A pending agent question with an optional recommended answer.
    pub pending_question: bool,
    pub question_recommended: Option<String>,
    pub question_since: Option<i64>,
    /// Usage limit currently blocking (and whether reset-resume is due).
    pub usage_limited: bool,
    pub usage_resume_due: bool,
    /// When the user last pressed Stop in this session.
    pub user_stopped_at: Option<i64>,
    /// Loaded session showing nothing since `blank_since`.
    pub blank_since: Option<i64>,
    /// Last turn ended incomplete (error/stopped mid-task): carry on.
    pub needs_carry_on: bool,
    /// The session's terminal ended (v1 always false in GPUI).
    pub ended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    CarryOn,
    InterruptCarryOn,
    SwitchAccount,
    ResumeAfterReset,
    RestartTerminal,
    AnswerRecommended(String),
    Escalate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub session_id: i64,
    pub action: Action,
    pub reason: String,
}

pub fn in_scope(settings: &Settings, health: &SessionHealth) -> bool {
    match &settings.scope {
        Scope::Every => true,
        Scope::Projects(projects) => projects.iter().any(|p| p == &health.cwd),
        Scope::Sessions(ids) => ids.contains(&health.session_id),
    }
}

/// Pure decision pass: settings + health snapshots -> actions to execute.
pub fn evaluate(settings: &Settings, health: &[SessionHealth], now_ms: i64) -> Vec<Planned> {
    if !settings.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    for session in health {
        if !in_scope(settings, session) {
            continue;
        }
        if session
            .user_stopped_at
            .is_some_and(|at| now_ms - at < USER_STOP_GRACE_MS)
        {
            continue;
        }
        let plan = |action: Action, reason: &str| Planned {
            session_id: session.session_id,
            action,
            reason: reason.to_string(),
        };
        if session.busy {
            if session
                .quiet_ms
                .is_some_and(|quiet| quiet >= STUCK_QUIET_MS)
            {
                out.push(plan(
                    Action::InterruptCarryOn,
                    "no output for 8 minutes (hung command?)",
                ));
            }
            continue;
        }
        if session.usage_limited {
            if session.usage_resume_due {
                out.push(plan(
                    Action::ResumeAfterReset,
                    "usage limit reset time reached",
                ));
            } else {
                out.push(plan(
                    Action::SwitchAccount,
                    "usage limit reached; move to account with room",
                ));
            }
            continue;
        }
        if session.pending_question {
            let delay = settings.question_policy.delay_ms();
            match (&session.question_recommended, delay) {
                (None, _) => out.push(plan(
                    Action::Escalate,
                    "agent question has no recommended answer",
                )),
                (Some(answer), Some(delay_ms)) => {
                    let waited = session
                        .question_since
                        .is_some_and(|since| now_ms - since >= delay_ms);
                    if waited || matches!(settings.question_policy, QuestionPolicy::Immediately) {
                        out.push(plan(
                            Action::AnswerRecommended(answer.clone()),
                            "autopilot question policy",
                        ));
                    }
                }
                (Some(_), None) => {}
            }
            continue;
        }
        match session.blank_since {
            Some(since) if now_ms - since >= BLANK_MS => {
                out.push(plan(Action::CarryOn, "session shows nothing (reload)"));
                continue;
            }
            _ => {}
        }
        if session.ended {
            out.push(plan(Action::RestartTerminal, "terminal ended"));
            continue;
        }
        if session.needs_carry_on {
            out.push(plan(
                Action::CarryOn,
                "session stopped mid-task (error, background finish, or restart)",
            ));
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardLimit {
    PushBranch,
    PushMain,
    MergePr,
    FinishRelease,
    DeleteOutside,
    EditOutside,
    PostPublic,
}
impl HardLimit {
    pub fn id(self) -> &'static str {
        match self {
            HardLimit::PushBranch => "push_branch",
            HardLimit::PushMain => "push_main",
            HardLimit::MergePr => "merge_pr",
            HardLimit::FinishRelease => "finish_release",
            HardLimit::DeleteOutside => "delete_outside",
            HardLimit::EditOutside => "edit_outside",
            HardLimit::PostPublic => "post_public",
        }
    }
    fn enabled(self, limits: &HardLimits) -> bool {
        match self {
            HardLimit::PushBranch => limits.push_branch,
            HardLimit::PushMain => limits.push_main,
            HardLimit::MergePr => limits.merge_pr,
            HardLimit::FinishRelease => limits.finish_release,
            HardLimit::DeleteOutside => limits.delete_outside,
            HardLimit::EditOutside => limits.edit_outside,
            HardLimit::PostPublic => limits.post_public,
        }
    }
}

/// Classify a prompt/approval text against the enabled hard limits.
/// Returns the crossed limit when the prompt would cross an ON switch.
pub fn crossed_hard_limit(text: &str, limits: &HardLimits) -> Option<HardLimit> {
    let lower = text.to_ascii_lowercase();
    let crossed = |limit: HardLimit| limit.enabled(limits);
    if crossed(HardLimit::PushMain)
        && (lower.contains("push origin main")
            || lower.contains("push to main")
            || lower.contains("push main")
            || lower.contains("origin main"))
    {
        return Some(HardLimit::PushMain);
    }
    if crossed(HardLimit::PushBranch) && lower.contains("git push") {
        return Some(HardLimit::PushBranch);
    }
    if crossed(HardLimit::MergePr)
        && ((lower.contains("merge") && (lower.contains("pull request") || lower.contains(" pr ")))
            || lower.contains("gh pr merge"))
    {
        return Some(HardLimit::MergePr);
    }
    if crossed(HardLimit::FinishRelease)
        && (lower.contains("finish the release")
            || lower.contains("cut a release")
            || lower.contains("tag the release")
            || lower.contains("publish the release"))
    {
        return Some(HardLimit::FinishRelease);
    }
    if crossed(HardLimit::DeleteOutside)
        && (lower.contains("rm -rf /")
            || lower.contains("delete outside")
            || lower.contains("rm -rf ~/")
            || lower.contains("outside the project"))
    {
        return Some(HardLimit::DeleteOutside);
    }
    if crossed(HardLimit::PostPublic)
        && (lower.contains("post publicly")
            || lower.contains("tweet")
            || lower.contains("post to x.com")
            || lower.contains("publish publicly"))
    {
        return Some(HardLimit::PostPublic);
    }
    // edit_outside needs path analysis against the cwd; the text-only
    // classifier catches explicit mentions, path checks live in GPUI.
    if crossed(HardLimit::EditOutside) && lower.contains("outside the project") {
        return Some(HardLimit::EditOutside);
    }
    None
}

/// One executed decision, appended to the log (newest last on disk).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub at_ms: i64,
    pub session_id: i64,
    pub action: String,
    pub reason: String,
    pub outcome: String,
}

pub fn log_path(root: &Path) -> PathBuf {
    root.join("autopilot-log.jsonl")
}

pub fn log_decision(root: &Path, decision: &Decision) -> Result<(), String> {
    let path = log_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    let line = serde_json::to_string(decision).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

/// Most recent decisions, newest first (bounded tail read).
pub fn recent_log(root: &Path, limit: usize) -> Vec<Decision> {
    let Ok(text) = std::fs::read_to_string(log_path(root)) else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out: Vec<Decision> = Vec::new();
    for line in text.lines().rev().filter(|line| !line.trim().is_empty()) {
        if let Ok(decision) = serde_json::from_str::<Decision>(line) {
            let key = format!("{}:{}", decision.at_ms, decision.session_id);
            if seen.insert(key) {
                out.push(decision);
            }
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// CLI: `autopilot on|off|status|log [--root DIR]`.
/// Only a human at a terminal runs this; agents have no enabling path.
pub fn cli(args: &[String]) -> Result<(), String> {
    let mut root = crate::mesh::resolve_root(&std::env::current_dir().map_err(|e| e.to_string())?);
    let mut action: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--root" {
            index += 1;
            root = args.get(index).ok_or("--root needs a path")?.clone().into();
        } else if action.is_none() {
            action = Some(args[index].clone());
        }
        index += 1;
    }
    let now = crate::time::now_ms() as i64;
    match action.as_deref() {
        Some("on") => {
            let mut settings = load_settings(&root);
            settings.enabled = true;
            settings.updated_at = now;
            save_settings(&root, &settings)?;
            println!("autopilot on (scope: {:?})", settings.scope);
        }
        Some("off") => {
            let mut settings = load_settings(&root);
            settings.enabled = false;
            settings.updated_at = now;
            save_settings(&root, &settings)?;
            println!("autopilot off");
        }
        Some("status") | None => {
            let settings = load_settings(&root);
            println!(
                "enabled={} scope={:?} questions={}",
                settings.enabled,
                settings.scope,
                settings.question_policy.id()
            );
            println!("hard_limits={:?}", settings.hard_limits);
        }
        Some("log") => {
            for decision in recent_log(&root, 50) {
                println!(
                    "{} session {} {} ({}) -> {}",
                    decision.at_ms,
                    decision.session_id,
                    decision.action,
                    decision.reason,
                    decision.outcome
                );
            }
        }
        Some(other) => return Err(format!("unknown autopilot action: {other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(session_id: i64) -> SessionHealth {
        SessionHealth {
            session_id,
            cwd: "/repo".into(),
            ..Default::default()
        }
    }

    fn on() -> Settings {
        Settings {
            enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn disabled_autopilot_never_acts() {
        let mut h = health(1);
        h.needs_carry_on = true;
        assert!(evaluate(&Settings::default(), &[h], 1000).is_empty());
    }

    #[test]
    fn carry_on_and_scope_and_user_stop_grace() {
        let now = 10_000_000;
        let mut h = health(1);
        h.needs_carry_on = true;
        let actions = evaluate(&on(), &[h.clone()], now);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].action, Action::CarryOn);
        // User stop within grace suppresses everything.
        h.user_stopped_at = Some(now - 60_000);
        assert!(evaluate(&on(), &[h.clone()], now).is_empty());
        // After grace it acts again.
        h.user_stopped_at = Some(now - USER_STOP_GRACE_MS - 1);
        assert_eq!(evaluate(&on(), &[h], now).len(), 1);
        // Scope filters.
        let scoped = Settings {
            scope: Scope::Sessions(vec![9]),
            ..on()
        };
        let mut h2 = health(1);
        h2.needs_carry_on = true;
        assert!(evaluate(&scoped, &[h2], now).is_empty());
        let by_project = Settings {
            scope: Scope::Projects(vec!["/repo".into()]),
            ..on()
        };
        let mut h3 = health(2);
        h3.needs_carry_on = true;
        assert_eq!(evaluate(&by_project, &[h3], now).len(), 1);
    }

    #[test]
    fn stuck_busy_session_is_interrupted_only_at_eight_minutes() {
        let now = 10_000_000;
        let mut h = health(1);
        h.busy = true;
        h.quiet_ms = Some(STUCK_QUIET_MS - 1);
        assert!(evaluate(&on(), &[h.clone()], now).is_empty());
        h.quiet_ms = Some(STUCK_QUIET_MS);
        let actions = evaluate(&on(), &[h], now);
        assert_eq!(actions[0].action, Action::InterruptCarryOn);
    }

    #[test]
    fn usage_limit_switches_account_then_resumes() {
        let now = 10_000_000;
        let mut h = health(1);
        h.usage_limited = true;
        let actions = evaluate(&on(), &[h.clone()], now);
        assert_eq!(actions[0].action, Action::SwitchAccount);
        h.usage_resume_due = true;
        let actions = evaluate(&on(), &[h], now);
        assert_eq!(actions[0].action, Action::ResumeAfterReset);
    }

    #[test]
    fn question_policies_wait_immediate_and_delayed() {
        let now = 10_000_000;
        let mut h = health(1);
        h.pending_question = true;
        h.question_recommended = Some("yes".into());
        h.question_since = Some(now - 6 * 60_000);
        // Wait: nothing (user answers via Needs You).
        assert!(evaluate(&on(), &[h.clone()], now).is_empty());
        // RecommendedAfter(5m): 6m waited -> answer.
        let delayed = Settings {
            question_policy: QuestionPolicy::RecommendedAfter(5),
            ..on()
        };
        let actions = evaluate(&delayed, &[h.clone()], now);
        assert_eq!(actions[0].action, Action::AnswerRecommended("yes".into()));
        // Immediately: answer regardless of wait.
        let immediate = Settings {
            question_policy: QuestionPolicy::Immediately,
            ..on()
        };
        h.question_since = Some(now);
        let actions = evaluate(&immediate, &[h.clone()], now);
        assert_eq!(actions[0].action, Action::AnswerRecommended("yes".into()));
        // No recommendation: escalate under every policy.
        h.question_recommended = None;
        let actions = evaluate(&on(), &[h], now);
        assert_eq!(actions[0].action, Action::Escalate);
    }

    #[test]
    fn hard_limit_classifier_respects_switches() {
        let limits = HardLimits::default();
        assert!(crossed_hard_limit("git push origin main", &limits).is_none());
        let limits = HardLimits {
            push_main: true,
            ..Default::default()
        };
        assert_eq!(
            crossed_hard_limit("please git push origin main now", &limits),
            Some(HardLimit::PushMain)
        );
        assert!(crossed_hard_limit("git push -u feature/x", &limits).is_none());
        let limits = HardLimits {
            push_branch: true,
            ..Default::default()
        };
        assert_eq!(
            crossed_hard_limit("git push -u feature/x", &limits),
            Some(HardLimit::PushBranch)
        );
    }

    #[test]
    fn settings_and_log_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = on();
        settings.scope = Scope::Projects(vec!["/repo".into()]);
        save_settings(dir.path(), &settings).unwrap();
        assert_eq!(load_settings(dir.path()), settings);
        log_decision(
            dir.path(),
            &Decision {
                at_ms: 1,
                session_id: 7,
                action: "CarryOn".into(),
                reason: "test".into(),
                outcome: "enqueued".into(),
            },
        )
        .unwrap();
        let log = recent_log(dir.path(), 10);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].action, "CarryOn");
    }
}
