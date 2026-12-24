//! Ledger facets are global: changing dates or another filter must never hide a choice.
use super::*;
use crate::{
    input,
    popover::{Anchor, popover},
};
use gpui::{AnyElement, ScrollStrategy, UniformListScrollHandle, uniform_list};
use monocode_core::{accounts::Book, provider::Kind};

#[cfg(test)]
#[path = "filter_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FilterDimension {
    Provider,
    Model,
    Account,
    Project,
}

impl FilterDimension {
    const ALL: [Self; 4] = [Self::Provider, Self::Model, Self::Account, Self::Project];

    fn index(self) -> usize {
        Self::ALL.iter().position(|d| *d == self).unwrap()
    }

    fn id(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Model => "model",
            Self::Account => "account",
            Self::Project => "project",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Provider => "Provider",
            Self::Model => "Model",
            Self::Account => "Account",
            Self::Project => "Project",
        }
    }

    fn all_label(self) -> &'static str {
        match self {
            Self::Provider => "All providers",
            Self::Model => "All models",
            Self::Account => "All accounts",
            Self::Project => "All projects",
        }
    }

    fn values(self, options: &UsageFilterOptions) -> &[String] {
        match self {
            Self::Provider => &options.providers,
            Self::Model => &options.models,
            Self::Account => &options.accounts,
            Self::Project => &options.projects,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FilterChoice {
    // None means All. A display label is never used as a query key.
    value: Option<String>,
    label: String,
    detail: String,
}

impl FilterChoice {
    fn matches(&self, query: &str) -> bool {
        let text = format!(
            "{}\n{}\n{}",
            self.label,
            self.detail,
            self.value.as_deref().unwrap_or("")
        )
        .to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }
}

fn provider_label(id: &str) -> String {
    Kind::parse(id).map_or_else(|| id.to_owned(), |kind| kind.label().into())
}

fn choices(
    dimension: FilterDimension,
    options: &UsageFilterOptions,
    selected: Option<&str>,
    book: &Book,
    sources: &[Source],
) -> Vec<FilterChoice> {
    let mut values = dimension.values(options).to_vec();
    // Providers without usage in this range stay selectable, so none disappear.
    if dimension == FilterDimension::Provider {
        values.extend(Kind::ALL.into_iter().map(|kind| kind.id().to_owned()));
    }
    // Retain the selection even if its source was removed while this view was open.
    if let Some(value) = selected {
        values.push(value.to_owned());
    }
    values.sort();
    values.dedup();
    let mut rows: Vec<_> = values
        .into_iter()
        .map(|value| {
            let (label, detail) = match dimension {
                FilterDimension::Provider => (provider_label(&value), value.clone()),
                FilterDimension::Model => {
                    let label = options
                        .providers
                        .iter()
                        .filter_map(|provider| Kind::parse(provider))
                        .find_map(|kind| monocode_core::catalog::cached_name(kind, &value))
                        .unwrap_or_else(|| value.clone());
                    (label, value.clone())
                }
                FilterDimension::Account => {
                    let mut labels: Vec<_> = book
                        .accounts
                        .iter()
                        .filter(|account| account.id == value && !account.label.trim().is_empty())
                        .map(|account| {
                            format!("{} / {}", provider_label(&account.provider), account.label)
                        })
                        .collect();
                    // Source labels cover imported accounts absent from the current account book.
                    if labels.is_empty() {
                        labels.extend(
                            sources
                                .iter()
                                .filter(|source| source.account == value)
                                .map(|source| source.label.trim().to_owned())
                                .filter(|label| !label.is_empty()),
                        );
                    }
                    labels.sort();
                    labels.dedup();
                    let label = if labels.is_empty() {
                        if value == monocode_core::accounts::DEFAULT {
                            "Default account".into()
                        } else if value.is_empty() {
                            "Unknown account".into()
                        } else {
                            value.clone()
                        }
                    } else {
                        labels.join(" · ")
                    };
                    (label, value.clone())
                }
                FilterDimension::Project => (project_name(&value), value.clone()),
            };
            FilterChoice {
                value: Some(value),
                label,
                detail,
            }
        })
        .collect();
    rows.sort_by_cached_key(|row| (row.label.to_lowercase(), row.value.clone()));
    rows.insert(
        0,
        FilterChoice {
            value: None,
            label: dimension.all_label().into(),
            detail: String::new(),
        },
    );
    rows
}

pub(super) struct OpenFilterPicker {
    dimension: FilterDimension,
    view: Entity<FilterPicker>,
    _events: Subscription,
}

impl UsageDashboardView {
    fn selected_filter(&self, dimension: FilterDimension) -> Option<&str> {
        match dimension {
            FilterDimension::Provider => self.selected_provider.as_deref(),
            FilterDimension::Model => self.selected_model.as_deref(),
            FilterDimension::Account => self.selected_account.as_deref(),
            FilterDimension::Project => self.selected_project.as_deref(),
        }
    }

    fn filter_choices(&self, dimension: FilterDimension, cx: &App) -> Vec<FilterChoice> {
        let accounts = crate::accounts::get(cx);
        let book = accounts.as_ref().map(|accounts| &accounts.read(cx).book);
        choices(
            dimension,
            &self.filter_options,
            self.selected_filter(dimension),
            book.unwrap_or(&Book::default()),
            &self.sources,
        )
    }

    fn apply_filter(
        &mut self,
        dimension: FilterDimension,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match dimension {
            FilterDimension::Provider => self.set_provider(value, cx),
            FilterDimension::Model => self.set_model(value, cx),
            FilterDimension::Account => self.set_account(value, cx),
            FilterDimension::Project => self.set_project_filter(value, cx),
        }
    }

    pub(super) fn close_filter_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_picker = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn open_filter_picker(
        &mut self,
        dimension: FilterDimension,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .filter_picker
            .as_ref()
            .is_some_and(|p| p.dimension == dimension)
        {
            self.close_filter_picker(window, cx);
            return;
        }
        let rows = self.filter_choices(dimension, cx);
        let selected = self.selected_filter(dimension).map(str::to_owned);
        let view = cx.new(|cx| FilterPicker::new(dimension, rows, selected, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            move |this, _, event, window, cx| match event {
                FilterPickerEvent::Picked(value) => {
                    this.close_filter_picker(window, cx);
                    this.apply_filter(dimension, value.clone(), cx);
                }
                FilterPickerEvent::Dismiss => this.close_filter_picker(window, cx),
            },
        );
        window.focus(&view.read(cx).search.focus_handle(cx), cx);
        self.filter_picker = Some(OpenFilterPicker {
            dimension,
            view,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn sync_filter_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = &self.filter_picker {
            let rows = self.filter_choices(picker.dimension, cx);
            let selected = self.selected_filter(picker.dimension).map(str::to_owned);
            picker.view.update(cx, |picker, cx| {
                picker.rows = rows;
                picker.selected = selected;
                picker.update_matches(cx);
            });
        }
    }

    pub(super) fn render_dimension_selectors(&self, cx: &mut Context<Self>) -> Div {
        div().flex().flex_wrap().items_center().gap_2().children(
            FilterDimension::ALL.into_iter().map(|dimension| {
                let selected = self.selected_filter(dimension);
                let rows = self.filter_choices(dimension, cx);
                let row = rows
                    .iter()
                    .find(|row| row.value.as_deref() == selected)
                    .unwrap();
                let open = self
                    .filter_picker
                    .as_ref()
                    .is_some_and(|p| p.dimension == dimension);
                let anchor = &self.filter_anchors[dimension.index()];
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "usage-filter-{}",
                                dimension.id()
                            )))
                            .debug_selector(move || format!("usage-filter-{}", dimension.id()))
                            .role(Role::Button)
                            .aria_label(format!("{}: {}", dimension.label(), row.label))
                            .aria_description(row.detail.clone())
                            .aria_expanded(open)
                            .relative()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .max_w(px(232.))
                            .h(px(29.))
                            .px_2p5()
                            .py(px(5.))
                            .rounded_md()
                            .border_1()
                            .border_color(content(if open { 0.25 } else { 0.1 }))
                            .bg(content(if selected.is_some() { 0.1 } else { 0.03 }))
                            .hover(|s| s.bg(content(0.1)))
                            .text_size(px(12.))
                            .when(selected.is_some(), |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(content(0.69))
                                        .child(dimension.label()),
                                )
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(content(0.95))
                                    .child(row.label.clone()),
                            )
                            .child(
                                icon("chevron-down", 12.)
                                    .flex_shrink_0()
                                    .text_color(content(0.5)),
                            )
                            .child(anchor.probe())
                            .tooltip({
                                let text = if row.detail.is_empty() || row.detail == row.label {
                                    row.label.clone()
                                } else {
                                    format!("{}\n{}", row.label, row.detail)
                                };
                                move |_, cx| cx.new(|_| UsageTooltip(text.clone())).into()
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_filter_picker(dimension, window, cx);
                            })),
                    )
                    .when(selected.is_some(), |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!(
                                    "usage-filter-clear-{}",
                                    dimension.id()
                                )))
                                .debug_selector(move || {
                                    format!("usage-filter-clear-{}", dimension.id())
                                })
                                .role(Role::Button)
                                .aria_label(format!(
                                    "Clear {} filter",
                                    dimension.label().to_lowercase()
                                ))
                                .cursor_pointer()
                                .size(px(22.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .hover(|s| s.bg(content(0.1)))
                                .child(icon("close", 12.).text_color(content(0.55)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_filter_picker(window, cx);
                                    this.apply_filter(dimension, None, cx);
                                })),
                        )
                    })
            }),
        )
    }

    pub(super) fn render_filter_popover(
        &self,
        picker: &OpenFilterPicker,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        popover(
            "usage-filter-popover",
            Anchor::Slot(self.filter_anchors[picker.dimension.index()].clone()),
        )
        .width(380.)
        .height(360.)
        .on_dismiss(move |window, cx| {
            let _ = entity.update(cx, |this, cx| this.close_filter_picker(window, cx));
        })
        .child(picker.view.clone())
    }
}

