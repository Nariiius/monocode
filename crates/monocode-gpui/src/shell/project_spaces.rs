//! The focused sidebar's project strip: equal spaces wrap with the sidebar,
//! with at most two rows visible and ordinary scrolling for further projects.
use super::*;
use gpui::point;

const SPACE_MIN_WIDTH: f32 = 32.;
pub(super) const SPACE_HEIGHT: f32 = 20.;
pub(super) const SPACE_GAP: f32 = 4.;
pub(super) const STRIP_PADDING: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SpaceLayout {
    pub(super) columns: usize,
    pub(super) count: usize,
    pub(super) width: f32,
}

impl SpaceLayout {
    pub(super) fn new(width: f32, count: usize) -> Self {
        let capacity = ((width + SPACE_GAP) / (SPACE_MIN_WIDTH + SPACE_GAP)).floor() as usize;
        Self {
            columns: capacity.max(1).min(count.max(1)),
            count,
            width: width.max(0.),
        }
    }

    pub(super) fn rows(self) -> usize {
        if self.count == 0 {
            0
        } else {
            self.count.div_ceil(self.columns.max(1))
        }
    }

    pub(super) fn viewport_height(self) -> f32 {
        let r = self.rows().min(2);
        if r == 0 {
            0.
        } else {
            r as f32 * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        }
    }

    pub(super) fn max_scroll(self) -> f32 {
        (self.rows().saturating_sub(2)) as f32 * (SPACE_HEIGHT + SPACE_GAP)
    }

    pub(super) fn column_step(self) -> f32 {
        if self.columns == 0 {
            0.
        } else {
            (self.width + SPACE_GAP) / self.columns as f32
        }
    }

    /// A slot's top left in the scrollable content, before drag translation.
    pub(super) fn slot(self, ix: usize) -> Point<Pixels> {
        if self.columns == 0 {
            return point(px(0.), px(0.));
        }
        point(
            px((ix % self.columns) as f32 * self.column_step()),
            px((ix / self.columns) as f32 * (SPACE_HEIGHT + SPACE_GAP)),
        )
    }

    /// Nearest slot to the dragged space's top left, including partial last rows.
    pub(super) fn target(self, position: Point<Pixels>) -> usize {
        if self.count == 0 || self.columns == 0 {
            return 0;
        }
        let max_row = self.rows().saturating_sub(1) as f32;
        let max_col = self.columns.saturating_sub(1) as f32;
        let row_height = SPACE_HEIGHT + SPACE_GAP;
        if position.y.as_f32() >= self.rows() as f32 * row_height {
            return self.count - 1;
        }
        let row = if row_height > 0. {
            (position.y.as_f32() / row_height)
                .round()
                .clamp(0., max_row) as usize
        } else {
            0
        };
        let step = self.column_step();
        let column = if step > 0. {
            (position.x.as_f32() / step).round().clamp(0., max_col) as usize
        } else {
            0
        };
        (row * self.columns + column).min(self.count.saturating_sub(1))
    }
}

impl Shell {
    pub(super) fn reveal_project_space(&self, path: &str) {
        let order = self.space_reorder.order(&self.workspace.projects);
        if let Some(ix) = order.iter().position(|p| p == path) {
            self.space_reorder.scroll.scroll_to_item(ix);
        }
    }

