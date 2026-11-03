# Native fork status

The six priority features are implemented in the native Rust/GPUI app:

- Search and resume existing harness sessions, preserving their provider/account
  binding and excluding side/helper histories from ordinary chats.
- Keyboard conversation browsing, recall, copy and provider-supported rewind.
- Persistent local goals with progress, bounded continuation and explicit pause/resume.
- Model prices, limits, capabilities, sourced benchmarks, local measurements and explicit OMP checks.
- Main/subagent monitoring, expandable reported thinking and editable OMP task phases/blockers.
- Usage history, native-history import, filters, charts, heatmap, custom prices and quota snapshots.

Also implemented:

- Project icons wrap into two visible rows, without paging arrows.
- Independent session duplication, explicit copied-context fallback and earlier-prompt forks.
- Codex cache accounting and rejected-steer fallback to the next queued turn.

See the short [feature guide](docs/native/fork-features.md) for controls and limits.

Folder workspaces, project boards and expanded provider setup follow these six.
The tiled agent wall comes last; terminal persistence follows later.

## Migration toward daily use

The custom build supports an explicit, separate copy of installed app data,
desktop preference snapshots and mobile Keychain identity transfer. See the
[migration guide](docs/native/custom-migration.md). Configuration transfer does
not establish full native/Tauri parity; live provider continuation, phone access
and daily workflows still need checks.

The custom fork is now the main app at `/Applications/Monocode.app` and
uses `~/Library/Application Support/Monocode Development/` automatically.
The completed local copy retained 49 desktop preference entries, four registered
accounts (six account folders), ten conversations and one paired phone identity.
The original production app is uninstalled (moved to Trash); its data remain
as a backup and still supply exact source bindings for imported histories.
New local builds are **Monocode Preview**, with ID `dev.usemono.gpui.preview`
and separate `Monocode Preview` data. They must not replace or share settings
with the main app as an incidental part of a build. Main-app promotion uses
the explicit `main` bundle role; upstream distribution packaging is separate.

## Session discovery

Open the native app, press Cmd+K, and choose **Agent history**. Search existing
OMP, Pi, Claude, Codex and OpenCode text histories and open them using their
original provider binding. Cursor histories are currently preview-only.

See [the usage and limitations guide](docs/native/session-discovery.md).
The development macOS bundle is built at
`crates/monocode-gpui/target/native-dev/Monocode Preview.app`.

Verification includes isolated provider-store fixtures, branch/account identity,
compressed archives, terminal append synchronization, refusal of fresh-session
fallback, native search tests, native build-script tests, and an offline scan of
local histories. No live inference was sent to a discovered user conversation.

## Priority feature verification — 2026-11-03

### Follow-up corrections from everyday use

The initial checks missed a real chat regression: completed provider workers
waited for the usage-import accounting lock before publishing their final UI
receipt. A sample of the running Preview app confirmed two chat workers waiting
behind its importer. The composer consequently stayed busy, and follow-ups could
hit a closed control channel.

Chat now saves turn metadata and publishes completion before waiting for ledger
reconciliation. Unsent messages rejected by a closing control channel remain
queued. Receipt deduplication now starts with the request-id index, avoiding an
account-wide lookup for every imported item. Bare OMP model aliases are passed
to the CLI rather than silently falling back to its configured model.

The model picker now shows context, vision and USD-per-million input/output
prices as aligned columns on every row. Its popovers are wider and clamp to the
viewport. Agent history has All folders, Current project, multiple-folder
selection and reset, with filtering before the result limit. Known injected
preambles no longer supply fallback titles, including truncated generated names.

Targeted verification includes two consecutive runtime chats while the usage
lock is deliberately held, deferred exactly-once accounting, preservation of
unsent follow-ups, model-row geometry at narrow/wide widths in both picker
styles, and folder selection/reset/cancellation. A separate opt-in live test
passed the blocked-accounting scenario using two real OMP Antigravity Gemini
Flash turns, preserving the same session and previous-message context.

Corrective-pass results: **786 core tests**, **856 GPUI tests**, **three wheel
integration tests**, **nine explicit Metal tests**, and **30 native script
tests** passed. All **15 focused picker tests** passed again after the final
column-alignment adjustment. The live chat-runtime check passed separately.
Formatting, whitespace checks and Clippy pass with the same two documented
upstream Clippy exceptions below. Four environment/manual checks remain outside
these runs (desktop-profile integration, loopback SSH, built-host networking and
CPU frame-cost measurement).

The earlier baseline checks below were completed before this corrective pass;
they did not establish that every everyday chat workflow worked.

- Core suite: **780 passed**, two environment-specific checks ignored.
- GPUI suite: **848 passed**, eleven manual/environment checks ignored; all three
  wheel integration tests passed separately in the same Cargo run.
- Explicit offscreen Metal run on this Mac: **all nine graphics tests passed**,
  covering blur, shadows, transparency, rounded clipping, fades and title reveal.
- Native build/packaging script tests: **30 passed**.
- Real-provider smoke: two successful turns through OMP with
  `google-antigravity/gemini-3.8-flash`; verified actual command output, exact
  session identity, saved progress, pause/resume and completion in temporary data.
- New goal UI checks cover cancelled continuations, draft preservation, restart
  handling, redundant resume and bounded progress at narrow/wide window sizes.
- Existing theme/motion engines, icon artwork and vendor graphics code are unchanged.

These checks do not certify live phone access or every provider/account. Goal
completion remains an agent report with evidence; missing model metadata stays
unknown. See [implementation contracts](docs/native/fork-implementation-contract.md)
for the data and continuation safeguards and the optional live smoke command.

Strict Clippy on the upstream base reports existing `nonminimal_bool` and
`collapsible_match` findings. Checking with only those two categories allowed
passes; this fork does not suppress them in source or alter unrelated code.
