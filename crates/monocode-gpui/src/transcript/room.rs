//! Shared conversation replies use the same Markdown and virtualized rows as
//! ordinary turns. Participant identities are presentation data, not raw IDs.
use super::*;
use gpui::AnyElement;
use monocode_core::{provider::Kind, room as core};

#[derive(Clone, PartialEq)]
pub(crate) struct Person {
    pub name: String,
    provider: String,
}
pub(crate) fn participant_name(actor: &core::Actor) -> String {
    if actor.settings.model.as_deref() == Some(actor.name.as_str()) || actor.name == actor.provider
    {
        crate::pickers::model_name(
            Kind::from_id(&actor.provider),
            actor.settings.model.as_deref(),
        )
        .to_string()
    } else {
        actor.name.clone()
    }
}
#[derive(Clone)]
pub(super) enum Part {
    Header {
        exchange: Arc<core::Exchange>,
        answer: bool,
    },
    Prose(Arc<MarkdownRow>),
}
fn parts(exchange: &core::Exchange) -> Vec<Part> {
    let exchange = Arc::new(exchange.clone());
    let mut parts = Vec::new();
    for (answer, text) in [(false, &exchange.question), (true, &exchange.answer)] {
        parts.push(Part::Header {
            exchange: exchange.clone(),
            answer,
        });
        let mut parser = MarkdownParser::new();
        parser.set_text(text);
        parts.extend(
            parser
                .tree()
                .blocks
                .iter()
                .flat_map(|block| markdown::rows(&block.block))
                .map(|row| Part::Prose(Arc::new(row))),
        );
    }
    parts
}
impl TranscriptView {
    pub(crate) fn room_state(&mut self, state: &core::State, cx: &mut Context<Self>) {
        let name = |id: &str| {
            state
                .actors
                .iter()
                .find(|a| a.id == id)
                .map_or_else(|| id.to_owned(), participant_name)
        };
        let people = state
            .actors
            .iter()
            .map(|a| {
                (
                    a.id.clone(),
                    Person {
                        name: participant_name(a),
                        provider: a.provider.clone(),
                    },
                )
            })
            .collect();
        let headers = state
            .turns
            .iter()
            .map(|t| {
                (
                    t.row,
                    format!(
                        "{} → {}",
                        t.from.as_deref().map_or_else(|| "You".into(), name),
                        name(&t.actor)
                    ),
                )
            })
            .collect();
        let authors = state
            .actors
            .first()
            .map(|a| (0, participant_name(a)))
            .into_iter()
            .chain(state.turns.iter().map(|t| (t.row, name(&t.actor))))
            .collect();
        if self.room_exchanges == state.exchanges
            && self.room_headers == headers
            && self.room_authors == authors
            && self.room_people == people
        {
            return;
        }
        for exchange in &state.exchanges {
            if !self.room_exchanges.iter().any(|old| old == exchange) {
                self.room_parts.insert(exchange.id.clone(), parts(exchange));
            }
        }
        self.room_parts
            .retain(|id, _| state.exchanges.iter().any(|e| &e.id == id));
        self.room_exchanges = state.exchanges.clone();
        self.room_people = people;
        self.room_headers = headers;
        self.room_authors = authors;
        self.rebuild(0, cx);
    }
    fn room_speaker(&self, id: Option<&str>) -> gpui::Div {
        let person = id.and_then(|id| self.room_people.get(id));
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .when_some(person, |d, person| {
                d.child(provider_icon(&person.provider, 14.))
            })
            .child(person.map_or("You", |p| p.name.as_str()).to_owned())
    }
    pub(super) fn room_turn_label(&self, at: usize, user: bool) -> Option<gpui::Div> {
        let label = if user {
            self.room_headers.get(&at)
        } else {
            self.room_authors
                .iter()
                .filter(|(row, _)| **row <= at)
                .max_by_key(|(row, _)| **row)
                .map(|(_, name)| name)
        }?;
        let person = (!user)
            .then(|| self.room_people.values().find(|p| &p.name == label))
            .flatten();
        Some(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .pt_2()
                .text_size(px(12.))
                .text_color(content(0.55))
                .when_some(person, |d, p| d.child(provider_icon(&p.provider, 14.)))
                .child(label.clone()),
        )
    }
    pub(super) fn room_row(&mut self, part: Part, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let body = match part {
            Part::Header { exchange, answer } => {
                let (from, to) = if answer {
                    (Some(exchange.to.as_str()), exchange.from.as_deref())
                } else {
                    (exchange.from.as_deref(), Some(exchange.to.as_str()))
                };
                let status = if answer {
                    match exchange.status.as_str() {
                        "working" => Some("Replying…"),
                        "stopped" => Some("Stopped"),
                        "interrupted" => Some("Interrupted"),
                        "failed" => Some("Reply failed"),
                        _ => None,
                    }
                } else if exchange.kind == "review" {
                    Some("Independent review")
                } else {
                    None
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt(px(if answer { 16. } else { 20. }))
                    .pb_1()
                    .text_size(px(12.))
                    .text_color(content(0.65))
                    .child(self.room_speaker(from))
                    .child(icon("chevron-right", 12.).text_color(content(0.3)))
                    .child(self.room_speaker(to))
                    .when_some(status, |d, status| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(status),
                        )
                    })
                    .into_any_element()
            }
            Part::Prose(md) => {
                let key = self.rows[ix].key;
                let prepared = self.markdown_cache.get(key, &md);
                let body = match &md.part {
                    markdown::Part::Code { fence, lines } => {
                        self.code(fence.clone(), lines.clone(), ix, cx)
                    }
                    _ => markdown::body_selected(
                        &md,
                        format!("room-md-{ix}").into(),
                        markdown::Tone::Normal,
                        None,
                        self.frame_now,
                        self.text_selection(key, key.0, false, cx),
                        Some(&prepared),
                    ),
                };
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap_2()
                    .pt(px(md.gap.min(16.)))
                    .pl(px(md.indent.saturating_sub(1) as f32 * 24.))
                    .when(md.quote > 0, |d| {
                        d.ml_1().pl_4().border_l_4().border_color(content(0.2))
                    })
                    .when_some(md.marker.clone(), |d, marker| {
                        d.child(
                            div()
                                .w(px(18.))
                                .flex_shrink_0()
                                .line_height(px(24.))
                                .text_color(content(0.5))
                                .child(marker),
                        )
                    })
                    .child(div().flex_1().min_w_0().child(body))
                    .into_any_element()
            }
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .max_w(px(COLUMN))
                    .px(px(crate::theme::COLUMN_PAD))
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::{agent::Settings, store::Store};
    #[gpui::test]
    fn exchanges_keep_order_markdown_and_stable_keys(cx: &mut TestAppContext) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", "/repo").unwrap();
        let mut state = store
            .add_room_actor(
                &session,
                Settings::default(),
                "omp",
                "Reviewer",
                Settings::default(),
            )
            .unwrap();
        for sequence in 1..=2 {
            state.exchanges.push(core::Exchange {
                id: format!("exchange-{sequence}"),
                sequence,
                from: Some("primary".into()),
                to: state.recipient.clone(),
                kind: "ask".into(),
                question: "Check **retries**".into(),
                answer: "- Retry once\n\n```rust\nlet n = 1;\n```".into(),
                status: "completed".into(),
                anchor: 2,
                epoch: 0,
            });
        }
        let view = cx.update(|cx| {
            cx.new(|cx| {
                let mut view = TranscriptView::new();
                view.patch(
                    0,
                    vec![
                        Row {
                            role: "user".into(),
                            text: "Fix retries".into(),
                            first: true,
                            sent_at: None,
                        },
                        Row {
                            role: "assistant".into(),
                            text: "Checking".into(),
                            first: true,
                            sent_at: None,
                        },
                    ],
                    cx,
                );
                view.room_state(&state, cx);
                view
            })
        });
        view.update(cx, |view,cx| {
            let headers = view.rows.iter().filter_map(|row| match &row.body {
                Body::Room(Part::Header {exchange,answer}) => Some((exchange.sequence,*answer)), _ => None
            }).collect::<Vec<_>>();
            assert_eq!(headers,vec![(1,false),(1,true),(2,false),(2,true)]);
            assert!(view.rows.iter().any(|row| matches!(&row.body,Body::Room(Part::Prose(md)) if matches!(md.part,markdown::Part::Code {..}))));
            let keys = view.rows.iter().filter(|row| matches!(row.body,Body::Room(_))).map(|r|r.key).collect::<HashSet<_>>();
            assert_eq!(keys.len(),view.rows.iter().filter(|row| matches!(row.body,Body::Room(_))).count());
            let rebuilds = view.rebuild_passes;
            view.room_state(&state,cx);
            assert_eq!(view.rebuild_passes,rebuilds,"Identical state must not rebuild Markdown");
            state.exchanges[1].answer.push_str("\nUpdated");
            view.room_state(&state,cx);
            assert!(keys.iter().all(|key|view.rows.iter().any(|row|row.key==*key)));
            assert_eq!(view.room_authors.get(&0).unwrap(),"Codex");
        });
    }
}