enum FilterPickerEvent {
    Picked(Option<String>),
    Dismiss,
}

struct FilterPicker {
    dimension: FilterDimension,
    rows: Vec<FilterChoice>,
    visible: Vec<usize>,
    selected: Option<String>,
    active: usize,
    search: Entity<Input>,
    scroll: UniformListScrollHandle,
    _changed: Subscription,
}

impl EventEmitter<FilterPickerEvent> for FilterPicker {}

impl FilterPicker {
    fn new(
        dimension: FilterDimension,
        rows: Vec<FilterChoice>,
        selected: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            Input::field(
                format!("Search {} filters", dimension.label().to_lowercase()),
                format!("Search {}…", dimension.label().to_lowercase()),
                content(0.4),
                cx,
            )
        });
        let changed = cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
            this.update_matches(cx)
        });
        let active = rows
            .iter()
            .position(|row| row.value == selected)
            .unwrap_or(0);
        let visible = (0..rows.len()).collect();
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(active, ScrollStrategy::Nearest);
        Self {
            dimension,
            rows,
            visible,
            selected,
            active,
            search,
            scroll,
            _changed: changed,
        }
    }

    fn update_matches(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).content.trim().to_lowercase();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.value.is_none() || row.matches(&query))
            .map(|(ix, _)| ix)
            .collect();
        self.active = if query.is_empty() {
            self.visible
                .iter()
                .position(|ix| self.rows[*ix].value == self.selected)
                .unwrap_or(0)
        } else {
            usize::from(self.visible.len() > 1)
        };
        self.scroll
            .scroll_to_item(self.active, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, direction: isize, cx: &mut Context<Self>) {
        self.active = self
            .active
            .saturating_add_signed(direction)
            .min(self.visible.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.active, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.visible.get(ix).map(|ix| &self.rows[*ix]) {
            cx.emit(FilterPickerEvent::Picked(row.value.clone()));
        }
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[self.visible[ix]];
        let selected = row.value == self.selected;
        div()
            .id(("usage-filter-option", self.visible[ix]))
            .debug_selector(move || format!("usage-filter-option-{ix}"))
            .role(Role::ListBoxOption)
            .aria_label(row.label.clone())
            .aria_description(row.detail.clone())
            .aria_selected(selected)
            .cursor_pointer()
            .h(px(48.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .when(self.active == ix, |d| d.bg(content(0.1)))
            .hover(|s| s.bg(content(0.07)))
            .child(div().w(px(16.)).flex_shrink_0().when(selected, |d| {
                d.child(icon("check-2", 14.).text_color(content(0.9)))
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(content(0.95))
                            .child(row.label.clone()),
                    )
                    .when(!row.detail.is_empty() && row.detail != row.label, |d| {
                        d.child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(row.detail.clone()),
                        )
                    }),
            )
            .tooltip({
                let text = format!("{}\n{}", row.label, row.detail);
                move |_, cx| cx.new(|_| UsageTooltip(text.clone())).into()
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.active = ix;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
            .into_any_element()
    }
}

impl Render for FilterPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let no_matches = self.visible.len() == 1;
        div()
            .id("usage-filter-picker")
            .debug_selector(|| "usage-filter-picker".into())
            .role(Role::Dialog)
            .aria_label(format!(
                "Choose {} filter",
                self.dimension.label().to_lowercase()
            ))
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .capture_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(FilterPickerEvent::Dismiss);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.active, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .border_b_1()
                    .border_color(content(0.07))
                    .child(icon("search", 16.).text_color(content(0.5)))
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            .child(
                uniform_list(
                    "usage-filter-options",
                    self.visible.len(),
                    move |range, _, cx| {
                        entity.update(cx, |this, cx| {
                            range.map(|ix| this.row(ix, cx)).collect::<Vec<_>>()
                        })
                    },
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(content(0.07))
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child(if no_matches {
                        if self.rows.len() == 1 {
                            "No recorded values yet".to_owned()
                        } else {
                            "No matches · choose All to clear this filter".to_owned()
                        }
                    } else {
                        format!(
                            "{} of {} · all dates and projects",
                            self.visible.len() - 1,
                            self.rows.len() - 1
                        )
                    }),
            )
    }
}
