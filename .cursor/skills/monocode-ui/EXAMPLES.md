# MonoCode UI examples

## Button: theme chip instead of a hand-rolled div

Before (the deleted pattern — flat fill, no border, no hover, no tone):

```rust
div().id(id).role(Role::Button).px(px(8.)).h(px(24.)).bg(content(0.1))
    .child("Run")
    .on_click(...)
```

After (canonical):

```rust
crate::theme::chip_button("view-run", None, "Run", crate::theme::Chip::Primary)
    .on_click(cx.listener(|this, _, _, cx| this.run(cx)))
```

Icon-only close:

```rust
crate::theme::icon_button("view-close", "Close", "close")
    .on_click(cx.listener(|this, _, _, cx| cx.emit(Event::Close)))
```

## AppView header + body skeleton

```rust
impl Render for MyView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut ui = div()
            .id("my-view").key_context("MyView").track_focus(&self.focus)
            .size_full().flex().flex_col()
            .bg(background_base()).text_color(content(0.85));
        ui = ui.child(
            div().flex().items_center().gap_2().px(px(12.)).py(px(10.))
                .border_b_1().border_color(content(0.08))
                .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::BOLD).child("My view"))
                .child(div().text_size(px(12.)).text_color(content(0.5))
                    .child(format!("{} items", self.items.len())))
                .child(div().flex_1())
                .child(crate::theme::chip_button("my-refresh", None, "Refresh", crate::theme::Chip::Quiet)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))),
        );
        ui.child(div().flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).p_3()
            .child(/* rows */ div()))
        .into_any_element()
    }
}
```

## Project panel section (lazy cache + house buttons)

```rust
// field: my_cache: RefCell<Option<MyData>>
fn my_data(&self) -> MyData {
    if self.my_cache.borrow().is_none() {
        *self.my_cache.borrow_mut() = Some(load_my_data(&self.orch_root()));
    }
    self.my_cache.borrow().clone().unwrap_or_default()
}
pub(crate) fn my_changed(&mut self, cx: &mut Context<Self>) {
    *self.my_cache.borrow_mut() = None;
    cx.notify();
}
// render:
list = list.child(section("My section"));
for item in self.my_data().items {
    list = list.child(action_button(
        format!("project-my-{item_id}"), "Open", cx,
        move |this, cx| this.open_my(item_id, cx),
    ));
}
```

## New AppView wiring (copy from TaskBoard/Annotate)

1. `workspace.rs`: variant + label + icon (serde alias when renaming).
2. `shell.rs`: `mod`, action, field, init, `.on_action`.
3. `shell/app_views.rs`: render arm, focus arm, `open_*` + `ensure_*`
   (subscribe with `cx.subscribe_in`; refresh project-scoped state on ensure).
4. `shell/sidebar_list.rs`: entry + arm. `shell/title_tabs.rs`: arm.
   `shell/project_rail.rs`: id arm + open arm.
5. Test: `cargo test -p monocode-gpui -- classic sidebar shell::tests`.
