# Native fork status

## Claude Web composer and OMP restriction fixes — 2026-11-06

Reproduced the signed-in Claude failure against the actual WebKit editor.
ProseMirror stores pasted lines as paragraphs: WebKit innerText adds paragraph
spacing while textContent removes it. Draft and response ownership checks now
read logical document lines, preserving blank lines and indentation. Repeated
preparation of the same owned draft does not paste twice; a different message
cannot overwrite an unsent draft. Answer extraction omits the live site's
screen-reader headings, action toolbars and relative timestamps.

A live authorized greeting was prepared, sent once, and returned a complete
owned reply through the patched adapter in the existing signed-in WebKit store.
The temporary diagnostic host inspected only the composer/response DOM and used
no private model endpoints or exported authentication material. Quota access was
not part of this live check.

OMP now recognizes Google's explicit 403/PERMISSION_DENIED/TOS_VIOLATION account
restriction, shows concise appeal guidance, retains the raw provider response
separately, and aborts retry/goal continuation. Generic 403, quota, expiry and
quoted examples retain their existing handling. The error does not establish
what triggered Google's restriction for this account; Monocode cannot remove it.

Validation: 981 core, 1,027 native UI and three wheel tests passed; all 24 Claude
DOM/usage fixtures and strict all-target Clippy passed. This includes five new
OMP regressions. Existing main app remains unchanged.

Signed Preview `0.16.0-preview.20261106052644` is installed and opened at
`~/Applications/Monocode Preview.app`, UUID `0A2294F9-1658-32DC-822B-37286178E31D`.
Its fresh private setup verified 58 conversations and four provider accounts,
retaining the mobile identity and pausing copied schedules. Running database
binding and all 13 unchanged main-app hashes were verified. Earlier Preview
bundle/profile retained. Evidence: `/tmp/monocode-claude-live-20261106`.

## Claude Web follow-up and provider icons — 2026-11-06

Claude Web now serializes turns by account, retains Monocode's ordinary follow-up
queue, and preserves the local draft, outbox and history during explicit account
handoffs. Its account window mirrors only observed model/thinking controls,
projects visible thinking and tool activity separately, and retains downloads in
an account-scoped manifest. Response ownership is verified before saving a web
thread or delivering its activity, and released download handles cannot overwrite
later saved files. Stopping one response preserves other waiting conversations.

Reported website quota is read through the same signed-in WebKit account using
fixed read-only organization/usage requests. The account cache/footer shows only
reported percentages and resets, rejects stale responses and ambiguous billing
organizations, and keeps model-specific limits out of whole-account exhaustion.
The reference usage extension was inspected, without copying GPL implementation.
See the [Claude Web guide](docs/native/claude-web.md) for controls and limits.

Freebuff uses its official mark in both native and React UI. Computer Use uses
an MCP glyph for export and filled Stop controls. Freebuff snapshot failures now
surface their reported error while preserving partial replies; resume offsets
are scoped to the current project. No live provider inference was exercised.

Validation: 976 core tests, 1,027 native UI tests, three wheel tests, 21 Claude
DOM/usage fixtures, 30 native packaging/script tests, seven Preview setup tests,
16 Preview seed tests and 5,573 web tests passed. TypeScript, strict all-target
Clippy, formatting and whitespace checks passed. Web tests used Node 26 with
`NODE_OPTIONS=--no-experimental-webstorage` so the DOM fixture owns localStorage.

Signed Preview `0.16.0-preview.20261106050000` is installed and opened at
`~/Applications/Monocode Preview.app`, UUID `99F6632E-E16B-33B2-BC8C-FD7E8580CD98`.
Its fresh private setup verified 53 conversations, four provider accounts and
the mobile identity; copied automations and Mono schedules remain paused.
The running process was verified against its own private database. The previous
Preview bundle and all earlier profiles are retained; all 13 main-app file hashes
still match the baseline. Artifact: `../Preview Builds/0.16.0-preview.20261106050000/Monocode Preview.app`.
Evidence: `/tmp/monocode-claude-integration-20261105-200709`. Authenticated live Claude use remains unverified.

## Upstream integration - 2026-11-06

Integrated upstream through `a25b5b89` (native previews 13 and 14), preserving
the existing custom fork work. Review also fixed retiring catalog registrations,
Mono picker toggling, hidden checkpoint errors, app-only split title plates,
and closing the last terminal tab. See the
[integration audit](docs/native/upstream-sync-2026-11-06.md).

