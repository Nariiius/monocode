use crate::theme::content;
use gpui::{AnyElement, div, prelude::*, px};
use monocode_core::agent::TurnInfo;

/// Format a duration in milliseconds into a compact, human-readable string.
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 10_000 {
        let s = ms as f64 / 1000.0;
        format!("{s:.1}s")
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
pub fn receipt_items(completed_at: Option<u64>, info: &TurnInfo) -> Vec<String> {
    let mut items = Vec::new();
    if let Some(date) = local_date(completed_at, info) {
        items.push(date.format("%H:%M").to_string());
    }
    if info.has_duration() {
        items.push(format_duration(info.duration_ms));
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

fn receipt_details(completed_at: Option<u64>, info: &TurnInfo) -> Option<String> {
    let mut details = Vec::new();
    if let Some(date) = local_date(completed_at, info) {
        details.push(date.format("%Y-%m-%d %H:%M:%S %Z (UTC%:z)").to_string());
    }
    if info.has_duration() {
        details.push(format!(
            "Turn time: {} ({} ms)",
            format_duration(info.duration_ms),
            info.duration_ms
        ));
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
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Option<AnyElement> {
    let items = receipt_items(completed_at, info);
    if items.is_empty() {
        return None;
    }
    let details = receipt_details(completed_at, info).unwrap_or_default();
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
                crate::theme::hover_surface(
                    gpui::SharedString::from(format!("{scope}-receipt-{turn}-{index}")),
                    window,
                    cx,
                )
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
        let items = receipt_items(None, &info);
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
                cache_hit_percent: Some(75.0),
                other_tokens: 0,
            }),
            ..Default::default()
        };
        let items = receipt_items(None, &info);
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
        let items = receipt_items(None, &info);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].len(), 5);
        assert_eq!(&items[0][2..3], ":");
        let detail = receipt_details(None, &info).unwrap();
        assert!(detail.contains("2023-11-"));
        assert!(detail.contains("UTC"));
        assert!(
            !items
                .join(" ")
                .chars()
                .any(|ch| matches!(ch, '*' | '·' | '•'))
        );
        assert!(receipt_items(Some(u64::MAX), &TurnInfo::default()).is_empty());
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
                cache_hit_percent: Some(50.0),
            }),
            ..Default::default()
        };
        let detail = receipt_details(None, &info).unwrap();
        for value in [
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
