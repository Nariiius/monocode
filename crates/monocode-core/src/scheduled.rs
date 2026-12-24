//! Delayed sends (Ghostex `delayed_sends`): messages queued in a
//! conversation to be submitted at a future time.
//!
//! The queue is a plain JSON file (conventionally
//! `.monocode/scheduled-sends.json` in the project) shared by the GPUI
//! timer and the `scheduled` CLI. Items are keyed by an opaque session
//! key chosen by the caller; the GPUI uses its numeric session id.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledItem {
    pub id: String,
    pub session_key: String,
    pub text: String,
    pub due_at_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledQueue {
    #[serde(default)]
    pub items: Vec<ScheduledItem>,
}

impl ScheduledQueue {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| format!("invalid scheduled-sends file: {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(tmp, path).map_err(|e| e.to_string())
    }

    pub fn add(&mut self, item: ScheduledItem) {
        self.items.push(item);
        self.items.sort_by_key(|item| item.due_at_ms);
    }

    /// Remove and return one item by id prefix (unique-prefix cancel).
    pub fn cancel(&mut self, prefix: &str) -> Option<ScheduledItem> {
        let matches: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.id.starts_with(prefix))
            .map(|(index, _)| index)
            .collect();
        match matches.as_slice() {
            [index] => Some(self.items.remove(*index)),
            _ => None,
        }
    }

    /// Remove and return all items for `session_key` due at or before `now`.
    pub fn take_due(&mut self, session_key: &str, now_ms: i64) -> Vec<ScheduledItem> {
        let mut due = Vec::new();
        let mut kept = Vec::new();
        for item in self.items.drain(..) {
            if item.session_key == session_key && item.due_at_ms <= now_ms {
                due.push(item);
            } else {
                kept.push(item);
            }
        }
        self.items = kept;
        due
    }

    pub fn for_session<'a>(
        &'a self,
        session_key: &'a str,
    ) -> impl Iterator<Item = &'a ScheduledItem> + 'a {
        self.items
            .iter()
            .filter(move |item| item.session_key == session_key)
    }
}

fn digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parse a due-time spec relative to `now_ms` (epoch milliseconds).
/// Wall-clock specs (`18:30`, `2026-01-02 09:00`) are interpreted in the
/// local timezone; see `parse_due_with_offset` for the pure form.
///
/// Supported: `+30m`, `+2h`, `+1d`, `90s`, `HH:MM` (today, or tomorrow if
/// already past), `YYYY-MM-DD HH:MM`, `YYYY-MM-DDTHH:MM`.
pub fn parse_due(spec: &str, now_ms: i64) -> Result<i64, String> {
    parse_due_with_offset(spec, now_ms, local_offset_ms(now_ms))
}

fn local_offset_ms(at_ms: i64) -> i64 {
    chrono::DateTime::from_timestamp_millis(at_ms)
        .map(|dt| dt.with_timezone(&chrono::Local).offset().local_minus_utc() as i64 * 1_000)
        .unwrap_or(0)
}

/// Pure form of `parse_due` with an explicit timezone offset (ms east of
/// UTC) for wall-clock specs. Relative specs ignore the offset.
pub fn parse_due_with_offset(spec: &str, now_ms: i64, offset_ms: i64) -> Result<i64, String> {
    let spec = spec.trim();
    if let Some(rest) = spec.strip_prefix('+') {
        return parse_relative(rest, now_ms);
    }
    // Bare relative like `30m` (only when it is not a clock time).
    if spec.ends_with(['s', 'm', 'h', 'd']) && !spec.contains(':') && !spec.contains('-') {
        return parse_relative(spec, now_ms);
    }
    parse_wall_clock(spec, now_ms, offset_ms)
}

fn parse_relative(rest: &str, now_ms: i64) -> Result<i64, String> {
    let (amount, unit_ms) = if let Some(value) = rest.strip_suffix("min") {
        (value, 60_000)
    } else if let Some(value) = rest.strip_suffix('s') {
        (value, 1_000)
    } else if let Some(value) = rest.strip_suffix('m') {
        (value, 60_000)
    } else if let Some(value) = rest.strip_suffix('h') {
        (value, 3_600_000)
    } else if let Some(value) = rest.strip_suffix('d') {
        (value, 86_400_000)
    } else {
        return Err(format!(
            "unknown relative time: {rest:?} (try +30m, +2h, +1d)"
        ));
    };
    let amount = digits(amount.trim())
        .ok_or_else(|| format!("invalid amount in relative time: {rest:?}"))?;
    if amount <= 0 {
        return Err("relative time must be positive".into());
    }
    Ok(now_ms + amount * unit_ms)
}

