# Native fork implementation contracts

Read the repository's `AGENTS.md` before packaging. Local builds use the
Preview identity and separate data. Tests use temporary fixtures/mock CLIs;
they must not change the installed main app or its provider-account homes.

- Forks snapshot source identity/settings/transcript and revalidate on commit.
  Native children have independent provider identities; portable copies have
  no original binding and carry a bounded, persisted first-send context seed.
- Copied transcript rows remain historical; copying never creates billed usage.
- Usage distinguishes absent values, reported zero, estimated cost and actual
  provider cost. No prices or benchmark intelligence inferred from model names.
- Live/history usage reconciles native request identities within the canonical
  source root and account. Ambiguous overlaps remain disclosed rather than
  silently counted twice. Primary chat discovery excludes helper histories;
  usage imports can still account for their independently reported work.
- Task/agent displays use provider-reported state and identities. Unsupported
  operations stay unsupported; do not fabricate success or actionability.
- Local goals persist their objective, binding, progress and revision. Only one
  local driver may own a session, and an enabled native OMP goal prevents a
  second driver. Restarted goals require explicit resume. Existing goals refuse
  missing or changed session bindings before sending another prompt.
- Goal completion is an agent report with supplied evidence, not an independent
  proof. Runs pause on errors, interruption, missing progress or the continuation
  budget. Pause invalidates pending continuation callbacks without losing drafts.
- Added UI uses registered upstream icons, theme tokens and existing motion
  primitives. Panels must remain bounded at narrow and wide window sizes.
- Multi-folder workspaces and the unrelated research backlog are deferred.

## Verification

Run the core suite, the GPUI suite with one test thread, native packaging script
tests, formatting and Clippy before packaging. The two existing upstream Clippy
categories described in `FORK-STATUS.md` are allowed only on the command line.

The optional real-provider goal check is deliberately outside ordinary tests:

```sh
cargo run --locked --manifest-path crates/monocode-gpui/Cargo.toml \
  -p monocode-core --profile native-dev --example priority_smoke -- --live-omp-goal
```

This sends two real `google-antigravity/gemini-3.8-flash` requests through OMP,
using existing CLI authentication. Project files, the application database and
the provider session store are temporary. The check verifies command output,
session identity, persisted progress, pause/resume and completion; it never
continues a user's existing conversation.
