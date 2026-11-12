//! Local observations using the Claude Usage Extension's published counting
//! method. No API calls, cookies, telemetry, or conversation text are stored.
use super::estimate_tokens;
use crate::usage::{NativeQuota, QuotaMeter, Snapshot, Window};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const HOUR: u64 = 3_600_000;
const WEEK: u64 = 7 * 24 * HOUR;
const SYSTEM: u64 = 94_900;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Message {
    pub role: String,
    pub context: String,
    #[serde(default)]
    pub output: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Prefix {
    model: String,
    at: u64,
    messages: Vec<(String, u64)>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Turn {
    key: String,
    at: u64,
    weighted: f64,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Ledger {
    /// Explicit user selection; never infer a paid plan from a model name.
    pub plan: Option<String>,
    session_start: u64,
    week_start: u64,
    turns: Vec<Turn>,
    prefixes: BTreeMap<String, Prefix>,
    pub context: u64,
    pub last_cost: f64,
    pub last_model: String,
}
fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn count(text: &str) -> u64 {
    estimate_tokens(&[text.to_owned()])
}
fn weight(model: &str, context: u64) -> f64 {
    let model = model.to_lowercase();
    if model.contains("fable") {
        10.
    } else if model.contains("opus") {
        if model.contains("5.5") || model.contains("5-5") {
            4.
        } else {
            5.
        }
    } else if model.contains("sonnet") {
        if model.contains("sonnet 5") || model.contains("sonnet-5") {
            2.
        } else {
            3.
        }
    } else if model.contains("haiku") {
        if model.contains("5.5") || model.contains("5-5") {
            if context > 100_000 {
                0.5
            } else {
                0.1
            }
        } else {
            1.
        }
    } else {
        5.
    }
}
fn caps(plan: &str) -> Option<(f64, Option<f64>)> {
    let multiplier = match plan {
        "free" => return Some((375_000., None)),
        "pro" => 1.,
        "team" => 1.25,
        "max5" => 5.,
        "max20" => 20.,
        _ => return None,
    };
    Some((3_000_000. * multiplier, Some(30_000_000. * multiplier)))
}
impl Ledger {
    /// Returns false for a duplicate observation (including after a restart).
    pub fn record(
        &mut self,
        now: u64,
        thread: &str,
        reply: &str,
        model: &str,
        messages: &[Message],
    ) -> bool {
        let Some(last) = messages.last().filter(|m| m.role == "assistant") else {
            return false;
        };
        let key = hash(&format!(
            "{thread}\n{}",
            if reply.is_empty() {
                hash(&last.output)
            } else {
                reply.into()
            }
        ));
        self.turns.retain(|turn| turn.at.saturating_add(WEEK) > now);
        if self.turns.iter().any(|turn| turn.key == key) {
            return false;
        }
        let counted: Vec<_> = messages
            .iter()
            .map(|m| {
                (
                    hash(&format!("{}\n{}", m.role, m.context)),
                    count(&m.context),
                )
            })
            .collect();
        self.context = SYSTEM + counted.iter().map(|(_, n)| n).sum::<u64>();
        let input = &counted[..counted.len() - 1];
        let cached = self
            .prefixes
            .get(thread)
            .filter(|p| p.model == model && p.at <= now && now - p.at < HOUR)
            .map(|p| {
                p.messages
                    .iter()
                    .zip(input)
                    .take_while(|(old, new)| old.0 == new.0)
                    .map(|(_, (_, n))| *n)
                    .sum::<u64>()
            })
            .unwrap_or(0);
        let input_tokens = input
            .iter()
            .map(|(_, n)| n)
            .sum::<u64>()
            .saturating_sub(cached);
        // Extension: cached input 0x, new input 1x, output 1x + 4x surcharge.
        let output = count(if last.output.is_empty() {
            &last.context
        } else {
            &last.output
        });
        self.last_cost = (input_tokens as f64 + output as f64 * 5.) * weight(model, self.context);
        self.last_model = model.into();
        if self.session_start == 0 || now >= self.session_start.saturating_add(5 * HOUR) {
            self.session_start = now;
        }
        if self.week_start == 0 || now >= self.week_start.saturating_add(WEEK) {
            self.week_start = now;
        }
        self.turns.push(Turn {
            key,
            at: now,
            weighted: self.last_cost,
        });
        self.prefixes.retain(|_, p| p.at.saturating_add(HOUR) > now);
        self.prefixes.insert(
            thread.into(),
            Prefix {
                model: model.into(),
                at: now,
                messages: input.to_vec(),
            },
        );
        true
    }
    pub fn snapshot(&self, now: u64) -> Snapshot {
        let session_end = self.session_start.saturating_add(5 * HOUR);
        let week_end = self.week_start.saturating_add(WEEK);
        let used = |start: u64, end: u64| {
            if now < end {
                self.turns
                    .iter()
                    .filter(|t| t.at >= start && t.at <= now)
                    .map(|t| t.weighted)
                    .sum()
            } else {
                0.
            }
        };
        let mut meters = vec![
            QuotaMeter {
                id: "local-last-turn".into(),
                label: "Last reply · estimated consumption".into(),
                unit: "weighted tokens".into(),
                used: Some(self.last_cost),
                applies_to_current_model: true,
                ..Default::default()
            },
            QuotaMeter {
                id: "local-context".into(),
                label: "Conversation context · estimated".into(),
                unit: "tokens".into(),
                used: Some(self.context as f64),
                applies_to_current_model: true,
                ..Default::default()
            },
        ];
        let session_used = used(self.session_start, session_end);
        meters.push(QuotaMeter {
            id: "local-tracked".into(),
            label: "Observed consumption · local 5h window".into(),
            unit: "weighted tokens".into(),
            used: Some(session_used),
            resets_at: (self.session_start > 0 && now < session_end).then_some(session_end as i64),
            applies_to_current_model: true,
            ..Default::default()
        });
        if let Some((session, weekly)) = self.plan.as_deref().and_then(caps) {
            for (id, label, amount, limit, end) in [
                (
                    "local-session",
                    "Estimated 5h budget · tracked usage only",
                    session_used,
                    Some(session),
                    session_end,
                ),
                (
                    "local-week",
                    "Estimated weekly budget · tracked usage only",
                    used(self.week_start, week_end),
                    weekly,
                    week_end,
                ),
            ] {
                let Some(limit) = limit else {
                    continue;
                };
                let reset = (self.session_start > 0 && now < end).then_some(end as i64);
                meters.push(QuotaMeter { id: id.into(), label: label.into(), unit: "weighted tokens".into(), used: Some(amount), limit: Some(limit), remaining: Some((limit - amount).max(0.)),
                    window: Some(Window { used_percent: (amount / limit * 100.).clamp(0., 100.), minutes: 0, resets_at: reset }), resets_at: reset,
                    applies_to_current_model: true, notes: vec!["Approximate extension budget; excludes earlier usage and activity outside Monocode. Local window timing may differ from Claude's reset.".into()], ..Default::default() });
            }
        }
        Snapshot { updated_at: now as i64, native: Some(NativeQuota { provider: "claude-web".into(), model_id: self.last_model.clone(), meters,
            notes: vec!["Local Claude Usage Extension method: o200k × 1.4, 1h prefix cache, 5× output and model weighting. No Anthropic usage request is needed.".into(),
                "Estimates cover observed Monocode replies. Hidden/collapsed thinking, sandbox files, project knowledge, account features, research and other clients can be missing. Fixed system context is an approximate 94,900 tokens.".into(),
                if self.plan.is_some() { "Plan selected manually. Budgets are extension heuristics, not confirmed account headroom; peak-hour reductions are not applied.".into() } else { "Select your plan in the Claude Web window to show an approximate budget. No paid plan is assumed.".into() }] }),
            // Estimates must never block a send, trigger recovery or switch accounts.
            ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn messages() -> Vec<Message> {
        vec![
            Message {
                role: "user".into(),
                context: "Hello world!".into(),
                output: String::new(),
            },
            Message {
                role: "assistant".into(),
                context: "Hello!".into(),
                output: "Hello!".into(),
            },
        ]
    }
    #[test]
    fn matches_extension_formula_and_deduplicates_after_serialization() {
        let mut ledger = Ledger::default();
        assert!(ledger.record(100, "thread", "reply", "Sonnet 4.6", &messages()));
        assert_eq!(ledger.last_cost, (4. + 3. * 5.) * 3.);
        let mut restored: Ledger =
            serde_json::from_str(&serde_json::to_string(&ledger).unwrap()).unwrap();
        assert!(!restored.record(101, "thread", "reply", "Sonnet 4.6", &messages()));
        assert_eq!(restored.turns.len(), 1);
    }
    #[test]
    fn cache_is_prefix_model_thread_and_time_scoped() {
        let mut ledger = Ledger::default();
        ledger.record(100, "t", "a", "Opus 5", &messages());
        let mut next = messages();
        next.extend(messages());
        ledger.record(200, "t", "b", "Opus 5", &next);
        let cached = ledger.last_cost;
        ledger.record(300, "different", "c", "Opus 5", &next);
        assert!(ledger.last_cost > cached);
        ledger.record(HOUR + 201, "t", "d", "Opus 5", &next);
        assert!(ledger.last_cost > cached);
    }
    #[test]
    fn local_budget_is_optional_and_cannot_trigger_account_recovery() {
        let mut ledger = Ledger::default();
        ledger.record(100, "t", "a", "Opus 5", &messages());
        assert_eq!(ledger.snapshot(200).native.unwrap().meters.len(), 3);
        ledger.plan = Some("pro".into());
        let snapshot = ledger.snapshot(200);
        assert_eq!(snapshot.native.as_ref().unwrap().meters.len(), 5);
        assert_eq!(snapshot.headroom(200), None);
        assert_eq!(snapshot.exhausted_reset(), None);
        assert_eq!(
            ledger.snapshot(5 * HOUR + 101).native.unwrap().meters[2].used,
            Some(0.)
        );
    }
}
