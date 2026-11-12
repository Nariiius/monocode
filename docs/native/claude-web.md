# Claude Web

## Generated files saved into the project, 11 November 2026

Completed generated-file cards are now exported, not only listed: a finished
download is copied to `Claude Files/<web-chat-UUID>/<filename>` in the
requesting project, and the same file replaces the previous copy atomically.
The reply gains a clickable local link to the saved path. Only the website's
own download controls trigger an export; file names and links in prose are
ignored. Unrelated chats keep separate folders, a failed download leaves the
previous copy intact, and the Saved downloads list still keeps account-private
copies that survive sign-out.

All 39 DOM fixtures and six native download regressions passed, covering
same-chat replacement, separate chats, cancellation, reused WebKit handles and
refusal of symlinked export directories. Signed Preview
`0.16.0-preview.20261111054721` is installed at `~/Applications/Monocode
Preview.app` with its existing private data directory, so the Claude Web
sign-in is unchanged. The previous bundle is retained under
`~/Applications/.Monocode-Preview-updates/20261111-054759/`, and the main app
was not rebuilt, replaced or launched.

The first install exported nothing because the connector did not recognise the
website's actual file card. Claude renders it as
`[data-testid="file-card-block"]` (with `[data-file-row-card]`), named
`Test file` and typed `Document · MD`, and its only download control is a
button labelled `Download Test file` that stays collapsed inside a
`pointer-events-none` wrapper until the card is hovered. Neither matched
`[data-cds="MessageAttachmentsFile"]`, `[data-testid="file-thumbnail"]` or
`a[download]`, so the reply reported zero generated files and no download was
requested. A read-only WebKit probe against the signed-in Preview store
confirmed the markup and showed that clicking that button starts a blob
download WebKit names `<suggested filename>` (`test-file.md`). Detection now
accepts the card, and the download step clicks a `Download …`-labelled control
before falling back to preview-then-download.

## Upload correction verified against the website, 11 November 2026

The earlier file-upload implementation incorrectly searched only inside a
`form`. The actual website uses a form-less `ChatComposer` with the hidden
`file-upload` input in its enclosing dock group. Composer scope now includes
that input and its attachment previews.

Uploader availability and file decoding are checked before inserting draft
text. A previous unsent connector draft can be replaced only when its exact
text, editor and message history still match on the same thread. Human edits,
attachment drafts and drafts on another thread remain protected.

A background WebKit check reused the existing Preview account store without
desktop control or a new sign-in. A text file, followed by an extensionless
`Test` file and a Markdown file together, uploaded through the page's actual
file input. Claude returned all three random tokens that appeared only in the
file bytes; no token was included in prompt text. Adapter ownership and
completion checks passed for both replies. Local evidence is under
`artifacts/claude-upload-repair/`.

## Background use and persistent sign-in, 11 November 2026

Local Preview updates now reuse the installed Preview's data directory, keeping
its WebKit sign-in and conversation state. Fresh setup copies are opt-in via
`MONOCODE_PREVIEW_FRESH_SETUP=1`, or used for a first installation.

Routine turns create a hidden account host. The website's **Run in background**
control hides it; dismissing the window also hides it without cancelling
an accepted reply. Use Monocode's Stop control or sign out to stop a turn.

Live checks covered a hidden new chat with routed project instructions and a
text attachment, a follow-up without resending that context, a separate project
chat with no leaked attachment, and returning to the first thread. Dismissing
the website during that final request left the reply running and saved its
completed answer. 37 native Claude tests and nine profile setup tests passed.

## Reply ownership correction, 11 November 2026

A signed-in live test reproduced a completed website reply that never appeared
in Monocode. The user message retained literal list markers while rendering
inline code in the injected context; the full-document Markdown comparison
therefore rejected the submitted prompt. The connector now also compares the
entire inline-rendered prompt, preserving literal block markers. Nonce, thread,
message identity and full-text ownership checks remain required.

28 DOM fixtures and 21 native Claude Web tests passed, including a regression
that rejects edited messages and foreign requests/threads. A live initial
`CONNECTOR_OK` reply and same-thread `FOLLOWUP_OK` reply both appeared in the
native transcript and were saved, with the follow-up delivered exactly once.
The main app was not replaced during this verification.

Claude Web is an experimental native connection to the normal `claude.ai`
website. It is separate from Claude Code and does not require an API key or
Claude Code subscription. Website availability and the selected account's
plan limits still apply.

## Use

1. In Settings, open provider accounts and find Claude Web. Add a named account
   such as Personal or Work, then complete sign-in in its Monocode web window.
   The default account also has its own browser login.
