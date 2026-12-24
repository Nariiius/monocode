//! Delayed sends: `/send-at`, `/send-list`, `/send-cancel` composer
//! commands backed by the core `scheduled` queue persisted at
//! `.monocode/scheduled-sends.json` in the execution cwd. A per-session
//! timer (armed lazily from render, throttled) delivers due items
//! through the normal follow-up queue.
use super::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

impl Conversation {
    fn scheduled_path(&self) -> PathBuf {
        Path::new(self.execution_cwd())
            .join(".monocode")
            .join("scheduled-sends.json")
    }

    fn scheduled_session_key(&self) -> String {
        self.summary.id.to_string()
    }

    /// Arm the delivery timer when this session has pending items.
    /// Called from render; throttled to one file check per 5s.
    pub(super) fn arm_scheduled_if_pending(&mut self, cx: &mut Context<Self>) {
        if self.room.scheduled_armed {
            return;
        }
        let now = monocode_core::time::now_ms() as i64;
        if now - self.room.scheduled_last_check_ms < 5_000 {
            return;
        }
        self.room.scheduled_last_check_ms = now;
        let key = self.scheduled_session_key();
        let Ok(queue) = monocode_core::scheduled::ScheduledQueue::load(&self.scheduled_path())
        else {
            return;
        };
        if queue.for_session(&key).next().is_some() {
            self.spawn_scheduled_timer(cx);
        }
    }

    fn spawn_scheduled_timer(&mut self, cx: &mut Context<Self>) {
        if self.room.scheduled_armed {
            return;
        }
        self.room.scheduled_armed = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(15))
                    .await;
                let alive = this
                    .update(cx, |this, cx| this.deliver_due_scheduled(cx))
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn deliver_due_scheduled(&mut self, cx: &mut Context<Self>) {
        let path = self.scheduled_path();
        let key = self.scheduled_session_key();
        let Ok(mut queue) = monocode_core::scheduled::ScheduledQueue::load(&path) else {
            return;
        };
        let due = queue.take_due(&key, monocode_core::time::now_ms() as i64);
        if due.is_empty() {
            return;
        }
        let _ = queue.save(&path);
        for item in due {
            self.enqueue_follow_up(item.text, None, cx);
        }
        cx.notify();
    }

    /// Split `/send-at` args into (when, text). A leading date token
    /// (`2026-01-02`) may pair with a following time token (`09:00`).
    fn split_send_at(args: &str) -> Option<(String, String)> {
        let args = args.trim();
        let (first, rest) = args.split_once(char::is_whitespace)?;
        let is_date = first.len() == 10
            && first.as_bytes().get(4) == Some(&b'-')
            && first.as_bytes().get(7) == Some(&b'-');
        if is_date {
            let rest = rest.trim_start();
            if let Some((time, text)) = rest.split_once(char::is_whitespace) {
                if time.contains(':') {
                    return Some((format!("{first} {time}"), text.trim().to_string()));
                }
            }
            return Some((first.to_string(), rest.trim().to_string()));
        }
        Some((first.to_string(), rest.trim().to_string()))
    }

    fn scheduled_status(&self, item: &monocode_core::scheduled::ScheduledItem) -> String {
        let due = chrono::DateTime::from_timestamp_millis(item.due_at_ms)
            .map(|dt| {
                dt.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        format!("Scheduled for {due}: {}", item.text)
    }

    pub(super) fn schedule_command(&mut self, args: &str, cx: &mut Context<Self>) {
        let Some((when, text)) = Self::split_send_at(args) else {
            self.status = "Usage: /send-at +30m <message> (or /send-at 18:30 <message>)".into();
            return;
        };
        if text.is_empty() {
            self.status = "Usage: /send-at +30m <message> (or /send-at 18:30 <message>)".into();
            return;
        }
        let now = monocode_core::time::now_ms() as i64;
        let due_at_ms = match monocode_core::scheduled::parse_due(&when, now) {
            Ok(due) => due,
            Err(error) => {
                self.status = format!("Could not parse time {when:?}: {error}");
                return;
            }
        };
        let path = self.scheduled_path();
        let mut queue = match monocode_core::scheduled::ScheduledQueue::load(&path) {
            Ok(queue) => queue,
            Err(error) => {
                self.status = format!("Could not read scheduled queue: {error}");
                return;
            }
        };
        let item = monocode_core::scheduled::ScheduledItem {
            id: monocode_core::scheduled::new_id(now),
            session_key: self.scheduled_session_key(),
            text,
            due_at_ms,
            created_at_ms: now,
        };
        let status = self.scheduled_status(&item);
        queue.add(item);
        if let Err(error) = queue.save(&path) {
            self.status = format!("Could not save scheduled message: {error}");
            return;
        }
        self.spawn_scheduled_timer(cx);
        self.status = status;
        self.input.update(cx, |input, cx| {
            input.take(cx);
        });
        cx.notify();
    }

    pub(super) fn send_list_command(&mut self, cx: &mut Context<Self>) {
        let key = self.scheduled_session_key();
        match monocode_core::scheduled::ScheduledQueue::load(&self.scheduled_path()) {
            Ok(queue) => {
                let items: Vec<String> = queue
                    .for_session(&key)
                    .map(|item| self.scheduled_status(item))
                    .collect();
                self.status = if items.is_empty() {
                    "No scheduled messages for this session.".into()
                } else {
                    items.join(" · ")
                };
            }
            Err(error) => self.status = format!("Could not read scheduled queue: {error}"),
        }
        cx.notify();
    }

    pub(super) fn send_cancel_command(&mut self, args: &str, cx: &mut Context<Self>) {
        let prefix = args.trim();
        if prefix.is_empty() {
            self.status = "Usage: /send-cancel <id-prefix from /send-list output>".into();
            return;
        }
        let path = self.scheduled_path();
        let mut queue = match monocode_core::scheduled::ScheduledQueue::load(&path) {
            Ok(queue) => queue,
            Err(error) => {
                self.status = format!("Could not read scheduled queue: {error}");
                return;
            }
        };
        // Only this session's items are cancellable from here.
        let key = self.scheduled_session_key();
        let own: Vec<String> = queue
            .for_session(&key)
            .map(|item| item.id.clone())
            .collect();
        let hit = own.iter().find(|id| id.starts_with(prefix));
        match hit {
            Some(id) => {
                let id = id.clone();
                queue.cancel(&id);
                let _ = queue.save(&path);
                self.status = format!("Cancelled scheduled message {id}");
            }
            None => {
                self.status = format!("No scheduled message starts with {prefix}");
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_at_split_handles_relative_and_absolute_times() {
        assert_eq!(
            Conversation::split_send_at("+30m ship it").unwrap(),
            ("+30m".to_string(), "ship it".to_string())
        );
        assert_eq!(
            Conversation::split_send_at("2026-01-02 09:00 standup notes").unwrap(),
            ("2026-01-02 09:00".to_string(), "standup notes".to_string())
        );
        assert_eq!(
            Conversation::split_send_at("18:30 call mom").unwrap(),
            ("18:30".to_string(), "call mom".to_string())
        );
        assert!(
            Conversation::split_send_at("+30m").is_none() || {
                let (_, text) = Conversation::split_send_at("+30m").unwrap();
                text.is_empty()
            }
        );
    }
}
