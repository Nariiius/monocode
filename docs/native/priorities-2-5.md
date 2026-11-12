# Preview: context, documents, computer use and browser

These additions use Monocode's existing application destinations, title tabs,
file pane, workspace buttons, native fields, menus, theme and focus rules.
Stashed conversations retain their ordinary sidebar location and order; their
cards omit a redundant stash-status line.

## Context and diagnostics

The conversation's circular **context usage meter** opens instructions, skills, attachments,
configuration provenance, request history, cache, memory and compaction tools.
Disk inventory is distinguished from files actually supplied to requests.
Request logs include worker lanes, latency, effort, outcome, reported cache
tokens and API-equivalent cost when pricing is known. Filters precede the
query limit. Export produces a local redacted diagnostic file.

Memory supports project/global documents, search, editing, pin/hide/restore,
model-specific instruction routing and opt-in related-memory retrieval.
Retrieval uses local keyword evidence. Compaction includes settings exposed by
the provider, saved evidence, copied-context recovery and opt-in idle triggers.
Provider-owned cache residency, warming and compaction controls are shown only
when advertised; a configured cache countdown is explicitly an estimate.

## Documents and review

Open documents in the normal file pane. Source and Preview share the same
draft and stale-file protection. The pane supports three-way conflict actions,
CSV/TSV editing and paged large-table previews, nbformat-preserving notebooks,
Markdown block editing/slash tools/tables/wiki-links/annotations, selectable
PDFs, standalone Mermaid, audio and sandboxed workspace HTML with folder grants.
PDF engines, fonts, CMaps and image codecs are bundled for offline rendering.

The file tools include arbitrary Git-ref comparison, image side/swipe/onion
comparison, file clipboard, minimap/font controls and Neovim running in the
native terminal pane. The Changes branch menu offers an explicit push-with-lease
confirmation with the expected remote SHA and count of replaced commits.
Attachment image crops create new files and retain the original.

Notebook execution requires an explicit trust selection and a local Python
environment containing `jupyter_client` and `ipykernel`. The kernel persists
between cells and supports interrupt and restart. Opening a notebook runs no
code. Markdown annotations verify exact source anchors; ambiguous or formatted
selections require a unique plain-text selection. Public artifact publication
requires a separate confirmation and an authenticated GitHub CLI; revocation
deletes the published Gist. Building the app publishes nothing.

## Computer use

**Computer Use** is an application destination with Desktop, iOS Simulator,
Android and Workflows tabs. Explicit control grants distinguish manual and
agent ownership. Accessibility controls, selected-app input, screenshots,
emulator operations, action recording/replay and a private MCP export share
the manager's cancellation and credential-redaction rules.

**Emergency Stop Automation** is available in the app menu and with
Cmd+Option+Shift+. (Ctrl+Alt+Shift+. elsewhere). It revokes browser/computer
agent access. Closing their application tab also revokes agent access.
macOS Accessibility/Screen Recording grants and local emulator tools are
required for the corresponding operations. Some apps reject background events;
semantic Accessibility actions are preferred. Record actions captures manager-issued actions. Record desktop demonstration
instead listens passively to the explicitly selected external app/window after
Input Monitoring and Accessibility are granted. Clicks, drags, scrolls and safe
keyboard input retain timing and window identity. Secure or unverified text is
replaced by manual steps, which prevent unattended replay. Capture is bounded to
30 minutes/1,000 steps; Stop or ownership changes invalidate it. Nothing is
recorded merely by opening the manager.

## Browser and design

**Browser** provides project-scoped tabs and named website profiles, navigation,
history/reopen/scroll state, find, phone/desktop viewport, user agent, media mute,
downloads, native inspection and a console/network/DOM dock. The system Web
Inspector remains available through Inspect Element. Tools can be resized or
opened in a separate native window. Browser settings can opt each worktree into
opening conversation links here; Option-click inverts the preference.

Explicit **Agent access** starts a private local CLI/MCP endpoint. Workers claim
an expiring owner lease before mutations; manual controls require taking control
back. Websites receive no native app RPC bridge or local transport credential.
The element picker captures DOM/CSS and screenshots into an annotation tray.
Sending validates attachments and appends to a matching project's existing
composer draft. Only acknowledged revisions leave the tray.

Cookie import accepts JSON/Netscape exports and excludes Google sign-in cookies;
targeted Google clearing is provided. WebKit handles supported external security
keys. The lightweight WebKit adapter supports compatible content scripts. For full
Manifest V3 extension APIs and background service workers, Browser settings offer
an isolated Chromium extension mode; install Chromium or Chrome for Testing,
review an unpacked extension's requested permissions, install it and start the
mode. Its website storage is separate from WebKit and from your regular browser.
Extension code runs inside Chromium, with native Monocode controls and the same
agent-ownership rules.

A user-provided WSS DevTools endpoint, or an SSH-forwarded localhost WS endpoint,
enables a streamed remote browser. DOM actions and captures operate on that same
remote target. HTTP, WebSocket, DNS and localhost identity belong to the remote
host. The endpoint is not persisted, and remote state does not overwrite local
tabs. Explicit Stop closes the remote connection.

## Build isolation and verification

Local packaging produces **Monocode Preview.app** with its own bundle identifier
and a fresh private copy of the main setup. Existing main and Preview profiles
and earlier Preview bundles are retained. Copied automations are paused, and
live automation transport credentials are excluded from copies.

