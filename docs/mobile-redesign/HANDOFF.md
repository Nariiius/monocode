# Mobile redesign: full implementation spec for the implementing agent

Audience: DeepSeek (or any agent) implementing the whole redesign with no
further input from the author. Token use is not a constraint. Prefer reading
more source over guessing. This file is self-contained; PLAN.md holds the
product decisions (D1 to D5) and acceptance criteria, FORMAT-SUPPORT.md the file
format inventory, and `drafts/*.svg` the screen drafts.

Everything under "Verified" below was read in the source on the day this was
written. Anything marked **VERIFY** was not read to the end; check it before
building on it. Paths are relative to the repo root `monocode/` (the git root,
inside the workspace folder `Monocode Improvements/`).

## 0. Read this before touching anything

### 0.1 Safety rules for this machine

- `/Applications/Monocode.app` is the user's main installation and the process
that may be running this session. Never overwrite, quit, or relaunch it. Never
delete or modify `~/Library/Application Support/Monocode Development/` or any
`com.monocode.desktop` data (see `AGENTS.md` in the repo root).
- Local desktop builds are "Monocode Preview" and reuse an existing data
directory. Do not create fresh profiles. For manual end-to-end checks use
`npm run native:dev` (separate development database) and pair the simulator
to that instance, not to the user's main profile.
- No `git reset --hard`, `git clean`, force pushes, or deleting files you did
not create. Commit only if the user asked; otherwise leave changes in the
working tree and report them.
- Never print or log credentials, pairing identities, or push tokens.
- If you cannot run the simulator, a paired desktop, or Xcode, say so and mark
that validation "not done". Do not claim it passed.

### 0.2 Repository layout (verified)


| Area                                              | Path                                                                                                                                                                                                                                                                                                                   |
| ------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Expo app (own `package.json`, SDK 57)             | `mobile/`                                                                                                                                                                                                                                                                                                              |
| App routes (Expo Router)                          | `mobile/src/app/`                                                                                                                                                                                                                                                                                                      |
| Features                                          | `mobile/src/features/{workspace,sessions,files,connection,models,changes,settings,...}`                                                                                                                                                                                                                                |
| Shared UI                                         | `mobile/src/ui/`                                                                                                                                                                                                                                                                                                       |
| Tests (Vitest + happy-dom)                        | `mobile/tests/*.test.ts(x)` and `tests/mobile/*.test.ts` (cross-tree protocol tests)                                                                                                                                                                                                                                   |
| iOS native module (Swift)                         | `mobile/modules/monocode-link/ios/` (transcript view, link)                                                                                                                                                                                                                                                            |
| Android native module                             | `mobile/modules/monocode-link/android/`                                                                                                                                                                                                                                                                                |
| Mobile link crate (QUIC transport, FFI)           | `crates/mobile-link/` (member of the root Cargo workspace)                                                                                                                                                                                                                                                             |
| Desktop host: protocol, pairing, method allowlist | `crates/monocode-core/src/mobile/{host,router,catalog,watch,notify}.rs`                                                                                                                                                                                                                                                |
| Desktop app side handlers                         | `crates/monocode-gpui/src/shell/mobile_host.rs` (2781 lines)                                                                                                                                                                                                                                                           |
| Desktop mobile helpers                            | `crates/monocode-gpui/src/mobile/{project,transcript,catalog}.rs`                                                                                                                                                                                                                                                      |
| Per-conversation mobile entry points              | `crates/monocode-gpui/src/conversation/mobile.rs`                                                                                                                                                                                                                                                                      |
| Desktop feature code you must reuse               | `crates/monocode-gpui/src/conversation/{edit_last_turn,session_fork,follow_up,background_tasks,omp_tasks,goal,response_menu}.rs`, `crates/monocode-gpui/src/{composer_completion,usage_dashboard,limits_dashboard}.rs`, `crates/monocode-core/src/{composer,follow_up,usage_history,usage_import,usage,tool/tasks}.rs` |


**Cargo workspaces are split.** The root `Cargo.toml` has members
`src-tauri` and `crates/mobile-link` and *excludes* `crates/monocode-core` and
`crates/monocode-gpui`. Those two form their own workspace via
`crates/monocode-gpui/Cargo.toml`. Therefore `cargo test -p monocode-core` from
the repo root fails. Always pass `--manifest-path crates/monocode-gpui/Cargo.toml`.

### 0.3 Commands (verified from `package.json` and `mobile/AGENTS.md`)

Mobile (run in `mobile/`):

```sh
npx tsc --noEmit
npx expo lint
npx vitest run                     # includes ../tests/mobile/**; needs root `npm install` too
npx vitest run tests/ProjectScreen.test.tsx   # one file
npx expo install <pkg>             # the only way to add a dependency
npx expo-doctor
npm run native:ios                 # rebuilds the Rust link library + xcframework (after Rust link/Swift changes)
```

Desktop (run in the repo root):

```sh
cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-core --profile native-dev -- mobile
cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-gpui --profile native-dev -- --test-threads=1 <filter>
cargo fmt --manifest-path crates/monocode-gpui/Cargo.toml --all --check
cargo clippy --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-core -p monocode-gpui --all-targets --profile native-dev -- -D warnings
npm run native:check               # full desktop gate; slow
```

The gpui crate compiles slowly. Run long builds in the background with
`nohup ... > /tmp/log.txt 2>&1 &` and poll the log. `cargo clippy` is run with
`-D warnings`; the repo is strict, so fix warnings rather than allowing them.

### 0.4 Expo rule

`mobile/AGENTS.md` says the agent's memory of Expo APIs is unreliable. Before
using any Expo, Expo Router, or React Native API you have not seen used in this
repo, fetch the SDK 57 docs: `https://docs.expo.dev/versions/v57.0.0/` and
`https://docs.expo.dev/llms.txt`. In particular check `expo-file-system` (the new
`File`/`Directory`/`Paths` API), `expo-audio`, `expo-video`, and `@expo/ui`.
Never hand-edit `mobile/ios/` or `mobile/android/` (generated). Native behavior
goes through `app.json`/config plugins or the `monocode-link` module.

## 1. Verified architecture facts

### 1.1 Transport and request handling

- Protocol constants in `crates/mobile-link/src/lib.rs`: `VERSION = 1`,
`PORT = 38416`, `REQUEST_LIMIT = 32 MiB`, `RESPONSE_LIMIT = 8 MiB`.
A version mismatch returns "Update MonoCode on both devices". **Do not bump
VERSION.** Add capabilities instead (section 2.1).
- The phone calls `request(pairing, method, params, id)` in
`mobile/src/features/connection/nativeLink.ts`, which calls the native
`execute` function with `{operation:"exchange", request:{version:1,id,method,params}}`.
Demo mode short-circuits to `demoRequest` in
`mobile/src/features/connection/demo/workspace.ts`.
- `crates/monocode-core/src/mobile/host.rs`:
  - `APP_METHODS` (line \~21) is the allowlist. A method not in it returns
  "Unsupported mobile operation". The host answers `device.*`,
  `workspace.list`, `sessions.list` itself; everything else goes to the app.
  - Reply wait is `REPLY_WAIT = 25 s`, max 16 pending requests, max 4 watches
  per device. Past 25 s the phone sees "Desktop did not answer".
  - Command ID is `request["id"]` (1 to 128 chars), scoped to the device as
  `"{device.id}:{id}"` and handed to the app as `Request.command_id`.
  - `workspace.list` returns the catalog plus `addresses`. This is where
  capabilities will be added (section 2.1).
- `crates/monocode-gpui/src/shell/mobile_host.rs`:
  - `handle_mobile_request` (line \~720) routes by method:
  `conversation.read|older`, `models.list`, `accounts.usage`, `mono.*`,
  `project.fileHighlight`, `project.gitAction` get dedicated handlers;
  any other `project.*` goes to `mobile_project` (background executor,
  root-checked); **everything else falls through to `mobile_command`**.
  - `mobile_command` implements idempotency: a `Receipt` map keyed by
  `command_id` (max 1000). Same ID plus same method/params replays the stored
  result; same ID with different input errors "Command ID was already used with
  different input"; a call still running replies "Desktop is still working on
  this; try again"; a *failed* command removes its receipt so a retry can run.
  It then dispatches `session.start` and `conversation.send` to async
  handlers and the rest to `mobile_session_command`.
  - **Consequence:** pure reads must be routed *before* the `_ =>` arm
  (like `accounts.usage`), or they will be stored as receipts and replayed
  stale. Mutations belong in `mobile_session_command` (or an async handler)
  so they are deduplicated.
  - Long work pattern: `mobile_git_action` keeps a job map, replies
  `{"pending":true}` after 20 s (`GIT_ACTION_WAIT`) and the phone asks again with
  the same ID. Use this pattern for anything that can exceed \~20 s (edit,
  fork).
  - Targets: `mobile_target(id)` resolves the phone's conversation ID to
  `Target::Session(i64)` or `Target::Mono(..)`. `mono:` conversations do not
  get edit, fork, queue, tasks (return a clear "not available in a Mono" error).
  - Session IDs on the phone are persisted IDs (`mobile_session_id(i64)`), not
  the in-memory `i64`.
- The mobile watch (`conversation.watch`) streams frames that contain only:
`turns` (changed turns, with IDs of every turn in order), `busy`, `older`,
`question`, `usageLimit` (`crates/monocode-core/src/mobile/watch.rs`,
`Baseline`). **Queue, tasks, and background state are not in frames.** On iOS the
native Swift transcript owns the watch and reports to JS only through
`onStatus` (`NativeTranscriptStatus` in `WorkspaceProvider.tsx`). Adding fields
to frames means changing Rust `watch.rs`, the Swift `TranscriptSession.swift`
parser, the JS fallback `watchUpdates.ts`, and rebuilding the native library.
This spec avoids that with a separate read (`session.activity`, section 7.1).

### 1.2 Turn and message identity (important, easy to get wrong)

- A phone turn ID is `t{rowIndex}`; a user message item ID is `r{rowIndex}`
(`crates/monocode-gpui/src/mobile/transcript.rs`, `turn_ids`, `user_items`).
`rowIndex` is the index into the loaded `Snapshot.rows`, which is a window of
history, not the whole conversation (`snapshot.history` is a store cursor for
older pages; the desktop distinguishes window-relative and displayed indices,
see comments in `begin_edit_last_turn`).
- After an edit that rewinds history, the same ID can name different content.
After older pages load, indices from the phone's point of view stay the same
but the desktop's displayed index shifts.
- **Rule:** every history-changing mutation must carry an expected-state guard
that the desktop re-validates against live state: `userIndex` (the count of
user messages before the target, computed over complete history), a hash of the
target message text, and the total user message count. Mismatch returns error
code `conflict` and the phone refreshes. Never mutate "whatever `r12` is now".
- The desktop's own `edit`/`fork` guards compare store snapshots with
`matches_source(&rows)`; reuse those.

