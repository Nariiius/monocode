use crate::theme::content;
use gpui::{AnyElement, div, prelude::*, px};
use monocode_core::agent::TurnInfo;

#[derive(Clone, Copy)]
pub(super) struct ReplyTiming {
    pub duration_ms: u64,
    pub completed_at: Option<u64>,
}

impl super::TranscriptView {
    /// Each displayed reply covers the time from its prompt to the next steer
    /// or to completion. A group of replies can share one measured provider run.
    pub(super) fn reply_timing(&self, first: usize, last: usize) -> Option<ReplyTiming> {
        let root = self
            .turns
            .get(&last)?
            .joined_turn
            .filter(|&root| root < last)
            .unwrap_or(last);
        let info = self.turns.get(&root)?;
        let active = self.started.filter(|_| {
            self.streaming && root >= self.live_start && self.active_turn() == Some(root)
        });
        let elapsed = active
            .map(|started| started.elapsed().as_millis() as u64)
            .or_else(|| info.has_duration().then_some(info.duration_ms))?;
        let completed_at = if active.is_some() {
            Some(monocode_core::time::now_ms())
        } else {
            info.completed_at
                .or_else(|| info.started_at.and_then(|at| at.checked_add(elapsed)))
        };
        let started_at = if active.is_some() {
            completed_at.and_then(|at| at.checked_sub(elapsed))
        } else {
            info.started_at
                .or_else(|| completed_at.and_then(|at| at.checked_sub(elapsed)))
        };
        let run = started_at.zip(completed_at);
        let steer_sent_at = |prompt: usize| {
            let (start, end) = run?;
            self.source
                .get(prompt)?
                .sent_at
                .filter(|at| (start..=end).contains(at))
        };
        let next_steer = self.source.get(last..).and_then(|rows| {
            let prompt = last + rows.iter().position(|row| row.is_prompt())?;
            let next = prompt
                + self.source[prompt..]
                    .iter()
                    .take_while(|row| row.is_prompt())
                    .count();
            if self.turns.get(&next)?.joined_turn == Some(root) {
                steer_sent_at(prompt)
            } else {
                None
            }
        });
        if first <= root && next_steer.is_none() {
            return Some(ReplyTiming {
                duration_ms: elapsed,
                completed_at,
            });
        }
        let start = if first <= root {
            started_at?
        } else {
            steer_sent_at(self.prompt_start(first))?
        };
        let end = next_steer.or(completed_at)?;
        Some(ReplyTiming {
            duration_ms: end.checked_sub(start)?,
            completed_at: Some(end),
        })
    }
}

/// Format a duration in milliseconds into a compact, human-readable string.
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 10_000 && !ms.is_multiple_of(1000) {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 60_000 {
        let s = (ms as f64 / 1000.0).round();
        format!("{s:.0}s")
    } else {
        let total_secs = ms / 1000;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        if secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {secs}s")
        }
    }
}

/// Output divided by the entire elapsed turn, including tools and reasoning.
pub fn format_throughput(output_tokens: u64, duration_ms: u64, _: Option<u64>) -> Option<String> {
    if output_tokens == 0 || duration_ms == 0 {
        return None;
    }
    let rate = output_tokens as f64 / (duration_ms as f64 / 1000.);
    Some(format!("{rate:.1} tok/s"))
}

fn local_date(
    completed_at: Option<u64>,
    info: &TurnInfo,
) -> Option<chrono::DateTime<chrono::Local>> {
    [completed_at, info.completed_at]
        .into_iter()
        .flatten()
        .find_map(|time| {
            i64::try_from(time)
                .ok()
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|date| date.with_timezone(&chrono::Local))
        })
}

