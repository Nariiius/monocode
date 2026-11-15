# Mobile workspace redesign — planning draft

Status: implementation covers the seven release slices: sessions home, Files and
bounded previews, Usage/Limits, composer completions, message edit/fork/retry,
Activity and Queue/Steer. Final validation is in progress; this is not yet a
production-completion claim. See [STATUS.md](STATUS.md) for current gates and
[HANDOFF.md §12](HANDOFF.md#12-open-gaps-and-non-goals-record-new-ones-here) for
release limits. Native preview and message-menu changes require a new phone build.

## Requested outcomes

1. Keep the New icon. Make New the sessions home, with the chat-style composer
   at the bottom and session search/filter controls above it. Selecting a session
   or sending a first prompt opens a full-screen conversation.
2. Replace the Sessions tab with Files/Explorer. Retain Liquid Glass styling
   and add previews for the agreed major file types.
3. Replace the project header Settings action with Usage, covering the desktop
   usage dashboard and provider limits. Preserve access to Settings somewhere
   discoverable in its existing drawer footer.
4. Add slash commands, file mentions, message editing and conversation forking.
   Define precisely what other message actions belong in the first release.
5. Add explicit queue/steer controls and session tasks.
6. Document decisions, implementation resources, dependencies, acceptance
   criteria and SVG screen drafts before changing the product.

## Evidence from the current source

- ProjectScreen.tsx and ProjectPages.tsx implement the New/Sessions project pager.
  Individual conversations currently open as separate pushed screens.
- SessionsPage.tsx already has session search and filtering; reuse its behavior.
- Composer.tsx is the shared mobile chat composer.
- FilesView.tsx already provides a searchable, read-only file tree.
- FileScreen.tsx currently renders Markdown previews and syntax-colored text.
  Binary/media previews need additional transport and rendering decisions.
- ConnectionProvider.tsx, nativeLink.ts and WorkspaceProvider.tsx carry mobile
  commands, workspace state, message sending and conversation updates.
- The desktop host currently exposes accounts.usage, project files/search,
  session configuration, sending, stopping, renaming, deleting and archiving.
- The host method list does not currently expose dedicated slash-completion,
  mention-resolution, edit/fork, queue/steer or task-board methods. Inspect desktop
  semantics and add deliberate protocol capabilities rather than assuming that
  existing desktop functionality is already callable from mobile.
- The demo currently uses the JavaScript transcript fallback. Interaction designs
  must cover the native iOS transcript too before production acceptance.

Source locations are relative to the repository root:
- mobile/src/features/workspace/{ProjectScreen,ProjectPages,WorkspaceProvider}.tsx
- mobile/src/features/sessions/{Composer,SessionsPage,NativeTranscript,Transcript}.tsx
- mobile/src/features/files/{FilesView,FileScreen}.tsx
- mobile/src/features/connection/{ConnectionProvider.tsx,nativeLink.ts}
- mobile/src/ui/{LiquidView,SegmentedSwitch,ScenePager}.tsx
- mobile/modules/monocode-link/ios/
- crates/monocode-core/src/mobile/{host,watch}.rs
- crates/monocode-gpui/src/mobile/
- crates/monocode-gpui/src/limits_dashboard.rs
- crates/monocode-gpui/src/conversation/
- crates/monocode-core/src/{composer,follow_up,goal}.rs

## Interview and decision log

Confirmed by the request: iPhone-first; retain the existing Liquid Glass visual
language; plan and review SVG drafts first; cover connected desktop behavior,
not only a simulated UI.

D1 — New/session navigation: confirmed.
New becomes the sessions home: existing sessions in the body, search/filter
controls above the pinned chat-style composer. Tapping a session or sending the
first prompt opens a full-screen conversation. Back returns to the sessions home.
Keep the existing New icon.
D2 — Explorer preview scope: confirmed desktop parity. Include every format the
desktop previews internally, without adding formats solely because iOS or another
installed desktop application can open them. Source inspection finds native video,
audio, PDFs, images/SVG, Markdown/code/text, CSV/TSV, notebooks, HTML and Mermaid.
No dedicated Office DOCX/XLSX/PPTX preview handler was found; these are outside
the current scope. Playback remains limited by the respective platform's codecs.
Preview parity does not implicitly authorize notebook execution or file editing.
Keep those distinct from browsing and previewing.

D3 — Message editing: confirmed desktop behavior. Use provider-native rewind
and re-run when supported, with the desktop's copied-context fork fallback
otherwise. Respect desktop eligibility checks for busy sessions, pending work,
provider support and history completeness. Explain when editing replaces later
turns; do not silently change the desktop's semantics on mobile. Fork remains
a distinct action that preserves the source conversation.

D4 — Tasks: confirmed both the agent's plan/checklist and background work
(commands/subagents), presented as distinct sections. The session activity draft
shows Plan, Background and Queue tabs. Each surface uses the desktop's actual
statuses and available controls; task editing is not assumed for every provider.

D5 — Queue/Steer send default: implementation assumption, not user-confirmed.
Follow the desktop's saved preference and capability checks, visibly label the
action, and offer the supported alternative. Do not silently steer when the
provider cannot; show the actual fallback and make this assumption easy to change.

Settings access can remain in the existing drawer footer when Usage replaces the
project-header shortcut; no new Settings destination is necessary.

The only unresolved preference is D5 above; proceed with that stated assumption.
Other defaults are grounded in desktop parity and the existing app: Explorer
browses/previews; Settings stays in the drawer; Usage covers the connected desktop
with project/provider/account/date filters; actions obey provider capabilities.
Specific unsupported behaviors must be surfaced before implementation, not
invented as mobile-only substitutes.

## Work sequence

1. Finalize navigation and interaction contracts.
2. Audit reusable desktop/mobile components, protocol gaps and provider support.
3. Produce SVG view drafts under drafts/, with explicit provisional labels:
   sessions home, conversation/composer, Explorer and file preview, Usage and
   provider limits, message actions, queued messages and tasks.
4. Document endpoint shapes, capability negotiation, loading/error/empty/offline
   states and limits for large files or histories.
5. Implement in reviewable vertical slices, keeping the real desktop transport,
   native iOS transcript and demo fixtures aligned.
6. Validate each slice on the simulator and with a real paired desktop before
   claiming production feature parity.

## Resources and validation to specify

Use the existing Expo/React Native application, Expo Router, LiquidView/native
glass components, model/account UI and file-tree/diff components where practical.
Consult SDK 57 documentation before changing Expo or native APIs. Add libraries
only after format requirements and existing system preview options are settled.
No new external service or cloud account is assumed.

Required checks: TypeScript, lint, protocol/capability tests for new commands,
meaningful interaction tests, simulator visual review, native transcript checks
and paired desktop integration. Define explicit expected behavior for an older
desktop and an unsupported provider.

## SVG drafts

First review set is generated and XML-validated:
- [Overview](drafts/00-overview.svg)
- [Sessions home](drafts/01-sessions-home.svg)
- [Explorer](drafts/02-explorer.svg)
- [File preview](drafts/03-file-preview.svg)
- [Usage analytics](drafts/04-usage.svg)
- [Provider limits](drafts/05-provider-limits.svg)
- [Conversation, file mentions and keyboard](drafts/06-chat-completions.svg)
- [Plan, background work and queue](drafts/07-session-activity.svg)
- [Message actions](drafts/08-message-actions.svg)

These are review drafts, not implemented screens. Glass is approximated with
SVG gradients; implementation retains native LiquidView materials. All figures
and content are sample values. The send behavior in draft 06 is provisional.
The generator is drafts/generate.py, with no external asset dependency.



See [the current desktop format inventory](FORMAT-SUPPORT.md) for exact extensions,
platform caveats and the existing mobile baseline.

## Implementation resources and changes

| Slice | Reuse | Required changes and dependencies |
| --- | --- | --- |
| Sessions home | ProjectScreen, ProjectPages, SessionsPage, Composer, LiquidView | New/Files header; list and composer coexist; search/filter actions above composer; preserve per-project drafts and list position |
| Explorer | FilesView, useFileTree, useFileSearch, FileScreen, desktop file handlers | Surface Files in project pager; desktop binary metadata/content API with bounded transfer; type-aware previews and unsupported-codec states |
| Usage | desktop usage_dashboard, usage_history, limits_dashboard; accounts.usage | Add report/filter/limit bridge endpoints; full-screen Usage/Limits pages; project/provider/account/date scopes and desktop-owned refresh |
| Slash and mentions | desktop composer_completion and core composer; project.search | Return context-aware commands/skills/provider options from desktop; resolve file mentions in the selected worktree; keyboard-friendly completion above composer |
| Message actions | desktop edit_last_turn, session_fork, existing copy/rename/delete/archive | Capability-gated edit/retry/fork APIs tied to stable message identity and transcript revision; native and JavaScript action menus |
| Queue/Steer | desktop follow_up state and persisted queue | Explicit delivery intent and queue revision in protocol; synchronize pending/delivered/failed states; edit/remove/reorder only where desktop supports them |
| Tasks and background work | core tool/tasks, provider/tasks, conversation task editor and background shelf | Separate plan snapshots and running-work streams; reuse desktop permissions, provider restrictions and cancellation rules |

Proposed API families (names are draft until matched to the existing dispatcher):
usage.report / usage.filters, limits.list / limits.refresh,
composer.completions / composer.resolveMention, session.actions,
session.edit / session.retry / session.fork, session.queue.*,
session.tasks.* and session.background.*. Existing methods are extended or reused
where their semantics already match; avoid parallel mobile-only business logic.

Protocol responses must advertise supported operations, not only provider names.
Mutations carry stable entity IDs, a revision or expected history boundary and
idempotency keys. The desktop validates scope and current state atomically.
A stale client refreshes and explains a conflict; it must not mutate a different
turn or duplicate a queued send. An older desktop gets a clear unavailable state.

For binary files, reuse existing root/worktree validation. Return file metadata
and content in bounded chunks or ranges; cancel transfers on navigation/disconnect.
Retain the desktop's supported-format limits and provide explicit size/codec
fallbacks. Do not execute notebooks or embedded HTML scripts as a side effect
of previewing a file. Reuse desktop asset-root rules for HTML content.

Potential platform resources, to validate against SDK 57 and the chosen approach:
existing image/SVG renderers; native iOS PDF/Quick Look and AVPlayer; a sandboxed
document WebView where desktop structured previews require it. Audio is already
a mobile dependency. Video/WebView packages are candidates, not yet approved
dependencies; first inspect whether the existing local native module can supply
the necessary preview hosts. Audit corresponding Android fallback behavior.

## Review and acceptance criteria

- Sessions home: search and filters remain reachable above the composer; typing
  keeps a stable draft; selecting/sending opens a full-screen chat; Back restores
  list query, filters and position.
- Keyboard: suggestions, Queue/Steer and Tasks remain reachable on a narrow iPhone;
  opening Explorer or Usage does not discard the draft.
- Explorer: every desktop-supported preview category has a fixture and an explicit
  unsupported/large-file state. No Office rendering is added independently.
- Usage: totals, filters, costs, freshness and limits agree with the connected
  desktop; estimates remain labeled as estimates; errors never appear as zero use.
- Commands/mentions: options come from the current desktop/provider/worktree;
  stale suggestions and missing files are handled without sending wrong context.
- Message actions: behavior and history boundaries match desktop; provider
  restrictions and the effect of rewind are visible before a mutation.
- Queue/Steer: delivery choice is visible; queued edits sync; reconnection cannot
  duplicate a send; failed and stopped items have clear recovery controls.
- Tasks: plan and background work stay distinct; their IDs/statuses match desktop;
  unsupported editing or cancellation has a clear explanation.
- Production validation includes the native iOS transcript and a real paired
  desktop. The demo alone cannot establish end-to-end parity.

The first implementation slice should be sessions navigation + Explorer entry +
Usage entry with representative demo fixtures, then real protocol integrations
in the order above. Preview support and chat controls are delivered in reviewable
increments while retaining the complete agreed scope. The complete implementation spec (verified source facts, protocol shapes, tests,
pitfalls and slice order) is in [HANDOFF.md](HANDOFF.md).
