# Fork priorities and first delivery

1. **Session discovery** — first development delivery implemented.
2. Keyboard chat navigation and provider-supported rewind.
3. Local goal mode with persistent progress and pause/resume.
4. Model picker metadata and measured performance.
5. Live main/subagent monitoring.
6. Usage dashboard.

Folder workspaces, project boards and expanded provider setup follow these six.
The tiled agent wall comes last; terminal persistence follows later.

## Session discovery

Open the native app, press Cmd+K, and choose **Agent history**. Search existing
OMP, Pi, Claude, Codex and OpenCode text histories and open them using their
original provider binding. Cursor histories are currently preview-only.

See [the usage and limitations guide](docs/native/session-discovery.md).
The development macOS bundle is built at
`crates/monocode-gpui/target/native-dev/Monocode Native.app`.

Verification includes isolated provider-store fixtures, branch/account identity,
compressed archives, terminal append synchronization, refusal of fresh-session
fallback, native search tests, native build-script tests, and an offline scan of
local histories. No live inference was sent to a discovered user conversation.

Strict Clippy on the upstream base reports existing `nonminimal_bool` and
`collapsible_match` findings. Checking with only those two categories allowed
passes; this fork does not suppress them in source or alter unrelated code.
