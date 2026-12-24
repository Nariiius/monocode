# Shared agent conversations

Choose **Add agent** in an ordinary local conversation, then choose a provider,
model and reasoning level. The new participant joins the same visible transcript.
The participant strip above the composer selects who receives the next message.
Each participant retains its own model, account and provider session binding.
Adding another provider does not replace an existing participant's identity.

One agent has the working turn at a time. Ordinary messages always request a
normal provider turn with the selected participant's tools and access settings.
Messages sent while another agent works wait in the existing durable queue;
they retain their recipient, attachments and one-shot mode. Changing the picker
after Send cannot redirect them. The queue shows who will receive each message.

Agents can also explicitly consult another participant through ask/review while
working. Those tool-free consultations appear inline as two attributed messages,
using the normal Markdown, code, link and selection renderer. They are separate
from ordinary user messages. The participant strip marks working and replying
agents. Stop cancels outstanding work and clears automatic handoffs.

## Agent exchanges

Working agents receive Room instructions and can discover participants, ask a
question, request an independent review, read public history, or hand off the
next working turn. Codex and Claude Code receive native MCP tools; ACP providers
receive the same server through their session configuration. Providers with a
shell tool, including OMP, can use the equivalent CLI:

```sh
"$MONOCODE_ROOM_EXE" room help
"$MONOCODE_ROOM_EXE" room agents --json '{}'
"$MONOCODE_ROOM_EXE" room ask --json '{"agent":"PARTICIPANT_ID","question":"Check this approach"}'
```

- **ask** supplies public room context to a tool-free side runtime.
- **review** starts without room history and supplies a captured tracked Git
  diff plus the review request. Untracked files are currently excluded.
- **hand_off** queues another agent's working turn and then returns its answer
  to the requesting agent. The caller ends its turn after requesting it.

A provider can also request a handoff through its final reply when it has no
Room tools. Monocode routes that message to the selected participant and
delivers the answer back to the caller. Nested requests return in order.
Plan mode follows the request and its return. Handoffs initiated from a web
provider use read-only access on local participants.

Automatic requests are limited to three between user messages. A waiting
handoff survives an unsent draft. **Continue handoff** resumes it when the
composer and attachments are clear. A new user message takes priority and
clears the old automatic chain. Drafts, attachments and composer modes are not
borrowed to deliver side replies.

## Providers and web conversations

Addressed working turns use the existing provider adapters. Enforced text-only
side runtimes are supported for Codex, Claude Code, OMP and Pi. Claude Web and
Qwen Web use their existing explicit chat bridges, with no local file tools.
Other providers can take the next working turn; concurrent side answers are
not advertised for adapters without an enforced tool-free runtime.

Website participants receive ordinary text context with user messages labelled
**me** and provider messages labelled **independent reviewer (participant)**.
That includes earlier public replies, consultations and agent handoff messages.
Historical requests are quoted and separated from the current task so a
participant can catch up without treating an old request as its next instruction.
Private reasoning and tool payloads are excluded. Native participants receive
speaker names and a bounded summary of files edited since their last catch-up.
Website participants answer through text and do not claim native Room tools or
local edit capabilities. Existing browser sign-ins and data profiles are reused.

The Room stores participant identities, catch-up cursors, exchanges and pending
handoffs in the current profile. Restart marks unfinished side answers as
interrupted and clears automatic chains. Late replies cannot revive cancelled
requests. Earlier-message editing is blocked in a Room because several provider
histories share that transcript; send a follow-up correction instead.

## Existing linked sessions

Operator-created child sessions and the earlier Team result-return mechanism
remain separate conversations. Their durable reports still return through the
normal message queue. Room participants are not new sidebar conversations.
Remote/Fleet rooms, agent-initiated invitations and background side runtimes for
all provider adapters are not included in this implementation.

## Verification

The requested test pair is **OMP openrouter/free** and **Codex gpt-6-luna, low**.
Both exact IDs were confirmed through the installed provider catalogs.

Core Room tests cover both store schemas, participant account/model/session
restoration, public-only attribution, incremental context, request idempotency,
stale replies after Stop, restart recovery, durable handoffs and simulated
Claude Web/Qwen Web chat bridges. The native UI test checks that a waiting
handoff preserves an unsent draft, attachment and composer mode.

The opt-in shared-conversation fixture runs through the actual Codex and OMP
adapters without model requests:

```sh
python3 scripts/test-native-room.py GPUI_TEST_BINARY
```

Add `--live` to that command to run the same UI context round trip with the
requested real models. It uses a temporary project and an in-memory Monocode
store. A separate live check exercises an actual model-generated Room tool call:

```sh
cargo run --manifest-path crates/monocode-gpui/Cargo.toml --locked -p monocode-core --profile native-dev --example room_smoke -- --live
```

