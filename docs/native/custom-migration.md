# Custom build migration

The fork can use a separate, persistent copy of the installed app's data. On
macOS the migrated main app uses
`~/Library/Application Support/Monocode Development/`. Its bundle records this
directory explicitly. New local builds use the separate `Monocode Preview`
directory by default. The old production app was subsequently moved to Trash;
its data remain at their original path.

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
