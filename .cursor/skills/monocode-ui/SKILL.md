---
name: monocode-ui
description: Builds and restyles MonoCode GPUI interfaces using the codebase's own design system in crates/monocode-gpui/src/theme.rs and the shell's established layout patterns. Use when creating or editing any GPUI view, panel section, sidebar or rail entry, floating window, button, chip, header, or card in the monocode repo, when adding a new AppView, or when a UI looks off-theme, inconsistent, or sloppy.
---

# MonoCode UI

MonoCode already has a complete design system. Use it. Never invent local
button styles, colors, or spacing — every visual decision has a token or
component in `crates/monocode-gpui/src/theme.rs` or a house pattern in the
shell. Match the surface you are in (see Surface map): AppViews, the Project
panel, floating windows, and chat each have their own established grammar.

## Golden rules

1. **Buttons**: `theme::chip_button(id, glyph, label, tone)` for labelled
   actions; `theme::icon_button(id, label, path)` for icon-only. Tones:
   `Chip::Primary` (the one main action), `Chip::Quiet` (default),
   `Chip::Danger` (destructive). Never hand-roll a button div.
   The Project *panel* is the exception: its house style is the bare-text
   `action_button` in `shell/project.rs` — use it there for consistency
   with neighboring sections.
2. **Colors**: only theme functions — `content(alpha)` (translucent ink;
   0.5 muted labels, 0.75–0.95 primary text, 0.04–0.12 fills),
   `background_base()`, `pane_fill()`/`inset_pane_fill()`, `stroke()`,
   `accent_color()`. No raw `hsla`/`rgb` literals except semantic status
   dots (done/running/failed hues).
3. **Section headers**: AppViews use `theme::section_label` typography
   (12px, medium, `content(0.5)`); the Project panel uses its own
   `section()` helper (12px bold). Match the surface.
4. **Icons**: `theme::icon(name, size)` for glyphs (assets in
   `crates/monocode-gpui/assets/*.svg`), `provider_icon(provider, size)` /
   `provider_tile` for providers. Never draw with text characters when a
   glyph exists.
5. **Rows/cards**: hairline `border_color(content(0.08))`, `rounded_md`,
   fill `content(0.04)`, hover `content(0.08–0.1)`, selected `content(0.1–0.12)`.
   Clickable rows get `role(Role::Button)`, an `aria_label`, and a
   `debug_selector` id (`"view-name-part-{ix}"`).
6. **Performance is part of UI quality**: never read files, clone big
   structures, or rebuild derived indexes during `render`. Load once into
   view state (see the `GraphCache` pattern in `shell/graphify.rs`), cache
   panel data in lazy `RefCell`s invalidated on change, and do IO on the
   background executor. Long lists get caps or GPUI `list()` virtualization
   (see transcript), never unbounded divs.

For token values, component signatures, and per-surface details, read
[REFERENCES.md](REFERENCES.md). For copy-paste skeletons, read
[EXAMPLES.md](EXAMPLES.md).

## Surface map

| Surface | Where | Grammar |
|---|---|---|
| AppView (full-page view) | `shell/<view>.rs`, registered in `workspace.rs::AppView` | Header bar (15px bold title + 12px muted stats + actions at right), scrollable body, `bg(background_base())`, `text_color(content(0.85))` |
| Project panel section | `shell/project.rs` | `section("Title")` + lazy `RefCell` cache + `action_button` rows; reload via a `*_changed` invalidator |
| Floating window | PopUp window, see `shell/project_float.rs` | Ghostex pattern: drag by header, dock to screen edge as thin tab (28px snap, 24px tab), hover expands, per-screen placement persisted (`core::float_state`) |
| Chat/transcript | `conversation.rs`, `transcript.rs` | Established; do not restyle casually |
| JS document studio | `file_editor/studio.rs` + `document-assets/` | The bundle is a built artifact — only surgical patches + `node --check`; polish via appended `style.css` overrides, never wholesale edits |

## Checklists

### New AppView (all sites, compiler will find misses)

1. `workspace.rs`: variant + `label()` + `icon()`.
   If renaming/replacing a variant, add `#[serde(alias = "Old")]` so saved
   layouts still load.
2. `shell.rs`: `mod <name>;`, action in the actions list, `Option<Entity<...>>`
   field + `None` init, `.on_action(...)` registration.
3. `shell/app_views.rs`: render arm + focus arm + `open_<name>` /
   `ensure_<name>` (subscribe events there; `set_project`-style refresh on
   ensure when the view is project-scoped).
4. `shell/sidebar_list.rs`: entry `(label, icon)` + click arm.
5. `shell/title_tabs.rs`: tab-click arm.
6. `shell/project_rail.rs`: rail id arm + open arm (+ tuple list entry if present).
7. Run classic/sidebar/shell test subsets — entry tests enumerate these.

### New Project panel section

1. Lazy cache field `RefCell<Option<T>>` + loader method + `*_changed` invalidator.
2. Render with `section("Title")`, rows at `px(12)` inset, `action_button`
   for clicks, `truncate()` on long text, `load` failures degrade to a
   muted hint line — never panic or block render on IO.
3. Mutations go through a Project `Event` → Shell handler → `*_changed`.

### New floating window

Follow `shell/project_float.rs` exactly: `WindowKind::PopUp`, no titlebar,
saved frame per display via `core::float_state`, header-drag with
`window.set_window_frame` (vendored GPUI API — do not remove),
edge-dock + hover-expand, subscribe via `cx.subscribe_in` on the window
entity, close via `remove_window`. Persist placement on every move end.

## Anti-patterns (seen in this repo's history — do not repeat)

- Hand-rolled `mini_button` copies per view (now deleted; use chip_button).
- Raw `hsla()` colors where a `content()` token belongs.
- File IO or full-structure clones inside `render`.
- Index-only anchoring of user data to document/UI positions (use content
  identity — see `markup::resolve_notes`).
- Editing the minified JS bundle wholesale; patch surgically and
  `node --check` after.
- Adding a view without the entry tests in `classic_surface_tests.rs`.

## Workflow

1. Read the nearest existing view/panel code for the surface you are in.
2. Reuse its header/row/button patterns verbatim where they exist.
3. Build state first (loaded once), render second (pure layout).
4. `cargo check`, then the surface's test subset
   (`cargo test -p monocode-gpui -- classic sidebar shell::tests` for entry
   changes; the view's own module filter otherwise), `cargo fmt --all`.
5. Release-install to Preview and eyeball the result before claiming done.
