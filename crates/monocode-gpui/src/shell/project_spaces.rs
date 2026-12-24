//! The focused sidebar's project strip: equal spaces wrap with the sidebar,
//! with at most two rows visible and ordinary scrolling for further projects.
use super::*;
use gpui::point;

pub(super) const SPACE_HEIGHT: f32 = 20.;
pub(super) const SPACE_GAP: f32 = 4.;
pub(super) const STRIP_PADDING: f32 = 8.;

/// Projects per row in the project strip; a longer list wraps onto more rows.
pub(super) const SPACE_ROW_SIZE: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SpaceLayout {
    pub(super) columns: usize,
    pub(super) count: usize,
    pub(super) width: f32,
    pub(super) capacity: usize,
}

impl SpaceLayout {
    pub(super) fn new(width: f32, count: usize) -> Self {
        let capacity = SPACE_ROW_SIZE;
        Self {
            columns: count.min(capacity),
            count,
            width: width.max(0.),
            capacity,
        }
    }

    pub(super) fn rows(self) -> usize {
        self.count.div_ceil(self.capacity)
    }

    pub(super) fn row_count(self, row: usize) -> usize {
        if row >= self.rows() {
            0
        } else if row + 1 < self.rows() {
            self.capacity
        } else {
            self.count - row * self.capacity
        }
    }

    /// Every row is shown, so the strip grows with the list.
    pub(super) fn viewport_height(self) -> f32 {
        let r = self.rows();
        if r == 0 {
            0.
        } else {
            r as f32 * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        }
    }

    /// All rows are visible, so the strip never scrolls.
    pub(super) fn max_scroll(self) -> f32 {
        0.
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
        (ix / self.capacity, ix % self.capacity)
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
        (row * self.capacity + col).min(self.count.saturating_sub(1))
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
    fn one_row_for_up_to_five_projects() {
        let layout = SpaceLayout::new(200., 3);
        assert_eq!(layout.columns, 3);
        assert_eq!(layout.rows(), 1);
        assert_eq!(layout.row_count(0), 3);
        assert_eq!(layout.viewport_height(), SPACE_HEIGHT);
        assert_eq!(layout.max_scroll(), 0.);
    }

    #[test]
    fn six_projects_wrap_to_five_then_one() {
        let layout = SpaceLayout::new(200., 6);
        assert_eq!(layout.rows(), 2);
        assert_eq!(layout.row_count(0), 5);
        assert_eq!(layout.row_count(1), 1);
    }

    #[test]
    fn thirteen_projects_lay_out_as_five_five_three() {
        let layout = SpaceLayout::new(200., 13);
        assert_eq!(layout.rows(), 3);
        assert_eq!(layout.row_count(0), 5);
        assert_eq!(layout.row_count(1), 5);
        assert_eq!(layout.row_count(2), 3);
        assert_eq!(
            layout.viewport_height(),
            3. * (SPACE_HEIGHT + SPACE_GAP) - SPACE_GAP
        );
        assert_eq!(layout.max_scroll(), 0.);
    }

    #[test]
    fn every_project_has_a_row_and_column() {
        let layout = SpaceLayout::new(200., 13);
        assert_eq!(layout.position_of(0), (0, 0));
        assert_eq!(layout.position_of(4), (0, 4));
        assert_eq!(layout.position_of(5), (1, 0));
        assert_eq!(layout.position_of(9), (1, 4));
        assert_eq!(layout.position_of(10), (2, 0));
        assert_eq!(layout.position_of(12), (2, 2));
        for ix in 0..13 {
            let (row, col) = layout.position_of(ix);
            assert_eq!(layout.index_of(row, col), ix);
        }
    }

    #[test]
    fn zero_projects_edge_case() {
        let empty = SpaceLayout::new(200., 0);
        assert_eq!(empty.rows(), 0);
        assert_eq!(empty.viewport_height(), 0.);
        assert_eq!(empty.max_scroll(), 0.);
        assert_eq!(empty.target(point(px(10.), px(10.))), 0);
    }
}
