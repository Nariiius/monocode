# Native fork additions

OMP is the primary harness. Features use real provider events and preserve
provider/account/history bindings.

| Feature | Use it | Limits |
| --- | --- | --- |
| Wrapped project strip | Project icons balance across two rows with equal spacing in each row; drag across rows or use project shortcuts | Further projects use vertical scrolling; no paging arrows |
| Fork session | Composer **Fork**, session context menu, command palette, or `/fork` (`/duplicate` remains an alias) | Idle local conversations; OMP, Pi, Codex and OpenCode use independent native forks when available |
| Copy context | **Fork with copied context**, palette, or `/fork-context` (`/duplicate-context` remains an alias) | Fresh provider binding; bounded historical context; same project files/worktree |
| Fork an earlier prompt | Enter browsing with Option+Up/Down, select a user prompt, press **F** | Copies prior history and restores that prompt as an unsent draft; load older pages first |
| Keyboard browsing | Empty composer: Up/Down; Option+Up/Down also works with a draft. In browsing: J/K, C copy, R recall, Enter/E jump, Escape return | Existing drafts are preserved; idle local sessions use native rewind where supported, otherwise a branch with copied context |
| Goal mode | `/goal objective`, `/goal status`, `/goal pause`, `/goal resume`, `/goal clear` (Codex also `/goal complete`) | Native OMP, Codex and Claude transports; labelled Monocode fallback for other providers or a positively unsupported API before mutation; explicit resume after restart; exact provider/account/cwd/thread binding |
| Model picker | Context, vision and input/output prices appear on each row, with reported intelligence and speed estimates below the model name | Public models.dev facts and OMP registry metrics supplement native data across harnesses; exact IDs only; prices are USD per million API tokens, not subscription charges |
| Model check | **Check model** in local OMP model details; cancel or retry there | Sends a small real request only on click; exact selector checked first; no configuration rewrite |
| Model controls | Effort, Fast/service tier and Thinking controls follow the selected model's native capabilities; a boxed dot animation appears while they load | Unverified controls stay hidden; reasoning alone does not imply a full effort ladder or a boolean Thinking switch; unsupported saved values are not sent |
| Agent monitor | Composer **Agents** button | Main/child state, reported activity/model/thinking and readable child transcripts; unsupported stop/steer controls are absent |
| Team | Composer **Team → Add agent…** or Operator launches | Independent linked conversations, model/account selection, stop controls and durable one-turn result returns; [behavior and limits](team.md) |
| Working preview | Sidebar **Working** card | Visible for a single running session, including the active session in the current project; respects the sidebar activity visibility setting |
| Tasks | Composer **Tasks** button beside Agents | Current structured snapshot only, including during a run; no repeated cards in chat. Native OMP edits require idle state and a matching original snapshot; incoming updates preserve unsaved edits |
| Conversation tree | Composer **Tree** button | Local parent/child branches across harnesses, native/context-copy labels and earlier-prompt forks; load older messages before choosing a boundary |
| Stashed sessions | Right-click a session → **Stash** / **Unstash** | Persistent shelf above Working across projects; running chats move to Working and finished chats return after viewing. The shelf collapses, and its empty header stays visible |
| Reply controls | **Fork** beside Handoff/Second Opinion | Keeps history through the selected reply as a fresh context branch; source draft is preserved |
| Reply receipts | Below each completed reply | HH:MM, turn time, in, out, cache, hit and tokens/sec, without dot separators; hover reveals full date/time/zone, exact counts, cache writes, other tokens and first-token timing. Speed uses the entire turn, including tool waits. No separate turn-usage icon |
| Status bar | Provider, account, limits/context/cache, reload, **Usage**, Actions, separator, Terminal | Reload follows the limits; Usage opens the dashboard directly. Status text truncates at narrow widths while controls remain accessible |
| Context details | Hover the small context circle by the composer | Current context window and measured input/output/cache details appear here instead of the status-bar account panel |
| Usage | Footer **Usage**, sidebar Usage button or palette **Open usage dashboard** | Defaults to all providers/accounts/projects over 30 days; filters, trends, heatmap, breakdowns and custom prices |
| OMP/Pi quotas | Footer limits and reload use the installed OMP provider-specific usage readers; open details for account, model, named pools, windows, units and exact reset times | Status follows the selected model; details include other pools reported for the same account; absolute amounts and plan appear only when reported |

