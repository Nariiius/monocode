//! Orchestration plans (ETA Captain/coordinator parity): a coordinator
//! session decomposes a goal into a dependency plan of tasks, dispatches
//! ready tasks to delegate workers or existing sessions, and tracks
//! completion as dependents unblock. Pure plan logic + persistence here;
//! execution lives in the GPUI delegate/mesh rails.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
}
impl TaskStatus {
    pub fn id(self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
        }
    }
}

/// How a task gets executed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum TaskKind {
    /// One-shot delegated worker (provider + pinned model required).
    Delegate {
        provider: String,
        model: String,
        #[serde(default)]
        mode: String,
    },
    /// Message an existing session (by numeric id) via the mesh.
    Session { session_id: i64 },
    /// Tracked manually (e.g. a bead): completion is marked explicitly.
    #[default]
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    pub kind: TaskKind,
    pub depends_on: Vec<String>,
    pub status: TaskStatus,
    pub result: Option<String>,
}
impl Default for PlanTask {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            kind: TaskKind::Manual,
            depends_on: Vec::new(),
            status: TaskStatus::Pending,
            result: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub coordinator_session: i64,
    pub cwd: String,
    pub tasks: Vec<PlanTask>,
    pub created_at: i64,
    pub updated_at: i64,
}
impl Default for Plan {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            goal: String::new(),
            coordinator_session: 0,
            cwd: String::new(),
            tasks: Vec::new(),
            created_at: 0,
            updated_at: 0,
        }
    }
}

impl Plan {
    pub fn task(&self, id: &str) -> Option<&PlanTask> {
        self.tasks.iter().find(|task| task.id == id)
    }
    /// Tasks whose dependencies are all Done and that have not started.
    pub fn ready(&self) -> Vec<&PlanTask> {
        let done: BTreeSet<&str> = self
            .tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Done)
            .map(|task| task.id.as_str())
            .collect();
        self.tasks
            .iter()
            .filter(|task| {
                task.status == TaskStatus::Pending
                    && task
                        .depends_on
                        .iter()
                        .all(|dep| done.contains(dep.as_str()))
            })
            .collect()
    }
    pub fn is_complete(&self) -> bool {
        !self.tasks.is_empty()
            && self
                .tasks
                .iter()
                .all(|task| matches!(task.status, TaskStatus::Done | TaskStatus::Failed))
    }
    pub fn mark_running(&mut self, id: &str) -> bool {
        match self.tasks.iter_mut().find(|task| task.id == id) {
            Some(task) if task.status == TaskStatus::Pending => {
                task.status = TaskStatus::Running;
                true
            }
            _ => false,
        }
    }
    /// Mark a task done/failed with an optional result note; returns the
    /// ids of dependents that became ready as a consequence.
    pub fn complete(&mut self, id: &str, success: bool, result: Option<String>) -> Vec<String> {
        let before: BTreeSet<String> = self.ready().iter().map(|task| task.id.clone()).collect();
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            task.status = if success {
                TaskStatus::Done
            } else {
                TaskStatus::Failed
            };
            if result.is_some() {
                let note: String = result.unwrap_or_default().chars().take(2000).collect();
                task.result = Some(note);
            }
        }
        self.updated_at = crate::time::now_ms() as i64;
        self.ready()
            .iter()
            .map(|task| task.id.clone())
            .filter(|ready_id| !before.contains(ready_id))
            .collect()
    }
    /// Human-readable board snapshot for prompts and panels.
    /// (done, total) task counts.
    pub fn progress(&self) -> (usize, usize) {
        (
            self.tasks
                .iter()
                .filter(|task| task.status == TaskStatus::Done)
                .count(),
            self.tasks.len(),
        )
    }

    /// Task ids grouped by dependency step (ETA Task Board columns):
    /// step 0 = no dependencies, step k = depends (transitively) on an
    /// earlier step. Cycle-safe: a back-edge counts as level 0.
    pub fn step_levels(&self) -> Vec<Vec<String>> {
        fn level(
            task: &PlanTask,
            by_id: &std::collections::HashMap<&str, &PlanTask>,
            memo: &mut std::collections::HashMap<String, usize>,
            visiting: &mut Vec<String>,
        ) -> usize {
            if let Some(level) = memo.get(&task.id) {
                return *level;
            }
            if visiting.iter().any(|id| id == &task.id) {
                return 0;
            }
            visiting.push(task.id.clone());
            let level = task
                .depends_on
                .iter()
                .filter_map(|dep| by_id.get(dep.as_str()))
                .map(|dep| level(dep, by_id, memo, visiting) + 1)
                .max()
                .unwrap_or(0);
            visiting.pop();
            memo.insert(task.id.clone(), level);
            level
        }
        let by_id: std::collections::HashMap<&str, &PlanTask> = self
            .tasks
            .iter()
            .map(|task| (task.id.as_str(), task))
            .collect();
        let mut memo = std::collections::HashMap::new();
        let mut levels: Vec<Vec<String>> = Vec::new();
        for task in &self.tasks {
            let level = level(task, &by_id, &mut memo, &mut Vec::new());
            if levels.len() <= level {
                levels.resize(level + 1, Vec::new());
            }
            levels[level].push(task.id.clone());
        }
        levels
    }

    pub fn summary(&self) -> String {
        let mut text = format!(
            "Plan {} — {} (coordinator session {})\n",
            self.id, self.title, self.coordinator_session
        );
        for task in &self.tasks {
            let deps = if task.depends_on.is_empty() {
                String::new()
            } else {
                format!(" after [{}]", task.depends_on.join(", "))
            };
            text.push_str(&format!(
                "- [{}] {}{} ({})\n",
                task.status.id(),
                task.title,
                deps,
                task.id
            ));
            if let Some(result) = &task.result {
                text.push_str(&format!(
                    "    result: {}\n",
                    crate::response::limit(result, 300)
                ));
            }
        }
        text
    }
}