    pub(super) fn project_spaces(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.workspace.projects.is_empty() {
            return div().into_any();
        }
        self.retarget_space_drag();
        let layout = SpaceLayout::new(
            (self.workspace.sidebar_width - 2. * STRIP_PADDING).max(0.),
            self.workspace.projects.len(),
        );
        let projects: Vec<_> = self
            .space_reorder
            .order(&self.workspace.projects)
            .into_iter()
            .enumerate()
            .collect();
        if self
            .hovered_space
            .as_ref()
            .is_some_and(|hovered| !projects.iter().any(|(_, path)| path == hovered))
        {
            self.hovered_space = None;
        }
        let prefs = &self.workspace.preferences;
        let shortcuts = ["Project: Previous", "Project: Next"]
            .into_iter()
            .filter_map(|command| crate::settings::command_shortcut(prefs, command))
            .collect::<Vec<_>>()
            .join(" / ");
        let tooltip = self.hovered_space.clone().map(|path| {
            popover(
                "project-space-tooltip",
                Anchor::Slot(self.space_anchor.clone()),
            )
            .side(Side::Top)
            .align(Align::Center)
            .gap(8.)
            .padding(8.)
            .without_animation()
            .allow_outside_press()
            .child(
                div()
                    .id("project-space-tip")
                    .role(Role::Tooltip)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .line_height(px(15.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(1.))
                            .child(self.project_label(&path)),
                    )
                    .when(!shortcuts.is_empty(), |d| {
                        d.child(div().text_color(content(0.55)).child(shortcuts.clone()))
                    }),
            )
        });
        div()
            .id("project-spaces")
            .debug_selector(|| "project-spaces".into())
            .flex_shrink_0()
            .px_2()
            .pt_1()
            .pb_1p5()
            .child(
                div()
                    .id("project-spaces-viewport")
                    .debug_selector(|| "project-spaces-viewport".into())
                    .h(px(layout.viewport_height()))
                    .min_w_0()
                    .relative()
                    .overflow_y_scroll()
                    .track_scroll(&self.space_reorder.scroll)
                    .grid()
                    .grid_cols(layout.columns as u16)
                    .gap_1()
                    .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                        this.hovered_space = None;
                        this.invalidate_chrome(cx);
                    }))
                    .children(projects.into_iter().map(|(ix, path)| {
                        let active = path == self.workspace.project;
                        let hovered = self.hovered_space.as_ref() == Some(&path);
                        let dragging = self.space_reorder.dragging(&path);
                        let offset = self.space_reorder.offset(&path, ix, layout);
                        let space = div()
                            .id(("project-space", ix))
                            .debug_selector(move || format!("project-space-{ix}"))
                            .group("project-space")
                            .role(Role::Tab)
                            .aria_label(format!("Project {}", self.project_label(&path)))
                            .aria_description(path.clone())
                            .aria_selected(active)
                            .cursor_pointer()
                            .min_w_0()
                            .h(px(SPACE_HEIGHT))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .relative()
                            .left(offset.x)
                            .top(offset.y)
                            .opacity(if active || dragging { 1. } else { 0.45 })
                            .when(active || dragging, |d| d.bg(content(0.1)))
                            .when(dragging, |d| d.cursor(CursorStyle::ClosedHand))
                            .hover(|s| s.opacity(1.).bg(content(if active { 0.1 } else { 0.05 })))
                            .child(self.project_mark(&path, 12.))
                            .when(hovered, |d| d.child(self.space_anchor.probe()))
                            .on_hover({
                                let path = path.clone();
                                cx.listener(move |this, hovered: &bool, _, cx| {
                                    if this.space_reorder.active() {
                                        return;
                                    }
                                    if *hovered {
                                        this.hovered_space = Some(path.clone());
                                    } else if this.hovered_space.as_ref() == Some(&path) {
                                        this.hovered_space = None;
                                    } else {
                                        return;
                                    }
                                    this.invalidate_chrome(cx);
                                })
                            })
                            .on_mouse_down(MouseButton::Left, {
                                let path = path.clone();
                                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                                    this.start_space_drag(&path, event);
                                })
                            })
                            .on_mouse_down(MouseButton::Right, {
                                let path = path.clone();
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    let anchor = Anchor::Point(event.position);
                                    // Spaces have no pins or groups to offer.
                                    let target = MenuTarget::Project {
                                        path: path.clone(),
                                        rail: false,
                                    };
                                    this.open_menu(target, anchor, window, cx);
                                })
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.space_reorder.take_click() {
                                    return;
                                }
                                // The tip steps aside once a space is clicked.
                                this.hovered_space = None;
                                this.select_project(path.clone(), window, cx)
                            }));
                        if dragging {
                            gpui::deferred(space).with_priority(1).into_any()
                        } else {
                            space.into_any()
                        }
                    })),
            )
            .children(tooltip)
            .into_any()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_when_fitting() {
        // 200px width with 32px spaces and 4px gaps gives capacity ((200+4)/(32+4)) = 5 columns.
        let layout = SpaceLayout::new(200., 3);
        assert_eq!(layout.columns, 3);
        assert_eq!(layout.rows(), 1);
        assert_eq!(layout.viewport_height(), SPACE_HEIGHT);
        assert_eq!(layout.max_scroll(), 0.);
    }

    #[test]
    fn wrap_to_two_rows() {
        let layout = SpaceLayout::new(200., 7);
        assert_eq!(layout.columns, 5);
        assert_eq!(layout.rows(), 2);
        assert_eq!(
            layout.viewport_height(),
            2. * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        );
        assert_eq!(layout.max_scroll(), 0.);
    }

    #[test]
    fn at_most_two_rows_visible_with_vertical_scroll() {
        let layout = SpaceLayout::new(200., 12);
        assert_eq!(layout.columns, 5);
        assert_eq!(layout.rows(), 3);
        assert_eq!(
            layout.viewport_height(),
            2. * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        );
        assert_eq!(layout.max_scroll(), 1. * (SPACE_HEIGHT + SPACE_GAP));
    }

    #[test]
    fn zero_projects_and_narrow_width_edge_cases() {
        let empty = SpaceLayout::new(200., 0);
        assert_eq!(empty.rows(), 0);
        assert_eq!(empty.viewport_height(), 0.);
        assert_eq!(empty.max_scroll(), 0.);
        assert_eq!(empty.target(point(px(10.), px(10.))), 0);

        let narrow = SpaceLayout::new(10., 3);
        assert_eq!(narrow.columns, 1);
        assert_eq!(narrow.rows(), 3);
        assert_eq!(
            narrow.viewport_height(),
            2. * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        );
    }

    #[test]
    fn target_maps_coordinates_and_clamps_partial_last_row() {
        // 7 projects across 5 columns:
        // Row 0: 0, 1, 2, 3, 4
        // Row 1: 5, 6
        let layout = SpaceLayout::new(200., 7);
        let step = layout.column_step();
        let row_height = SPACE_HEIGHT + SPACE_GAP;

        // Origin targets slot 0
        assert_eq!(layout.target(point(px(0.), px(0.))), 0);
        // Column 2 in row 0 targets slot 2
        assert_eq!(layout.target(point(px(2. * step), px(0.))), 2);
        // Column 1 in row 1 targets slot 6
        assert_eq!(layout.target(point(px(1. * step), px(row_height))), 6);
        // Column 3 or 4 in row 1 (partial last row empty slots) clamps to slot 6
        assert_eq!(layout.target(point(px(3. * step), px(row_height))), 6);
        assert_eq!(layout.target(point(px(4. * step), px(row_height))), 6);
        // Beyond the right edge clamps to slot 6
        assert_eq!(layout.target(point(px(10. * step), px(row_height))), 6);
        // Below the last row clamps to slot 6
        assert_eq!(layout.target(point(px(0.), px(10. * row_height))), 6);
        // Negative coordinates clamp to 0
        assert_eq!(layout.target(point(px(-50.), px(-50.))), 0);
    }

    #[test]
    fn slot_positions_match_grid_stepping() {
        let layout = SpaceLayout::new(200., 7);
        let s0 = layout.slot(0);
        assert_eq!(s0, point(px(0.), px(0.)));

        let s2 = layout.slot(2);
        assert_eq!(s2.y, px(0.));
        assert_eq!(s2.x, px(2. * layout.column_step()));

        let s5 = layout.slot(5);
        assert_eq!(s5.x, px(0.));
        assert_eq!(s5.y, px(SPACE_HEIGHT + SPACE_GAP));
    }
}