OMP quotas use its installed read-only usage API, including the provider's model
scoping rules and meter labels. The footer caches results and rejects late
responses after a model, native account, environment or session change. Native
regeneration times are distinguished from full resets. No credential refresh,
account rotation, usage reset redemption or inference is performed by the
reader. Remote sessions, auth brokers/custom auth sources, ambiguous accounts
and providers without usable native quota support show a specific unavailable
reason rather than borrowing another local account. Standalone Pi retains its
direct Anthropic/Codex readers when the OMP module is absent.

The quota popup distinguishes window, tier and shared-pool scope, shows native
bucket names/descriptions and notes, and preserves actual used/remaining/limit
amounts with their units. Reset and incremental regeneration show both countdowns
and exact local times. Other pools for that same provider/account are included
without affecting the current model's status-bar headroom. Native shared pools
are shown once, and percentage-only reports do not become invented token limits.
The wider popup scrolls in short windows; truncated pool IDs have full tooltips.

OMP's baked `thinking.efforts` is used for its effort menu; Max/Extra High are not
added to every reasoning model. Claude effort levels are also limited to the
native catalogue, with no extra Ultracode/Ultrathink menu entries. Session-wide
ACP options apply only to the model they describe. Controls stay hidden until
the selected model/default is identified, and saved preferences outside its
supported choices are ignored. A separate OMP Thinking toggle is unnecessary:
its verified reasoning/off choices belong in the effort menu. Rejected OMP
thinking/Fast-on changes stop before a prompt is sent.

While the native model catalogue loads, its controls are replaced with one blank
26px-high bordered box using the session working-dot animation. This applies to
both composer layouts and Mono chats. Stale responses cannot clear a newer
load; errors and account removal stop it. Reduced motion keeps a still frame,
and the animation clock stops when the placeholder disappears.

