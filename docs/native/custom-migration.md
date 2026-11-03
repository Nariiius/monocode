# Custom build migration

The fork can use a separate, persistent copy of the installed app's data. On
macOS the migrated main app uses
`~/Library/Application Support/Monocode Development/`. Its bundle records this
directory explicitly. Local Preview builds take a fresh copy of this setup in
a separate directory for each build. The old production app was moved to Trash;
its data remain at their original path.

## Setup in every Preview build

Local macOS packaging automatically creates a private
`Monocode Preview <build>-<timestamp>-<suffix>` profile when the main profile
exists. It snapshots committed SQLite data, providers and account homes,
settings, project/workspace state, chats, notes, attachments, usage history,
custom pricing and mobile configuration. Path-bound mobile and named Claude
Keychain identities are copied directly to new entries and verified without
printing credentials. Global CLI homes and external project folders keep their
original paths.

Preview-only chats from the last open Preview (or last packaged profile) are
retained. A divergent chat with the same ID receives a new local ID, including
its attachment paths and composer metadata. Unchanged previous copies refresh
from main without creating duplicate chats. Main settings are authoritative;
Preview-only sidecar settings and account files are retained. Usage checkpoints
are rebuilt against the new paths while existing usage and custom rates remain.

The main app/profile and earlier Preview profiles are never overwritten. The
bundle selects its new profile, so quit and reopen Preview after an update to
load both the new executable and copied setup. This is a point-in-time snapshot,
not continuous synchronization. Copied automation definitions are paused and
in-flight ownership is cleared; queued text is retained. An incomplete snapshot
keeps `MIGRATION-INCOMPLETE` and cannot be launched.

Offline checks:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-seed-preview-data.py
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-prepare-preview-build.py
```

Fixture builds explicitly set `MONOCODE_PREVIEW_COPY_SETUP=0`. Main and upstream
distribution packaging do not copy local profiles.

## Copy an existing installation

Build the helper, then run the migration into a **new** destination directory:

```sh
cargo build --locked --manifest-path crates/monocode-gpui/Cargo.toml \
  -p monocode-core --profile native-dev --example migrate_desktop
python3 scripts/migrate-custom-data.py \
  --source "$HOME/Library/Application Support/com.monocode.desktop" \
  --workbench "/absolute/path/to/existing-custom-data" \
  --destination "$HOME/Library/Application Support/Monocode Development" \
  --helper crates/monocode-gpui/target/native-dev/examples/migrate_desktop
```

The script refuses existing or overlapping destination directories. It copies
app-owned files, including account homes, notes, Monos, checkpoints, assets,
mobile settings and any remote/integration configuration files present. SQLite
online backups include committed WAL data and are integrity checked. Disposable
locks, sockets and raw SQLite journal files are skipped. File permissions are
private; executable files and symlinks retain their behavior.

Installed conversations are retained. Custom conversations are merged without
changing their IDs; conflicting IDs stop the migration. The existing custom
native settings sidecar and search cache are retained. If both installations
already have native sidecars, the script stops for explicit reconciliation.
This helper merges the custom `sessions` table, not arbitrary custom tables;
the complete custom database is backed up, so any additional custom-only notes
or automations must be reconciled separately before treating them as migrated.

Desktop localStorage is read through the existing origin-checked reader and
exported to `desktop-preferences.snapshot.json`. The native app reads this file
only for that explicitly migrated directory. Account labels/selections, model
defaults, projects, supported appearance and behavior settings use the normal
desktop-to-native adapters. Inbox state is seeded from the installed app.
Subsequent native edits remain independent. All original preference strings
are retained, including settings whose UI has no native equivalent yet.

The mobile identity is copied directly between OS Keychain entries keyed by
the two configuration paths and verified without writing secrets to disk or
printing them. Existing phone registrations and network settings are preserved.
The original entry is not removed. Named Claude Keychain credentials are not
handled by this helper; profile files alone cannot migrate those sign-ins.
Default provider CLI homes, GitHub CLI authentication, SSH configuration and
global MCP/skill configuration stay in place and are reused by the custom app.

`migration-backups/` contains the installed and prior custom database snapshots.
`migration-report.json` records counts without credentials or chat contents.
An interrupted migration leaves `MIGRATION-INCOMPLETE`; the app refuses to open
that directory. Originals are not modified or automatically deleted.

## Switching applications

Quit the original app before using the custom build as the mobile host: both
use UDP port 38416. If the custom app started while that port was occupied,
restart it after quitting the original app (or retry Mobile Access in Settings).
The transferred identity allows existing phone pairing to be reused, but a real
phone connection still needs to be checked during the cutover. Concurrent
hosting by both apps is not supported by this migration.

This is a point-in-time copy. New chats/settings written by the original app
afterward do not automatically synchronize into the custom app. Discovered
external chats keep their exact original source bindings; this migration does
not silently redirect them to copied provider stores. Search may list both
provider stores if both are present, since their histories can now diverge.

## Verification

```sh
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-migrate-custom-data.py
cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml \
  -p monocode-core --profile native-dev desktop_preferences::snapshot
```

These checks cover WAL snapshots, conversation identity and collisions,
permissions, symlinks, imported account metadata, and native settings remaining
editable across relaunches. They do not validate live inference, external OAuth
refresh, remote machines or a physical phone connection.
