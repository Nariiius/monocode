//! Paced backlog queue (FR-034): run a stack of small tasks under one
//! subscription cap — bounded concurrency, priority order, and a clean
//! pause when a rate limit hits (resume scheduled via `resilience`).
use crate::resilience::{FailureClass, ResumePlan};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BacklogTask {
    pub id: String,
    pub title: String,
    pub provider: String,
    /// Optional pinned model; `None` uses the provider CLI's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Higher runs sooner; ties keep enqueue order.
    pub priority: i32,
}
impl Default for BacklogTask {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            provider: String::new(),
            model: None,
            priority: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Running,
    Done,
    Failed { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    task: BacklogTask,
    seq: u64,
    state: TaskState,
}

/// A bounded-concurrency queue that pauses as one on rate limits instead of
/// failing the whole batch (each task's resume uses the same plan).
#[derive(Clone, Debug)]
pub struct BacklogQueue {
    max_concurrency: usize,
    entries: Vec<Entry>,
    next_seq: u64,
    paused_until_ms: Option<i64>,
    paused_plan: Option<ResumePlan>,
}

impl Default for BacklogQueue {
    fn default() -> Self {
        Self::new(1)
    }
}

impl BacklogQueue {
    pub fn new(max_concurrency: usize) -> Self {
        Self {
            max_concurrency: max_concurrency.clamp(1, 8),
            entries: Vec::new(),
            next_seq: 0,
            paused_until_ms: None,
            paused_plan: None,
        }
    }

    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency
    }

    /// Enqueue; returns false when the id is already known (queued/running).
    pub fn enqueue(&mut self, task: BacklogTask) -> bool {
        if task.id.is_empty()
            || self
                .entries
                .iter()
                .any(|e| e.task.id == task.id && !matches!(e.state, TaskState::Done))
        {
            return false;
        }
        self.next_seq += 1;
        self.entries.push(Entry {
            task,
            seq: self.next_seq,
            state: TaskState::Queued,
        });
        true
    }

