use super::*;

pub(crate) struct MonitoredAgent {
    pub tool_id: String,
    pub state: ToolState,
    pub run: monocode_core::tool::tasks::AgentRun,
}

impl TranscriptView {
    pub(crate) fn monitored_agents(&self) -> Vec<MonitoredAgent> {
        let turn = self.active_turn();
        let mut seen = HashSet::new();
        self.rows
            .iter()
            .filter_map(|row| {
                let Body::Tool { call, .. } = &row.body else {
                    return None;
                };
                let Panel::Agent(run) = call.panel.as_ref()? else {
                    return None;
                };
                let live = matches!(call.state, ToolState::Running);
                if !live
                    && turn.is_some_and(|turn| {
                        self.messages
                            .get(row.message)
                            .is_none_or(|message| message.turn != turn)
                    })
                {
                    return None;
                }
                seen.insert(call.id.clone()).then(|| MonitoredAgent {
                    tool_id: call.id.clone(),
                    state: call.state.clone(),
                    run: run.as_ref().clone(),
                })
            })
            .take(64)
            .collect()
    }
    pub(crate) fn monitor_thinking(&self) -> Option<String> {
        let from = self.live_start.min(self.source.len());
        let at = self.source[from..]
            .iter()
            .rposition(|row| row.first && row.role == "reasoning")?
            + from;
        let end = (at + 1..self.source.len())
            .find(|&i| self.source[i].first)
            .unwrap_or(self.source.len());
        let text: String = self.source[at..end]
            .iter()
            .map(|row| row.text.as_str())
            .collect();
        Some(text)
    }
}