### 1.3 Desktop behaviors that mobile must match (verified)

**Sending while busy.** `Conversation::mobile_submit`
(`crates/monocode-gpui/src/conversation/mobile.rs:102`) currently:
if the desktop composer has text/attachments, or the session is busy/stopping/
preparing a worktree/editing/switching provider, or an unpaused queue exists,
it calls `enqueue_follow_up(prompt, None, cx)` and pumps; otherwise it puts the
text into the composer input and calls `send`. Problems to fix in slice 6:

1. It always passes `mode = None`, so `/plan`, `/operator`, `/orchestrator`
 typed on the phone while busy are queued as literal text. The desktop's own
 `send_follow_up` (`conversation.rs:965`) calls `consume_mode_command` first.
2. It cannot express the user's explicit Steer or Queue choice. The desktop
 chooses via `steers_follow_up(invert, cx)`
 (`conversation/follow_up.rs:110`): preference `follow_up == "steer"`
 (`crate::settings::Preferences`), flipped by `invert` (Cmd+Enter), and forced
 to steer when only background tasks remain, **and** only if
 `Kind::can_steer()` (`crates/monocode-core/src/provider/follow_up.rs`: Codex,
 Claude, Cursor, Pi, Omp, Hermes, OpenCode). Never in a room, and a message with
 a mode (`message.can_steer()` requires `mode.is_none() && room_actor.is_none()`)
 cannot steer.
3. The desktop already computes the label shown on its send button:
 `follow_up_action(alternate, cx) -> Option<("Steer"|"Queue", icon)>`
 (`conversation.rs` after `sends_as_follow_up`). Expose the same result to the
 phone instead of re-deriving it.

**Queue state** (`crates/monocode-core/src/follow_up.rs`,
`conversation/follow_up.rs`): `State {revision, messages, paused, user_paused, draft}`. `Message {id, text, sent_at, prepared_prompt, room_actor, attachments, mode, at, error, steer}`. IDs look like `composer-{session}-{ms}-{seq}`.
`revision` increments on every `save_follow_ups`; `follow_ups.persisted` trails it
until the SQLite write finishes, and `pump_follow_ups` does nothing while
`persisted < revision`. Operations that exist on desktop:
`reorder_queued(id, before)` (`State::move_before`, refuses in-flight or `sent_at`
messages), `send_queued_next(id)` (stops the current turn, then sends this one
as the next turn; used by providers that cannot steer such as Kiro),
`pause_queue`, `resume_queue` (sends "Continue from where you left off." unless the
pause was user-initiated), `edit_queued` + `finish_queue_edit` (calls
`Message::replace_text(text, prepared)` where `prepared = self.completion.read(cx).prepare_prompt(&text)`; rejects empty text with no
attachments), delete (find the delete handler inside `message_queue` rendering,
lines \~630-730). Failure handling is in `fail_follow_up` (a Codex "no active
turn" error converts a steer into a queued message and unpauses; any other error
sets `error`, pauses the queue, and clears continuations). Mono chats never pump
(`settings.mono.is_some()`).