Validation: 955 core, 1,002 GPUI, 3 wheel, 1 macOS frame-demand, 5,573 web,
and 8 phone composer tests passed. Native script checks passed (30), as did
Preview setup/seed checks (7/16). Clippy, formatting, whitespace and TypeScript
checks are clean. The optimized signed Preview is built and retained as
`0.16.0-preview.20261105183038`. Finishing its fresh setup copy requires retrying
a macOS-cancelled Keychain read; the installed Preview is preserved pending that
permission. All 13 main-app files remain unchanged. Actual native frames were
inspected in both themes; live provider inference was not exercised.

Documentation reconciled on 4 November 2026 with the current local source,
including existing working-tree changes. The workspace's
[Orca audit](../ORCA-MONOCODE-GAPS.md),
[Empryo audit](../EMPRYO-MONOCODE-GAPS.md) and
[adoption plan](../FEATURE-ADOPTION-PLAN.md) describe remaining feature choices.
This documentation pass adds no application behavior or new runtime/test results;
the verification entries below remain records of their stated revisions.

The six priority features are implemented in the native Rust/GPUI app:

- Search and resume existing harness sessions, preserving their provider/account
  binding and excluding side/helper histories from ordinary chats.
- Keyboard conversation browsing, recall, copy and provider-supported rewind.
- Native provider goals, with a labelled bounded Monocode fallback and explicit pause/resume.
- Model prices, limits, capabilities, sourced benchmarks, local measurements and explicit OMP checks.
- Main/subagent monitoring, expandable reported thinking and editable OMP task phases/blockers.
- Usage history, native-history import, filters, charts, heatmap, custom prices and quota snapshots.

Also implemented:

- Project icons wrap into two visible rows, without paging arrows.
- Independent session duplication, explicit copied-context fallback and earlier-prompt forks.
- Codex cache accounting and rejected-steer fallback to the next queued turn.

See the short [feature guide](docs/native/fork-features.md) for controls and limits.

## Native surface polish and motion audit - 2026-11-05

Browser and Computer Use share the current tab's right-hand split. Closing and
minimizing retain the painted pane through its spring transition, including
rapid reversal; background callouts retain their live session rather than
restarting a browser or control manager. Reduced motion settles immediately.
Browser chrome uses native icon controls and an anchored More popover. Computer
Use uses the bundled Hugeicons computer glyph, a moving tab selection and a
collapsible permission section. Context retains its exit/tab transitions, and
Stashed expands with a spring while retaining normal session placement.

The isolated native app was opened for a rendered-scene audit. Developer-only
`ui-audit` renders the app's own Metal scene, without reading display pixels or
other application windows; normal Preview builds exclude this instrumentation.
Audit evidence: `/tmp/monocode-native-taste-20261105-064304`.

Preview `0.16.0-preview.20261105093358` is signed and installed at
`~/Applications/Monocode Preview.app`, with a fresh verified private setup copy.
Validation: 937 core tests, 967 GPUI tests, 3 wheel tests, Preview seed 16 and
setup 7 tests passed. Clippy, formatting and whitespace checks are clean. The
parallel GPUI run hit existing wall-clock-sensitive tests under CPU contention;
the complete serial suite passed unchanged. All 13 baseline main-app files
remain byte-for-byte unchanged. Previous Preview bundle and profiles retained.

## Final Preview corrections — 2026-11-05

Build `0.16.0-preview.20261104165643` is installed at `~/Applications/Monocode Preview.app`
and opened with a verified fresh private setup copy. Previous Preview bundles
and profiles are retained. Main `/Applications/Monocode.app` is unchanged;
all 13 recorded bundle-file hashes match the baseline.

The follow-up fixes include deferred Browser tools-window creation to avoid a
native reborrow panic; model discovery/help for scoped Browser and Computer Use
CLI/MCP services; Context diagnostics on the circular usage meter; top-right
Browser/Computer Use controls; and application/Search tabs sharing split panes
with conversations and files. Minimum panel widths fit all native controls.
Codex editing reads full paginated native turns and verifies the selected prompt.
OMP restores reported context from active saved branches and resume snapshots.
`/drafting` is an alias for `/draft`.

Active provider limits refresh about every minute, background limits every five
minutes, with unavailable-source backoff and manual refresh. OMP thinking stays
readable outside separate expandable tool groups. Newly automatic titles can
follow substantive later requests using bounded recent context; explicit names
always opt out, and old names without automatic provenance are preserved.

