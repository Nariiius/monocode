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
    pub(super) capacity: usize,
}

impl SpaceLayout {
    pub(super) fn new(width: f32, count: usize) -> Self {
        let capacity = ((width + SPACE_GAP) / (SPACE_MIN_WIDTH + SPACE_GAP)).floor() as usize;
        let capacity = capacity.max(1);
        let columns = if count == 0 {
            0
        } else if count <= capacity {
            count
        } else if count <= 2 * capacity {
            count.div_ceil(2)
        } else {
            capacity
        };
        Self {
            columns,
            count,
            width: width.max(0.),
            capacity,
        }
    }

    pub(super) fn rows(self) -> usize {
        if self.count == 0 {
            0
        } else if self.count <= self.capacity {
            1
        } else if self.count <= 2 * self.capacity {
            2
        } else {
            self.count.div_ceil(self.capacity)
        }
    }

    pub(super) fn row_count(self, row: usize) -> usize {
        if row >= self.rows() {
            0
        } else if self.count <= self.capacity {
            self.count
        } else if self.count <= 2 * self.capacity {
            let r0 = self.count.div_ceil(2);
            if row == 0 { r0 } else { self.count - r0 }
        } else if row + 1 < self.rows() {
            self.capacity
        } else {
            self.count - row * self.capacity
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

    pub(super) fn column_step_for_row(self, row: usize) -> f32 {
        let k = self.row_count(row);
        if k == 0 {
            0.
        } else {
            (self.width + SPACE_GAP) / k as f32
        }
    }

    pub(super) fn position_of(self, ix: usize) -> (usize, usize) {
        if self.count == 0 {
            return (0, 0);
        }
        let ix = ix.min(self.count.saturating_sub(1));
        if self.count <= self.capacity {
            (0, ix)
        } else if self.count <= 2 * self.capacity {
            let r0 = self.count.div_ceil(2);
            if ix < r0 { (0, ix) } else { (1, ix - r0) }
        } else {
            (ix / self.capacity, ix % self.capacity)
        }
    }

    pub(super) fn index_of(self, row: usize, col: usize) -> usize {
        if self.count == 0 {
            return 0;
        }
        let row = row.min(self.rows().saturating_sub(1));
        let count_in_row = self.row_count(row);
        if count_in_row == 0 {
            return self.count.saturating_sub(1);
        }
        let col = col.min(count_in_row.saturating_sub(1));
        if self.count <= self.capacity {
            col
        } else if self.count <= 2 * self.capacity {
            let r0 = self.count.div_ceil(2);
            if row == 0 { col } else { r0 + col }
        } else {
            (row * self.capacity + col).min(self.count.saturating_sub(1))
        }
    }

    /// A slot's top left in the scrollable content, before drag translation.
    pub(super) fn slot(self, ix: usize) -> Point<Pixels> {
        if self.count == 0 {
            return point(px(0.), px(0.));
        }
        let (row, col) = self.position_of(ix);
        let step = self.column_step_for_row(row);
        point(
            px(col as f32 * step),
            px(row as f32 * (SPACE_HEIGHT + SPACE_GAP)),
        )
    }

    /// Nearest slot to the dragged space's top left, including partial last rows.
    pub(super) fn target(self, position: Point<Pixels>) -> usize {
        if self.count == 0 {
            return 0;
        }
        let max_row = self.rows().saturating_sub(1) as f32;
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
        let count_in_row = self.row_count(row);
        if count_in_row == 0 {
            return self.count.saturating_sub(1);
        }
        let max_col = (count_in_row - 1) as f32;
        let step = self.column_step_for_row(row);
        let column = if step > 0. {
            (position.x.as_f32() / step).round().clamp(0., max_col) as usize
        } else {
            0
        };
        self.index_of(row, column)
    }
}

impl Shell {
    fn project_has_working_session(&self, path: &str, cx: &App) -> bool {
        let path = monocode_core::files::path_key(path);
        self.sessions.values().any(|view| {
            let view = view.read(cx);
            !view.summary.archived
                && view.project_is_working(cx)
                && monocode_core::files::path_key(&view.summary.cwd) == path
        })
    }
    pub(super) fn reveal_project_space(&self, path: &str) {
        let order = self.space_reorder.order(&self.workspace.projects);
        if let Some(ix) = order.iter().position(|p| p == path) {
            let width = if self.space_reorder.scroll.bounds().size.width > px(0.) {
                self.space_reorder.scroll.bounds().size.width.as_f32()
            } else {
                (self.workspace.sidebar_width - 2. * STRIP_PADDING).max(0.)
            };
            let layout = SpaceLayout::new(width, order.len());
            let (row, _) = layout.position_of(ix);
            self.space_reorder.scroll.scroll_to_item(row);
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
                    .flex()
                    .flex_col()
                    .gap_1()
                    .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                        this.hovered_space = None;
                        this.invalidate_chrome(cx);
                    }))
                    .children({
                        let mut rows = Vec::new();
                        let mut current_ix = 0;
                        for r in 0..layout.rows() {
                            let count_in_row = layout
                                .row_count(r)
                                .min(projects.len().saturating_sub(current_ix));
                            let row_projects = &projects[current_ix..current_ix + count_in_row];
                            current_ix += count_in_row;

                            let row_children = row_projects.iter().map(|&(ix, ref path)| {
                                let active = path == &self.workspace.project;
                                let hovered = self.hovered_space.as_ref() == Some(path);
                                let dragging = self.space_reorder.dragging(path);
                                let offset = self.space_reorder.offset(path, ix, layout);
                                let working = self.project_has_working_session(path, cx);
                                let appearance = self.appearance(path);
                                let mark = if working
                                    && appearance.logo.is_none()
                                    && !path.starts_with("remote://")
                                {
                                    crate::transcript::working_project_icon(
                                        appearance.mascot(path),
                                        12.,
                                        rgb(appearance.color(path)).into(),
                                    )
                                } else {
                                    self.project_mark(path, 12.)
                                };
                                let space = div()
                                    .id(("project-space", ix))
                                    .debug_selector(move || format!("project-space-{ix}"))
                                    .group("project-space")
                                    .role(Role::Tab)
                                    .aria_label(format!("Project {}", self.project_label(path)))
                                    .aria_description(path.clone())
                                    .aria_selected(active)
                                    .cursor_pointer()
                                    .min_w_0()
                                    .flex_1()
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
                                    .hover(|s| {
                                        s.opacity(1.).bg(content(if active { 0.1 } else { 0.05 }))
                                    })
                                    .child(mark)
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
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                let anchor = Anchor::Point(event.position);
                                                // Spaces have no pins or groups to offer.
                                                let target = MenuTarget::Project {
                                                    path: path.clone(),
                                                    rail: false,
                                                };
                                                this.open_menu(target, anchor, window, cx);
                                            },
                                        )
                                    })
                                    .on_click(cx.listener({
                                        let path = path.clone();
                                        move |this, _, window, cx| {
                                            if this.space_reorder.take_click() {
                                                return;
                                            }
                                            // The tip steps aside once a space is clicked.
                                            this.hovered_space = None;
                                            this.select_project(path.clone(), window, cx)
                                        }
                                    }));
                                if dragging {
                                    gpui::deferred(space).with_priority(1).into_any()
                                } else {
                                    space.into_any()
                                }
                            });