/// Days since epoch for a proleptic Gregorian date (Howard Hinnant's
/// algorithm), so wall-clock parsing needs no date library.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn wall_to_ms(days: i64, hour: i64, minute: i64) -> i64 {
    (days * 86_400 + hour * 3_600 + minute * 60) * 1_000
}

fn parse_wall_clock(spec: &str, now_ms: i64, offset_ms: i64) -> Result<i64, String> {
    let invalid = || format!("unrecognized time: {spec:?} (try +30m, 18:30, or 2026-12-26 09:00)");
    let (date_part, time_part) = if let Some((date, time)) = spec.split_once('T') {
        (Some(date), time)
    } else if let Some((date, time)) = spec.split_once(' ') {
        (Some(date), time)
    } else {
        (None, spec)
    };
    let (hour_s, minute_s) = time_part.split_once(':').ok_or_else(invalid)?;
    let hour = digits(hour_s).ok_or_else(invalid)?;
    let minute = digits(minute_s).ok_or_else(invalid)?;
    if hour > 23 || minute > 59 {
        return Err(invalid());
    }
    let now_days = (now_ms + offset_ms).div_euclid(86_400_000);
    match date_part {
        None => {
            let today = wall_to_ms(now_days, hour, minute) - offset_ms;
            Ok(if today <= now_ms {
                today + 86_400_000
            } else {
                today
            })
        }
        Some(date) => {
            let fields: Vec<&str> = date.split('-').collect();
            if fields.len() != 3 {
                return Err(invalid());
            }
            let year = digits(fields[0]).ok_or_else(invalid)?;
            let month = digits(fields[1]).ok_or_else(invalid)?;
            let day = digits(fields[2]).ok_or_else(invalid)?;
            if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
                return Err(invalid());
            }
            Ok(wall_to_ms(days_from_civil(year, month, day), hour, minute) - offset_ms)
        }
    }
}

/// New unique-ish id for a scheduled item (time + randomness-free counter
/// is unnecessary: millisecond clock + process entropy byte).
pub fn new_id(now_ms: i64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{:x}-{:x}", now_ms.max(0), nanos)
}