2. Select Claude Web in the conversation's model picker. Open the composer
   model pill to load that account's website model choices, Extended thinking
   toggle and any advertised thinking effort levels. These controls also remain
   available in the account window. Choices come from the rendered website;
   paid models or thinking levels are never added based on a plan assumption.
   Wait for an active response to finish before changing controls. If another
   conversation is open in the account window, open this conversation there
   before changing its model.
3. Send from the normal Monocode composer. The Web chat pill opens that
   account's website window. Routine replies can run with the window hidden.
4. Select another Claude Web account from the existing account picker when
   needed. The local conversation stays in place and a bounded context handoff
   is prepared for the new account. Account selection is explicit; an exhausted
   account never silently rotates to another account.

Monocode resumes the saved web thread on subsequent turns. Routed project
context is supplied when a web conversation starts, rather than being resent
on every turn. Explicit `@file` mentions inside the project and selected attachments upload
the original file bytes through the website's file input. Their contents are
not expanded into the prompt. Uploads retain the shared 20-file / 20 MB limit;
the website's supported file types and account limits still apply. Referencing
a path does not give the website access to the disk. Context copied into another account is sent
with the next requested turn.

## Behavior and limits

- Sign-in, two-factor prompts and browser verification are completed by the
  user in the visible website. Cookies remain in an isolated WebKit store for
  the selected account and application profile.
- The connector observes and operates the ordinary website composer. It does
  not use private model endpoints, extract cookies, or launch a coding CLI.
  Usage has a narrow read-only exception: the same account page requests
  `/api/organizations` and its single unambiguous organization's `/usage`
  endpoint using the ordinary website session. It never reads authentication
  material or selects a billing organization when several are present.
- The website streams visibly. Monocode displays its working state and
  captures the completed answer as Markdown once completion and a stable
  rendered response are observed. This preserves code fences when the website
  replaces nodes while formatting its response. Explicitly identified visible
  thinking and tool activity appear separately; hidden reasoning is never
  inferred. A response must match the submitted prompt before its thread can
  be saved to the local conversation.
- Local shell/file tools, task/visual capabilities and coding-agent access
  modes are not offered to the website. Use Claude Code or another coding
  provider when those are needed.
- Native file attachments use the website uploader, including images and PDFs.
  Sending waits for matching attachment previews and an enabled Send control.
  If the uploader or completed previews cannot be verified, the turn fails
  without sending; its draft remains available in the account window.
- A human draft or pending web attachment blocks a native send. Other native
  conversations wait in an account-scoped queue of up to 32 turns. An existing
  website generation is allowed a bounded wait before an unsent error. Stopping
  one conversation leaves other waiting conversations intact; signing out of
  the account stops the whole account queue. An uncertain send
  clears waiting requests with an explicit unsent error rather than replaying
  them. Ordinary follow-up messages retain Monocode's existing durable queue.
- Messages are not automatically resent after an ambiguous timeout, navigation
  or window closure. Check the web conversation before retrying.
- Stop applies only to the adapter's accepted turn. Website limit/challenge
  notices pause the native turn; they are not answered automatically.
- Local sign-out clears only that account's WebKit website data. Removing a
  named account clears its login before removing provider metadata. Existing
  local conversations remain available.
- Usage defaults to an account-local ledger, without Anthropic usage polling.
  Completed replies use o200k × 1.4 with a one-hour prefix-cache assumption,
  5× output pricing and model weighting, following the local extension reference.
  Visible thinking contributes to output but not later context; visible tool
  results contribute to context but not output. Estimated fixed system context
  is 94,900 tokens. No message text is saved in the ledger.
  Choose Free, Pro, Team, Max 5× or Max 20× in the account window to enable
  estimated budgets. No plan is guessed. The extension's budget constants are
  approximate; local tracking cannot know earlier or other-client consumption,
  hidden/collapsed reasoning, files, project knowledge or backend research.
  Interrupted replies are not included. Local 5h/weekly windows start with the
  first observed completed reply and may differ from the service's reset times.
  These estimates never block sends or trigger account recovery.
  The separate optional reported-usage button still reads the website's quota
  when the user requests it. Normal footer refresh reads only the local ledger.
- Generated file cards in a completed, connector-owned reply are downloaded
  automatically through the website's ordinary file controls. Completed bytes
  are copied into `Claude Files/<web-chat-UUID>/<filename>` under the requesting
  project's directory, with clickable local links added to the reply. The stable
  web chat ID keeps folders unchanged when a chat is renamed and keeps unrelated
  chats apart. A same-named file replaces that chat's previous copy atomically
  after the download finishes; a failed download leaves the previous copy intact.
  Plain file names and ordinary links in prose do not create local files. If the
  website's file controls are missing or ambiguous, the reply includes a save
  failure notice. Existing replies are not automatically backfilled.