                            rows.push(
                                div()
                                    .id(("project-spaces-row", r))
                                    .w_full()
                                    .h(px(SPACE_HEIGHT))
                                    .flex()
                                    .flex_row()
                                    .gap_1()
                                    .children(row_children),
                            );
                        }
                        rows
                    }),
            )
            .children(tooltip)
            .into_any()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn working_project_spaces_change_painted_pose_without_repainting_chat(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::Duration;
        let (window, background, active) = super::super::tests::window(cx);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.update(|_, cx| cx.set_reduce_motion(false));
        let transcript = window
            .update(&mut visual, |shell, _, cx| {
                shell.workspace.classic_layout = false;
                shell.sessions[&background].update(cx, |session, cx| {
                    session.busy = true;
                    cx.emit(SessionChanged);
                });
                shell.invalidate_chrome(cx);
                cx.notify();
                shell.sessions[&active].read(cx).transcript.clone()
            })
            .unwrap();
        visual.run_until_parked();
        let pixels = |visual: &mut gpui::VisualTestContext, ix: usize| {
            let bounds = visual
                .debug_bounds(format!("project-space-{ix}").leak())
                .unwrap();
            window
                .update(visual, |_, window, _| {
                    let scale = window.scale_factor();
                    window
                        .painted_quads()
                        .into_iter()
                        .filter_map(|quad| {
                            let x = quad.bounds.origin.x.0 / scale;
                            let y = quad.bounds.origin.y.0 / scale;
                            let width = quad.bounds.size.width.0 / scale;
                            let height = quad.bounds.size.height.0 / scale;
                            (bounds.contains(&point(px(x), px(y))) && width <= 12. && height <= 12.)
                                .then_some((x, y, width, height))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        let before = pixels(&mut visual, 0);
        let idle = pixels(&mut visual, 1);
        assert!(
            !before.is_empty(),
            "the working project's sprite is visible"
        );
        let chat_renders = transcript.read_with(&visual, |view, _| view.render_passes);
        visual.executor().advance_clock(Duration::from_millis(264));
        visual.run_until_parked();
        assert_ne!(
            pixels(&mut visual, 0),
            before,
            "the actual sidebar sprite must change pose on clock ticks"
        );
        assert_eq!(
            pixels(&mut visual, 1),
            idle,
            "idle projects must remain still"
        );
        assert_eq!(
            transcript.read_with(&visual, |view, _| view.render_passes),
            chat_renders
        );
        window
            .update(&mut visual, |shell, _, cx| {
                shell.sessions[&background].update(cx, |session, cx| {
                    session.busy = false;
                    // Activity also follows ordinary notifications, without
                    // depending on a separate session-list refresh event.
                    cx.notify();
                });
            })
            .unwrap();
        visual.run_until_parked();
        // Allow the final scheduled animation frame to paint the resting icon.
        visual.executor().advance_clock(Duration::from_millis(264));
        visual.run_until_parked();
        let settled = pixels(&mut visual, 0);
        visual.executor().advance_clock(Duration::from_millis(528));
        visual.run_until_parked();
        assert_eq!(
            pixels(&mut visual, 0),
            settled,
            "completed projects stop hopping"
        );
    }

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
        assert_eq!(layout.columns, 4);
        assert_eq!(layout.rows(), 2);
        assert_eq!(layout.row_count(0), 4);
        assert_eq!(layout.row_count(1), 3);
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
        assert_eq!(layout.row_count(0), 5);
        assert_eq!(layout.row_count(1), 5);
        assert_eq!(layout.row_count(2), 2);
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
        // 7 projects across 2 balanced rows:
        // Row 0: 0, 1, 2, 3 (step = (200 + 4) / 4 = 51)
        // Row 1: 4, 5, 6    (step = (200 + 4) / 3 = 68)
        let layout = SpaceLayout::new(200., 7);
        let step0 = layout.column_step_for_row(0);
        let step1 = layout.column_step_for_row(1);
        let row_height = SPACE_HEIGHT + SPACE_GAP;

        // Origin targets slot 0
        assert_eq!(layout.target(point(px(0.), px(0.))), 0);
        // Column 2 in row 0 targets slot 2
        assert_eq!(layout.target(point(px(2. * step0), px(0.))), 2);
        // Column 3 in row 0 targets slot 3
        assert_eq!(layout.target(point(px(3. * step0), px(0.))), 3);
        // Column 0 in row 1 targets slot 4
        assert_eq!(layout.target(point(px(0.), px(row_height))), 4);
        // Column 1 in row 1 targets slot 5
        assert_eq!(layout.target(point(px(step1), px(row_height))), 5);
        // Column 2 in row 1 targets slot 6
        assert_eq!(layout.target(point(px(2. * step1), px(row_height))), 6);
        // Beyond the right edge in row 1 clamps to slot 6
        assert_eq!(layout.target(point(px(10. * step1), px(row_height))), 6);
        // Below the last row clamps to slot 6
        assert_eq!(layout.target(point(px(0.), px(10. * row_height))), 6);
        // Negative coordinates clamp to 0
        assert_eq!(layout.target(point(px(-50.), px(-50.))), 0);
    }

    #[test]
    fn slot_positions_match_grid_stepping() {
        let layout = SpaceLayout::new(200., 7);
        let step0 = layout.column_step_for_row(0);
        let step1 = layout.column_step_for_row(1);
        let row_height = SPACE_HEIGHT + SPACE_GAP;

        let s0 = layout.slot(0);
        assert_eq!(s0, point(px(0.), px(0.)));

        let s2 = layout.slot(2);
        assert_eq!(s2.y, px(0.));
        assert_eq!(s2.x, px(2. * step0));

        let s4 = layout.slot(4);
        assert_eq!(s4.x, px(0.));
        assert_eq!(s4.y, px(row_height));

        let s5 = layout.slot(5);
        assert_eq!(s5.x, px(step1));
        assert_eq!(s5.y, px(row_height));

        let s6 = layout.slot(6);
        assert_eq!(s6.x, px(2. * step1));
        assert_eq!(s6.y, px(row_height));
    }

    #[test]
    fn seven_icons_balanced_spacing_across_two_rows() {
        // Screenshot case: width allows 6 capacity, 7 projects wrap to 4 + 3.
        let width = 244.;
        let layout = SpaceLayout::new(width, 7);
        assert_eq!(layout.capacity, 6);
        assert_eq!(layout.rows(), 2);
        assert_eq!(layout.row_count(0), 4);
        assert_eq!(layout.row_count(1), 3);

        let step0 = layout.column_step_for_row(0);
        let step1 = layout.column_step_for_row(1);
        assert_eq!(step0, (244. + SPACE_GAP) / 4.);
        assert_eq!(step1, (244. + SPACE_GAP) / 3.);

        // The last item in row 0 spans up to the right edge:
        let item_width0 = step0 - SPACE_GAP;
        let right_edge0 = layout.slot(3).x.as_f32() + item_width0;
        assert!((right_edge0 - width).abs() < 0.001);

        // The last item in row 1 also spans up to the right edge (not stranded left):
        let item_width1 = step1 - SPACE_GAP;
        let right_edge1 = layout.slot(6).x.as_f32() + item_width1;
        assert!((right_edge1 - width).abs() < 0.001);

        // Each row's items have distinct hit target boundaries
        assert_eq!(layout.target(point(px(0.), px(0.))), 0);
        assert_eq!(layout.target(point(px(step0), px(0.))), 1);
        assert_eq!(layout.target(point(px(2. * step0), px(0.))), 2);
        assert_eq!(layout.target(point(px(3. * step0), px(0.))), 3);

        let row_height = SPACE_HEIGHT + SPACE_GAP;
        assert_eq!(layout.target(point(px(0.), px(row_height))), 4);
        assert_eq!(layout.target(point(px(step1), px(row_height))), 5);
        assert_eq!(layout.target(point(px(2. * step1), px(row_height))), 6);
    }

    #[test]
    fn resizing_adjusts_capacity_and_row_distribution() {
        // Wide sidebar: 7 fits on 1 row
        let wide = SpaceLayout::new(300., 7);
        assert_eq!(wide.rows(), 1);
        assert_eq!(wide.row_count(0), 7);

        // Standard sidebar: 7 splits to 4 + 3
        let standard = SpaceLayout::new(200., 7);
        assert_eq!(standard.rows(), 2);
        assert_eq!(standard.row_count(0), 4);
        assert_eq!(standard.row_count(1), 3);

        // Narrow sidebar: 7 splits to 3 rows (3 + 3 + 1)
        let narrow = SpaceLayout::new(120., 7);
        assert_eq!(narrow.capacity, 3);
        assert_eq!(narrow.rows(), 3);
        assert_eq!(narrow.row_count(0), 3);
        assert_eq!(narrow.row_count(1), 3);
        assert_eq!(narrow.row_count(2), 1);
    }

    #[test]
    fn overflow_and_reveal_position() {
        let layout = SpaceLayout::new(200., 15);
        assert_eq!(layout.capacity, 5);
        assert_eq!(layout.rows(), 3);
        assert_eq!(
            layout.viewport_height(),
            2. * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        );
        assert_eq!(layout.max_scroll(), 1. * (SPACE_HEIGHT + SPACE_GAP));

        // Reveal maps to the correct row index
        assert_eq!(layout.position_of(0).0, 0);
        assert_eq!(layout.position_of(4).0, 0);
        assert_eq!(layout.position_of(5).0, 1);
        assert_eq!(layout.position_of(9).0, 1);
        assert_eq!(layout.position_of(10).0, 2);
        assert_eq!(layout.position_of(14).0, 2);
    }
}
