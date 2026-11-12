# Freebuff validation connection fix

Patched Freebuff CLI: `0.2.36+monocode.1`, based on the public Freebuff snapshot
`e45a0d2` (Apache-2.0). The patch contains the implementation and regression tests.
The JSON file contains only the original CLI's public build configuration.

The hosted validation POST can fail with a socket-closed/TLS error before a user
message is recorded. After a connection failure, this patch runs the SDK's full
local schema validator if every spawnable agent is included in the submitted
definitions. This graph has no external registry dependencies. Invalid local
schemas and duplicates remain errors. External registry references, HTTP
refusals and server validation errors retain the hosted validator's result.
BYOK and non-Freebuff behavior are unchanged.

Rebuild from the public source checkout on macOS with Bun 1.3.14:

```sh
python3 patches/freebuff/build.py --source '/path/to/freebuff' --output '/path/to/new/output'
```

The build creates an isolated worktree, installs dependencies without install
scripts, runs the validation tests, builds the native CLI and signs it locally.
It does not install the result. Source worktrees remain available for inspection.

Verified 2026-11-10: 58 validation/SDK/bundled-agent tests passed. A real two-turn
conversation through Monocode returned `NATIVE_STREAM_OK` followed by `plum`,
with completion and a conversation ID on both turns.

The installed CLI is `~/.config/manicode/freebuff`; its metadata records the
build version. The previous CLI, WASM and metadata are retained under
`Preview Builds/Freebuff-0.2.36+monocode.1/previous-install`. A newer upstream CLI
can replace this local patch through Freebuff's normal updater; the patch and
rebuild script remain here to review against that update.