Verification: 924 core tests passed (3 ignored), 955 native UI tests passed
(15 ignored), and 3 wheel tests passed. All-target Clippy with warnings denied,
formatting and whitespace checks are clean. Preview-copy16, setup7 and packaging17
tests passed. Signature, private database integrity, provider/mobile setup,
paused automations/Mono schedules and transport isolation verified. Live
external-provider inference, OS permission prompts, physical FIDO and connected
devices remain environment-dependent manual checks.

Artifact: `../Preview Builds/0.16.0-preview.20261104165643/Monocode Preview.app`.
Evidence: `/tmp/monocode-priorities-2-5-20261104/completion-verification.json`.


## Preview-only Priority 2–5 batch — 2026-11-04

Context diagnostics/memory/cache tools, document editors/viewers, controlled
computer/emulator operations, and the embedded browser/design tools are now
integrated using Monocode's native destinations and file pane. See the
[feature guide](docs/native/priorities-2-5.md) and
[source comparison](docs/native/reference-comparison.md) for controls and limits.
Stashed chats retain their ordinary positions and omit the redundant status row.

This batch packages only Monocode Preview with a fresh private setup copy;
`/Applications/Monocode.app` remains unchanged. Build `0.16.0-preview.20261104114752` is installed at
`~/Applications/Monocode Preview.app` and was reopened with its verified private
profile. Earlier Preview bundle/profile retained. Verification:906 core,940 GPUI,
3 wheel,25 document UI tests passed; Clippy all-targets with warnings denied,
formatting and whitespace checks clean. Private copy verified, including paused
Mono heartbeats/habits and database automations. All13 main-bundle hashes match.

## Further message-edit recovery fixes — 2026-11-04

Edit completion now preserves the original displaced draft, replacement message
and any newer composer text/files independently. A Send rejected after a
confirmed rewind retains the replacement and attachments. Copied-context edits
clear only an unchanged submitted composer; conflicting drafts are saved
separately, with unique message IDs and paused queue entries.

Bare `/plan`, `/operator` and `/orchestrator` edits without attachments are
rejected before history changes. Codex rewind RPCs now have a 45-second default
response deadline, retaining the existing Pi limits and recovery requirement
when a destructive request loses confirmation.

Final-source validation: **865 core** (3 ignored), **925 UI** (15 ignored), three
wheel integration tests and the separately enabled hermetic Codex
chat/edit/resend/fork workflow passed. New regressions cover conflicting drafts,
copied-edit composer updates, rejected Send with files, bare mode commands and
silent provider RPCs. Formatting and whitespace checks passed; Clippy passed
with the same two documented upstream exceptions. Evidence:
`/tmp/monocode-edit-edge-fixes-20261104/`.

Installed `/Applications/Monocode.app` is now
`0.16.0-preview.20261104163410`, UUID `498665AE-0EA8-331F-A59A-08AF4102C77F`.
Strict signature, all 491 release-source hashes and the installed binary's
read-only database check passed. The prior app is retained under
`/Applications/.Monocode-updates/20261104163410/`. Installation retained the
main profile and did not restart the running app. Live external inference and
interactive desktop smoke checks were not run.

## Workspace hover borders, message editing, usage filters and stashed sessions — 2026-11-04

Workspace action controls use hover-only borders matching composer actions.
Message editing prepares an in-place draft and only replaces provider history
or creates a branch upon submission, preserving the original draft on cancel.
Usage dashboard filters provide full multi-dimensional filtering across providers,
models, accounts and projects. Stashed sessions provide a persistent shelf across
projects, retaining stashed chats in their ordinary project rows and order while keeping busy or
unseen completed sessions in Working until viewed.

The independent follow-up audit reproduced an edit safety bug: `/goal`, fork
aliases and Git commands could reach provider rewind before normal Send handled
them as commands. Edit preflight and normal Send now share command recognition,
including the existing precedence for user-defined `/stage` and `/commit`
commands. Local commands preserve the pending edit and require cancellation
before execution. Regression coverage exercises native rewinds, copied-context
branches and the hermetic Codex chat/edit/resend/fork workflow. The new workflow
assertion failed before the correction (`/goal status: Replacing message…`) and
passed afterward without rewinding for any rejected command.

