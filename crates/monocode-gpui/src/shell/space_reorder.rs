//! Project spaces reorder across wrapped rows. Holding a drag at the top or
//! bottom scrolls the two-row viewport to reach the rest of the projects.
use super::project_spaces::{STRIP_PADDING, SpaceLayout};
use super::*;
use gpui::point;
use std::time::Duration;

const EDGE_SCROLL_DELAY: Duration = Duration::from_millis(50);
const EDGE_SCROLL_STEP: f32 = 6.;
const EDGE_SCROLL_MARGIN: f32 = 6.;

pub(super) struct SpaceDrag {
    path: String,
    from: usize,
    to: usize,
    origin: Point<Pixels>,
    pointer: Point<Pixels>,
    /// Where the press landed inside the dragged space.
    grab: Point<Pixels>,
    active: bool,
    scrolling: bool,
}

#[derive(Default)]
pub(super) struct SpaceReorder {
    drag: Option<SpaceDrag>,
    skip_click: bool,
    /// Counts drags so a scroll timer stops once its own drag has ended.
    generation: usize,
    pub(super) scroll: ScrollHandle,
}

impl SpaceReorder {
    /// The projects in the order the strip draws them: mid-drag, the dragged
    /// space already sits in the slot it would drop into.
    pub(super) fn order(&self, projects: &[String]) -> Vec<String> {
        let mut order = projects.to_vec();
        if let Some(drag) = self.drag.as_ref().filter(|drag| drag.active)
            && drag.from < order.len()
        {
            let moved = order.remove(drag.from);
            order.insert(drag.to.min(order.len()), moved);
        }
        order
    }
    /// How far the dragged space sits from its slot, `ix` places into the
    /// order, so it stays under the pointer. Every other space sits in its slot.
    pub(super) fn offset(&self, path: &str, ix: usize, layout: SpaceLayout) -> Point<Pixels> {
        self.drag
            .as_ref()
            .filter(|drag| drag.active && drag.path == path)
            .map_or(point(px(0.), px(0.)), |drag| {
                let slot = self.scroll.bounds().origin + self.scroll.offset() + layout.slot(ix);
                drag.pointer - drag.grab - slot
            })
    }
    pub(super) fn active(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.active)
    }
    pub(super) fn dragging(&self, path: &str) -> bool {
        self.drag
            .as_ref()
            .is_some_and(|drag| drag.active && drag.path == path)
    }
    /// A drag just ended on this space; its click must not also select it.
    pub(super) fn take_click(&mut self) -> bool {
        std::mem::take(&mut self.skip_click)
    }
}

impl Shell {
    pub(super) fn start_space_drag(&mut self, path: &str, event: &MouseDownEvent) {
        self.space_reorder.skip_click = false;
        let projects = &self.workspace.projects;
        let Some(from) = projects.iter().position(|p| p == path) else {
            return;
        };
        let strip = self.space_reorder.scroll.bounds();
        let width = if strip.size.width > px(0.) {
            strip.size.width.as_f32()
        } else {
            (self.workspace.sidebar_width - 2. * STRIP_PADDING).max(0.)
        };
        if projects.len() < 2 || width <= 0. {
            return;
        }
        let layout = SpaceLayout::new(width, projects.len());
        let slot = strip.origin + self.space_reorder.scroll.offset() + layout.slot(from);
        self.space_reorder.generation += 1;
        self.space_reorder.drag = Some(SpaceDrag {
            path: path.into(),
            from,
            to: from,
            origin: event.position,
            pointer: event.position,
            grab: event.position - slot,
            active: false,
            scrolling: false,
        });
    }