The live check gives Codex native Room tools, asks it to consult OMP, and checks
that OMP's actual answer returns and is incorporated by Codex. It opens no
personal Monocode database and changes no project files. Live website behavior
still requires checking against signed-in website sessions; simulated bridge
coverage is not a live website test. No personal profile is cloned or reset.

## Results recorded on 12 November 2026

- Full core suite: **1,041 passed, 3 ignored**. This includes eight Room tests
  and the regression for OMP's handshake task snapshot in text-only mode.
- Strict all-target core Clippy passed. Native UI test-binary build passed.
- The shared Room fixture passed through the actual Codex and OMP adapters.
- The same UI context round trip passed live with **gpt-6-luna / low** and
  **openrouter/free**, preserving an unsent draft and attachment during the
  side answer and incorporating that answer on the lead's next turn.
- The separate live MCP check passed: Codex actually called `room_ask`, OMP
  answered, and Codex incorporated the returned answer.
- The waiting-handoff UI test passed for draft, attachment and composer-mode
  preservation. Claude Web and Qwen Web attribution/bridge tests passed; their
  real website sessions were not exercised in this verification.
- The broader UI sweep recorded **1,074 passed, 2 failed, 17 ignored**. The two
  failures match the earlier recorded web-picker and missing-history account
  switch failures. This sweep preceded the final isolated Room/test-harness
  fixes; the Room fixture, live UI round trip and draft regression were rerun
  successfully on the final test binary.
- Strict UI Clippy still reports 12 findings in the existing web/UI code, with
  no remaining Room findings. Whitespace checks and edition-specific formatting
  checks for Room files pass.

No Preview was packaged while the wider workspace checks remain red. The main
installation and personal data profiles were not replaced or reset. These
results establish the tested shared Room slice, not universal live-provider or
remote/Fleet parity.

## Shared-conversation follow-up

Addressed sends now use the standard durable message queue and a normal working
turn for every provider adapter. They no longer silently become text-only
consultations when another participant is busy. Recipient capture is stored in
both native and desktop-schema queues. Turn completion persists the outgoing
participant's session and context cursor before the next queued turn activates.
Stop during preparation keeps the message paused for explicit recovery.

Inline consultations now use cached, virtualized Markdown rows with provider
icons, readable speaker names, code fences, links and text selection. Initial
messages retain the original participant's attribution. Repeated preparation
before a provider accepts a turn replaces uncommitted attribution instead of
adding duplicate turn entries. A queued turn does not change the composer picker.

Follow-up checks:

- Final core suite: **1,048 passed, 3 ignored**, with four test threads. An
  unrestricted-concurrency sweep hit two unrelated checkpoint/Freebuff failures;
  the complete four-thread rerun passed.
- Strict core Clippy passed for all targets.
- The expanded live UI-context round trip passed with **OMP openrouter/free**
  and **Codex gpt-6-luna / low**: consultation, incorporation, an ordinary
  addressed OMP turn, and return to the original Codex binding. The first live
  attempt exposed a historical-instruction mix-up; quoting historical context
  and explicitly separating the current task fixed the repeated check.
- Claude Web and Qwen Web attribution and simulated bridge coverage pass in
  the core suite. Live website sessions were not exercised in this follow-up.

- Final affected native checks: all five Room/rendered-participant tests, 21
  follow-up queue tests, four submission tests, and three selection tests passed.
  The expanded adapter fixture passed on the final test binary. The rendered
  participant test checks click routing and preservation of drafts/attachments;
  it is not a screenshot inspection.
- Final full native sweep: **1,079 passed, 2 failed, 17 ignored**. The remaining
  failures are the previously recorded
  `conversation::menu_tests::web_picker_exposes_only_observed_models_and_thinking_controls`
  and `shell::accounts::tests::footer_account_switch_keeps_the_local_session_when_native_history_is_missing`.
  Room initialization initially regressed ordinary sends; limiting its guard to
  actual rooms fixed every affected queue/submission test. An inherited task
  capability also caused a runtime fixture failure; the full sweep with task
  capability variables removed passed that fixture.
- Native executable build, whitespace checks and Room formatting checks passed.
  The final small icon correction reuses the shipped chevron asset and was
  compiler-checked in the packaged executable after the native test build.
- Packaged **0.16.0-preview.20261112014648** at
  `crates/monocode-gpui/target/native-dev/Monocode Preview.app`. Verified the
  bundle signature, executable build UUID, Preview identity, and exact reuse of
  the installed Preview's existing data directory. The installed bundles were
  not replaced; the build is available for review at that path.

The full native suite remains red on the two recorded unrelated cases. This
Preview verifies the shared-conversation fixes and is not a claim of universal
live-provider coverage.