/// CLI: `scheduled add <session-key> <when> <text...>`,
/// `scheduled list [session-key]`, `scheduled cancel <id-prefix>`,
/// `scheduled due <session-key>` (prints and removes due items).
/// Queue file: `--file <path>` anywhere, else
/// `.monocode/scheduled-sends.json` under the current directory.
pub fn cli(args: &[String]) -> Result<(), String> {
    let mut file = std::path::PathBuf::from(".monocode/scheduled-sends.json");
    let mut positional: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--file" {
            index += 1;
            let value = args.get(index).ok_or("--file needs a path")?.clone();
            file = value.into();
        } else {
            positional.push(args[index].clone());
        }
        index += 1;
    }
    let now = crate::time::now_ms() as i64;
    let mut queue = ScheduledQueue::load(&file)?;
    match positional.first().map(String::as_str) {
        Some("add") => {
            let session = positional
                .get(1)
                .ok_or("usage: scheduled add <session-key> <when> <text...>")?;
            let when = positional
                .get(2)
                .ok_or("usage: scheduled add <session-key> <when> <text...>")?;
            let text = positional
                .get(3..)
                .map(|parts| parts.join(" "))
                .unwrap_or_default();
            if text.trim().is_empty() {
                return Err("scheduled text is empty".into());
            }
            let item = ScheduledItem {
                id: new_id(now),
                session_key: session.clone(),
                text,
                due_at_ms: parse_due(when, now)?,
                created_at_ms: now,
            };
            println!("{} due {}", item.id, item.due_at_ms);
            queue.add(item);
            queue.save(&file)?;
        }
        Some("list") => {
            let only = positional.get(1);
            for item in &queue.items {
                if only.is_none_or(|key| &item.session_key == key) {
                    println!(
                        "{} {} {} {}",
                        item.id, item.session_key, item.due_at_ms, item.text
                    );
                }
            }
        }
        Some("cancel") => {
            let prefix = positional
                .get(1)
                .ok_or("usage: scheduled cancel <id-prefix>")?;
            match queue.cancel(prefix) {
                Some(item) => {
                    println!("cancelled {}", item.id);
                    queue.save(&file)?;
                }
                None => return Err(format!("no unique scheduled item starts with {prefix}")),
            }
        }
        Some("due") => {
            let session = positional
                .get(1)
                .ok_or("usage: scheduled due <session-key>")?;
            let due = queue.take_due(session, now);
            for item in &due {
                println!("{} {}", item.id, item.text);
            }
            if !due.is_empty() {
                queue.save(&file)?;
            }
        }
        other => return Err(format!("unknown scheduled action: {:?}", other)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z-ish epoch ms

    #[test]
    fn relative_specs_add_offsets() {
        assert_eq!(
            parse_due_with_offset("+30m", NOW, 0).unwrap(),
            NOW + 30 * 60_000
        );
        assert_eq!(
            parse_due_with_offset("+2h", NOW, 0).unwrap(),
            NOW + 2 * 3_600_000
        );
        assert_eq!(parse_due_with_offset("90s", NOW, 0).unwrap(), NOW + 90_000);
        assert_eq!(
            parse_due_with_offset("+1d", NOW, 0).unwrap(),
            NOW + 86_400_000
        );
        assert_eq!(
            parse_due_with_offset("+45min", NOW, 0).unwrap(),
            NOW + 45 * 60_000
        );
        assert!(parse_due_with_offset("+0m", NOW, 0).is_err());
        assert!(parse_due_with_offset("+xs", NOW, 0).is_err());
        assert!(parse_due_with_offset("+5w", NOW, 0).is_err());
    }

    #[test]
    fn wall_clock_today_or_tomorrow_and_absolute_dates() {
        // NOW is exactly midnight of its day, so 18:30 today is future.
        let today = parse_due_with_offset("18:30", NOW, 0).unwrap();
        assert_eq!(today, NOW + (18 * 3600 + 30 * 60) * 1_000);
        // 00:00 today is not in the future -> tomorrow.
        assert_eq!(
            parse_due_with_offset("00:00", NOW, 0).unwrap(),
            NOW + 86_400_000
        );
        // Absolute: 2026-01-02 09:00 = NOW + 1d + 9h.
        assert_eq!(
            parse_due_with_offset("2026-01-02 09:00", NOW, 0).unwrap(),
            NOW + 86_400_000 + 9 * 3_600_000
        );
        assert_eq!(
            parse_due_with_offset("2026-01-02T09:00", NOW, 0).unwrap(),
            NOW + 86_400_000 + 9 * 3_600_000
        );
        assert!(parse_due_with_offset("25:00", NOW, 0).is_err());
        assert!(parse_due_with_offset("2026-13-01 09:00", NOW, 0).is_err());
        assert!(parse_due_with_offset("whenever", NOW, 0).is_err());
    }

    #[test]
    fn queue_persists_takes_due_and_cancels_by_unique_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".monocode/scheduled-sends.json");
        let mut queue = ScheduledQueue::default();
        queue.add(ScheduledItem {
            id: "a1".into(),
            session_key: "s1".into(),
            text: "later".into(),
            due_at_ms: NOW + 10_000,
            created_at_ms: NOW,
        });
        queue.add(ScheduledItem {
            id: "a2".into(),
            session_key: "s1".into(),
            text: "now".into(),
            due_at_ms: NOW,
            created_at_ms: NOW,
        });
        queue.add(ScheduledItem {
            id: "b1".into(),
            session_key: "s2".into(),
            text: "other session".into(),
            due_at_ms: NOW,
            created_at_ms: NOW,
        });
        queue.save(&path).unwrap();
        let mut loaded = ScheduledQueue::load(&path).unwrap();
        assert_eq!(loaded.items.len(), 3);
        assert!(
            loaded.cancel("a").is_none(),
            "ambiguous prefix must not cancel"
        );
        let due = loaded.take_due("s1", NOW);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].text, "now");
        assert_eq!(loaded.for_session("s1").count(), 1);
        let cancelled = loaded.cancel("a1").expect("unique prefix");
        assert_eq!(cancelled.text, "later");
        assert_eq!(loaded.items.len(), 1);
    }

    #[test]
    fn missing_file_loads_as_empty_queue() {
        let dir = tempfile::tempdir().unwrap();
        let queue = ScheduledQueue::load(&dir.path().join("nope.json")).unwrap();
        assert!(queue.items.is_empty());
    }
}
