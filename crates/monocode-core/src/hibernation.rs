//! Agent hibernation policy (NFR-023): idle provider processes are retired
//! after a bounded lifetime so finished agents stop holding memory, while
//! running and waiting-on-user sessions are never retired. Waking is the
//! existing provider resume path — the transcript lives in the store, the
//! process is respawned on the next turn.
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// A turn is actively running.
    Running,
    /// Blocked on a human approval/question.
    WaitingOnUser,
    /// Turn finished; the process is parked idle.
    Idle,
    /// Isolated background text job (side reply, reviewer).
    BackgroundText,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    /// Interactive parked processes (the historical 3-minute budget).
    pub interactive_idle: Duration,
    /// Background text jobs retire sooner: nothing interactive waits on them.
    pub background_idle: Duration,
    /// Explicit cache warmers (OMP idle warming) keep a longer horizon.
    pub warmer_idle: Duration,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            interactive_idle: Duration::from_secs(180),
            background_idle: Duration::from_secs(60),
            warmer_idle: Duration::from_secs(30 * 60),
        }
    }
}

impl Policy {
    pub fn lifetime(&self, state: SessionState, cache_warmer: bool) -> Duration {
        if cache_warmer {
            return self.warmer_idle;
        }
        match state {
            SessionState::BackgroundText => self.background_idle,
            // Running/waiting sessions are not parked in the first place;
            // if asked, keep them on the interactive budget rather than
            // retiring anything a human is about to answer.
            SessionState::Running | SessionState::WaitingOnUser | SessionState::Idle => {
                self.interactive_idle
            }
        }
    }

    pub fn eligible(&self, state: SessionState, idle_for: Duration, cache_warmer: bool) -> bool {
        match state {
            SessionState::Running | SessionState::WaitingOnUser => false,
            SessionState::Idle | SessionState::BackgroundText => {
                idle_for >= self.lifetime(state, cache_warmer)
            }
        }
    }
}

/// One parked session's bookkeeping for planning.
#[derive(Clone, Debug)]
pub struct Activity {
    pub session_id: i64,
    pub state: SessionState,
    pub idle_for: Duration,
    pub cache_warmer: bool,
}

/// Sessions to hibernate now, longest-idle first (deterministic order).
pub fn plan_hibernations(activities: &[Activity], policy: &Policy) -> Vec<i64> {
    let mut due: Vec<&Activity> = activities
        .iter()
        .filter(|a| policy.eligible(a.state, a.idle_for, a.cache_warmer))
        .collect();
    due.sort_by(|a, b| {
        b.idle_for
            .cmp(&a.idle_for)
            .then(a.session_id.cmp(&b.session_id))
    });
    due.into_iter().map(|a| a.session_id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_historical_parked_budgets() {
        let p = Policy::default();
        assert_eq!(
            p.lifetime(SessionState::Idle, false),
            Duration::from_secs(180)
        );
        assert_eq!(
            p.lifetime(SessionState::Idle, true),
            Duration::from_secs(30 * 60)
        );
        assert_eq!(
            p.lifetime(SessionState::BackgroundText, false),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn running_and_waiting_sessions_are_never_eligible() {
        let p = Policy::default();
        for state in [SessionState::Running, SessionState::WaitingOnUser] {
            assert!(!p.eligible(state, Duration::from_secs(86_400), false));
            assert!(!p.eligible(state, Duration::from_secs(86_400), true));
        }
        assert!(p.eligible(SessionState::Idle, Duration::from_secs(180), false));
        assert!(!p.eligible(SessionState::Idle, Duration::from_secs(179), false));
        assert!(p.eligible(SessionState::BackgroundText, Duration::from_secs(60), false));
        // A warmer keeps its process for the full horizon.
        assert!(!p.eligible(SessionState::Idle, Duration::from_secs(180), true));
        assert!(p.eligible(SessionState::Idle, Duration::from_secs(1800), true));
    }

    #[test]
    fn plan_orders_longest_idle_first_and_skips_active_sessions() {
        let p = Policy::default();
        let activities = vec![
            Activity {
                session_id: 3,
                state: SessionState::Idle,
                idle_for: Duration::from_secs(200),
                cache_warmer: false,
            },
            Activity {
                session_id: 1,
                state: SessionState::Running,
                idle_for: Duration::from_secs(9_999),
                cache_warmer: false,
            },
            Activity {
                session_id: 2,
                state: SessionState::BackgroundText,
                idle_for: Duration::from_secs(120),
                cache_warmer: false,
            },
            Activity {
                session_id: 4,
                state: SessionState::Idle,
                idle_for: Duration::from_secs(10),
                cache_warmer: false,
            },
        ];
        assert_eq!(plan_hibernations(&activities, &p), vec![3, 2]);
    }
}