    pub(super) fn move_space_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.space_reorder.drag.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_space_drag(cx);
            return;
        }
        let drag = self.space_reorder.drag.as_mut().unwrap();
        drag.pointer = event.position;
        let delta = drag.pointer - drag.origin;
        if !drag.active && delta.x.abs().max(delta.y.abs()) < px(5.) {
            return;
        }
        if !drag.active {
            drag.active = true;
            self.hovered_space = None;
            // Escape reaches the workspace to cancel, as in the project rail.
            window.focus(&self.focus, cx);
        }
        self.space_reorder.skip_click = true;
        self.retarget_space_drag();
        let edge = self.space_drag_edge();
        let drag = self.space_reorder.drag.as_mut().unwrap();
        if edge != 0 && !drag.scrolling {
            drag.scrolling = true;
            let generation = self.space_reorder.generation;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(EDGE_SCROLL_DELAY).await;
                    let scrolling = this
                        .update(cx, |this, cx| {
                            this.space_reorder.generation == generation
                                && this.scroll_space_drag(cx)
                        })
                        .unwrap_or(false);
                    if !scrolling {
                        break;
                    }
                }
            })
            .detach();
        }
        self.invalidate_chrome(cx);
    }

    /// -1 or 1 near the top or bottom; horizontal movement only changes slots.
    fn space_drag_edge(&self) -> isize {
        let Some(drag) = self.space_reorder.drag.as_ref().filter(|drag| drag.active) else {
            return 0;
        };
        let strip = self.space_reorder.scroll.bounds();
        if drag.pointer.y < strip.top() + px(EDGE_SCROLL_MARGIN) {
            -1
        } else if drag.pointer.y > strip.bottom() - px(EDGE_SCROLL_MARGIN) {
            1
        } else {
            0
        }
    }

    fn scroll_space_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let edge = self.space_drag_edge();
        let scroll = &self.space_reorder.scroll;
        let width = if scroll.bounds().size.width > px(0.) {
            scroll.bounds().size.width.as_f32()
        } else {
            (self.workspace.sidebar_width - 2. * STRIP_PADDING).max(0.)
        };
        let layout = SpaceLayout::new(width, self.workspace.projects.len());
        let before = scroll.offset();
        let next =
            (before.y - px(edge as f32 * EDGE_SCROLL_STEP)).clamp(px(-layout.max_scroll()), px(0.));
        if edge == 0 || next == before.y {
            if let Some(drag) = self.space_reorder.drag.as_mut() {
                drag.scrolling = false;
            }
            return false;
        }
        scroll.set_offset(point(px(0.), next));
        self.retarget_space_drag();
        self.invalidate_chrome(cx);
        true
    }

    /// Resolve both coordinates in content space, so scrolling and row changes
    /// use the same slots as the grid and a short last row stays reachable.
    pub(super) fn retarget_space_drag(&mut self) {
        let len = self.workspace.projects.len();
        let scroll = &self.space_reorder.scroll;
        let Some(drag) = self.space_reorder.drag.as_mut().filter(|drag| drag.active) else {
            return;
        };
        let width = if scroll.bounds().size.width > px(0.) {
            scroll.bounds().size.width.as_f32()
        } else {
            (self.workspace.sidebar_width - 2. * STRIP_PADDING).max(0.)
        };
        let layout = SpaceLayout::new(width, len);
        drag.to =
            layout.target(drag.pointer - drag.grab - scroll.bounds().origin - scroll.offset());
    }

    pub(super) fn finish_space_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.space_reorder.drag.take() else {
            return;
        };
        if !drag.active {
            return;
        }
        if self.workspace.move_project(&drag.path, drag.to) {
            self.persist(cx);
        }
        self.invalidate_chrome(cx);
    }

    /// Escape puts every space back where it was. Returns whether a drag ended.
    pub(super) fn cancel_space_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.space_reorder.drag.take() else {
            return false;
        };
        if drag.active {
            self.space_reorder.skip_click = true;
            self.invalidate_chrome(cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MenuTarget, locked};
    use crate::workspace::Workspace;
    use gpui::{
        Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle, point, px, size,
    };

    const PROJECTS: [&str; 7] = [
        "/work/a", "/work/b", "/work/c", "/work/d", "/work/e", "/work/f", "/work/g",
    ];

    fn spaces(cx: &mut TestAppContext) -> (WindowHandle<super::Shell>, VisualTestContext) {
        cx.update(super::super::bind_keys);
        cx.update(|cx| cx.set_reduce_motion(true));
        let (window, _, _) = super::super::tests::window(cx);
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(1400.), px(900.)));
        window
            .update(&mut visual, |shell, _, cx| {
                shell.workspace.classic_layout = false;
                shell.workspace.projects = PROJECTS.map(str::to_owned).to_vec();
                shell.workspace.project = "/work/a".into();
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        (window, visual)
    }

    fn projects(window: WindowHandle<super::Shell>, visual: &mut VisualTestContext) -> Vec<String> {
        window
            .update(visual, |shell, _, _| shell.workspace.projects.clone())
            .unwrap()
    }

    fn space(visual: &mut VisualTestContext, ix: usize) -> gpui::Bounds<gpui::Pixels> {
        visual
            .debug_bounds(format!("project-space-{ix}").leak())
            .unwrap()
    }

    #[gpui::test]
    fn dragging_a_space_reorders_and_saves_the_projects(cx: &mut TestAppContext) {
        let (window, mut visual) = spaces(cx);
        let visual = &mut visual;
        let from = space(visual, 1).center();
        let to = space(visual, 3).center();
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(
            point(from.x + px(20.), from.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        let dragged = space(visual, 3);
        assert!(
            dragged.contains(&to),
            "the dragged space follows the pointer into its new slot"
        );
        visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            projects(window, visual),
            [
                "/work/a", "/work/c", "/work/d", "/work/b", "/work/e", "/work/f", "/work/g"
            ]
        );
        window
            .update(visual, |shell, _, _| {
                assert_eq!(
                    shell.workspace.project, "/work/a",
                    "letting go of a drag is not a click"
                );
                let saved = locked(&shell.store).unwrap().ui_state().unwrap().unwrap();
                let restored = Workspace::restore(Some(&saved), &[], "/work/a");
                assert_eq!(restored.projects, shell.workspace.projects);
            })
            .unwrap();

        // A plain click afterwards still selects.
        let c = space(visual, 1).center();
        visual.simulate_click(c, Modifiers::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, _| {
                assert_eq!(shell.workspace.project, "/work/c")
            })
            .unwrap();
    }

    #[gpui::test]
    fn escape_puts_a_dragged_space_back(cx: &mut TestAppContext) {
        let (window, mut visual) = spaces(cx);
        let visual = &mut visual;
        let from = space(visual, 0).center();
        let to = space(visual, 2).center();
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        visual.simulate_keystrokes("escape");
        visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        assert_eq!(projects(window, visual), PROJECTS.map(str::to_owned));
        window
            .update(visual, |shell, _, _| {
                assert!(!shell.space_reorder.dragging("/work/a"))
            })
            .unwrap();
    }

    #[gpui::test]
    fn holding_a_drag_at_the_bottom_edge_scrolls_along(cx: &mut TestAppContext) {
        let (window, mut visual) = spaces(cx);
        let visual = &mut visual;
        window
            .update(visual, |shell, _, cx| {
                // More than two rows even at the widest sidebar used here.
                shell.workspace.projects = (0..30).map(|i| format!("/work/{i}")).collect();
                shell.workspace.project = "/work/0".into();
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        let from = space(visual, 0).center();
        let strip = window
            .update(visual, |shell, _, _| shell.space_reorder.scroll.bounds())
            .unwrap();
        // Stay inside the test window so the pointer event reaches the root.
        let bottom = point(from.x, strip.bottom() - px(2.));
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(bottom, MouseButton::Left, Modifiers::default());
        for _ in 0..5 {
            visual.executor().advance_clock(super::EDGE_SCROLL_DELAY);
            visual.run_until_parked();
        }
        window
            .update(visual, |shell, _, _| {
                assert!(
                    shell.space_reorder.scroll.offset().y < px(0.),
                    "holding a drag at the bottom edge scrolls the viewport: bounds={:?}, max={:?}, drag={:?}, edge={}",
                    shell.space_reorder.scroll.bounds(),
                    shell.space_reorder.scroll.max_offset(),
                    shell.space_reorder.drag.as_ref().map(|drag|(drag.active,drag.scrolling,drag.pointer)),
                    shell.space_drag_edge()
                );
            })
            .unwrap();
        visual.simulate_mouse_up(bottom, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
    }

    #[test]
    fn pure_drag_reordering_and_click_suppression() {
        let projects = vec![
            "/work/0".into(),
            "/work/1".into(),
            "/work/2".into(),
            "/work/3".into(),
            "/work/4".into(),
            "/work/5".into(),
            "/work/6".into(),
        ];
        let mut reorder = super::SpaceReorder::default();
        assert_eq!(reorder.order(&projects), projects);

        // Active drag moving 0 to 4
        reorder.drag = Some(super::SpaceDrag {
            path: "/work/0".into(),
            from: 0,
            to: 4,
            origin: point(px(0.), px(0.)),
            pointer: point(px(100.), px(0.)),
            grab: point(px(0.), px(0.)),
            active: true,
            scrolling: false,
        });
        let ordered = reorder.order(&projects);
        assert_eq!(
            ordered,
            vec![
                "/work/1", "/work/2", "/work/3", "/work/4", "/work/0", "/work/5", "/work/6"
            ]
        );

        // Drag moving backward 5 to 1
        let drag = reorder.drag.as_mut().unwrap();
        drag.path = "/work/5".into();
        drag.from = 5;
        drag.to = 1;
        let ordered = reorder.order(&projects);
        assert_eq!(
            ordered,
            vec![
                "/work/0", "/work/5", "/work/1", "/work/2", "/work/3", "/work/4", "/work/6"
            ]
        );

        // Drag moving beyond end clamps to length
        let drag = reorder.drag.as_mut().unwrap();
        drag.path = "/work/1".into();
        drag.from = 1;
        drag.to = 100;
        let ordered = reorder.order(&projects);
        assert_eq!(
            ordered,
            vec![
                "/work/0", "/work/2", "/work/3", "/work/4", "/work/5", "/work/6", "/work/1"
            ]
        );

        // Click suppression
        assert!(!reorder.take_click());
        reorder.skip_click = true;
        assert!(reorder.take_click());
        assert!(!reorder.take_click());
    }

    #[gpui::test]
    fn the_project_menu_and_shortcut_move_a_space(cx: &mut TestAppContext) {
        let (window, mut visual) = spaces(cx);
        let visual = &mut visual;
        window
            .update(visual, |shell, window, cx| {
                let target = MenuTarget::Project {
                    path: "/work/c".into(),
                    rail: false,
                };
                shell.run_menu(target.clone(), "move:start", None, window, cx);
                assert_eq!(shell.workspace.projects[0], "/work/c");
                shell.run_menu(target, "move:end", None, window, cx);
                assert_eq!(shell.workspace.projects[6], "/work/c");
                shell.select_project("/work/c".into(), window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(visual, |shell, _, cx| shell.move_current_project(-1, cx))
            .unwrap();
        visual.run_until_parked();
        assert_eq!(projects(window, visual)[5], "/work/c");
        window
            .update(visual, |shell, _, _| {
                let saved = locked(&shell.store).unwrap().ui_state().unwrap().unwrap();
                let restored = Workspace::restore(Some(&saved), &[], "/work/c");
                assert_eq!(restored.projects, shell.workspace.projects);
            })
            .unwrap();
    }

    #[gpui::test]
    fn uneven_second_row_geometry_and_cross_row_drag_reorder(cx: &mut TestAppContext) {
        let (window, mut visual) = spaces(cx);
        let visual = &mut visual;

        // Verify balanced 4 + 3 layout and dynamic hit targets
        let s0 = space(visual, 0);
        let s3 = space(visual, 3);
        let s4 = space(visual, 4);
        let s6 = space(visual, 6);

        assert_eq!(s0.top(), s3.top(), "row 0 items share top coordinate");
        assert_eq!(s4.top(), s6.top(), "row 1 items share top coordinate");
        assert!(s4.top() > s0.bottom(), "row 1 sits below row 0");

        // Both rows span the same horizontal extent: row 1 is NOT stranded on the left
        assert_eq!(s0.left(), s4.left(), "both rows start at the left edge");
        assert_eq!(s3.right(), s6.right(), "both rows reach the right edge");

        // Row 1's 3 items are wider than row 0's 4 items
        assert!(
            s4.size.width > s0.size.width,
            "row 1 items (3) are wider than row 0 items (4)"
        );

        // Drag across rows: move /work/b (index 1 on row 0) to index 5 on row 1
        let from = space(visual, 1).center();
        let to = space(visual, 5).center();
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(
            point(from.x + px(10.), from.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();

        let dragged = space(visual, 5);
        assert!(
            dragged.contains(&to),
            "dragged space lands in slot 5 on row 1"
        );

        visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            projects(window, visual),
            [
                "/work/a", "/work/c", "/work/d", "/work/e", "/work/f", "/work/b", "/work/g"
            ]
        );

        // Drag across rows and cancel with Escape: move slot 5 back to slot 0
        let from = space(visual, 5).center();
        let to = space(visual, 0).center();
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        visual.simulate_keystrokes("escape");
        visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            projects(window, visual),
            [
                "/work/a", "/work/c", "/work/d", "/work/e", "/work/f", "/work/b", "/work/g"
            ]
        );
    }

    #[gpui::test]
    fn resizing_sidebar_dynamically_reflows_spaces(cx: &mut TestAppContext) {
        let (window, mut visual) = spaces(cx);
        let visual = &mut visual;

        // Initially 4 + 3 on 2 rows
        let s0 = space(visual, 0);
        let s6 = space(visual, 6);
        assert!(s6.top() > s0.bottom(), "initially 2 rows");

        // Resize sidebar wide enough to fit 7 icons on 1 row (400px)
        window
            .update(visual, |shell, _, cx| {
                shell.workspace.sidebar_width = 400.;
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();

        let s0_wide = space(visual, 0);
        let s6_wide = space(visual, 6);
        assert_eq!(
            s0_wide.top(),
            s6_wide.top(),
            "all 7 fit on a single row when wide"
        );
    }
}