- The Saved downloads control also retains downloads in that account's private
  profile. Downloads can be cancelled while running or revealed after completion;
  their list survives restarts. Project exports survive account sign-out.
- Currently macOS native only. The shared session metadata recognizes the
  provider, but the React/Tauri app cannot run this browser host.

Website selectors and authentication can change. Automated tests use controlled
DOM and host fixtures; a signed-in live request must be verified on the user's
actual account before this connection is considered live-tested.

## Composer correction and live verification, 6 November 2026

A signed-in WebKit test reproduced the paragraph-spacing draft mismatch.
The adapter now compares logical editor lines, including blank lines and code
indentation, instead of depending on innerText/textContent paragraph behavior.
A live greeting was prepared and submitted once; its complete response passed
ownership checks. Screen-reader message headings and toolbar timestamps are
excluded from the returned answer. The 24 DOM/usage fixtures and strict Clippy
checks passed, along with 981 core and 1,027 native UI tests.

If an earlier failed turn left an unsent draft in Web chat, send or clear it in
that window before preparing a different request. Monocode preserves drafts it
cannot prove it prepared. Identical owned preparation is idempotent; it never
pastes a second copy. Live quota access remains unverified.

Preview `0.16.0-preview.20261106052644` is installed and opened with a fresh private setup; a new website sign-in may be needed in this profile. Main Monocode remains unchanged.

## Follow-up verification, 6 November 2026

976 core and 1,027 native UI tests passed, including 25 Claude-specific native
regressions for queueing, account handoff, ownership, controls, usage isolation
and download history. The 21 DOM/usage fixtures and 5,573 web tests passed.
Strict all-target Clippy, formatting, whitespace and TypeScript checks passed.
Preview setup/seed and native packaging script checks passed. Signed-in live
Claude generation and quota access remain unverified on the actual account.

Signed Preview `0.16.0-preview.20261106050000` is installed and opened at
`~/Applications/Monocode Preview.app`, using a fresh verified private setup.
The installed signature, matching build UUID and running database binding were
verified. The previous Preview is retained, and all 13 main-app file hashes
remain unchanged.

## Earlier Preview verification, 6 November 2026

969 core and 1,010 native UI tests passed; 11 DOM fixtures and 5,573 web tests passed. TypeScript and strict native Clippy checks passed. The actual native composer/account-window chrome was inspected; the own-scene Metal capture does not capture the WebKit website surface. Authenticated live Claude use remains unverified.

Signed Preview `0.16.0-preview.20261105193757` is installed at `~/Applications/Monocode Preview.app` and retained in the parent workspace Preview Builds folder. The previously cancelled Keychain transfer completed and verified successfully, and the setup check verified 50 saved conversations and four provider accounts before clearing the incomplete marker. The installed app opened successfully with its private Preview database, and its visible window was inspected. The previous Preview bundle is retained under `~/Applications/.Monocode-Preview-updates/20261105-195138/`. All 13 main-app files remain unchanged. Authenticated live Claude use remains unverified.

## Model controls and local token estimates

The composer presents separate Model and Thinking submenus, using the same
native menu rows as other connectors. Claude's selectable `menuitemradio`
models are distinct from upgrade offers, navigation and explanatory links.
The Thinking submenu reads the website's effort menu and selection. In the
beside-controls layout, thinking also has its own composer pill.

Completed replies now update both conversation context and account-local
consumption estimates. The optional plan choice enables heuristic budget
headroom, clearly separated from confirmed provider quotas. Automatic refresh
requires no Anthropic usage endpoint. The extension itself still uses server
percentages for confirmed remaining quota; local-only tracking cannot reproduce
that knowledge for activity outside Monocode.

## Forks and handoffs

Claude Web uses an independent website conversation with copied context, rather
than reusing or mutating the source thread. Whole forks and selected-message
boundaries retain the local source history. Website carry packets preserve the
original request and bounded recent message excerpts, including both ends of
large generated files; private reasoning and pending actions are not copied.
Saved, readable attachments from that selected history are uploaded again for
a new website thread, with existing size checks. Missing old files are called
out in the carried context. Transfers into or out of the website use this richer packet instead of a short
CLI recap. Saved handoff context survives an unsent/failed turn and is consumed
only after the target provider confirms acceptance. Existing website thread and
account identity checks remain in effect.

## Reader regression coverage

Message identities also come from enclosing turn attributes, and completion
controls may be siblings of the response body within that same turn. This
handles fast replies when old rendered turns disappear and visible message
counts stay flat. User-side copy controls cannot complete an assistant reply.
Native WebKit results are delivered through the foreground callback queue,
avoiding nested GPUI borrows. Account usage observation runs as a separate
owned-page read after the answer and completion have already been delivered;
missing or invalid meter metadata cannot discard the reply. Regression fixtures
cover these cases without sending live prompts.