/// Only measured values, in the compact order requested for each reply.
fn receipt_items(
    completed_at: Option<u64>,
    info: &TurnInfo,
    elapsed_ms: Option<u64>,
) -> Vec<String> {
    let mut items = Vec::new();
    if let Some(date) = local_date(completed_at, info) {
        items.push(date.format("%H:%M").to_string());
    }
    if let Some(ms) = elapsed_ms.or_else(|| info.has_duration().then_some(info.duration_ms)) {
        items.push(format_duration(ms));
    }
    if let Some(metrics) = &info.metrics {
        let tokens = monocode_core::context::format_tokens;
        if metrics.input_tokens > 0 {
            items.push(format!("{} in", tokens(metrics.input_tokens)));
        }
        if metrics.output_tokens > 0 {
            items.push(format!("{} out", tokens(metrics.output_tokens)));
        }
        if metrics.cache_read_tokens > 0 {
            items.push(format!("{} cache", tokens(metrics.cache_read_tokens)));
        }
        if let Some(hit) = metrics.cache_hit_percent {
            items.push(format!("{hit:.0}% hit"));
        }
        if let Some(speed) =
            format_throughput(metrics.output_tokens, info.duration_ms, info.first_token_ms)
        {
            items.push(speed);
        }
    }
    items
}

fn receipt_details(
    completed_at: Option<u64>,
    info: &TurnInfo,
    elapsed_ms: Option<u64>,
) -> Option<String> {
    let mut details = Vec::new();
    if let Some(date) = local_date(completed_at, info) {
        details.push(date.format("%Y-%m-%d %H:%M:%S %Z (UTC%:z)").to_string());
    }
    if let Some(ms) = elapsed_ms.or_else(|| info.has_duration().then_some(info.duration_ms)) {
        details.push(format!("Reply time: {} ({ms} ms)", format_duration(ms),));
        if info.has_duration() && ms != info.duration_ms {
            details.push(format!(
                "Full provider run: {}",
                format_duration(info.duration_ms)
            ));
        }
    }
    if let Some(m) = info.metrics {
        for (label, count) in [
            ("Input tokens", m.input_tokens),
            ("Output tokens", m.output_tokens),
            ("Cache read", m.cache_read_tokens),
            ("Cache write", m.cache_write_tokens),
            ("Other tokens", m.other_tokens),
        ] {
            if count > 0 {
                details.push(format!("{label}: {count}"));
            }
        }
        if let Some(hit) = m.cache_hit_percent {
            details.push(format!("Cache hit: {hit:.1}%"));
        }
        if let Some(speed) =
            format_throughput(m.output_tokens, info.duration_ms, info.first_token_ms)
        {
            details.push(format!(
                "{speed} end-to-end (output / entire turn, including tool waits)"
            ));
        }
    }
    if let Some(ttft) = info.first_token_ms {
        details.push(format!(
            "First token: {} ({ttft} ms)",
            format_duration(ttft)
        ));
    }
    (!details.is_empty()).then(|| details.join("\n"))
}

struct ReceiptTooltip(String);
impl gpui::Render for ReceiptTooltip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(360.))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(crate::theme::floating_fill())
            .border_1()
            .border_color(content(0.12))
            .text_size(px(11.))
            .line_height(px(16.))
            .text_color(content(0.85))
            .child(self.0.clone())
    }
}

