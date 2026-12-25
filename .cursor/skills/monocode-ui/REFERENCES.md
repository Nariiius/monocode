# MonoCode UI references

Concrete values and signatures from `crates/monocode-gpui/src/theme.rs`
and the shell. Read this when a value isn't in SKILL.md.

## Tokens (theme.rs)

| Helper | Meaning |
|---|---|
| `content(alpha)` | Translucent ink over the background. 0.5 muted labels, 0.75–0.95 primary text, 0.04 fills, 0.08–0.12 hover/selected fills, 0.08 hairlines |
| `background_base()` | View/panel background |
| `pane_fill()` / `inset_pane_fill()` | Raised pane surfaces |
| `stroke()` | Borders/dividers |
| `accent_color()` | Brand accent (also `picked_accent()`) |
| `composer_fill()`, `composer_border(focused)`, `user_bubble_fill()` | Chat composer/bubble surfaces — chat only |
| `floating_fill()` | Floating window/panel fill |
| `title_tab_fill(selected, hovered)`, `title_tab_plate(...)` | Title tabs |
| `shell_fill()`, `rail_color()`, `inset_chrome_wash()` | App chrome |
| `hover_surface(id, window, cx)` | Animated hover-fill div (120ms fade, respects reduced motion) |
| `is_light()` | Current scheme |

Constants: `CHAT 0x141414`, `TEXT 0xebebeb`, `MUTED 0x969696`,
`ACCENT 0x4da3f5`, `COLUMN 832` (chat column width), `COLUMN_PAD 23`,
`TITLE_BAR_HEIGHT 40`, `PANE_HEADER_HEIGHT 36`, `TAB_PLATE_HEIGHT 27`,
`TITLE_TAB_TEXT_SIZE 13`, `TITLE_TAB_MAX_WIDTH 224`.

## Components (theme.rs)

- `chip_button(id, glyph: Option<&str>, label, tone: Chip) -> Stateful<Div>`
  — 24px high, hairline border, hover firms fill+border, active 0.8 opacity,
  11px medium, optional 12px glyph. Tones: `Quiet` (ink 0.75, fill 0.04),
  `Primary` (accent ink/border/fill), `Danger` (red family).
  Add `.on_click(cx.listener(...))` to the result.
- `icon_button(id, label, path)` / `icon_button_hover(..., hover_alpha)` /
  `icon_button_enabled(..., enabled)` — chrome icon buttons (close × etc.).
  Glyph paths are asset names, e.g. `"close"`, `"x"`, `"stop"`.
- `section_label(label: &'static str) -> Div` — 28px row, 12px MEDIUM,
  `content(0.5)`, flex-1 label (trailing content can be appended).
- `icon(path, side)` — svg glyph, `content(0.5)` ink default.
- `provider_icon(provider, side)` / `provider_glyph` / `provider_tile` —
  brand tiles (Codex dark-blue gradient, Kiro violet, Antigravity multicolour…).

## Project panel helpers (shell/project.rs)

- `section(title)` — 12px **bold** (panel house style differs from
  `section_label` on purpose), `px(12) pt(14) pb(4)`.
- `action_button(id: String, label: &str, cx, on_click)` — bare text button,
  12px. Panel-only; do not use in standalone views.
- Lazy-cache pattern: `RefCell<Option<T>>` field + loader +
  `*_changed(cx)` invalidator that clears and notifies.

## Layout grammar

- **AppView header**: `px(12) py(10)`, bottom hairline
  (`border_b_1` + `content(0.08)`), title 15px BOLD, stats 12px
  `content(0.5)`, `div().flex_1()` spacer, actions right-aligned.
  Root: `size_full flex_col bg(background_base()) text_color(content(0.85))`,
  `id` + `key_context` + `track_focus` + `Focusable` impl.
- **Body scroll**: `flex_1 min_h_0 overflow_y_scroll track_scroll(handle)`,
  content `p_3` (12px), gaps 2–4 (`gap_2`/`gap_4` = 8/16px), cards
  `rounded_md border_1 content(0.08) bg(content(0.04)) p_2`.
- **Rows**: clickable rows are `role(Role::Button)` + `aria_label` +
  `debug_selector` (`"view-part-{ix}"`), hover `bg(content(0.06–0.08))`,
  selected `bg(content(0.1–0.12))`.
- **Typography**: 11px chips/meta/badges, 12px rows/labels/meta lines,
  13px body text, 15px view titles. `truncate()` + `min_w_0` in flex rows.
- **Sidebar entries**: `(label, icon)` pairs in `sidebar_list.rs` views list;
  rail buttons mirror them in `project_rail.rs`.
- **Floating windows**: `WindowKind::PopUp`, `titlebar: None`,
  `traffic_lights::floating_panel(window, false)` on macOS (non-test),
  placement via `core::float_state` (per-display key, dock enum),
  `window.set_window_frame(bounds)` + `window.bounds_changed(cx)` after
  size changes. Constants: snap 28px, tab 24×144, close-delay 350ms.

## Icons

Glyphs are SVGs in `crates/monocode-gpui/assets/` (e.g. `close.svg`,
`chevron-right.svg`, `<provider>.svg`). `icon("close", 14.)` etc.
Check the directory before inventing a name; a missing name renders blank.

## Performance rules (learned the hard way)

- `render` must be pure layout: no file IO, no graph walks, no clones of
  model data. Precompute derived indexes on load (see `GraphCache` in
  `shell/graphify.rs`, `resolve_notes` in core markup).
- IO on `cx.background_executor().spawn(...)`, results applied via
  `this.update` / `update_in` (3-arg window closure) — parked between
  actions in tests with `cx.run_until_parked()`.
- Panel sections load lazily on first render into a `RefCell` cache.
- Long lists: GPUI `list()` virtualization (transcript) or an explicit
  render cap with a notice (Annotate view) — never unbounded divs.