Independent validation: **864 core** (3 ignored), **922 UI** (15 ignored), three
wheel integration tests and the separately enabled hermetic Codex workflow
passed. Formatting and whitespace checks passed. Clippy passed with the two
documented upstream categories allowed (`nonminimal_bool`, `collapsible_match`).
Original evidence: `/tmp/monocode-edit-filters-stash-20261104/`.
Audit and correction evidence: `/tmp/monocode-batch-audit-20261104/`.

The corrected release is installed as the regular `/Applications/Monocode.app`:
`0.16.0-preview.20261104162032`, UUID `393DEF28-B075-3EA1-8327-3B8DB0CE9D9E`.
Strict signature and all 491 captured release-source hashes passed. The
`Monocode Development` profile is retained and its database passed the installed
binary's read-only check. The prior `0.16.0-preview.20261104081549` app is saved
under `/Applications/.Monocode-updates/20261104162032/`. The running app was not
restarted; quit and reopen to load the correction. Live external-provider
inference and interactive desktop smoke checks remain untested in this audit.

## Loading controls and detailed native quotas — 2026-11-04

Model controls show a blank 26px bordered box with the session dot animation
while native capabilities load. Both layouts use it; stale responses cannot
end a newer load. Errors/account removal stop it, and reduced motion holds a
still frame. The animation runs in a separate small view.

The OMP/Pi quota popup now shows account/model/plan when reported, distinct
bucket and window names, tiers/shared pools, original units and actual amounts,
exact local reset/regeneration times, status and provider notes. Other pools
from that same account are visible; only applicable pools drive status-bar
headroom. Shared routing copies are displayed once. Antigravity bucket text is
recovered only from unique exact bucket identities; missing absolute limits
remain explicit. The wider popup clamps to small windows and scrolls.

Validation: **864 core**, **911 UI**, **3 wheel integration** and **16 Bun
native-reader fixtures** passed. Formatting, whitespace and Clippy passed with
the existing upstream exceptions. Native quota endpoints were not queried by
the checks. Evidence: `/tmp/monocode-quota-details-20261104/`.

Installed as the regular `/Applications/Monocode.app` after verification:
`0.16.0-preview.20261104072213`, UUID `7D653723-0C47-38F5-96E6-9DE62A4BBAC4`.
Strict signature and all 489 captured release-source hashes passed. The
`Monocode Development` profile is retained; the previous app is saved under
`/Applications/.Monocode-updates/20261104072213/`. Quit and reopen to load it.

## Native OMP quotas and model-specific controls — 2026-11-04

OMP/Pi footer quotas now use the installed OMP read-only provider usage readers,
including native model-scoping rules, labels, percentages and reset/regeneration
times. The exact auth home, session account affinity, environment and model are
passed from the active chat. Cached results refresh independently of the shared
account cache; generation guards reject responses for an old source/model.
Missing/ambiguous auth and unsupported sources remain explicit. The reader
does not rotate credentials or send inference. The installed source-backed OMP
module was verified to resolve and load; authenticated quota endpoints were
not queried during validation.

Model controls no longer invent a full effort ladder from `reasoning: true`,
assume all OMP models support Fast, or create a separate Thinking toggle from
an effort list. OMP's baked supported efforts and native tier/feature flags
govern the menu. Unknown/unverified models hide their controls; stale settings
are filtered before submission and checked against OMP's live model again.
Native model defaults and explicit alias targets identify controls, never the
first arbitrary catalogue row. Claude's extra synthetic effort choices and
model-name-based effort remapping are removed from the UI path. Explicit
Thinking-off is sent to Claude rather than silently falling back to its config.

Validation: **857 core tests passed** (3 ignored), **907 UI tests passed**
(15 ignored), **3 wheel integration tests passed**, and **10 Bun quota-reader
fixtures passed** (51 assertions). Clippy passed with the two existing upstream
exceptions; formatting and whitespace checks passed. The fixture tests cover
exact account/source selection, read-only credential access, stale replies,
native meter units/reset semantics, and blocked credential/inference mutations.
Evidence: `/tmp/monocode-quota-controls-20261104/`.

The Preview release finished and passed strict signature verification. Its
packaged/raw executable UUIDs match: `1B27FFB9-5958-341E-92C5-0059C2FC81A4`.
The bundle is `dev.usemono.gpui.preview`, using `Monocode Preview` data with
`MONOCODE_PREVIEW_COPY_SETUP=0` for this verification package. The main executable
hash and all 488 captured core/UI/embedded-bridge source hashes remained
unchanged across packaging. The package was not launched or installed as main.

