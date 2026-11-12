# Monocode Native preview

Monocode Native is the experimental Rust + GPUI app. The production app still
uses React/Tauri. Native builds have their own Cargo workspace and lockfile.

For this local fork, the native app is the main installation. Its additions and
remaining limits are in the [feature guide](fork-features.md) and
[fork status](../../FORK-STATUS.md). Upstream preview status remains separate.

## Requirements

- Node.js 22+ and a current stable Rust toolchain.
- On macOS, Xcode with macOS components.
- Linux core checks need D-Bus headers and pkg-config (`libdbus-1-dev` and
  `pkg-config` on Debian/Ubuntu).
- At least one installed, signed-in agent CLI. See [provider setup](../providers.md).

The native commands do not require `npm install` or a frontend build.
macOS is the primary preview target. A Linux ARM64 source build has been
smoke-tested in a VM; Linux x64 packages and Windows GUI interaction still need
runtime testing. See [preview limitations](parity.md).

Fenced `mermaid` blocks render as native diagrams in Markdown previews and
conversations. See [Mermaid diagrams](mermaid.md) for examples and limitations.
For interactive visuals, use `/visualize` in an idle local desktop conversation
or ask a Mono directly. See [session visuals](visuals.md) and the
[preview release notes](preview-release-notes.md).

## Local agent history

Search → **Agent history** finds saved CLI conversations across providers. See
[session discovery](session-discovery.md) for sources, filters, resume behavior
and current Cursor preview limitations.

## Monos

A Mono's **Overview** tab brings together its current activity, a contribution
calendar, today's work, upcoming habits and new documents. **Sub-agents** lists
the sessions it launched, with their model, provider, checkout and state. Monos
are prompted to delegate longer tasks to background sessions, whose final
reports return to the Mono chat.

Contribution counts come from the Mono's sessions, including saved history:
commits and pull requests opened, merged or reviewed through supported agent
tools. Opened pull requests are checked for later merges through the GitHub CLI.
Records are stored in `monocode.db.gpui.sqlite3` alongside native preferences
when using the installed desktop database.

In the Mono's **Settings → General → Heartbeat** section, **Check in on its own**
controls inactivity checks. They are enabled by default with a 30-minute quiet
interval; choose 15 minutes, 30 minutes, 1 hour or 2 hours, or turn them off.
While the native app is running, an idle Mono with an existing conversation can
review sessions, notes and inbox changes in its assigned projects and suggest
up to two follow-ups. It can also perform recurring checks already described
in its soul's standing instructions. New work is proposed for the user to accept.

Heartbeats keep the Mono's selected permission mode and use its provider account,
with a smaller model when its catalog offers one. Quiet checks leave no report
or retained side session, and repeated quiet results extend the interval up to
four hours. Recent suggestions and the last check time are saved in the Mono's
`heartbeat.json` file to avoid repeating
the same follow-ups after a restart. Scheduled habits take priority over
heartbeats. Live scheduler and provider behavior still need broader testing;
see [verification](verification.md).

## Develop

From the repository root:

```sh
npm run native:dev
```

Development uses a separate database. To open a particular project:

```sh
npm run native:dev -- --cwd /path/to/project
```

Type `r` then Enter in the terminal to rebuild and restart. The current app stays
open until the new build succeeds. Ctrl+C stops the app and runner. There is no
hot reload or automatic rebuild on save.

On macOS, the command packages and launches `Monocode Preview.app`. Other
platforms launch the executable directly.

## Build

```sh
npm run native:build
```

This creates an optimized preview without launching it. Local macOS builds use
separate preview data and never replace the main app automatically.

When the main setup exists, macOS packaging creates a fresh private
`Monocode Preview <build>-<timestamp>-<suffix>` data directory, retains earlier
Preview chats and pauses copied schedules. See [custom migration](custom-migration.md).

On macOS, open:

```sh
open "crates/monocode-gpui/target/release/Monocode Preview.app"
```

The preview has a separate name and application ID (`dev.usemono.gpui.preview`)
so it can be installed alongside the main Monocode. Local source builds are signed locally, without
Apple notarization or configured automatic updates. Linux and Windows builds
produce a standalone executable
under `crates/monocode-gpui/target/release/`. `CARGO_TARGET_DIR` and
`CARGO_BUILD_TARGET` can change these output paths.

The **Monocode Native Preview** GitHub Actions workflow runs checks and build
verification.

## Data and configuration

Without a per-build profile or explicit override, development stores `monocode.db` under:

| Platform | Development directory |
| --- | --- |
| macOS | `~/Library/Application Support/Monocode Preview/` |
| Linux | `$XDG_DATA_HOME/Monocode Preview/`, or `~/.local/share/Monocode Preview/` |
| Windows | `%LOCALAPPDATA%\Monocode Preview\` |

`MONOCODE_NATIVE_DATA_DIR` overrides this development directory.
For an explicit copy of installed accounts, settings, conversations and phone
pairing into a separate custom build, see [custom migration](custom-migration.md).

The main custom macOS app remains at `/Applications/Monocode.app` with identity
`dev.usemono.gpui`. Its bundle selects the migrated `Monocode Development`
directory, retaining account credentials and phone Keychain paths. Explicit
`--monocode-data` or `--monocode-db PATH` options can select other stores.
The upstream distribution packaging path explicitly retains its original app
identity and desktop data mode; it is separate from local fork builds. The app
uses the existing desktop schema and session IDs. GPUI preferences are saved
beside the database in `monocode.db.gpui.sqlite3`.

Supported desktop preferences and workspace state are read from the installed
app's webview localStorage on macOS and Linux. The Windows WebView2 reader is
implemented and covered by synthetic fixtures on Linux; reading a real Windows
profile remains unverified. Native preference edits are stored separately.
Some desktop layout concepts still need native support; see
[preview limitations](parity.md).

The Windows reader always opens a temporary copy of localStorage. Copying while
Tauri is writing is best-effort: an inconsistent copy can leave desktop
preferences incomplete or unavailable for that launch. Close Tauri before
starting GPUI for the first time. See [verification](verification.md) for
recorded checks.

To inspect the installed database without opening a window or changing it, use
the executable from a release build:

```sh
crates/monocode-gpui/target/release/monocode-gpui --monocode-data --check-data
```

On Windows, the terminal prefers PowerShell 7 (`pwsh.exe`), then Windows
PowerShell (`powershell.exe`), with `COMSPEC`/`cmd.exe` as the fallback. A `SHELL`
environment variable pointing to an installed native executable overrides this
order. Missing executables and Unix-only shell paths are ignored.

Provider CLI paths can be changed in Settings → Providers. CLI authentication
continues to use each provider's existing sign-in.

## Checks and fixtures

```sh
npm run native:check
```

This runs the script tests, Rust formatting, strict Clippy and native tests.
See [verification](verification.md) for individual commands, optional provider
checks and the latest recorded results.

A synthetic long-history fixture uses development data and makes no provider
request:

```sh
MONOCODE_NATIVE_DATA_DIR=/tmp/monocode-native-lab npm run native:dev -- --fixture
```

Fixtures are refused with production data. Use a fresh temporary directory when
you want an empty fixture store.

## Contributing

See [architecture](migration.md) for the crate boundaries and renderer patches,
and [preview limitations](parity.md) for remaining work. The
[session visuals guide](visuals.md) documents the agent-facing visual API and
examples.