Automated verification covers native/core regressions, document browser-engine
interactions, actual disposable Jupyter execution and a disposable headless
Chrome remote-browser smoke test. Live external-provider inference, interactive
OS permission grants, physical FIDO keys and real emulator/device operations
require the corresponding local setup and are not implied by passing unit tests.

## Automation discovery and browser stability follow-up

Ordinary foreground model requests now receive a short introduction to the
app's Browser and Computer Use command help. When browser/computer work is
requested, or an automation transport is open, the request includes the exact
current Preview data profile and worktree browser directory, owner-claim rules,
selector/screenshot workflow, target grants, secure input and Stop behavior.
Native slash commands, native goal controls and text-only helper runs keep their
provider command semantics. Tool instructions are enclosed in a distinct
`monocode_automation` block so edit matching can distinguish them from user text.

Computer Use publishes its private local transport when opened; agent control
still requires the user's explicit selected-app/device grant. The CLI is
`computer-use ACTION --profile DATA_DIRECTORY`, with action fields supplied as
JSON on stdin. Browser supports `--json -` for stdin JSON as well. Credentials
never need to appear in command arguments. A stopped/closed or ungranted manager
returns an error instead of silently operating another target. Preview seeding
excludes both managers' live capability files.

Opening the Browser tools window now defers native window creation until the
Browser listener has released its mutable entity lease. GPUI draws new windows
synchronously; previously that draw re-read the borrowed Browser and panicked
inside the macOS mouse callback. The regression opens and redraws a tools window
from a Browser update, exercising the former reentrant path.

## Follow-up controls and conversation fixes

Browser and Computer Use open from the top-right globe and monitor controls beside
Explorer and History. Application tabs, including Notes, Inbox and Search, can
join a chat/file split by dragging to a pane edge or using their Split menu.
Browser and Computer Use open on the right of the current tab by default.
Their header's minus button minimizes them to a small restore callout without
revoking agent access or stopping the running session. Close and Emergency Stop
still revoke control. Other application views default to title tabs and can join
splits. Closing a pane retains its saved work.
Browser tools windows open after their click handler releases the browser state,
preventing a native reborrow panic. Agent turns receive scoped command-help
instructions for both automation services; explicit control grants still apply.

Codex message editing reads full paginated turns and verifies the selected prompt
before reverting. OMP context restores reported active-branch usage from saved
history and resume state; unavailable provider limits are never invented.
`/drafting` is accepted as an alias for `/draft`.

Provider limits refresh approximately every minute for the active account and
every five minutes in the background. Failed/unavailable checks back off for five
minutes, concurrent probes coalesce, and manual refresh remains immediate.
OMP reported thinking appears as readable entries separated from expandable
search/read/command groups, using the existing transcript presentation.

New automatically named sessions can update their title from recent user intent
after two more messages and a substantive request. Continuations and slash
commands do not trigger retitling. Explicit names, including saving the current
name unchanged, disable automatic updates. Existing names without recorded
automatic provenance are preserved. Naming uses the configured background text
model and does not rewrite conversation/provider history.

## Final three additions

Cache controls now expose the native OMP exact-prefix warmer's Off, active-run
and idle-gap modes. The setting targets the exact running session/account/model
and is acknowledged through native RPC, without adding a chat message. A mode
saved without a compatible parked process applies on its next normal turn.
Actual warming start/end events, hit/miss results, token counts, reported cost
and timestamps are recorded under the cache-warming request lane. Model-declared
retention and observed hits remain distinct from a configured countdown; no
provider exposes a guarantee of its current backend cache contents here.
Harnesses without a native API explicitly remain provider-managed. Warming may
incur provider usage and is opt-in.

Real Manifest V3 extension execution is verified against disposable Chromium:
service worker, storage, tabs API, runtime/content-script messages, tab creation,
selection and closure. Chromium's process and debugging socket are owned by the
current isolated worktree/profile. Another engine cannot claim the same store;
Stop/profile changes/closure clean up only Monocode's process group. Preview
copying excludes live DevTools and singleton rendezvous files.

Every ordinary foreground model request explicitly advertises the built-in
browser's real executable and scoped profile commands, even when that model's
tool list has no dedicated browser entry. Native slash commands and text-only
helper requests retain their native semantics. Models still need the user's
explicit Agent access grant to operate browser/desktop targets.

## Shared tasks and resilient message edits

Ordinary foreground Codex, Claude and other non-OMP sessions are told to maintain
Monocode's task board for multi-step work. Native task/plan tools are preferred
when their updates already appear in Monocode. The fallback `tasks read` / `tasks
update` CLI uses an ephemeral, session-only capability inherited through the
provider environment; task JSON uses revision checks and updates the existing
Tasks panel. The board persists in the private data profile. Native slash commands,
OMP's native tasks and text-only helper calls retain their existing behavior.

Edit matching recognizes explicit Monocode task, automation, diagnostics and
copied-context instruction wrappers without treating arbitrary text as a match.
When the provider rejects a divergent history before any mutation, Monocode can
continue the edited prompt in a verified copied-context branch. The original
provider history, edited prompt and newer composer drafts are preserved. An
uncertain destructive RPC timeout still requires recovery rather than a guessed
retry.

The final toolbar checks cover the four corner controls at window widths from
466 to 1500 pixels and inside their actual panel clipping bounds across original,
inset, boxy and Mono layouts. An additional Context inspector render regression
prevents duplicate hover styling from causing a native panic.