**Edit** (`conversation/edit_last_turn.rs`): two phases.
`begin_edit_last_turn(turn, window, cx)` guards with `can_prepare_edit` (history
ready; not busy, stopping, fork pending, editing, mono, worktree removed, remote,
goal active, no background tasks, no pending provider switch, no account switch,
no attaching, no orchestration, no approval, no question, no controls, empty
queue, no queue draft, no queue edit, queue persisted, not composing). It then
prepares either `Prepared::Native(EditSnapshot)` (provider rewind;
`has_native_rewind()` = `provider::supports_rewind(kind) && !text_only && provider_id is set`) or `Prepared::Copied(SessionForkSnapshot)` (copied-context
branch; **needs complete history loaded**, else "Load all older history before
editing with copied context"). It **puts the original prompt into the desktop
composer input and attachments** and sets `editing_last_turn.prepared`. The
user edits and presses Send; `submit_edited` (called first inside `send_follow_up`)
re-checks, then either does `provider::rewind_last_turn` + `finish_edit_last_turn`
(history truncated, same session) or `submit_copied_edit` (creates a child
session via `finish_session_fork(Portable)` and persists the message into the
child's queue, emitting `ForkCreated`). A provider error that "allows copied edit"
falls back to the copied path; `provider_may_have_changed` marks
`mark_edit_recovery_required` and blocks further edits until recovered. Status
text on desktop: native: "Editing message — sending replaces this message and
later turns"; copied: "Editing message — sending continues in a new branch with
copied context". Reuse this wording.

**Fork** (`conversation/session_fork.rs`): `can_duplicate` (settled local
session, no goal, no pending work, empty queue, no background tasks, no
approvals/questions, history ready, `has_messages`, not mono/remote/removed
worktree). `duplicate_session(boundary)`, `duplicate_session_as_context()`
(portable), `fork_after_response(turn)` (portable `AfterUser{user_index}`;
requires `history_complete()`). Whole-conversation fork is *native*
(`provider::fork_session`) when `provider_id` exists and
`provider::supports_session_fork(kind)`, else portable (copied context). It emits
`ForkCreated {source, session, draft, attachments, portable, groups}`. In
`Shell::render` (`shell.rs:8739`) the event is consumed: inserts the group, calls
`self.add(session)`, **`self.open(id, window, cx)`** (opens a tab on the desktop,
stealing focus), and `install_fork_draft`. A phone-triggered fork must not
steal desktop focus (section 6.3).

**Completion** (`composer_completion.rs`): a stateful UI entity (`Completion`)
bound to an `Input`. Choices are built in the private `rank()` from:
built-in commands (draft, orchestrator, operator, plan, btw, compact, goal,
retry, add-to-folder, mcp, stage, commit, visualize; `btw` hidden for Fx,
Hermes, Antigravity; `stage`/`commit` hidden if a user command of the same name
exists), provider native commands (`provider::discover_commands`, only Pi/Omp),
skills (`monocode_core::skills::list_skills(cwd, disabled_paths)`, minus reserved
names `plan compact retry goal mcp operator orchestrator add-to-folder draft btw mono monocode`), files and folders (`files::list_project_files_sync_cancellable`,
`composer::rank_files(files, query, 60)`, folders synthesized with trailing `/`),
sessions (`@session/{id}`, up to 12, `composer::score`), notes
(`@note/{slug}`, up to 8), and MCP servers (`@mcp/...`, via `/mcp`).
Token parsing is `composer::token_at(text, cursor)` with **byte offsets**.
`prepare_prompt(text)` expands short `@name` labels back to relative paths,
applies provider-native prompt rewriting, notes, session context, and MCP context.
Remote projects (`cwd` starting `remote://`) get no completion and no preparation.
Sending a message from the phone already runs `prepare_prompt` because both the
direct path and the queued path go through `message()`/`launch_prompt`.

**Local commands typed on the phone already work when idle**, because
`mobile_submit` puts the text in the input and calls `send`, which runs
`handle_local_command` (`/compact`, `/retry`, `/goal`, `/stage`, `/commit`,
`/visualize`, `/btw`, `/draft`, `/add-to-folder`) and mode commands. So "Retry
last turn" does not need a new backend method on mobile; it can send `/retry`
when eligible (**VERIFY** `handle_local_command` and `retry_failed_submission`).

**Tasks.** The agent's plan/checklist is the latest completed tool call whose
`call.panel()` is `Panel::Tasks(TaskList)` in the transcript
(`crates/monocode-core/src/tool/tasks.rs`: `TaskList {items, explanation, phases, current_phase, current_task}`, `Task {id?, text, status, blocker?, details?, notes, phase?}`, `TaskStatus` = `pending, in_progress, completed, cancelled, abandoned, blocked`, serialized snake\_case). The mobile transcript already flattens it to a
markdown list in `task_list()` (`mobile/transcript.rs:478`). Editing exists only
for Omp (`omp_tasks.rs`: `PhaseEditor`, `save_omp_tasks`, `provider::omp_todos`),
requires a settled local session, and rewrites provider state. **Mobile v1 is
read-only for the plan.** Background work is `Conversation.background.tasks: Vec<BackgroundTask {id, description, agent, command?, started_at}>`
(`provider.rs:157`), live only (not stored), cleared on stop. There is **no
per-task cancel** on desktop; stopping the session clears them. Mobile must not
invent per-task cancel.

**Usage.** Ledger: `monocode_core::usage_history::Ledger::open(path)` where
`path = store.discovery_data_dir().join("usage-history.sqlite")`
(`shell/app_views.rs:650`). Queries: `query_api_dashboard(&filter, &rates)` with
`rates = monocode_core::catalog::cached_api_rates()` returns `UsageDashboard {report: UsageReport{summary, models, providers, accounts, projects}, days: Vec<DailyUsage{date, weekday, summary}>, trend_limited, first_receipt_ms, last_receipt_ms}`; `filter_options()` gives distinct providers/accounts/models/
projects; `query(&filter).recorded_cost_usd` gives provider-reported cost;
`list_price_overrides()`. `UsageFilter {provider, account_id, model, session_id, project, since_ms, until_ms, period}`, `UsagePeriod {Today, Last7Days, Last30Days, AllTime}`. Costs on the desktop dashboard are **API-equivalent estimates**
("API estimates only · subscription bills separate", `usage_dashboard.rs:1226`).
Freshness: `usage_import::cached_report(path) -> Option<ImportReport {completed_at_ms, ...}>`; a headless import exists as
`usage_import::refresh(ledger_path, sources, cancel)` (blocking, uses an
accounting lock; the desktop view re-scans if the last report is older than
30 s, `source_refresh_due`). Limits: the desktop `LimitsDashboardView::rows(cx)`
builds `LimitRow {kind, account, snapshot, fetching, error, identity, local}` for
every `Kind` and account from `crate::accounts::get(cx)` (the account center);
quotas come from `usage::Snapshot {windows, updated_at, reset_credits, extra_usage_balance, identity, window_details, native}`; the accounts center
`status(kind,id)` yields tone/label/detail. Probing is supported for Codex,
Claude, ClaudeWeb, Cursor, OpenCode, Devin, Freebuff, Kiro; others show local
ledger usage only (`probe_supported`). Existing phone method `accounts.usage`
(`mobile_usage`, `mobile_host.rs:2140`) supports only `provider` `claude` or
`codex`, and **drops any window that is not 300, 10080 or 43200 minutes**. It is
used by the model picker (`mobile/src/features/models/useAccountUsage.ts`); leave it
unchanged.
**Serialization pitfall:** the ledger structs derive `Serialize` with default
snake\_case field names and no `rename_all`. The phone speaks camelCase. Build the
JSON by hand (or add a mapping function) and test the keys.

**Files.** `mobile/project.rs`: `resolve_root(cwd, worktree)` validates the
worktree against `git::worktrees`; `inside_root(root, relative)` canonicalizes and
requires `starts_with(root)` (symlinks that escape are refused); `file()` reads at
most `MOBILE_FILE_BYTES = 1 MiB` of UTF-8 text (refusing NUL bytes and non-UTF-8,
and files over `scm::MAX_TEXT_FILE_BYTES`) and optionally highlights. There is no
binary route today. `monocode_core::files::document::read_document(path)` returns
`Document::{Text, Image{bytes,format,width,height,original_size}, Video{size,...}, Unsupported(String)}` with generic limits `MAX_TEXT_BYTES = 2 MiB`,
`MAX_LINE_BYTES = 16 KiB`, `MAX_PREVIEW_BYTES = 32 MiB`; read lines 86 to 260 to
learn its classification and limits before writing the mobile endpoint.
Because `RESPONSE_LIMIT` is 8 MiB per reply, binary content must be chunked.

### 1.4 Mobile UI facts (verified)

- `ProjectScreen` (`mobile/src/features/workspace/ProjectScreen.tsx`, 642
lines) renders both a project home (`sessionId` undefined) and an open session
(`sessionId` set; pushed as route
`mobile/src/app/project/[projectId]/session/[sessionId].tsx`). The header shows
`ProjectSwitch` (iOS native `Stack.Toolbar`; Android `headerTitle`/`headerLeft`/
`headerRight`). The right header button is Settings (`settingsButton`, both
platforms); sessions have `SessionToolbar` with `onSettings` (leave it).
- `projectHeader.tsx`: `PROJECT_VIEWS = ["chat", "sessions"]`; segments "New"
(icon `compose`) and "Sessions" (icon `list`). A comment says Changes and Files
views are hidden but kept.
- `ProjectPages.tsx`: `useProjectPages(key, active)`; pages are laid out
`row-reverse` (sessions on the right). The composer lives in
`SessionScreen`'s `composer` slot and slides off with `dockStyle={pages.slide}`
when swiping to the sessions page. `SessionsPage` and `FilesView` each render a
`FileSearchBar` absolutely positioned at `bottom: dockBottom` (the place the
composer rests) and pad their lists with `bottom = dockBottom + SEARCH_BAR + 16`.
`SEARCH_BAR = 50`. **On the new home the composer and search bar must both be
visible**, so the search bar must sit above the composer, whose height varies
(`composerGrowth` in `useSessionLayout`).
- `SessionsPage` already has search (`useSessionPages`), filters
(`SessionFilterMenu`, `filterSessions`, `NO_FILTER`), worktree narrowing,
swipe-to-rename/delete (`useSessionActions`), and long-press actions.
- The empty home today is `ProjectEmptySession` -&gt; `EmptySession` (background art,
mascot) with `LiveSessions` (working sessions) as an accessory.
- `openAfterStarting` (`useOpenSessionAfterStarting`) decides whether sending the
first prompt pushes the session. Keep it.
- Drawer footer has the Settings `CircleButton` (`WorkspaceDrawer.tsx:228`);
`/settings` is a modal route. Keep both.
- `mobile/src/app/_layout.tsx` declares `Stack.Screen`s (`file`, `document`, `diff`,
`project/...`, `session`, `projects`, `settings`, `models`, `changes`, ...).
New full-screen routes (usage) go here with `screens.modal`.
- Icons are a closed map in `mobile/src/ui/Icon.tsx`. Available and useful:
`folder`, `explorer`, `metrics` (chart), `list`, `compose`, `settings`, `edit`,
`copy`, `trash`, `refresh`, `branch`, `check`, `close`, `more`. Add new icons by
deep import as the file does.
- `WorkspaceProvider.tsx` exposes `useWorkspace()` (including `sendMessage`,
`startSession`, `stop`, `command`, `mutate` via `useConnection`) and
`useConversation(id)` (`busy`, `error`, `question`, `usageLimit`). `mutate`
keeps the same command ID for a repeat of an identical `[method, params]` after
a failure, so a retry after a lost reply is deduplicated by the desktop. It
deletes the ID after success, so two identical consecutive successes are two
commands. Use `mutate` for every state-changing call.
`sendMessage` adds a local `pending:` echo turn (never use its ID as a desktop
cursor).
- `Composer.tsx` (884 lines): props `onSend(text, attachments)`, `busy`, `onStop`.
Trailing button: **Send** when there is something to send; **Stop** when busy
and empty; **Dictate** otherwise. No slash or mention UI exists.
- The native iOS transcript (`NativeTranscript.tsx`, Swift `NativeTranscriptView`)
emits actions through `onAction`. A long press calls Swift `select(text)`
(`NativeTranscriptView.swift:1032`): for a **Mono chat** (`style.agent` non-empty)
it emits `{"type":"message","text","role","id"}` which JS shows in
`MessageActionsSheet`; for a **normal session** it directly opens a text
selection sheet. `HeldMessage.id` is the transcript row ID. The appearance JSON
is parsed field by field in `setAppearance` (`NativeTranscriptView.swift:236`);
new fields must be added there. JS passes appearance in `NativeTranscript.tsx`.
- Tests: Vitest with happy-dom, React rendered with `react-dom/client` inside
`act`, heavy `vi.mock` of native modules (see `tests/ProjectScreen.test.tsx`
header for the mock set: `react-native`, `expo-router`, Reanimated, haptics,
`@/ui/*`). Follow that style. Demo transport tests: `tests/demoWorkspace.test.ts`.
Cross-tree protocol tests: `tests/mobile/watchFrames.test.ts`.

## 2. Cross-cutting design

### 2.1 Capability negotiation (no VERSION bump)

- Add a constant `APP_CAPABILITIES: &[&str]` in `host.rs` next to `APP_METHODS`,
and set `catalog["capabilities"] = json!(APP_CAPABILITIES)` in the
`workspace.list` arm of `handle` (it already sets `catalog["addresses"]`). Names:
`usage.v1`, `limits.v1`, `files.preview.v1`, `composer.completions.v1`,
`session.actions.v1`, `session.queue.v1`, `session.activity.v1`.
Only list a capability once its methods are in `APP_METHODS` and dispatched.
- Mobile: parse `capabilities?: string[]` into the workspace catalog state
(`WorkspaceProvider`, wherever `workspace.list` is handled) and expose
`useCapability(name): boolean`. Absent array means an older desktop: every new
capability is false. Also map the literal error "Unsupported mobile operation" to
an "unavailable" state, so a capability list that lies cannot crash a screen.
- Per-session eligibility (edit, fork, retry, steer, queue editing) is **not** a
global capability. It is returned by the desktop per conversation (sections 6, 7)
and always includes a human `reason` when false. The phone shows the reason; it
never guesses from the provider name.
- Demo transport (`demoRequest`) must advertise all capabilities and answer the
new methods with fixtures, and `tests/demoWorkspace.test.ts` must cover them.

### 2.2 Error shape

Existing errors are plain strings (`Err(String)`), surfaced as `Error.message` by
`nativeCall`. Do not change the transport. Add a stable machine-readable prefix
for the cases the phone must branch on, using `"<code>: <message>"`, for example
`conflict: Conversation changed; refresh and try again`,
`unavailable: This provider cannot steer a running turn`, `busy: ...`,
`too_large: ...`. Mobile helper `errorCode(error): string | undefined` parses the
prefix; unknown strings have no code. Keep messages readable because they are
shown as-is when the code is not handled.

### 2.3 Idempotency, conflicts, retries

- State changes go through `mutate` (stable command ID) and reach
`mobile_session_command` (receipt dedupe). Include `expected` guards (section
1.2) and, for queue operations, `expectedRevision`.
- A conflict never retries automatically. The phone refetches, then tells the
user what changed ("The queue changed on your desktop"), leaving the user's
text in place.
- Long operations: reply within 20 s or return `{ "pending": true, "jobId": ... }`
and let the phone re-issue the same request (same command ID) every 1 to 2 s,
up to 90 s, then show "Still working on your desktop". Reuse the git-job map
pattern; do not hold a request past `REPLY_WAIT`.
- Any new handler that spawns work must not block the UI thread: use
`cx.background_executor().spawn` (see `mobile_project`) and reply from
`cx.spawn`.

### 2.4 Pagination and size limits

Every list response (completions, search, activity) is capped server-side and
says so (`truncated: true`). Replies must stay far below 8 MiB; assert in tests.

### 2.5 Offline and reconnect

Use the existing `useOffline`/`ConnectionNotice` pattern. Disable mutating
controls while offline (see `Composer` `offline` handling) and keep drafts.
After reconnect, refetch queue/activity before enabling queue mutations.

## 3. Slice 1: navigation shell (demo fixtures first, then real data)

Goal (D1): New is the sessions home. Session list in the body, search/filter
above the pinned composer, tap a session or send the first prompt opens a full
screen conversation, Back restores query, filters, scroll position and draft.
The second tab becomes Files (Explorer). The Sessions tab disappears.
Header: Settings button becomes Usage (placeholder until slice 2).

Files to change:

- `mobile/src/features/workspace/projectHeader.tsx`: `PROJECT_VIEWS = ["chat", "files"]`; segments `New` (`compose`) and `Files` (`folder`). Keep the type
`ProjectView` exported; fix all users (`grep -rn "\"sessions\"" mobile/src`).
- `ProjectPages.tsx`: the second page slot becomes `files`. Keep the
`row-reverse` layout trick and its comment (iOS finds the first scroll view for
header blur); the list is on the *chat* page now, so the **list's scroll view must
be the first scroll view under the header** on that page: put the list page
first in the view tree, and verify header blur on the simulator.
- `ProjectScreen.tsx`:
  - chat page content: `SessionsHome` (new component) = the sessions list from
  `SessionsPage` plus the existing empty state when the project has no sessions
  (`EmptySession` with `LiveSessions`). Do not duplicate list logic: extract the
  list (the `FlatList`, row memoization, `useSessionPages`, `useSessionActions`,
  `useArrivals`) from `SessionsPage.tsx` into a component with props
  `{projectId, active, worktree, onOpen, query, filter, bottomInset}` and let both
  the home and (if still needed) tests use it. Keep `SessionsPage` exported only if
  something else imports it; otherwise delete after the move (check
  `grep -rn SessionsPage mobile`).
  - **Search and filter above the composer.** Add an optional `offset` (or
  `bottomOffset`) prop to `FileSearchBar` so it can sit at
  `bottom: dockBottom + composerHeight + 8`. Source the composer height from the
  layout context (`useSessionLayout`/`SessionScreen` measures `composerBottom`
  and `composerGrowth`; **VERIFY** which value is the composer's top edge and
  whether it updates as the composer grows and the keyboard moves). The search bar
  must move with the keyboard (it already uses `keyboardOffset`).
  - list bottom padding = composer height + search bar + gaps, so the last row is
  never covered; keep the `GradualBlur` under the bar.
  - Search and filter state lives in `ProjectScreen` (or a ref-backed store keyed
  by `project.id`) so it survives pushing a session and Back. Today
  `SessionsPage` owns `query`/`filter` in `useState`, which is lost on unmount;
  the home page stays mounted under the pushed route, but confirm with a test.
  - Draft: `Composer` is keyed by `sessionId ?? project.id` and holds its draft in
  component state (pitfall 19). It must stay mounted across New/Files and across
  pushed routes; do not move it into a page that unmounts. Add a test.
  - Files page: `FilesView projectId worktreePath active={pages.view === "files"}`
  (props verified). On Files the composer slides off via `dockStyle` exactly as it
  did for Sessions, and `FilesView`'s own `FileSearchBar` takes the composer's
  resting place (unchanged behavior).
  - Header right button: replace `settingsButton`/`openSettings` with a `usageButton`
  using icon `metrics`, label "Usage", route `/usage` (slice 2). Until slice 2
  lands, point it at a placeholder route that renders "Usage" so the slice is
  testable. The session toolbar keeps `onSettings`. Settings stays reachable in
  the drawer footer (verified).
  - Selecting a session: `openSession(id)` already pushes the full-screen route and
  `markStartedHere`/`rememberSession` are called; keep.
- Android: `ProjectScreen` has parallel Android header code (`headerRight`,
`headerLeft`); update both. `tests/AndroidHeader.test.tsx` and
`AndroidSegmentedSwitch.test.tsx` cover pieces; update them.
- Accessibility: switch segment labels "New" and "Files"; Usage button has
`accessibilityLabel="Usage"`.

Demo/data: `demoCatalog.sessions` already feeds `sessions.list`; ensure the demo
project has enough sessions to scroll and filter.

Tests to add or update (mirror `tests/ProjectScreen.test.tsx`):

- header shows New and Files, and a Usage button (not Settings) on the project
page; the session screen still shows its toolbar;
- the home renders the session list and the composer together; search above the
composer; typing a query filters; clearing restores;
- selecting a session calls `router.push` to the session route;
- sending the first prompt starts a session and opens it when `openAfterStarting`
is true, and stays when false;
- query/filter/draft survive a push and back (re-render with the same project);
- switching to Files and back keeps the draft;
- Android header parity;
- `tests/routing.test.ts` and `tests/demoWorkspace.test.ts` stay green.

Done when: PLAN.md "Sessions home" and "Keyboard" acceptance hold on the iOS
simulator, `tsc`, `lint`, `vitest run` pass. Visual check against
`drafts/01-sessions-home.svg`.

Pitfalls:

- The pager math (`useScenePager`, `PROJECT_VIEWS.indexOf(view)`) assumes the
array order is the visual order. Do not reorder without testing the swipe.
- The first scroll view under the header gets the blur on iOS. Moving the list
to the chat page can break header blur or the large-title collapse.
- Do not run `npm run ios` for this slice unless the Swift module changed; use
`npm start` and the existing dev build.

## 4. Slice 2: Usage and limits

Goal (PLAN outcome 3): a Usage screen replacing the project-header Settings
action, covering the desktop usage dashboard and provider limits.

### 4.1 Desktop protocol

Add methods (in `APP_METHODS`, capabilities `usage.v1` and `limits.v1`), routed in
`handle_mobile_request` **before** the `_ =>` arm (they are reads):

`usage.report` params:

```json
{ "period": "today|7d|30d|all", "since": 0, "until": 0,
  "projectId": "...", "provider": "claude", "accountId": "...", "model": "..." }
```

All filters optional; `since`/`until` (ms) override `period` and are validated by
`UsageFilter::validate()` (return its error text). Map `projectId` to the
ledger's project key: `UsageFilter.project` is a string equal to what the ledger
stored; the desktop dashboard passes `self.workspace.project` (the project cwd).
Map the phone's `projectId` with `mobile_project_path` to that same cwd string.
**VERIFY** by reading `build_filter` in `usage_dashboard.rs` and a ledger test
that filters by project; compare path normalization (`files::path_key`).
Run the work on the background executor: `Ledger::open(path)`, `query_api_dashboard`
with `cached_api_rates()`, `filter_options()`, `query(&filter).recorded_cost_usd`,
`usage_import::cached_report(path)`. Response (camelCase, written by hand):

```json
{ "generatedAt": 0, "period": "7d", "filter": {...echo},
  "summary": { "receipts": 0, "durationMs": 0, "inputTokens": 0, "outputTokens": 0,
    "cacheReadTokens": 0, "cacheWriteTokens": 0, "otherTokens": 0, "totalTokens": 0,
    "estimatedCostUsd": null, "recordedCostUsd": null, "unknownPricingCount": 0,
    "knownPricingCount": 0, "cacheHitRatio": null },
  "days": [ { "date": "2026-01-01", "weekday": 0, "summary": { ... } } ],
  "trendLimited": false, "firstReceiptMs": null, "lastReceiptMs": null,
  "providers": [...], "accounts": [...], "models": [...], "projects": [...],
  "options": { "providers": [], "accounts": [], "models": [], "projects": [] },
  "cost": { "kind": "api-equivalent-estimate", "note": "API estimates only; subscription bills are separate." },
  "freshness": { "importedAt": null, "scanning": false } }
```

Keep field meanings identical to the desktop (`UsageSummary` docs in
`usage_history.rs`). `options.projects` contains cwd strings; return display names
and phone project IDs where the project is known to the catalog, and mark unknown
ones as `{label, projectId: null}` (do not leak paths the phone has no project
for beyond the cwd string the desktop already shows). Cap `days` at 366
(`MAX_TREND_DAYS`) and `models`/`projects` at 200 rows with `truncated`.
Errors: ledger missing or locked returns `unavailable: Usage history is not ready yet` (never an empty zero report; PLAN: "errors never appear as zero use").
Freshness: return `importedAt = completed_at_ms` of the cached report. v1 does
not trigger a scan from the phone ("desktop-owned refresh"). If product wants a
phone-triggered refresh later, `usage_import::refresh(path, &sources, &cancel)` is
the headless entry; it takes the accounting lock and can be slow, so it would use the
job pattern of 2.3. **Do not add it in v1.**

`limits.list` params `{ "refresh": false }` returns every provider/account row as
`LimitsDashboardView::rows` does. Do **not** duplicate that logic: extract the row
building from the view's `rows(&self, cx)` (limits\_dashboard.rs:298) into a
`pub(crate) fn limit_rows(center: Option<&AccountCenter>, local: &[ProviderUsage]) -> Vec<LimitRow>`
used by both the view and the mobile handler (keeping desktop tests green:
`limits_dashboard` tests use `preview_rows`). The mobile handler loads local usage
with `query_providers(&UsageFilter::new().period(Last7Days))` as `load_local`
does. Response per row:

```json
{ "provider": "codex", "providerLabel": "Codex", "accountId": "...", "accountLabel": "...",
  "tone": "ready|low|exhausted|checking|unavailable|unsupported",
  "statusLabel": "Ready", "detail": null, "fetching": false, "error": null,
  "updatedAt": 0, "identity": { "email": null, "plan": null },
  "meters": [ { "id": "", "label": "", "windowLabel": "", "unit": "", "used": null, "limit": null,
    "remaining": null, "usedPercent": null, "resetsAt": null, "resetLabel": "", "shared": false, "tier": null } ],
  "local": { "tokens": 0, "requests": 0, "costUsd": null, "periodDays": 7 } }
```

Meters: use `QuotaMeter`/`Snapshot::windows` + `window_details`, keeping every
window (do not copy `mobile_usage`'s 5h/weekly/monthly filter). Honor the
`show_remaining_usage` preference as `mobile_usage` does (return both `usedPercent`
and `remainingPercent`, and a `showRemaining` flag). Only return identity fields
the desktop dashboard also shows; **never return tokens or secrets**. `refresh: true` calls `center.refresh(key, true, cx)` for each supported row and waits at most
5 s (like `mobile_usage`'s 50x200 ms loop), then answers with whatever is
available and `fetching: true` for rows still probing. A provider with no quota
(`!probe_supported`) returns `tone: "unsupported"` with `local` usage only.
Rust tests (gpui, `#[gpui::test]`): rows exist for every `Kind`; unsupported
provider has no meters; an `error` row is not rendered as zero; camelCase keys
exactly; JSON size bound with 366 days and 200 models.

### 4.2 Mobile

- New route `mobile/src/app/usage.tsx` presented as `screens.modal` in
`_layout.tsx` (like `settings`), and `mobile/src/features/usage/` with
`UsageScreen.tsx` (two segments: Usage, Limits), `useUsageReport.ts`,
`useLimits.ts`, `UsageFilters.tsx`, `TrendChart.tsx`, `LimitCard.tsx`.
- Params: `projectId` optional (opened from a project; default scope = that
project with a visible "All projects" toggle; the desktop defaults to the active
project).
- Filters: period (Today, 7d, 30d, All), project, provider, account, model, driven
by `options` from the response. Custom date range is out of scope for v1 unless
trivial (the desktop has a custom range; note it in "Open gaps").
- Chart: `react-native-svg` bars for `days` (tokens or cost toggle, as the desktop
`TrendMetric`). No new chart dependency. Zero-filled days render as empty bars.
- Labels: costs show "Est." and an info line "API estimates. Subscription bills are
separate." Show `Reported` cost separately when `recordedCostUsd` exists. Show
freshness ("Updated 3 min ago" from `importedAt`; "Not scanned yet" if null).
- Loading: skeleton using existing `DitherLoading`/`Shimmer`; Error: message plus
Retry; Empty: "No usage recorded for this filter."
- Limits: cards per provider/account with meters (progress bars colored by tone),
reset text, pull-to-refresh calling `limits.list {refresh:true}`; unsupported
providers show local usage and "No quota available for this provider".
- Header: usage button added in slice 1 now routes here. Android parity.
- Do not change `useAccountUsage` or the model picker.

Tests: hooks with fake `command`; `UsageScreen` renders totals/filter chips/error
state (never "0 tokens" on error); `LimitCard` tone mapping and "reset due"; demo
fixtures for `usage.report`, `limits.list`, `workspace.list` capabilities; absence
of the capability shows "Update Monocode on your desktop to see usage."

Done when: the numbers match the desktop's Usage and Limits views for the same
filter on a real paired desktop (compare 3 filters), tests and lint pass.

Pitfalls: u64 sums beyond 2^53 are unrealistic but format with the shared token
formatter (`context::format_tokens` equivalent on mobile; write one util and test
rounding); local-day boundaries use the **desktop's** timezone (`Local`), so show
`date` strings from the response rather than recomputing from timestamps.

## 5. Slice 3: Explorer previews (desktop parity, no Office formats)

Scope is exactly FORMAT-SUPPORT.md: text/code, Markdown, images, SVG, PDF, CSV/TSV,
notebooks (read-only, never executed), HTML (scripts never run), Mermaid, audio,
video. No editing. No DOCX/XLSX/PPTX. TIFF is not a direct preview.

### 5.1 Desktop protocol (capability `files.preview.v1`)

Keep `project.files`, `project.search`, `project.file` unchanged.

`project.preview` params `{projectId, worktreePath?, path}` returns metadata
without content:

```json
{ "path": "assets/logo.png", "name": "logo.png", "size": 12345, "modifiedAt": 0,
  "etag": "12345-1736000000000", "kind": "text|markdown|image|svg|pdf|csv|tsv|notebook|html|mermaid|audio|video|binary",
  "mime": "image/png", "supported": true, "reason": null,
  "width": null, "height": null, "chunkBytes": 3145728, "maxPreviewBytes": 33554432 }
```

Classification mirrors the desktop (`files/document.rs` `read_document`,
`is_video_path`, and the handler mapping in
`crates/monocode-gpui/src/file_editor/studio.rs`; **VERIFY** exact extension sets
there and keep FORMAT-SUPPORT.md in sync). `supported:false` carries a human
`reason` ("File is larger than the 32 MiB preview limit", "Binary file").
Resolve the path with `inside_root` and refuse non-files.

`project.fileChunk` params `{projectId, worktreePath?, path, offset, length, etag}`
returns `{ offset, length, total, etag, data }` where `data` is base64 of the
bytes. Rules:

- `length` is clamped to `chunkBytes` (3 MiB raw, about 4.1 MB base64, comfortably
under `RESPONSE_LIMIT`); assert the encoded reply is under 6 MiB in a test.
- Re-run `inside_root` on **every** chunk (a symlink may change between chunks)
and compare `etag` (size plus mtime ms). Mismatch returns `conflict: File changed while previewing`.
- Reject `offset > total`; return fewer bytes at the end.
- Read with `File::open` + `seek` + bounded `read`, on the background executor,
never `fs::read` the whole file.
- Enforce `MAX_PREVIEW_BYTES` (32 MiB) for non-video, and the same cap for video in
v1 (the desktop's remote video path also downloads within the host preview limit).
Larger files are `supported:false` with an explicit reason and (for video) the
filename and size, no partial play.
- Never transmit `.git` internals (`project.files` already hides `.git`; also
refuse `path` components equal to `.git`).

Mermaid: render on the desktop and return SVG text so the phone needs no engine.
`project.preview` for `mermaid` includes `rendered: { "svg": "..." }` produced
with the same `mermaid-rs-renderer` the desktop uses (**VERIFY** the call site in
`crates/monocode-gpui/src`: grep `mermaid_rs_renderer`). Cap SVG size; on failure
return `supported:true, rendered:null, reason:"Diagram could not be rendered"` and
the phone shows source. Markdown with Mermaid fences: out of scope for v1 (note in
Open gaps) unless the existing `Markdown.tsx` already handles fences via
`MarkdownFence.test.tsx`; do not regress it.

Add both methods to `APP_METHODS`, dispatch them in `mobile_project`'s `match`
(they take `projectId` like the others), add Rust tests in
`mobile/project.rs` or its test module: traversal (`../x`), absolute path,
symlink escaping root, `.git`, directory instead of file, offset past end, etag
change, size cap, every extension category's `kind`.

### 5.2 Mobile

- `mobile/src/features/files/fileKind.ts`: `fileKind(path): FileKind` from the
extension tables (single source on mobile; unit-test every extension from
FORMAT-SUPPORT.md). Unknown extension =&gt; ask `project.preview` (content may be
text without a recognized extension).
- Keep the existing fast path: text/Markdown still call `project.file`
(highlighting, `highlightJob`) with no extra roundtrip.
- `useFilePreview(projectId, path, worktreePath)`: calls `project.preview`; for
binary kinds downloads chunks sequentially into the app cache directory via
`expo-file-system` (SDK 57 API; read the docs), reports progress, supports
cancel (AbortController-style flag checked between chunks; cancel on unmount,
route change and connection loss), verifies final length equals `total`, deletes
the cache file on unmount and on failure, and caps concurrent downloads at 1.
Reuse nothing that can write outside the cache dir.
- Previewers (one file each under `mobile/src/features/files/preview/`):
  - Image: React Native `Image` from the cached file URI; large images are
  downscaled by the OS; show dimensions from metadata. GIF animates natively on
  iOS; WebP/AVIF/BMP/ICO depend on the platform decoder: show a clear
  "Preview isn't supported on this device" with filename and size on failure
  (use `onError`).
  - SVG: `SvgXml` from `react-native-svg` (already installed); a toggle to source
  text (reuse `CodeView`). Scripts/external references are not executed by RN SVG.
  - PDF: iOS: `react-native-webview` loading the local file URI (WKWebView renders
  PDFs); Android: unsupported fallback in v1 ("Open on desktop"). This adds a
  dependency; install with `npx expo install react-native-webview`, then a dev
  build (`npm run native:ios`) is required. **VERIFY** Expo SDK 57 guidance on
  WebView and `allowingReadAccessToURL` for local files.
  - CSV/TSV: parse in JS (small RFC 4180 parser with quoted fields and CRLF; cap
  at 2,000 rows and 200 columns with a "Showing first N rows" footer); virtualized
  table; first row as header toggle.
  - Notebook (.ipynb): `JSON.parse`; render cells in order: Markdown cells via the
  existing `Markdown` component, code cells via `CodeView` with the notebook
  language, outputs: `stream`/`text/plain` as text, `image/png` base64 as image,
  `text/html` and everything else as "Output not shown". **Never execute
  anything.** Cap rendered output per cell (e.g. 20k chars).
  - HTML: `react-native-webview` with `source={{html}}`, `javaScriptEnabled={false}`,
  `originWhitelist={["about:blank"]}` and a request filter that blocks all
  navigation and network (`onShouldStartLoadWithRequest => false` after first
  load). Relative assets are not resolved in v1 (document; the desktop uses
  asset-root rules). Source toggle.
  - Mermaid: render `rendered.svg` with `SvgXml`; source toggle.
  - Audio: `expo-audio` (already a dependency) with the cached file; play/pause,
  scrubber, duration; codec failures show the unsupported state.
  - Video: add `expo-video` (`npx expo install expo-video`; native, needs dev
  build); play the cached file; show size and the explicit codec fallback when
  the player reports an error. iOS decodes MP4/MOV/M4V natively; WebM/OGV/MKV/AVI
  often fail: that is the "platform and codec" caveat in FORMAT-SUPPORT.md.
  - Unsupported/binary/too large: a consistent `UnsupportedPreview` view with name,
  size, kind, reason; never a blank screen.
- `FileScreen` becomes a switch over `fileKind` while keeping the existing header
controls (`HeaderButtons`, wrap toggle) for text kinds and a preview/source toggle
for Markdown/SVG/HTML/Mermaid/CSV. Do not change `CodeView`.
- Sharing/Open-in: not in scope.

Fixtures (demo mode and tests): add one tiny sample per category to the demo
`project.preview`/`project.fileChunk` handlers: PNG (a 1x1 base64), SVG string,
CSV and TSV strings, a minimal `.ipynb` (one markdown, one code cell with a text
output), `.mmd` (with a pre-rendered SVG), an HTML string, a minimal valid PDF
(hand-written; verify it opens in WKWebView on the simulator), a generated WAV
(44-byte header plus silence generated in TS), and a small MP4 (generate with
`ffmpeg` if installed, otherwise mark the video fixture "not available" and test the
player with a mocked component; say so in the report).

Tests: `fileKind` table; chunk downloader (cancel, etag conflict, short read,
total mismatch, cleanup) with a fake `command`; CSV parser (quotes, newlines,
BOM, ragged rows, cap); notebook renderer (never calls anything executable;
unknown output types); HTML view has JS disabled and blocks navigation (assert the
props); every category renders its fixture; unsupported and too-large states.

Pitfalls: base64 inflation (3 MiB raw per chunk, never 8 MiB); decoding base64 in
JS for 32 MiB is slow and memory heavy: write each chunk to the file stream as it
arrives instead of concatenating strings; WebView local file access differs on
iOS and Android; `expo-file-system`'s API changed in recent SDKs; AVIF on iOS
requires iOS 16+; do not claim parity on formats you could not render on a device.

## 6. Slice 4 and 5: message actions (edit, retry, fork) and slash/mentions

Order inside this phase: 6.1 completions (slice 4), then 6.2 to 6.4 (slice 5).

### 6.1 Slash commands and file mentions (capability `composer.completions.v1`)

Desktop: do not copy the UI entity. Extract the **ranking** into a pure function
usable without a window. In `composer_completion.rs` the `rank()` body (lines \~690
to 1010) builds `Choice` values from `self.*` fields. Create
`crates/monocode-gpui/src/composer_completion/catalog.rs` (or a sibling module)
with:

```rust
pub(crate) struct CompletionSources { /* provider, skills, native_commands, notes, sessions, files, mcp, flags */ }
pub(crate) enum CompletionKind { Command, Skill, File, Folder, Session, Note, Mcp }
pub(crate) struct CompletionItem { kind, label, detail, insertion, mode: Option<&'static str> }
pub(crate) fn complete(token: &Token, sources: &CompletionSources, limit: usize) -> Vec<CompletionItem>
```

and make `Completion::rank` call it (keep the desktop behavior and its tests
identical; run `-- composer_completion`). Then add method `composer.completions`:

params `{ conversationId? | projectId, worktreePath?, text, cursor, limit? }`
where **`cursor` is a UTF-16 offset** (JavaScript) that the host converts to the
byte offset `composer::token_at` expects (and converts the result back). Return:

```json
{ "token": { "trigger": "/" | "@", "query": "pl", "start": 0, "end": 3 },
  "items": [ { "kind": "command", "label": "Plan mode", "detail": "Review a plan before building",
               "insertion": "/plan ", "mode": "plan" } ],
  "revision": "<hash of sources>", "truncated": false }
```

`start`/`end` are UTF-16 code unit offsets so the phone can splice. If there is no
token at the cursor, return `{token:null, items:[]}`. Sources:

- Built-ins: same list and visibility rules as `rank()` (btw hidden for Fx, Hermes,
Antigravity; stage/commit hidden when a user command of that name exists; omit
`add-to-folder` and `mcp` on the phone in v1 because they open desktop pickers:
record in Open gaps). Reserved skill names filtered as on desktop.
- Skills: `monocode_core::skills::list_skills(cwd, Some(disabled_skill_paths))`
(read `Preferences.disabled_skill_paths`).
- Native commands for Pi/Omp: `provider::discover_commands` can start a provider
process and is slow; cache per `(provider, cwd)` for 60 s and return what is
cached without blocking (`loading: true` otherwise).
- Files: reuse `project.search`'s ranking path (`files::list_project_files`,
`composer::rank_files`) for the **selected worktree root** (`resolve_root`). Remote
projects (`remote://`) return no items.
- Sessions and notes (`@session/…`, `@note/…`) are included when the query matches,
with the same caps as desktop (12 and 8). They read the store; use
`locked(&self.store)` off the UI thread.
- Mentions insert the **short label** only if unique (`short_mentions` rule), else
the relative path; sending already expands short labels because
`prepare_prompt` calls `expand_mentions`. The phone does not expand anything.
**VERIFY** that `mobile_submit`'s direct path calls `prepare_prompt` (it goes
through `launch_prompt`; confirm by reading it) and add a Rust test sending
`@Composer.tsx` through `mobile_submit` and asserting the prepared prompt contains
the relative path.
- Debounce and staleness: the phone sends `text` and `cursor`; the response echoes
`revision`; the phone ignores responses whose request is no longer the latest.
When a chosen file no longer exists at send time, the desktop prepares the text
as typed (it cannot expand) and the phone must not claim it was attached.
Rust tests: UTF-16 conversion with emoji and CJK before the token; no token in a
URL, email, or path (matches `composer::token_at` rules, which are already
unit-tested); hidden commands per provider; reserved skills hidden; caps; JSON
size.

Mobile:

- `mobile/src/features/sessions/completions/`: `useCompletions(conversationId or projectId, text, cursor)` (150 ms debounce, abort stale), `CompletionList.tsx`
rendered above the composer inside the same glass container; rows show icon by
`kind`, label, detail; keyboard-safe (the list height is capped to what remains
above the keyboard; test on a narrow iPhone, 375 pt).
- `Composer.tsx` must report selection changes: `TextInput` `onSelectionChange`
gives `{start,end}` in UTF-16 units. Insert by replacing `[token.start, token.end)`
with `insertion`, then place the caret after it. Hide the list on blur, when
`items` is empty, and when the user keeps typing past the token.
- Draft stability: acceptance says "typing keeps a stable draft". Never replace the
text from async results except through an explicit user pick; do not reset the
`TextInput` value on re-render.
- For `mode` items (`/plan`), the insertion is `/plan`  and the desktop's
`consume_mode_command` handles it when sent; on the phone show a small mode chip
only if trivial; otherwise leave the text.
- Disabled while offline or on a Mono conversation (`mono:` ID): no list.
Tests: debounce and stale-drop, insertion splice with emoji before the token,
caret position, list hidden with no token, keyboard layout cap, offline.

### 6.2 Message actions: scope for release 1

Release 1 actions (all gated per message by the desktop):


| Action            | Where                   | Behavior                                                                                             |
| ----------------- | ----------------------- | ---------------------------------------------------------------------------------------------------- |
| Copy              | any message             | existing                                                                                             |
| Select text       | any message             | existing                                                                                             |
| Edit              | user messages           | desktop edit semantics: native rewind if supported, else copied-context branch                       |
| Fork from here    | assistant replies       | `fork_after_response` semantics: new session containing history through that reply; source preserved |
| Fork conversation | session toolbar menu    | whole-conversation fork (native when the provider supports it, else copied context)                  |
| Retry last turn   | last turn when eligible | sends `/retry` through the normal send path (VERIFY)                                                 |


Not in release 1: delete message, per-message rewind-only, reactions (Mono only
today), share, pin, branch tree navigation. Record these as non-goals.

### 6.3 Desktop protocol (capability `session.actions.v1`)

`session.actions` (read; params `{conversationId}`; route before the `_` arm) returns
per-conversation and per-message eligibility, computed from the **live** view:

```json
{ "revision": "<hash: userCount + last row index + provider_id + settled flag>",
  "userCount": 4,
  "fork": { "allowed": true, "reason": null, "native": true },
  "retry": { "allowed": false, "reason": "..." },
  "edit": { "allowed": true, "reason": null, "mode": "rewind"|"copy",
            "effect": "Replaces this message and 3 later turns." },
  "messages": [ { "messageId": "r12", "role": "user", "userIndex": 2, "hash": "9f2c...",
                  "edit": { "allowed": true, "mode": "rewind", "laterTurns": 3, "reason": null },
                  "fork": { "allowed": false, "reason": "..." } } ] }
```

Compute with `can_prepare_edit(cx)`, `can_duplicate(cx)`, `has_native_rewind()`,
`history_complete()` (copy/fork-from-here need complete history; when incomplete,
`allowed:false, reason:"Older history is still loading on your desktop"` and kick
off the desktop's own history load if it has such a function; **VERIFY** whether
`TranscriptView` can load all older pages headless, else leave it as unavailable).
`messageId`/`userIndex`/`hash` follow rule 1.2. Return only the last N=50 messages
to bound size, with `messagesTruncated`. A Mono or remote or saved-but-unloaded
session returns `allowed:false` with the specific reason; for a saved session not
loaded, call `ensure_session` + `load` and return `loading:true` so the phone
retries once.

`session.edit` (mutation; params
`{conversationId, messageId, userIndex, hash, userCount, text, attachments?}`).
Validation order: target resolves; `userIndex`/`hash`/`userCount` match live
history (else `conflict`); `can_prepare_edit`; the **desktop composer is empty with
no attachments** (else `busy: Your desktop composer has an unsent message. Finish or clear it first.`); text non-empty. Then:

1. Option A (required v1 approach, smallest blast radius): mirror
 `begin_edit_last_turn` by factoring its background `work` closure into
 `fn prepare_edit_work(&mut self, turn, cx) -> (Task<Result<Prepared,String>>, bool /*native*/)`
 used by both the desktop path and a new `mobile_edit(...)` that, when the task
 completes and the guards still hold, sets the composer input to the new text and
 attachments and calls `submit_edited(cx)` itself (the same function Send runs),
 so every desktop check, the provider rewind, the recovery bookkeeping and the
 copied fallback are reused unchanged. The composer is borrowed for the duration
 (milliseconds to a few seconds); on any failure call `cancel_edit_last_turn(cx)`
 and restore (it already restores `original_draft`). Add a guard so a desktop user
 typing during the borrow aborts the mobile edit with `busy`.
2. Option B (only if time permits and all existing edit tests stay green): refactor
 `submit_edited` to take an explicit `(prompt, attachments)` instead of reading the
 composer. Do not start with B.
Reply: `{ "sessionId": "<same id>", "result": "rewound" }` for a native rewind,
or `{ "sessionId": "<child id>", "result": "branched", "sourceSessionId": "<id>" }`
for the copied path. The copied path creates a child session (`ForkCreated`), see
the fork plumbing below; the reply is sent only after the child exists. The phone
navigates to the child on `branched`.
`session.edit` can exceed 20 s (provider RPC): use the job pattern.

`session.fork` (mutation; params `{conversationId, from: "conversation" | {messageId, userIndex, hash, userCount}}`): uses `duplicate_session` /
`duplicate_session_as_context` / `fork_after_response`. These are fire-and-forget on
the desktop and report via `ForkCreated`. **Plumbing to add:**

- `Mobile` struct gets `forks: HashMap<i64 /*source session*/, PendingFork>` where
`PendingFork` holds the `Request` and the `finish` closure (as `mobile_send` does).
- In `shell.rs:1624` (the `ForkCreated` subscription) and wherever the event is
consumed, check `this.mobile.forks.remove(&event.source)` and reply
`{ "sessionId": this.mobile_session_id(event.session.id), "sourceSessionId": ..., "portable": event.portable }`. If the fork fails (status string "Could not
fork: ..."), reply with `Err`. Add a timeout (30 s) so a lost event does not leave
a pending request.
- **Do not steal desktop focus.** In `Shell::render` the consumer calls
`self.open(id, window, cx)`. Mark mobile-originated forks (`fork_of` or a
`mobile_forks: HashSet<i64>`) and skip `open` for them (still `add` it to the
sidebar). Guard with a gpui test.
- Persisted session ID for the child must be available immediately
(`mobile_session_id`). Also call `publish_mobile_catalog` so the child appears in
`sessions.list` before the phone opens it.
`session.retry`: `retry` eligibility = `has_native_rewind()` and the last turn is
the user's most recent prompt, session idle. Implement by sending the existing local
command path (`/retry`) through `mobile_submit`; if `handle_local_command` requires a
composer-borrow, treat it like edit. **VERIFY** and keep it out of v1 if it cannot be
done safely (list in Open gaps).

All three: reject `Target::Mono` (`unavailable: Not available in a Mono's chat`);
route mutations through `mobile_session_command` (receipts).
Rust tests (gpui): eligibility matrix against each `can_*` reason; hash/userIndex
conflict; composer-busy refusal; edit native rewind and copied fallback produce the
documented replies (existing tests in `edit_last_turn.rs` show how to build a
`Conversation` with rows; copy their setup); fork reply carries the child ID and
no desktop tab opens for mobile forks; duplicate command ID replays the same reply
and creates exactly one child.

### 6.4 Mobile UI

- JS transcript (`Transcript.tsx`/`TranscriptTurn.tsx`) and native iOS transcript
both need the action entry point. The native view only emits `message` actions
for Mono chats today. Add an appearance flag `messageActions: true` (JS sends it
for normal sessions that have `session.actions.v1`), parse it in
`setAppearance` (`input["messageActions"] as? Bool`), store it in the style, and in
`select(text)` emit the same `message` action when the flag is set (keep opening
the text-selection sheet as the sheet's "Select Text" action and for older JS).
Also include in the action `kind` (`user`/`agent`) and the row `id`. This is a
Swift change: run `npm run native:ios`, check on the simulator, and keep
`nativeTranscriptVersion` unchanged unless you break the JS contract; **add a new
constant** `messageActionsVersion` to `MonocodeLinkModule.swift` and gate the JS on
it so older native builds keep the current behavior.
- The action's `id` is the row ID (`r12`); JS maps it to `messageId` for
`session.actions`. Never rely on the text alone.
- Extend `MessageActionsSheet` (currently Mono-only: Reply, Mark unread, Copy,
Select text, reactions) with a session variant: rows Edit, Fork from here, Retry
(when allowed), Copy, Select Text; disabled rows show the desktop's `reason` as
secondary text. Keep `presentationDetents` sized to the content.
- Edit flow: an Edit screen/sheet with the original text prefilled in a multiline
input (reuse composer styling), a banner with `effect` text before sending
("Replaces this message and N later turns" or "Continues in a new branch with
copied context; the original conversation is kept"), Cancel and Send. Send calls
`mutate("session.edit", ...)`. Show progress, then navigate (`branched` pushes the
child session). On `conflict`, close the sheet and refresh actions with a notice.
Attachments of the original message: not editable in v1; state "Attachments from
the original message are kept" **only if the desktop keeps them** (the native
`EditSnapshot.attachments` and `Copied.attachments` exist); otherwise omit the
claim.
- Fork flow: confirm sheet ("Fork from here? A new session is created; this one
stays as it is"), then navigate to the child.
- Session toolbar: add "Fork conversation" to the existing menu in
`SessionToolbar.tsx`.
- Hide all of this for Monos, for desktops without `session.actions.v1`, and while
the session is busy (the desktop returns `allowed:false` with a reason; show it).
Tests: sheet rows by role and eligibility; edit flow states (preview text,
conflict, success rewound, success branched); fork navigation; native flag gating;
demo fixtures; keep `MessageActionsSheet` Mono behavior intact (`ProjectScreen.test`
mocks it).

## 7. Slice 6 and 7: Queue/Steer and session activity (Plan, Background, Queue)

### 7.1 One read for all three: `session.activity` (capability `session.activity.v1`)

Because watch frames do not carry this state and the iOS transcript is native,
add one read the phone polls:

params `{conversationId, since?: "<revision>"}`; reply `{"unchanged": true, "revision": "..."}` when `since` matches, else:

```json
{ "revision": "<hash of the three parts>",
  "busy": true,
  "plan": { "available": true, "editable": false, "updatedAtTurn": "t7",
            "explanation": "", "currentPhase": null, "currentTask": null,
            "items": [ { "id": null, "text": "Write tests", "status": "in_progress",
                         "blocker": null, "details": null, "phase": null } ],
            "phases": [ { "name": "Setup", "tasks": [ ... ] } ],
            "counts": { "done": 1, "total": 4 } },
  "background": { "available": true, "tasks": [ { "id": "...", "description": "...",
                  "agent": false, "command": "npm run dev", "startedAt": 0 } ],
                  "cancelNote": "Stopping the session stops all background work." },
  "queue": { "available": true, "revision": 12, "paused": false, "userPaused": false,
             "sendingId": null,
             "next": { "label": "Steer", "canSteer": true, "alternate": "Queue" },
             "preference": "steer",
             "items": [ { "id": "composer-12-...", "text": "...", "attachments": 0,
                          "mode": null, "steer": true, "sentAt": null, "error": null,
                          "canEdit": true, "canRemove": true, "canReorder": true } ] } }
```

Each part has `available:false, reason` when not applicable (Mono, remote, saved
unloaded session). Sources:

- `plan`: scan the conversation's rows from the end for the latest completed tool
row where `ToolCall::panel()` is `Panel::Tasks(list)` (the logic in
`omp_tasks.rs::sync_tasks_from_history`, but over `&[Row]`, so a saved snapshot
works via `with_live_snapshot` and `saved_snapshot`). Statuses serialize as the
desktop's snake\_case. `editable` is always false in v1 (Omp editing exists but is
provider-specific, requires a settled local session and rewrites provider state;
list as Open gap).
- `background`: `conversation.background.tasks` (live sessions only; saved sessions
return `available:false, reason:"Only running sessions have background work"`).
- `queue`: `follow_ups.state` plus `follow_up_action(alternate, cx)` for `next` and
`alternate`, `preference` from `Preferences.follow_up`, and `canSteer` from
`Kind::can_steer()` and `!settings.mono`/room checks. Per-item `canEdit` is false
when `sending == id` or `sent_at.is_some()` or it is being edited on the desktop
(`follow_ups.edit.id`); `canReorder` follows `State::move_before` rules.
`revision` is a stable hash of the serialized `busy`, `plan`, `background` and
`queue` parts, computed after serialization with fixed key order (use FNV-1a as
`question_request_id` does in `conversation/mobile.rs`, and keep it below 2^53).
Do not include the response's own `generatedAt` or any elapsed-time field in the
hash. The phone sends `since` on every poll so unchanged replies are tiny.
**Mobile polling:** `useSessionActivity(conversationId)` polls every 1.5 s while the
session screen is focused and (`busy` or queue non-empty or the Activity sheet is
open); every 5 s otherwise only while the sheet is open; none when unfocused or
offline. Also refetch immediately after any queue/steer mutation and on every
`busy` flip from the watch status.

### 7.2 Queue/Steer protocol (capability `session.queue.v1`)

Extend `conversation.send` (existing; async `mobile_send`) with
`delivery: "auto" | "steer" | "queue"` (default `auto`, preserving today's behavior
for older phones). Add `clientDraftId?` only if needed for idempotency; the command
ID already provides it. Behavior in a new
`mobile_submit(prompt, attachments, delivery, cx) -> Result<SendOutcome, String>`:

- Parse mode commands exactly as the desktop does (`consume_mode_command`) so
`/plan`, `/operator`, `/orchestrator` become a mode on the queued message; reuse the
function, do not reimplement.
- Not busy and queue empty: start a turn as today. Outcome `started`.
- Busy (or stopping, preparing a worktree, switching provider, queue pending):
compute `wantSteer` from `delivery`:
  - `auto`: `steers_follow_up(false)`.
  - `steer`: if `!Kind::can_steer()` or message has a mode or a room: **reject**
  with `unavailable: <Provider> can't steer a running turn. Queue it instead.`
  **before** enqueuing, so the phone can offer Queue. Else steer: `invert = !steers_follow_up(false)`.
  - `queue`: `invert = steers_follow_up(false)` (so it queues even if the
  preference is steer).
  Call `enqueue_follow_up_inverted(prompt, mode, invert, cx)` (not
  `enqueue_follow_up`) so `requested` is set for an explicit steer. Preserve the
  desktop's behaviors afterward: pending-provider-switch stop, `continuations`
  after Stop, `clear_submitted_mode` for modes, and `pump_follow_ups` when idle.
  The composer-has-draft case (`composer_busy`) must still queue instead of
  clobbering the desktop composer (existing behavior; keep and test).
- Return `{ "sessionId", "outcome": "started" | "steered" | "queued", "queueId": "<message id>"|null, "queueRevision": n }`. `steered` means *requested*; the
provider may still refuse (Codex "no active turn" converts it to queued per
`fail_follow_up`; the phone learns from `session.activity`).
Queue management (all mutations, in `mobile_session_command`):
`session.queue.remove {conversationId, id, expectedRevision}`,
`session.queue.edit {id, text, expectedRevision}` (use `Message::replace_text` with
`completion.prepare_prompt`, reject empty text without attachments, refuse
sending/sent), `session.queue.reorder {id, beforeId|null, expectedRevision}`
(`State::move_before`), `session.queue.pause`, `session.queue.resume`,
`session.queue.sendNext {id}` (only offered when the provider cannot steer or the
user wants to interrupt; it stops the running turn, so the phone confirms first:
"Stop the current turn and send this next?"). Each validates
`expectedRevision == follow_ups.state.revision` and `follow_ups.persisted == revision`; a mismatch returns `Err("conflict: ...")` and the phone re-reads
`session.activity` (errors stay plain strings, so the fresh state is not embedded
in the error). Implement thin `mobile_*` wrappers in `follow_up.rs` that perform the same
state mutation as the private desktop methods (extract the shared body into a
`fn` taking no `Window`; `edit_queued`/`finish_queue_edit` need a `Window` and an
`Input`, so write a window-free version for mobile instead of calling them). Refuse
for Monos. Do not allow phone queue edits while the desktop has that item open for
editing (`follow_ups.edit`).
Rust tests (gpui, mirror the existing `follow_up.rs` tests such as
`explicit_pause_resume_and_reordering_preserve_the_outbox` and
`alternate_steer_delivers_past_queued_message`): each outcome per provider capability
matrix (steer unsupported rejects without enqueuing; queue works everywhere); mode
parsing; revision conflict; idempotent replay creates exactly one queued item;
stale attempt cannot double-deliver; stop pauses the queue and the phone sees
`paused`; the composer-draft case queues.

### 7.3 Mobile UI

- Composer: when `busy`, the trailing control shows two actions for a non-empty
draft: primary labelled by `activity.queue.next.label` ("Steer" or "Queue"),
secondary (long-press or a small adjacent button) for the alternate when
available. The label must be visible text or an unambiguous icon with
accessibility label; never silent. If the provider cannot steer, only "Queue" is
shown, with a one-time explanation. When not busy, behavior is unchanged.
Keep Stop when the draft is empty (current behavior).
`ProjectScreen` passes `delivery` through `sendMessage(sessionId, text, attachments, {delivery})` (extend `sendMessage` in `WorkspaceProvider`; `mutate`
keeps a stable ID). D5 stays an assumption: default `auto`, label from desktop.
- Activity entry: a compact "Activity" pill above the composer (queue count, plan
progress "2/5", running background count) opening a sheet with three tabs: Plan,
Background, Queue (draft `07-session-activity.svg`). Build with the existing
`ModalSheet`/`@expo/ui/swift-ui` sheet patterns (see `MessageActionsSheet`).
  - Plan: grouped by phase when `phases` exist, status icon per `status`
  (pending, in\_progress, completed, blocked, abandoned, cancelled), blocker text,
  read-only banner when `editable:false`.
  - Background: list with description, command (monospace), elapsed time (use
  `Timed`/relative time utils), and the `cancelNote`; no per-task stop.
  - Queue: items with Edit, Remove, Reorder (up/down buttons; drag is optional),
  Pause/Resume, "Send next" where allowed; item `error` shown with a retry path
  (Resume). Each control is disabled with an explanation when `canX` is false.
- Order of arrival: Queue and Plan/Background both ride on `session.activity`, so
build the hook, pill and sheet first (slice 7 UI) and wire Queue/Steer controls
second. The sheet is read-only for Plan/Background; Queue is the only editable tab.
- Hide everything for Monos and older desktops.
Tests: hook polling schedule (fake timers: focused/busy/sheet/unfocused/offline),
`since`/`unchanged` handling, Composer button states (idle, busy+steerable,
busy+queue-only, offline), queue mutations send `expectedRevision`, conflict
refresh message, reconnect cannot duplicate a send (same `mutate` ID), sheet tabs,
demo fixtures (`session.activity`, `session.queue.*`).

Pitfalls (queue): `revision` bumps on every save, including background pumps, so
conflicts are normal while the agent runs; refetch and retry once automatically
only for `remove`/`pause`/`resume` when the target item still exists, never for
`edit`/`reorder`. A removed-then-redelivered race is covered by the desktop's
`sending`/`sent_at` checks; do not add a client-side lock. `Message.attachments`
are paths in the desktop's data dir; the phone only shows a count.

## 8. Demo transport and fixtures (all slices)

Every new method gets a branch in `demoRequest` and a fixture so the simulator demo
and tests run without a desktop. Keep fixtures small and deterministic. The
generator for SVG drafts is `docs/mobile-redesign/drafts/generate.py`; if the final
UI deviates from a draft, update the generator and regenerate (no external deps);
validate with `xmllint --noout`.

## 9. Test and verification matrix


| Layer          | What                                                                                                                                 | Command                                                                                           |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------- |
| Rust core      | host allowlist, capabilities, watch, framing                                                                                         | `cargo test ... -p monocode-core -- mobile`                                                       |
| Rust app       | each new handler, eligibility, idempotency, size bounds                                                                              | `cargo test ... -p monocode-gpui -- --test-threads=1 mobile` (and the module filters named above) |
| Rust lint      | fmt and clippy `-D warnings`                                                                                                         | commands in 0.3                                                                                   |
| Mobile unit    | hooks, components, parsers, demo                                                                                                     | `npx vitest run` in `mobile/`                                                                     |
| Types and lint |                                                                                                                                      | `npx tsc --noEmit`, `npx expo lint`                                                               |
| Cross-tree     | `tests/mobile/*` stay green                                                                                                          | included in `vitest run`                                                                          |
| Swift          | build the dev client                                                                                                                 | `npm run native:ios`; the module has no unit-test target, so verify behavior on the simulator     |
| Visual         | every screen versus the SVG drafts, light and dark, iPhone SE width (375 pt) and a Pro Max                                           | simulator                                                                                         |
| Integration    | real paired desktop (`npm run native:dev` instance), and an **older desktop** build (before these methods) to see unavailable states | manual, record results                                                                            |


Required old-desktop behavior: with no `capabilities` array, hide Usage content
(show "Update Monocode on your desktop"), keep Files text previews, hide
completions, message actions, activity and queue controls; the composer sends with
`auto` exactly as today.

## 10. Consolidated pitfalls and past-mistake guards

1. Reads routed after the `_` arm get stored as receipts and replay stale data.
2. New method not in `APP_METHODS` fails with "Unsupported mobile operation".
3. `mobile_command` removes receipts on failure; retries must reuse the command ID
 (`mutate` does). Do not generate a new ID per tap.
4. Ledger structs serialize snake\_case; the phone expects camelCase.
5. `mobile_usage` drops meters that are not 5h/weekly/monthly; do not reuse it for
 the Limits screen.
6. JS offsets are UTF-16, Rust offsets are bytes. Convert at the host boundary and
 test with emoji.
7. Turn/message IDs are row indices in a window; always send and verify
 `userIndex` + hash + counts.
8. `Shell::render` opens a tab for every `ForkCreated`; mobile forks must not.
9. `begin_edit_last_turn` and `submit_edited` read the desktop composer; a phone
 edit must refuse when the composer has content and must restore it on failure.
10. Edit with copied context needs complete history; native rewind works from the
 loaded window only when `has_native_rewind()`.
11. `pump_follow_ups` is blocked while `persisted < revision`, while editing/
 forking, during usage limits, for Monos, and during provider switches; reads
 must report these, not assume the queue is moving.
12. `Kind::can_steer()` is true only for Codex, Claude, Cursor, Pi, Omp, Hermes and
 OpenCode (`crates/monocode-core/src/provider/follow_up.rs`). Every other kind
 (for example Kiro, Grok, Fx, Antigravity, Devin) only queues, or uses "Send
 next". Read the function again before relying on this list.
13. A message with a mode (`/plan`) or in a room cannot steer.
14. Watch frames and the native transcript do not carry queue/plan/background
 state; use `session.activity`.
15. The native Swift long-press currently shows only the selection sheet for normal
 sessions; the message action sheet is Mono-only until the flag is added.
16. Response limit 8 MiB; base64 inflates 4/3; chunk at 3 MiB.
17. Do not execute notebooks or HTML scripts; do not resolve relative HTML assets
 outside the project; do not follow symlinks out of the root (use `inside_root`
 on every chunk).
18. The iOS header blur depends on the first scroll view in the tree; keep the list
 first on the home page.
19. `Composer` is mounted with `key={sessionId ?? project.id}` in `ProjectScreen`
 and keeps its draft in component state and refs (`input`, `held`,
 `selection`, line \~134 to \~155 of `Composer.tsx`); nothing persists it. The draft
 survives only while the composer stays mounted. The project screen stays
 mounted under pushed routes (session, usage, file), and the composer sits in the
 `SessionScreen` slot across the New/Files pages, so no new store is needed as
 long as you do not change the key or conditionally unmount the composer. Add a
 test that proves it. `Composer` already tracks the caret in `selection.current`
 ({start,end}); use it for completions.
20. `expo install` adds native code: a new dev build is required (`npm run native:ios`),
 and the user's installed dev client will not have it until rebuilt.
21. Do not touch `/Applications/Monocode.app`, the user's profile, or `mobile/ios/`.
22. The existing `mobile_submit` guard for a non-empty desktop composer must be
 preserved; it prevents the phone from clobbering what the user is typing.
23. Cost figures are estimates; never present them as bills.
24. `workspace.list` is answered by the host with `inner.catalog`; do not put
 capabilities in the catalog that `publish_mobile_catalog` rebuilds every 3 s
 unless the host injects them after (inject in the `handle` arm).

## 11. Order of work and reporting

Work in this order; stop and report after each slice (what changed, files, tests
run with results, what was not verified):

1. Slice 1 navigation shell (demo)
2. Slice 2 usage and limits
3. Slice 3 Explorer previews
4. Slice 4 slash commands and mentions
5. Slice 5 message actions (edit, retry, fork)
6. Slice 7 `session.activity` + Activity sheet (read-only Plan/Background, Queue view)
7. Slice 6 Queue/Steer controls and queue mutations
8. Final validation (section 9) and docs: update PLAN.md status and acceptance
 checkboxes, CHANGELOG.md, FORMAT-SUPPORT.md if previews differ, the SVG drafts
 if the UI changed.

Keep the Monocode task board current (`monocode-gpui tasks read/update`).

## 12. Open gaps and non-goals (record new ones here)

- Current implementation status (15 November 2026; final gates in STATUS.md):
  - Slices 1–2: sessions home, Files navigation, Usage report/filter/trend and
    provider/account Limits are implemented. Limits carry stable account IDs.
  - Slice 3: bounded readers cover text/Markdown, images/SVG, CSV/TSV,
    notebooks, standalone Mermaid, audio, PDF, video and static HTML. PDF uses
    `react-native-pdf`/`react-native-blob-util`, video uses `expo-video`, and HTML
    uses a script-disabled, resource-restricted WebView. A native rebuild is
    required. Chunk identities and lengths are checked; UTF-8 carries across
    chunks; navigation/disconnect cancels stale reads and removes partial files.
  - Slice 4: the shared desktop/mobile catalog supplies slash commands and file
    mentions. Pi/Omp native discovery is cached on desktop; the phone polls
    `loading` replies until discovery finishes. Completion roots follow the
    selected session's actual worktree.
  - Slice 5: `session.actions` returns live eligibility, revision and message
    identities. Native and JS transcripts have message entry points; user
    messages can be edited, replies forked, and the session menu offers whole
    forks and retry of failed turns. Editing shares desktop preparation and
    submission, including transactional provider rewind and copied-context
    fallback. Nonempty or changed desktop composers are protected. Long jobs
    keep their command ID through pending polls and network retries.
    Message actions currently require complete loaded history; an unavailable
    message has an explicit explanation. Runtime native-menu validation remains
    pending the simulator review.
  - Slices 6–7: Activity reads Plan/Background/Queue; queue mutations check the
    persisted revision and use desktop receipts. The composer shows the real
    Queue/Steer action and rejects unsupported steering before enqueuing.
  - Automated gates and the iOS review build are still in progress. Do not infer
    production acceptance from the implementation list or demo fixtures.
- D5 (Queue/Steer default) is an unconfirmed assumption: default `auto` follows the
desktop preference; the label shows the real action.
- Custom date range on mobile Usage; phone-triggered usage re-scan; editing price
overrides.
- Plan editing from the phone (Omp only on desktop); per-task background cancel (does
not exist on desktop); `/goal` surface (desktop goal mode) in the Activity sheet.
- `/add-to-folder` and `/mcp` completions (open desktop pickers).
- Mermaid inside Markdown fences if not already supported; HTML relative assets;
Android PDF/video parity beyond what the platform gives.
- Delete/pin/share message actions; branch tree navigation.
- Streaming video without full download; files over 32 MiB.
- Retry is limited to failed turns with native rewind support and the desktop's
  idle/composer eligibility checks; there is no generic regenerate action.


