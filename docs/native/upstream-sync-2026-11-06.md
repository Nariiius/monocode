# Upstream integration, 6 November 2026

Reviewed and integrated `origin/main` through
[`a25b5b89`](https://github.com/hardbeat920/monocode/commit/a25b5b89),
including native previews 13 and 14. The comparison starts at the shared ancestor
`e4fa2c0c011689c28dd29b0b61241902221169bb`: 53 upstream commits and
83 changed files. The branch remains `custom/sai-workbench`; this is a working-tree
integration that retains the existing uncommitted fork work.

Before applying changes, the tracked fork diff and changed source files were
backed up under `/tmp/monocode-upstream-20261106/`. Three-way source comparison
applied 78 clean merges. Five overlapping files were reviewed and combined:
provider handling, conversation state, the Mono composer, shell state, and the
transcript. New performance scripts retain upstream executable permissions.

## Integrated behavior

- macOS frame-demand retries, screenshot-drop recovery, three Metal drawables,
  saved GPUI warnings, and opt-in frame profiling.
- Claude foreground-turn completion despite replayed background results,
  renewable-token handling, authoritative Keychain sign-out detection,
  cancellable browser sign-in, and safer provider-process retirement.
- Terminal placement in the dock, side panel, or title strip; terminal splits
  and drag-out; confirmation before closing running processes.
- Pinned title tabs, draft indicators, default access settings for split
  sessions, improved focused sidebar behavior, and fast-mode picker indicators.
- Pending file changes in a composer shelf that carries forward unresolved
  changes, with the native spring transition.
- Settings navigation and the Mono composer refinements, file-preview metadata
  fixes, and an editable phone composer during desktop reconnection.

The fork's scoped Browser/Computer Use tools, right-hand panes, background
callouts, context-circle inspector, ordinary stashed-session placement, OMP
reasoning groups, Freebuff support, and other custom source remain present.
App, file, review, and terminal pane IDs share collision checks.

The phone source change needs a separate companion build; a desktop Preview
does not update an installed phone app. React/Tauri source is retained, but
the packaged desktop artifact is the native GPUI app.

## Additional corrections from review

- Catalog discovery holds process and account registrations through process
  reaping and pipe drainage, so logout and shutdown can find a retiring probe.
  A regression waits for stdin EOF, checks registration during the grace period,
  then verifies the final write and cleanup.
- Clicking the open Mono model trigger closes its picker in both supported
  control layouts instead of immediately reopening it.
- Checkpoint recording failures remain reachable through a Changes unavailable
  pill and the existing error details, even when there are no recorded files.
- App-only splits retain their title plate and tab controls.
- The last terminal title tab can close when it has no backing conversation.

Regression coverage also exercises a live terminal beside Browser while Browser
minimizes, and restoring mixed app/file/terminal layouts with pinned tabs.

## Verification and packaging

- Core: 955 passed, 3 ignored.
- Native GPUI: 1,002 passed, 15 ignored, run serially.
- Wheel scrolling: 3 passed. macOS frame-demand recovery regression: 1 passed.
- Strict Clippy for both native packages and all targets, native workspace
  formatting, and whitespace checks: clean.
- Web: 5,573 passed, 13 skipped. TypeScript checking passed. Node 26 needed
  `NODE_OPTIONS=--no-experimental-webstorage` for happy-dom's localStorage.
  The existing model-picker size assertion was updated for the added Freebuff
  provider row; all 27 picker tests passed before the clean full rerun.
- Phone composer: 8 mocked component tests passed. Native packaging scripts:
  30 passed. Preview setup/seed checks: 7 and 16 passed.
- Optimized release build: passed. Normal Preview builds exclude `ui-audit`.

Opened an isolated native app and inspected its own rendered Metal scene in
dark and light themes. Captures cover populated chat, the context-circle
inspector, ordinary and stashed rows, Browser and Computer Use, both minimized
callouts, pinned tabs, and Browser beside a working terminal split. The initial
assistant-only fixture is intentionally hidden as an empty session; the second
fixture includes a user message so history and usage appear. No live provider
inference was performed. A physical phone, Windows/Linux runtime, and a manual
macOS screenshot-thumbnail drop were not exercised.

Signed build `0.16.0-preview.20261105183038` is retained under
`Preview Builds/0.16.0-preview.20261105183038/Monocode Preview.app` in the parent
workspace. The new private setup passed SQLite integrity checks and copied
automations are paused. macOS cancelled the Keychain read during identity
migration, so the profile retains its incomplete marker and the installed
Preview is preserved pending permission to retry. All 13 main application
files remain byte-for-byte unchanged.

Evidence, source hashes, source backups, review inputs, test logs, rendered
frames and machine-readable packaging status are under
`/tmp/monocode-upstream-20261106/`. Artifact verification is also copied beside
the signed bundle. `/Applications/Monocode.app` is excluded from packaging.
