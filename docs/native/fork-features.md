# Native fork additions

OMP is the primary harness. Features use real provider events and preserve
provider/account/history bindings.

| Feature | Use it | Limits |
| --- | --- | --- |
| Wrapped project strip | Sidebar project icons wrap into two rows; drag across rows or use project shortcuts | Further projects use vertical scrolling; no paging arrows |
| Duplicate session | Session context menu, command palette, or `/duplicate` | Idle local conversations; OMP, Codex and OpenCode use independent native forks when available |
| Copy context | **Duplicate with copied context**, palette, or `/duplicate-context` | Fresh provider binding; bounded historical context; same project files/worktree |
| Fork an earlier prompt | Enter browsing with Option+Up/Down, select a user prompt, press **F** | Copies prior history and restores that prompt as an unsent draft; load older pages first |
| Keyboard browsing | Up/Down or J/K; C copies; Enter recalls; E rewinds; Escape returns to draft | Existing drafts are preserved; provider rewind requires support and an idle session |
| Goal mode | `/goal objective`, `/goal status`, `/goal pause`, `/goal resume`, `/goal complete` | Explicit resume after restart; bounded to 32 turns per run; no simultaneous native OMP goal driver; missing or changed provider sessions stop continuation |
| Model picker | Context, vision support and input/output prices appear directly on every model row | Prices are USD per million tokens; unknown values stay unknown; further provenance, scores and checks remain available in details |
| Model check | **Check model** in local OMP model details; cancel or retry there | Sends a small real request only on click; exact selector checked first; no configuration rewrite |
| Agent monitor | Composer **Agents** button | Main/child state, reported activity/model/thinking and readable child transcripts; unsupported stop/steer controls are absent |
| OMP tasks | Composer **Tasks** button | Read/edit real phases, tasks, statuses and blockers while settled; Save checks the original provider state before writing |
| Usage | Sidebar Usage button or palette **Open usage dashboard** | Defaults to all providers/accounts/projects over 30 days; filters, trends, heatmap, breakdowns and custom prices |

Usage lives in `usage-history.sqlite` beside the active app database. Opening
Usage scans configured OMP, Pi, Claude, Codex and OpenCode histories on a worker;
**Scan Sources** refreshes incrementally and **Cancel scan** stops the work.
Per-source coverage and scan time disclose incomplete, ambiguous or unreadable
records. Copies and overlapping live/history receipts are reconciled by native
identity or conservatively excluded with a coverage warning.

In **Agent history**, use **All folders**, **Current project**, or **Folders** to
select one or more indexed folders, including their subfolders. **Reset** clears
the selection. Folder choices are independent of the current text query, and
filtering happens before the result limit. With the folder list open, arrows
move through folders, Enter toggles selection and Escape closes the list.
The search cache rebuilds once for folder metadata and cleaned-up fallback
titles; original provider histories are preserved.

Completed chat turns release the composer before waiting for usage imports.
Turn metadata is saved first; ledger reconciliation finishes on the worker.
If a follow-up never reaches a closing provider's control channel, it remains
queued for the next turn. Actual provider errors and ambiguous acknowledgements
still pause for explicit retry. Previously paused messages remain available
after restarting the updated Preview build; use **Retry** to send them.

Token categories are disjoint: uncached input, output, cache reads and cache
writes. Missing prices remain unknown. Rates are USD per million tokens and
match the exact harness/model/account; reset restores automatic estimates.
Provider-reported costs and estimates stay distinguishable. Subscription
invoices are separate from API-equivalent usage costs. Quotas display cached
account snapshots, freshness and resets when the harness supplies them.

Native forks preserve provider state; copied-context sessions preserve visible
history and send up to 64 KiB of recent complete exchanges with the next prompt.
Older omitted context is labelled. App-owned attachments are copied, source
history and draft stay intact, and queues/goals/approvals are not restarted.
The context seed survives failed starts and is consumed after prompt acceptance.

Goal progress and completion use the agent's structured report and supplied
evidence. The app validates that report and preserves it; it does not independently
prove the objective was achieved. Paused, failed or interrupted runs require
explicit resume, and an existing goal cannot silently move to a fresh chat.

Builds default to **Monocode Preview.app** (`dev.usemono.gpui.preview`) and the
separate **Monocode Preview** data directory. Building does not promote Preview
over `/Applications/Monocode.app` or migrate main-app credentials.

Still deferred: multi-folder workspaces, persistent project boards, expanded
provider setup/routing, browser/collaboration work and a tiled agent wall.
Automated fixtures do not send paid model probes or continue user conversations.
An opt-in `priority_smoke` core example separately exercises two real OMP turns
with `google-antigravity/gemini-3.8-flash`, command-output evidence, persisted
progress and pause/resume, using a temporary project and provider session store.
Live phone connectivity and every provider/account combination still need
device checks before claiming full daily-use parity.