## Online model information — 2026-11-04

Both native model pickers now fetch public model information independently of
the installed harness. models.dev supplies model limits, capabilities, published
API prices and sourced benchmark results. OMP's public registry supplies its
reported intelligence index and provider/model speed estimates. No credentials
or inference requests are needed. Native model IDs, account bindings and usage
billing are unaffected.

Each source has a separate 24-hour timestamp in `model-metadata.json`. Cached
data appears before background refresh; failed sources retain their previous
snapshot, retries back off for five minutes, and the picker footer can force a
refresh. Model details disclose sources, fetch times, benchmark conditions,
reference prices and tier limitations. Exact IDs and explicit catalogue aliases
are matched; metrics from another host are not substituted. OMP's feed does not
document an index version or evaluation method, and its speeds remain labelled
estimates. Account-local measured speed remains separate.

The explicit live smoke successfully fetched both public sources and resolved
Codex, Claude, OMP/Antigravity and Cursor examples without provider requests.
Offline regressions cover source failures, persistent cache, native precedence,
ambiguous/custom IDs, source provenance, OMP compact-format decoding and narrow
layouts in both model pickers. Evidence: `/tmp/monocode-model-online-20261104/`.

Verification for this addition: **846 core tests passed** (3 ignored), **903 UI
tests passed** (15 ignored), and **3 wheel integration tests passed**. The public
catalogue smoke also passed separately against both live sources. Clippy passed
with the two existing upstream lint exceptions; formatting and whitespace checks
passed. A one-character `push` cleanup in provider task notifications fixes the
lint exposed by these checks without changing its output.

The release Preview package completed and passed strict signature verification.
Packaged/raw executable UUIDs match: `0AFA51C7-FED8-3533-8145-A74FB25050F1`.
Its bundle ID is `dev.usemono.gpui.preview`, using `Monocode Preview` data;
`MONOCODE_PREVIEW_COPY_SETUP=0` kept this verification build separate from setup
copying. The main executable hash and all 486 captured core/UI Rust source
hashes remained unchanged across packaging. Source notices are included in the
bundle. The app was not launched or promoted to the main installation.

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
and a fresh private copy of the main setup in a per-build `Monocode Preview
<build>-<timestamp>-<suffix>` profile. Previous Preview chats are retained,
copied schedules are paused, and source profiles remain unchanged. Reopen
Preview after updating to load the new executable and profile. They must not
replace the main app or write into its settings as an incidental build step. Main-app promotion uses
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

### Latest UI and native Goal refinements — 2026-11-04

- Reply receipts show HH:MM, turn time, in, out, cache, hit and tokens/sec with
  spacing instead of dot separators. Hover reveals the full date/time/zone,
  exact counts, cache writes, other tokens and first-token timing. Speed remains
  output divided by the whole turn, including tool waits.
- Footer order is provider, account, limits/context/cache, reload, Usage, Actions,
  separator, Terminal. Usage opens the dashboard directly. Current-session
  token/context details moved to the context circle's hover card.
- Metadata and footer controls use finite hover fades and respect reduced motion.
  Medium and Thinking have bordered boxes; Fork/Agents/Tasks/Tree use 24px buttons.
- Working appears for one running session, including the active session in the
  current project, across sidebar layouts. Its visibility setting still applies.
- Goal uses native OMP RPC, Codex thread Goal RPC and Claude's documented headless
  command. Status reads stay passive; one provider owns continuation. Other
  harnesses and positively unsupported preflight APIs use **Monocode goal
  (fallback)**. Uncertain mutations never trigger a second driver.
- Native Goal restores require explicit control. Claude's detailed status remains
  in its transcript; pause clears its native condition and resume starts that
  condition again. See the feature guide for provider-specific limits.
- Verification: **833 core**, **900 GPUI** and **three wheel** tests passed, plus
  the hermetic Codex edit/resend/fork and isolated-side-question workflows.
  Default runs ignore two core and fifteen GPUI tests; the two hermetic workflows
  exercise two of those GPUI tests separately. Clippy, formatting and whitespace
  checks pass with the existing upstream Clippy exceptions. Native Goal tests
  use isolated protocol/state fixtures; no live Goal request was sent.
- The release Preview was rebuilt and passed strict signature, Preview identity,
  data-directory and executable UUID checks (`BFFE406B-7030-3AD1-8EB1-077B2CB0A3DE`).
  Setup copying was disabled, the main executable remained unchanged, and the
  app was not launched. All 499 Rust sources match the final build snapshot;
  only core formatting changed after the passing tests.