/// Hover fades share the native clock and stop repainting once settled.
pub fn render_receipt(
    scope: &'static str,
    turn: usize,
    completed_at: Option<u64>,
    info: &TurnInfo,
    elapsed_ms: Option<u64>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Option<AnyElement> {
    let items = receipt_items(completed_at, info, elapsed_ms);
    if items.is_empty() {
        return None;
    }
    let details = receipt_details(completed_at, info, elapsed_ms).unwrap_or_default();
    Some(
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.))
            .text_size(px(11.))
            .line_height(px(16.))
            .children(items.into_iter().enumerate().map(|(index, item)| {
                let details = details.clone();
                let id = format!("{scope}-receipt-{turn}-{index}");
                crate::theme::hover_surface(gpui::SharedString::from(id.clone()), window, cx)
                    .debug_selector(move || id)
                    .px(px(3.))
                    .flex_shrink_0()
                    .child(item)
                    .tooltip(move |_, cx| cx.new(|_| ReceiptTooltip(details.clone())).into())
            }))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::agent::TurnMetrics;

    #[test]
    fn format_duration_scales_cleanly() {
        assert_eq!(format_duration(450), "450ms");
        assert_eq!(format_duration(1500), "1.5s");
        assert_eq!(format_duration(12_400), "12s");
        assert_eq!(format_duration(60_000), "1m");
        assert_eq!(format_duration(75_000), "1m 15s");
    }

    #[test]
    fn throughput_is_compact_for_the_receipt() {
        let speed = format_throughput(200, 2000, None).unwrap();
        assert_eq!(speed, "100.0 tok/s");
        assert!(!speed.contains("gen"));
        assert!(!speed.contains("TTFT"));
    }

    #[test]
    fn throughput_with_ttft_still_uses_measured_end_to_end_time() {
        let speed = format_throughput(200, 2000, Some(1000)).unwrap();
        assert_eq!(speed, "100.0 tok/s");
    }

    #[test]
    fn throughput_zero_tokens_or_duration_yields_none() {
        assert!(format_throughput(0, 1000, None).is_none());
        assert!(format_throughput(100, 0, None).is_none());
    }

    #[test]
    fn empty_turn_info_produces_no_fake_metrics() {
        let info = TurnInfo::default();
        let items = receipt_items(None, &info, None);
        assert!(
            items.is_empty(),
            "Empty TurnInfo must produce no receipt items"
        );
    }

    #[test]
    fn receipt_items_include_measured_tokens_and_timing() {
        let info = TurnInfo {
            duration_ms: 2500,
            duration_known: true,
            first_token_ms: Some(500),
            completed_at: None,
            metrics: Some(TurnMetrics {
                input_tokens: 1500,
                output_tokens: 300,
                cache_read_tokens: 800,
                cache_write_tokens: 200,
                kiro_credits: None,
                cache_hit_percent: Some(75.0),
                other_tokens: 0,
            }),
            ..Default::default()
        };
        let items = receipt_items(None, &info, None);
        assert_eq!(
            items,
            vec![
                "2.5s",
                "1.5K in",
                "300 out",
                "800 cache",
                "75% hit",
                "120.0 tok/s"
            ]
        );
    }

    #[test]
    fn time_is_hh_mm_with_full_date_only_in_hover() {
        let info = TurnInfo {
            completed_at: Some(1_700_000_000_000),
            ..Default::default()
        };
        let items = receipt_items(None, &info, None);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].len(), 5);
        assert_eq!(&items[0][2..3], ":");
        let detail = receipt_details(None, &info, None).unwrap();
        assert!(detail.contains("2023-11-"));
        assert!(detail.contains("UTC"));
        assert!(
            !items
                .join(" ")
                .chars()
                .any(|ch| matches!(ch, '*' | '·' | '•'))
        );
        assert!(receipt_items(Some(u64::MAX), &TurnInfo::default(), None).is_empty());
    }

    #[test]
    fn inline_receipt_tooltip_keeps_hidden_measurements() {
        let info = TurnInfo {
            duration_ms: 1000,
            duration_known: true,
            metrics: Some(TurnMetrics {
                input_tokens: 100,
                output_tokens: 50,
                cache_read_tokens: 25,
                cache_write_tokens: 10,
                other_tokens: 5,
                kiro_credits: None,
                cache_hit_percent: Some(50.0),
            }),
            ..Default::default()
        };
        let detail = receipt_details(None, &info, Some(250)).unwrap();
        for value in [
            "Reply time: 250ms",
            "Full provider run: 1s",
            "Input tokens: 100",
            "Output tokens: 50",
            "Cache read: 25",
            "Cache write: 10",
            "Other tokens: 5",
            "50.0 tok/s end-to-end",
        ] {
            assert!(detail.contains(value), "missing {value}");
        }
    }
}
