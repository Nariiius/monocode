//! SQLite preview pane: tables, schema, and paged rows (read-only).
//! Data loads on the background executor; render is pure layout over
//! cached state (theme components per the monocode-ui skill).
use super::*;
use gpui::ScrollHandle;
use monocode_core::sqlite_view::{self, SqlitePage, TableInfo};
use std::path::PathBuf;

const PAGE_SIZE: u32 = 100;

pub(super) struct SqlitePreview {
    path: PathBuf,
    stamp: (u64, Option<std::time::SystemTime>),
    tables: Vec<TableInfo>,
    selected: usize,
    page: Option<SqlitePage>,
    error: Option<String>,
    scroll: ScrollHandle,
    tables_scroll: ScrollHandle,
}

impl SqlitePreview {
    pub(super) fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let stamp = std::fs::metadata(&path)
            .map(|meta| (meta.len(), meta.modified().ok()))
            .unwrap_or_default();
        let mut view = Self {
            path,
            stamp,
            tables: Vec::new(),
            selected: 0,
            page: None,
            error: None,
            scroll: ScrollHandle::new(),
            tables_scroll: ScrollHandle::new(),
        };
        view.load_tables(cx);
        view
    }

    pub(super) fn stamp(&self) -> (u64, Option<std::time::SystemTime>) {
        self.stamp
    }

    fn load_tables(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let work = cx
            .background_executor()
            .spawn(async move { sqlite_view::tables(&path) });
        cx.spawn(async move |this, cx| match work.await {
            Ok(tables) => {
                let _ = this.update(cx, |this, cx| {
                    this.tables = tables;
                    this.selected = 0;
                    this.load_page(0, cx);
                    cx.notify();
                });
            }
            Err(error) => {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(error);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn load_page(&mut self, offset: u64, cx: &mut Context<Self>) {
        let Some(table) = self.tables.get(self.selected).cloned() else {
            return;
        };
        let path = self.path.clone();
        let work = cx
            .background_executor()
            .spawn(async move { sqlite_view::page(&path, &table.name, offset, PAGE_SIZE) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(page) => {
                        this.page = Some(page);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_table(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix == self.selected {
            return;
        }
        self.selected = ix;
        self.load_page(0, cx);
        cx.notify();
    }

    fn step_page(&mut self, delta: i64, cx: &mut Context<Self>) {
        let Some(page) = &self.page else { return };
        let next = page.offset.saturating_add_signed(delta * PAGE_SIZE as i64);
        if next != page.offset && (next as u64) < page.total.max(1) {
            self.load_page(next, cx);
        }
    }
}

impl Render for SqlitePreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file_name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string());
        let mut ui = div()
            .id("sqlite-preview")
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.85));
        ui = ui.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(content(0.08))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(file_name),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(format!("{} tables · SQLite · read-only", self.tables.len())),
                ),
        );
        if let Some(error) = &self.error {
            ui = ui.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(content(0.6))
                    .child(error.clone()),
            );
        }
        let mut body = div().flex_1().min_h_0().flex();
        // Tables list
        let mut tables_col = div()
            .w(px(210.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(content(0.08));
        let mut tables_scroll = div()
            .id("sqlite-tables-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.tables_scroll)
            .flex()
            .flex_col()
            .gap_px()
            .p_2();
        if self.tables.is_empty() && self.error.is_none() {
            tables_scroll = tables_scroll.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("Loading tables…"),
            );
        }
        for (ix, table) in self.tables.iter().enumerate() {
            let selected = ix == self.selected;
            tables_scroll = tables_scroll.child(
                div()
                    .id(format!("sqlite-table-{ix}"))
                    .role(Role::Button)
                    .aria_label(table.name.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(content(0.1)))
                    .hover(|s| s.bg(content(0.08)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .child(table.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child(format!("{}", table.rows)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_table(ix, cx))),
            );
        }
        tables_col = tables_col.child(tables_scroll);
        body = body.child(tables_col);
        // Right: schema + rows + pager
        let mut main = div().flex_1().min_w_0().flex().flex_col();
        if let Some(table) = self.tables.get(self.selected) {
            if !table.sql.is_empty() {
                main = main.child(
                    div()
                        .px(px(12.))
                        .pt(px(10.))
                        .pb(px(4.))
                        .text_size(px(11.))
                        .font_family("ui-monospace")
                        .text_color(content(0.5))
                        .child(monocode_core::response::limit(&table.sql, 500).to_string()),
                );
            }
        }
        let mut rows_col = div()
            .id("sqlite-rows-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .px(px(12.))
            .pb(px(8.));
        if let Some(page) = &self.page {
            let mut header = div()
                .flex()
                .items_center()
                .gap_2()
                .py(px(4.))
                .border_b_1()
                .border_color(content(0.1));
            for column in &page.columns {
                header = header.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(content(0.6))
                        .child(column.clone()),
                );
            }
            rows_col = rows_col.child(header);
            for row in &page.rows {
                let mut cells = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py(px(3.))
                    .border_b_1()
                    .border_color(content(0.04));
                for cell in row {
                    cells = cells.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .font_family("ui-monospace")
                            .text_color(content(0.8))
                            .child(cell.clone()),
                    );
                }
                rows_col = rows_col.child(cells);
            }
            if page.rows.is_empty() {
                rows_col = rows_col.child(
                    div()
                        .py(px(8.))
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child("No rows."),
                );
            }
        } else if self.error.is_none() && !self.tables.is_empty() {
            rows_col = rows_col.child(
                div()
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("Loading rows…"),
            );
        }
        main = main.child(rows_col);
        // Pager
        if let Some(page) = &self.page {
            let can_prev = page.offset > 0;
            let can_next = page.offset + (PAGE_SIZE as u64) < page.total;
            let start = if page.total == 0 { 0 } else { page.offset + 1 };
            let end = page.offset + page.rows.len() as u64;
            main = main.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(12.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(content(0.08))
                    .child(
                        crate::theme::chip_button(
                            "sqlite-prev",
                            None,
                            "Previous",
                            if can_prev {
                                crate::theme::Chip::Quiet
                            } else {
                                crate::theme::Chip::Quiet
                            },
                        )
                        .when(!can_prev, |d| d.opacity(0.4))
                        .on_click(cx.listener(|this, _, _, cx| this.step_page(-1, cx))),
                    )
                    .child(
                        crate::theme::chip_button(
                            "sqlite-next",
                            None,
                            "Next",
                            crate::theme::Chip::Quiet,
                        )
                        .when(!can_next, |d| d.opacity(0.4))
                        .on_click(cx.listener(|this, _, _, cx| this.step_page(1, cx))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .child(format!("Rows {start}–{end} of {}", page.total)),
                    ),
            );
        }
        body = body.child(main);
        ui.child(body).into_any_element()
    }
}