### Latest screenshot corrections — 2026-11-04

- Medium/Thinking settings use boxed corners. Project icons balance across two
  rows, with equal spacing within each row and no arrows.
- Enter/E in browsing prepares a rewind; R recalls. OMP/Pi validate the exact
  retained provider prefix and refuse a wrong-session resume before sending.
- Chat hides repeated task cards. Tasks beside Agents tracks this chat's latest
  structured snapshot while running; new updates preserve unsaved OMP edits.
- Each reply shows available recorded timing/tokens/cache/TTFT and labelled
  end-to-end speed. Fork beside Handoff/Second Opinion keeps the selected
  exchange as a context branch; Tree exposes local parent/child lineage.
- Usage retains native totals separately from output, reads OMP cost objects,
  repairs older receipt identities without double counting, and resumes durable
  file offsets. Reopening shows cached totals before checking stale sources.
- The status bar shows available quota/reset, context and cache information;
  unavailable quota support is distinguished from a connection failure.
- Current-tree verification: **822 core**, **894 GPUI**, **three wheel**,
  **30 native script** and **21 Preview script** checks passed. The hermetic
  Codex chat/edit/resend/fork and isolated-side-question workflows also passed
  separately. Two core and fifteen GPUI checks are ignored by the default runs;
  those two hermetic workflows account for two of the ignored GPUI checks.
  Formatting, whitespace and Clippy pass with the same upstream exceptions below.
- API-equivalent costs use catalog rates and user overrides, with unclassified
  tokens left unpriced when their pricing semantics are unknown. Later queue
  and billion-token display corrections are included in this validated tree.
- The current release Preview was rebuilt and passed strict signature, bundle
  identity, isolated-data-directory and build-UUID checks. Setup copying was
  disabled. The main executable stayed unchanged during this latest packaging
  pass; an earlier main-app update occurred after the previous Preview finished.

### Earlier working-tree integration

- Usage scans show phase, progress and elapsed time; cancellation preserves
  committed receipts and rejects stale scan results.
- Fork controls are visible in the composer and conversation browser. Forking
  after paging uses the complete prompt history; a failed history restore can
  be retried without duplicating its pending fork intent.
- Final checks: **787 core tests**, **859 GPUI tests**, **three wheel tests**,
  **30 native script tests** and **21 Preview-data script tests** passed.
  Two core and twelve GPUI environment/manual checks were excluded. Formatting,
  whitespace and Clippy pass with the documented upstream exceptions below.
- Two parallel Gemini Flash 3.8 reviews checked import cancellation/accounting
  and fork/navigation. The confirmed paging findings have regression tests.
- Plannotator's executable and active OpenCode/Codex/Gemini hooks were removed
  and their absence was verified. User histories and unrelated hooks remain.

The final Preview package is built with `MONOCODE_PREVIEW_COPY_SETUP=0`, so this
verification does not copy main-profile credentials or launch/install the app.
Release artifact: `crates/monocode-gpui/target/release/Monocode Preview.app`.
Its strict code-signature verification passed; bundle identity is
`dev.usemono.gpui.preview`, data directory is `Monocode Preview`, and the
packaged executable matches the release build UUID. The installed main-app
binary's SHA-256 stayed unchanged during packaging.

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

## Final Preview installed — 2026-11-05

Build `0.16.0-preview.20261105071429` is installed and opened at
`~/Applications/Monocode Preview.app` with its verified private setup copy.
The prior Preview bundle/profile are retained. Main `/Applications/Monocode.app`
remains unchanged (all 13 recorded bundle hashes match).

This build includes native OMP cache-warming controls and reported evidence,
selected-window desktop demonstration recording, isolated Chromium Manifest V3
extensions, session-scoped task-board discovery for other providers, safer
message-edit recovery and checked toolbar bounds. It also retains the previous
Priority 2–5 batch and its follow-up fixes. See
[the feature guide](docs/native/priorities-2-5.md) for operating requirements.

Validation: 937 core, 967 native UI and 3 wheel tests passed; Clippy all targets
with warnings denied, formatting and whitespace checks clean. Preview copying,
private-profile integrity, paused schedules, codesign and running profile verified.
The artifact and full report are in
`../Preview Builds/0.16.0-preview.20261105071429/`.