Model information loads from [models.dev](https://models.dev) and the
[OMP public catalogue](https://github.com/can1357/oh-my-pi/tree/main/packages/catalog),
without credentials or inference requests. Each source has a separate 24-hour
cache in `model-metadata.json` beside the app database. Opening either picker
shows cached data immediately and refreshes stale sources in the background;
the footer reload button forces a refresh. Failed sources retain their previous
data. The footer hover shows fetch times and failures.

Expanded model details retain benchmark source URLs, explicit evaluation dates,
versions, harnesses and reasoning variants when supplied. OMP's index has no
published evaluation method/version in this feed, and its tok/s is labelled an
estimate for that provider/model. Local account measurements remain separate.
Native prices, limits and reported metrics take precedence. Online prices are
labelled API references, with base-tier warnings for tiered prices; a different
host or subscription may charge differently. Unknown facts stay absent, and
unresolved moving aliases are not assigned another model's scores. Picker
supplementation does not change launch IDs, available models or usage billing.

Usage lives in `usage-history.sqlite` beside the active app database. Opening
Usage shows the saved ledger and coverage immediately, then checks configured
OMP, Pi, Claude, Codex and OpenCode sources in the background when stale.
Unchanged files are skipped; OMP/Pi append reads resume at durable byte offsets,
including after restart. **Scan Sources** forces a check; **Cancel scan** stops it.
A one-time parser migration corrects existing native receipts without counting
them twice. The import follows [TokenTracker](https://github.com/xiufengsun/TokenTracker)
for recorded totals, message timestamps and incremental reads; no telemetry is
uploaded. OMP cost objects are read from the native log.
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

Token categories are disjoint: uncached input, output, cache reads, cache writes
and separately reported reasoning/other tokens. Native totals reconcile without
inflating measured output speed. API-equivalent estimates keep reasoning/other
tokens unpriced when their pricing semantics are unknown; source costs retain
their provenance.
Missing prices remain unknown. Rates are USD per million tokens and
match the exact harness/model/account; reset restores automatic estimates.
Provider-reported costs and estimates stay distinguishable. Subscription
invoices are separate from API-equivalent usage costs. Quotas display cached
account snapshots, freshness and resets when the harness supplies them.

Reply metadata and footer controls use short hover fades with reduced-motion
support. Medium and Thinking use bordered boxes; Fork, Agents, Tasks and Tree
use compact 24px controls with transparent backgrounds and borders until hover.

Rewind confirms the provider retained exactly the prefix before the edited
prompt. A bound OMP/Pi resume refuses the wrong session before sending.

Forking an empty conversation is disabled. New branches use distinct numbered
titles based on the family root, avoiding repeated “(copy)” suffixes. Fork
families go into a collapsed sidebar folder; when the source already belongs
to a folder, the branch joins it and keeps its collapse state. Forking a loose
member also collects existing loose members of its family, preserving user
folder assignments. Organization is saved with the fork and survives restart.
Forks still save their history immediately; automatic retention and first-send
creation are not implemented.

Native forks preserve provider state; copied-context sessions preserve visible
history and send up to 64 KiB of recent complete exchanges with the next prompt.
Older omitted context is labelled. App-owned attachments are copied, source
history and draft stay intact, and queues/goals/approvals are not restarted.
The context seed survives failed starts and is consumed after prompt acceptance.

Goal mode uses OMP's goal RPC, Codex's thread goal RPC, and Claude's documented
headless `/goal` command. Native providers own continuation and keep their usual
permission policy. OMP gets a temporary process config overlay: RPC continuation
is enabled only for explicit create/resume; status and stop controls disable it.
Codex status and stop controls address persisted threads without resuming them.
The progress bar shows the driver, binding, provider status and reported tokens.
Claude status stays in the streamed transcript; the app does not infer a structured
completion verdict from its prose. Claude pause clears the native condition while
retaining the objective locally; explicit resume sets it again with fresh counters.
`/goal stop` and `/goal off` alias clear; while running, stop/pause interrupts work,
then finishes the native pause/clear control after the stream closes.

Other providers use the explicitly labelled **Monocode goal (fallback)** loop,
bounded to 32 turns per run. A native create can fall back only on a positively
unsupported read before goal mutation. Errors, timeouts and rejected mutations
never start a second driver. Fallback progress and completion use the agent's
structured report and supplied evidence; the app does not independently prove
the objective. Restoring or rendering a goal never starts work. Interrupted or
restored native sessions require explicit goal control before ordinary messages,
and an existing goal cannot silently move to a fresh chat.

Builds default to **Monocode Preview.app** (`dev.usemono.gpui.preview`). When
the main setup exists, packaging snapshots it into a fresh private
`Monocode Preview <build>-<timestamp>-<suffix>` data directory, retains earlier
Preview chats and pauses copied schedules. Original profiles remain unchanged.
Fixture packaging can explicitly disable setup copying. Building does not
promote Preview over `/Applications/Monocode.app`; see
[custom migration](custom-migration.md) for data and Keychain handling.

Still deferred: multi-folder workspaces, persistent project boards, expanded
provider setup/routing, browser/collaboration work and a tiled agent wall.
Automated fixtures do not send paid model probes or continue user conversations.
An opt-in `priority_smoke` core example separately exercises two real OMP turns
with `google-antigravity/gemini-3.8-flash`, command-output evidence, persisted
progress and pause/resume, using a temporary project and provider session store.
Live phone connectivity and every provider/account combination still need
device checks before claiming full daily-use parity.

Working project mascots use the original two-pose sprites on the shared motion
clock, including sessions working in background projects. Reduced motion holds
the resting pose. Chat tools and browsing controls reuse native secondary
buttons; prompts in idle local chats have a **Jump to here** action across all
providers. Codex, OMP, Pi and OpenCode prepare the earlier prompt; sending it
performs the native provider rewind. Providers without native rewind, or chats
without a saved provider binding, open a new branch containing only earlier
exchanges and the selected prompt as an unsent draft. That branch uses the same
bounded copied-context mechanism as Fork with copied context; the original chat
and its later replies stay intact. Existing drafts and queued work are preserved;
copied-context jumps require complete loaded history and a matching saved revision.

Usage costs use current model API rates and explicit per-account/global price
overrides across totals, breakdowns and charts. Provider-reported values remain
separate and the original ledger is preserved. Nonzero token categories with
missing prices remain unpriced. The headline is an API-equivalent estimate,
not a subscription invoice. Pricing categories follow the provider's published
[OpenAI](https://developers.openai.com/api/docs/pricing),
[Gemini](https://ai.google.dev/gemini-api/docs/pricing) and
[Claude](https://platform.claude.com/docs/en/about-claude/pricing) references;
configured catalogs supply model rates, including custom aliases when known.