    pub fn running_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.state, TaskState::Running))
            .count()
    }

    pub fn queued_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.state, TaskState::Queued))
            .count()
    }

    /// Whether the queue is paused on a rate-limit reset.
    pub fn paused_until_ms(&self) -> Option<i64> {
        self.paused_until_ms
    }

    /// Clear the pause once the scheduled wake time has passed.
    pub fn resume_due(&mut self, now_ms: i64) -> bool {
        match self.paused_until_ms {
            Some(wake) if now_ms >= wake => {
                self.paused_until_ms = None;
                self.paused_plan = None;
                true
            }
            _ => false,
        }
    }

    /// Pause the whole queue from a classified failure. Hard stops return
    /// the plan but do not schedule a wake (nothing resumes automatically).
    pub fn pause_for_failure(
        &mut self,
        class: &FailureClass,
        session_id: i64,
        provider: &str,
        attempt: u32,
        now_ms: i64,
    ) -> ResumePlan {
        let plan = crate::resilience::plan_resume(class, session_id, provider, attempt, now_ms);
        if !plan.hard_stop {
            self.paused_until_ms = plan.wake_at_ms;
            self.paused_plan = Some(plan.clone());
        }
        plan
    }

    /// The next task to run, if a slot is free and the queue is not paused.
    /// Highest priority first; enqueue order breaks ties.
    pub fn next_ready(&mut self, now_ms: i64) -> Option<BacklogTask> {
        self.resume_due(now_ms);
        if self.paused_until_ms.is_some() || self.running_count() >= self.max_concurrency {
            return None;
        }
        let best = self
            .entries
            .iter_mut()
            .filter(|e| matches!(e.state, TaskState::Queued))
            .max_by(|a, b| {
                a.task
                    .priority
                    .cmp(&b.task.priority)
                    .then(b.seq.cmp(&a.seq))
            })?;
        best.state = TaskState::Running;
        Some(best.task.clone())
    }

    pub fn complete(&mut self, id: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.task.id == id) {
            entry.state = TaskState::Done;
        }
    }

    pub fn fail(&mut self, id: &str, message: impl Into<String>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.task.id == id) {
            entry.state = TaskState::Failed {
                message: message.into(),
            };
        }
    }

    /// Return a running task to the queue (e.g. when a rate limit pauses
    /// the batch before the task really ran).
    pub fn requeue(&mut self, id: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.task.id == id) {
            if matches!(entry.state, TaskState::Running) {
                entry.state = TaskState::Queued;
            }
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        #[derive(Serialize, Deserialize)]
        struct Persisted {
            max_concurrency: usize,
            next_seq: u64,
            paused_until_ms: Option<i64>,
            paused_plan: Option<ResumePlan>,
            entries: Vec<Entry>,
        }
        serde_json::to_string_pretty(&Persisted {
            max_concurrency: self.max_concurrency,
            next_seq: self.next_seq,
            paused_until_ms: self.paused_until_ms,
            paused_plan: self.paused_plan.clone(),
            entries: self.entries.clone(),
        })
        .map_err(|e| e.to_string())
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Persisted {
            max_concurrency: usize,
            next_seq: u64,
            #[serde(default)]
            paused_until_ms: Option<i64>,
            #[serde(default)]
            paused_plan: Option<ResumePlan>,
            entries: Vec<Entry>,
        }
        let persisted: Persisted =
            serde_json::from_str(text).map_err(|e| format!("Invalid backlog file: {e}"))?;
        Ok(Self {
            max_concurrency: persisted.max_concurrency.clamp(1, 8),
            entries: persisted.entries,
            next_seq: persisted.next_seq,
            paused_until_ms: persisted.paused_until_ms,
            paused_plan: persisted.paused_plan,
        })
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, self.to_json()?).map_err(|e| e.to_string())
    }

    /// Load from `path`, falling back to an empty queue with the given
    /// concurrency when the file is missing or unreadable.
    pub fn load(path: &std::path::Path, max_concurrency: usize) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text).unwrap_or_else(|_| Self::new(max_concurrency)),
            Err(_) => Self::new(max_concurrency),
        }
    }

    /// Snapshot for UI: (id, state label) in enqueue order.
    pub fn snapshot(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|e| {
                let label = match &e.state {
                    TaskState::Queued => "queued".to_string(),
                    TaskState::Running => "running".to_string(),
                    TaskState::Done => "done".to_string(),
                    TaskState::Failed { .. } => "failed".to_string(),
                };
                (e.task.id.clone(), label)
            })
            .collect()
    }

    pub fn queued_ids(&self) -> VecDeque<String> {
        self.entries
            .iter()
            .filter(|e| matches!(e.state, TaskState::Queued))
            .map(|e| e.task.id.clone())
            .collect()
    }

    pub fn running_ids(&self) -> HashSet<String> {
        self.entries
            .iter()
            .filter(|e| matches!(e.state, TaskState::Running))
            .map(|e| e.task.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, priority: i32) -> BacklogTask {
        BacklogTask {
            id: id.into(),
            title: id.into(),
            provider: "codex".into(),
            model: None,
            priority,
        }
    }

    #[test]
    fn respects_concurrency_cap_and_priority_order() {
        let mut q = BacklogQueue::new(2);
        assert!(q.enqueue(task("low", 0)));
        assert!(q.enqueue(task("high", 10)));
        assert!(q.enqueue(task("mid", 5)));
        assert!(!q.enqueue(task("low", 99)), "duplicate id rejected");
        assert_eq!(q.next_ready(0).unwrap().id, "high");
        assert_eq!(q.next_ready(0).unwrap().id, "mid");
        assert!(q.next_ready(0).is_none(), "cap reached");
        q.complete("high");
        assert_eq!(q.next_ready(0).unwrap().id, "low");
        q.fail("mid", "boom");
        assert_eq!(q.running_count(), 1);
        let snap = q.snapshot();
        assert_eq!(
            snap,
            vec![
                ("low".into(), "running".into()),
                ("high".into(), "done".into()),
                ("mid".into(), "failed".into()),
            ]
        );
    }

    #[test]
    fn equal_priority_keeps_enqueue_order() {
        let mut q = BacklogQueue::new(1);
        q.enqueue(task("first", 5));
        q.enqueue(task("second", 5));
        assert_eq!(q.next_ready(0).unwrap().id, "first");
        assert!(q.next_ready(0).is_none());
        q.complete("first");
        assert_eq!(q.next_ready(0).unwrap().id, "second");
    }

    #[test]
    fn rate_limit_pauses_until_wake_then_resumes_once() {
        let mut q = BacklogQueue::new(2);
        q.enqueue(task("a", 1));
        q.enqueue(task("b", 1));
        let class = crate::resilience::classify_failure("429 rate limit; resets at 1798765432000");
        let plan = q.pause_for_failure(&class, 7, "codex", 1, 1_700_000_000_000);
        let wake = plan.wake_at_ms.expect("rate limit schedules a wake");
        assert!(wake >= 1_798_765_432_000 + 15_000);
        assert!(q.next_ready(wake - 1).is_none(), "paused before wake");
        assert_eq!(q.paused_until_ms(), Some(wake));
        assert_eq!(q.next_ready(wake).unwrap().id, "a", "resumes at wake");
        // Idempotent-planning: same failure replanned gives same key.
        let again = crate::resilience::plan_resume(&class, 7, "codex", 3, 1_700_000_000_500);
        assert_eq!(again.idempotency_key, plan.idempotency_key);
        assert_eq!(again.wake_at_ms, plan.wake_at_ms);
    }

    #[test]
    fn json_round_trip_preserves_queue_pause_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".monocode/backlog.json");
        let mut q = BacklogQueue::new(2);
        q.enqueue(task("a", 1));
        q.enqueue(task("b", 5));
        assert_eq!(q.next_ready(100).unwrap().id, "b");
        let class = crate::resilience::classify_failure("429 rate limit");
        q.pause_for_failure(&class, 9, "codex", 1, 1000);
        q.requeue("b");
        q.save(&path).unwrap();
        let loaded = BacklogQueue::load(&path, 1);
        assert_eq!(loaded.max_concurrency(), 2);
        assert_eq!(loaded.snapshot(), q.snapshot());
        assert_eq!(loaded.paused_until_ms(), q.paused_until_ms());
        assert_eq!(loaded.queued_count(), 2);
        // Missing/corrupt files fall back to an empty queue, never panic.
        assert_eq!(
            BacklogQueue::load(&dir.path().join("nope.json"), 3).max_concurrency(),
            3
        );
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(BacklogQueue::load(&path, 4).queued_count(), 0);
    }

    #[test]
    fn hard_stop_never_schedules_a_wake() {
        let mut q = BacklogQueue::new(1);
        q.enqueue(task("a", 1));
        let class = crate::resilience::classify_failure(
            "Cloud Code Assist API error (403): {\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\",\"details\":[{\"@type\":\"type.googleapis.com/google.rpc.ErrorInfo\",\"reason\":\"TOS_VIOLATION\",\"domain\":\"cloudcode-pa\"}]}}",
        );
        let plan = q.pause_for_failure(&class, 3, "antigravity", 1, 1000);
        assert!(plan.hard_stop);
        assert_eq!(plan.wake_at_ms, None);
        assert_eq!(q.paused_until_ms(), None);
        assert_eq!(q.next_ready(1000).unwrap().id, "a");
    }
}
