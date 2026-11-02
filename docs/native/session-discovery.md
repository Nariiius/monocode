# Local agent history

Open Search (Cmd+K on macOS), then select **Agent history**. Existing provider
histories are indexed locally in the background. Enter opens a conversation;
subsequent messages use its original provider session and account. Searching and
previewing make no model requests. Opening a chat can trigger the app's usual
model-catalog discovery.

Search accepts ordinary terms and these optional filters:

```
leopard harness:omp
account:work project:my-api after:2026-10-01 before:2026-11-01
```

The date filters use UTC calendar boundaries. Results are limited to 100 chats.
Refresh by changing the search or reopening Search. Source errors appear above
the results; missing installations do not prevent searching their saved files.

## Sources

- OMP: `PI_CODING_AGENT_DIR/sessions`, or `~/.omp/agent/sessions`; named
  profiles under `~/.omp/profiles` and the XDG config directory are included.
- Pi: `PI_AGENT_DIR/sessions`, or `~/.pi/agent/sessions`.
- Claude: `CLAUDE_CONFIG_DIR/projects`, or `~/.claude/projects`; configured
  MonoCode provider-account homes are included.
- Codex: `CODEX_HOME/sessions` and `archived_sessions`, or `~/.codex/...`;
  configured and installed MonoCode provider-account homes are included.
- OpenCode: `OPENCODE_DATA_DIR/opencode.db`, or the `opencode` directory under
  `XDG_DATA_HOME` / `~/.local/share`.
- Cursor: `.cursor/chats/**/store.db` and the platform's Cursor IDE
  `User/globalStorage/state.vscdb`.

OMP/Pi discovery lists the primary transcripts directly under project buckets.
Nested task/subagent, advisor, `/btw` and side-history artifacts are excluded
from ordinary chat results. Explicitly branched user conversations remain
searchable, including branches with `parentSession` metadata. A normal refresh
also removes auxiliary transcripts indexed by older builds; source files and
previously imported native conversations are retained.

Additional sources can be supplied as a JSON array in the native setting
`session-discovery:sources`. Each entry contains `harness`, absolute `root`,
`account`, and `label`. Roots are provider homes, not project directories.
An OpenCode root must end in `opencode` to resume with its XDG data home.

## Continuity and limitations

OMP, Pi, Claude and Codex JSONL histories retain message identities. OMP/Pi and
Claude graph journals follow the active leaf instead of combining abandoned
branches. OpenCode reads sessions and message text from a read-only SQLite
snapshot including committed WAL data. Tool-only content is not yet projected
into the imported transcript; the original provider retains its full context.

A failed imported-session resume is an error, never an automatic fresh chat.
OMP/Pi and Codex verify the returned provider identity before sending a prompt.
An already-open busy Monocode conversation is reused. External CLI processes
are not universally detectable; finish or stop terminal work before continuing
that same chat in Monocode.

**Cursor is preview-only.** Readable CLI blobs and inline IDE conversations are
searchable, but their graph/encryption and exact continuation have not been
verified. Sending from a Cursor history preview is refused before launching its
provider. IDE histories stored solely as bubble references are not decoded yet.

Reopening an imported conversation rechecks its source. Appended terminal text
is added if the imported Monocode transcript remains unchanged. Local edits or
new Monocode turns are preserved; conflicting branch changes are not replaced.
Already-running Monocode sessions are never refreshed from a search result.

The FTS cache is `session-search.sqlite3` in the native data directory. It can
be rebuilt independently of conversation data, pins and preferences. Provider
files and databases are opened read-only. Oversized individual JSONL records
(over 16 MiB) produce a source error. Changed files are re-parsed; unchanged
files are skipped by size/mtime fingerprints, including SQLite WAL changes.
Gzip and Zstandard JSONL histories can also be read.

## Offline check

From the repository root:

```sh
MONOCODE_NATIVE_DATA_DIR=/tmp/monocode-history-check \
  cargo run --locked --manifest-path crates/monocode-gpui/Cargo.toml \
  -p monocode-core --profile native-dev --example session_discovery
```

This prints counts and source errors without sending prompts or displaying
conversation contents. The chosen directory receives the development database
and search cache. Tests use synthetic, isolated stores.
