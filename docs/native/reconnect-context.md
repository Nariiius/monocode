# Reconnect and copied-context repair

The reported conversation showed two failures: Codex turns ended with Monocode's
120-second reconnect error while the provider was still on attempts 2/5 or 4/5,
and a later `do` received a reply saying the earlier request was missing.

Saved diagnostics confirm the retry statuses, but do not establish whether the
underlying connection failure was local or provider-side.

## Changes

- Explicit Codex recovery allows five minutes without an advancing numbered
  attempt and fifteen minutes for a recovery episode. Duplicate, unnumbered and
  regressing notices cannot renew the stall window. Response progress clears
  recovery; ordinary thinking, tool execution and approval waits have no such
  deadline. Recovery never replays a prompt or replaces the provider thread.
- Portable copies now use the same bounded public conversation excerpts as web
  transfers. They retain the original request and recent messages, reconstruct
  split display rows, and preserve both ends of long messages. Tool payloads and
  private reasoning no longer consume the carry budget. Changed file names and
  attachment paths remain available. The full local transcript is preserved.
- Pending legacy portable seeds are rebuilt from local history before sending.
  A conversation with no provider binding also uses these excerpts, instead of
  dropping all older history when the next whole row exceeds 32,000 bytes.
- A follow-up after a reconnect timeout supplements the existing Codex thread
  with the local conversation context. The provider still receives the user's
  current message once. Historical task boards, approvals and subagents are
  not reactivated.
- Carried history uses a `monocode_history` boundary recognized by Codex's
  original-prompt matching, so the added context does not prevent message edits.

## Verification

Core suite: 1,045 passed, three ignored. Coverage includes advancing and duplicate
retries, total and stall limits, normal idle, approval waits, usage limits, UTF-8
excerpts, and the `do` scenario with large tool/reasoning rows.

Native runtime checks: seven passed, one live OMP test ignored. The recovery
fixture exercises same-thread reconnect, unbound continuation and a legacy copy
against a mock app-server, checking the actual prompt and saved reply. Adjacent
checks cover editing/forking, routed context, provider handoff and follow-up
receipts. The prompt-boundary regression also passed after adding the new tag.

The native macOS `native-dev` build and changed-file formatting checks passed.
The signed Preview was installed at `~/Applications/Monocode Preview.app` with
its existing profile. The previous bundle is retained under
`~/Applications/Monocode Preview Backups/`. Restart Preview to load the update;
the running apps were not interrupted and the main installation was not replaced.

The initial runtime run caught an invalid tool fixture, which was corrected.
Its routed-context test also inherited this live session's task credentials;
the final runtime run cleared only those task variables in the test process.

These changes address Monocode's premature timeout and context truncation.
They cannot guarantee provider connectivity. Already-consumed context inside a
provider session is not rewritten retroactively; pending copies and follow-ups
after a failed reconnect are repaired on their next send.