pub fn plans_path(root: &Path) -> PathBuf {
    root.join("orchestration-plans.json")
}

pub fn load_plans(root: &Path) -> Vec<Plan> {
    match std::fs::read(plans_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub fn save_plans(root: &Path, plans: &[Plan]) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = plans_path(root);
    let bytes = serde_json::to_vec_pretty(plans).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}

pub fn create_plan(
    root: &Path,
    title: &str,
    goal: &str,
    coordinator_session: i64,
    cwd: &str,
    mut tasks: Vec<PlanTask>,
) -> Result<Plan, String> {
    if goal.trim().is_empty() {
        return Err("plan goal is empty".into());
    }
    if tasks.is_empty() {
        return Err("plan needs at least one task".into());
    }
    let now = crate::time::now_ms() as i64;
    for (ix, task) in tasks.iter_mut().enumerate() {
        if task.id.trim().is_empty() {
            task.id = format!("task-{}-{}", ix + 1, crate::mono::new_id());
        }
        if task.title.trim().is_empty() {
            return Err(format!("task {} has no title", task.id));
        }
        task.status = TaskStatus::Pending;
    }
    // Dependencies must reference tasks in this plan (or be dropped).
    let ids: BTreeSet<String> = tasks.iter().map(|task| task.id.clone()).collect();
    for task in &mut tasks {
        task.depends_on
            .retain(|dep| ids.contains(dep) && dep != &task.id);
    }
    let plan = Plan {
        id: format!("plan-{}", crate::mono::new_id()),
        title: if title.trim().is_empty() {
            goal.chars().take(80).collect()
        } else {
            title.trim().to_string()
        },
        goal: goal.trim().to_string(),
        coordinator_session,
        cwd: cwd.to_string(),
        tasks,
        created_at: now,
        updated_at: now,
    };
    let mut plans = load_plans(root);
    plans.push(plan.clone());
    if plans.len() > 50 {
        plans.drain(..plans.len() - 50);
    }
    save_plans(root, &plans)?;
    Ok(plan)
}

pub fn update_plan(root: &Path, plan: &Plan) -> Result<(), String> {
    let mut plans = load_plans(root);
    match plans.iter_mut().find(|existing| existing.id == plan.id) {
        Some(existing) => *existing = plan.clone(),
        None => plans.push(plan.clone()),
    }
    save_plans(root, &plans)
}

/// Coordinator session prompt: decompose, dispatch, track, synthesize.
pub fn coordinator_prompt(
    goal: &str,
    coordinator_session: i64,
    roster: &[(i64, String, String)],
) -> String {
    let mut prompt = format!(
        "You are the coordinator (orchestrator) for this goal in MonoCode:\n\nGOAL:\n{goal}\n\n\
         Plan the work, dispatch subtasks to specialist agents, track them to completion, \
         and synthesize the final result for the user.\n\n\
         How to orchestrate:\n\
         1. Call plan_create with a title, this goal, and tasks[]. Each task: \
         {{id, title, kind, depends_on}}. kind is one of:\n\
         - {{\"kind\":\"delegate\",\"provider\":\"<id>\",\"model\":\"<exact-model-id>\",\"mode\":\"shared|worktree|read_only\"}} for a fresh worker you dispatch;\n\
         - {{\"kind\":\"session\",\"session_id\":<id>}} to message an existing session below;\n\
         - {{\"kind\":\"manual\"}} for work you track yourself (e.g. a bead).\n\
         Give dependents depends_on entries with the ids you assigned. Keep tasks small and verifiable.\n\
         2. Delegate-kind tasks that are ready start automatically; you get a follow-up message here as each finishes. Session-kind tasks are messaged to that session — instruct them to reply with message_agent back to session {coordinator_session} when done, then call plan_complete for that task.\n\
         3. Call plan_complete {{task_id, success, result}} as tasks finish (delegate tasks report back automatically; still confirm session/manual ones). Newly unblocked tasks dispatch automatically.\n\
         4. Call plan_status anytime to see the board. When every task is done or failed, write the final synthesis for the user: what shipped, what failed and why, and the verification evidence.\n\n"
    );
    if !roster.is_empty() {
        prompt.push_str("Existing sessions you can delegate to (message_agent targets):\n");
        for (id, label, provider) in roster {
            prompt.push_str(&format!("- session {id}: {label} ({provider})\n"));
        }
        prompt.push('\n');
    }
    prompt.push_str(
        "Rules: model ids are pinned exactly — never invent a model you are unsure exists; \
         prefer delegates on other providers for parallel work; keep the user updated with \
         short progress notes between dispatches; stop and escalate to the user (plain message) \
         if a dependency fails in a way that blocks the goal. Plan delegate tasks default to \
         mode worktree (each runs in its own clean workspace); use shared only when a task must \
         edit this checkout directly. Use delegate_async for parallel background work: it returns \
         immediately and the worker messages you back when done, so you can keep talking to the \
         user meanwhile.",
    );
    prompt
}

/// Everything left to do in one project, for agents and the Project
/// floating window: open beads, TODO cards, and pending Captain-plan
/// tasks scoped to this cwd. One JSON shape for bridge, CLI and UI.
pub fn project_tasks(root: &std::path::Path) -> serde_json::Value {
    let root_str = root.display().to_string();
    let beads: Vec<serde_json::Value> = crate::beads::list(root)
        .into_iter()
        .filter(|bead| bead.status != crate::beads::BeadStatus::Done)
        .map(|bead| {
            serde_json::json!({
                "id": bead.id,
                "title": bead.title,
                "status": match bead.status {
                    crate::beads::BeadStatus::Open => "open",
                    crate::beads::BeadStatus::InProgress => "in_progress",
                    crate::beads::BeadStatus::Blocked => "blocked",
                    crate::beads::BeadStatus::Done => "done",
                },
                "priority": bead.priority,
                "assignee": bead.assignee,
            })
        })
        .collect();
    let board = crate::todo_board::load(root);
    let todo: Vec<serde_json::Value> = board
        .lanes
        .iter()
        .filter(|lane| {
            board.done_lane()
                != Some(
                    board
                        .lanes
                        .iter()
                        .position(|candidate| core::ptr::eq(candidate, *lane))
                        .unwrap_or(usize::MAX),
                )
        })
        .flat_map(|lane| {
            lane.cards
                .iter()
                .filter(|card| !card.done)
                .map(move |card| serde_json::json!({"lane": lane.title, "text": card.text}))
        })
        .collect();
    let plans: Vec<serde_json::Value> = load_plans(root)
        .into_iter()
        .filter(|plan| plan.cwd == root_str)
        .map(|plan| {
            let pending: Vec<serde_json::Value> = plan
                .tasks
                .iter()
                .filter(|task| matches!(task.status, TaskStatus::Pending | TaskStatus::Running))
                .map(|task| {
                    serde_json::json!({
                        "id": task.id,
                        "title": task.title,
                        "status": task.status.id(),
                        "depends_on": task.depends_on,
                    })
                })
                .collect();
            serde_json::json!({"id": plan.id, "title": plan.title, "pending": pending})
        })
        .filter(|plan| {
            plan.get("pending")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|pending| !pending.is_empty())
        })
        .collect();
    serde_json::json!({
        "project": root_str,
        "beads": beads,
        "todo": todo,
        "plans": plans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, deps: &[&str]) -> PlanTask {
        PlanTask {
            id: id.into(),
            title: format!("Task {id}"),
            kind: TaskKind::Manual,
            depends_on: deps.iter().map(|dep| dep.to_string()).collect(),
            status: TaskStatus::Pending,
            result: None,
        }
    }

    #[test]
    fn ready_and_complete_unblock_dependents() {
        let mut plan = Plan {
            tasks: vec![
                task("a", &[]),
                task("b", &["a"]),
                task("c", &["b"]),
                task("d", &[]),
            ],
            ..Default::default()
        };
        let ready: Vec<String> = plan.ready().iter().map(|t| t.id.clone()).collect();
        assert_eq!(ready, vec!["a", "d"]);
        assert!(plan.mark_running("a"));
        assert!(!plan.mark_running("a"), "already running");
        let unblocked = plan.complete("a", true, Some("done a".into()));
        assert_eq!(unblocked, vec!["b"]);
        let unblocked = plan.complete("b", true, None);
        assert_eq!(unblocked, vec!["c"]);
        assert!(!plan.is_complete());
        plan.complete("c", false, Some("boom".into()));
        plan.complete("d", true, None);
        assert!(plan.is_complete());
        assert_eq!(plan.task("c").unwrap().status, TaskStatus::Failed);
    }

    #[test]
    fn create_plan_validates_and_persists() {
        let root = tempfile::tempdir().unwrap();
        assert!(create_plan(root.path(), "t", "", 1, "/repo", vec![task("a", &[])]).is_err());
        assert!(create_plan(root.path(), "t", "goal", 1, "/repo", vec![]).is_err());
        let mut t = task("a", &["ghost", "a"]);
        t.title = "  ".into();
        assert!(create_plan(root.path(), "t", "goal", 1, "/repo", vec![t]).is_err());
        let plan = create_plan(
            root.path(),
            "Ship it",
            "ship the feature",
            42,
            "/repo",
            vec![task("a", &["ghost"]), task("b", &["a"])],
        )
        .unwrap();
        // Unknown/self deps pruned.
        assert!(plan.task("a").unwrap().depends_on.is_empty());
        let loaded = load_plans(root.path());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].goal, "ship the feature");
        assert_eq!(loaded[0].ready().len(), 1);
    }

    #[test]
    fn coordinator_prompt_mentions_tools_and_roster() {
        let prompt = coordinator_prompt(
            "ship feature",
            7,
            &[
                (3, "Tests".into(), "codex".into()),
                (4, "UI".into(), "claude".into()),
            ],
        );
        assert!(prompt.contains("plan_create"));
        assert!(prompt.contains("session 3: Tests (codex)"));
        assert!(prompt.contains("message_agent back to session 7"));
    }
    #[test]
    fn step_levels_diamond() {
        let plan = Plan {
            id: "p".into(),
            title: "t".into(),
            goal: "g".into(),
            coordinator_session: 0,
            cwd: "/tmp".into(),
            tasks: vec![
                task("a", &[]),
                task("b", &["a"]),
                task("c", &["a"]),
                task("d", &["b", "c"]),
                task("free", &[]),
            ],
            created_at: 0,
            updated_at: 0,
        };
        assert_eq!(
            plan.step_levels(),
            vec![
                vec!["a".to_string(), "free".to_string()],
                vec!["b".to_string(), "c".to_string()],
                vec!["d".to_string()],
            ]
        );
        assert_eq!(plan.progress(), (0, 5));
    }

    #[test]
    fn step_levels_cycle_terminates() {
        let plan = Plan {
            id: "p".into(),
            title: "t".into(),
            goal: "g".into(),
            coordinator_session: 0,
            cwd: "/tmp".into(),
            tasks: vec![task("a", &["b"]), task("b", &["a"])],
            created_at: 0,
            updated_at: 0,
        };
        let levels = plan.step_levels();
        assert_eq!(levels.iter().map(Vec::len).sum::<usize>(), 2);
    }
    #[test]
    fn project_tasks_collects_beads_todo_and_plans() {
        let dir =
            std::env::temp_dir().join(format!("monocode-project-tasks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".beads")).unwrap();
        std::fs::write(
            dir.join(".beads/issues.jsonl"),
            "{\"id\":\"b1\",\"title\":\"fix login\",\"status\":\"open\",\"priority\":2}\n{\"id\":\"b2\",\"title\":\"old done\",\"status\":\"done\"}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("TODO.md"),
            "## Backlog\n- [ ] write docs\n## Done\n- [x] shipped\n",
        )
        .unwrap();
        let mut plan = Plan {
            id: "p1".into(),
            title: "Ship".into(),
            goal: "g".into(),
            coordinator_session: 0,
            cwd: dir.display().to_string(),
            tasks: vec![task("t1", &[])],
            created_at: 0,
            updated_at: 0,
        };
        plan.tasks[0].status = TaskStatus::Pending;
        save_plans(&dir, &[plan]).unwrap();
        let value = project_tasks(&dir);
        let beads = value["beads"].as_array().unwrap();
        assert_eq!(beads.len(), 1, "{value}");
        assert_eq!(beads[0]["id"], "b1");
        let todo = value["todo"].as_array().unwrap();
        assert_eq!(todo.len(), 1, "{value}");
        assert_eq!(todo[0]["text"], "write docs");
        let plans = value["plans"].as_array().unwrap();
        assert_eq!(plans.len(), 1, "{value}");
        assert_eq!(plans[0]["pending"][0]["id"], "t1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
