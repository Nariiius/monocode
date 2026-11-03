# Device installation and build identity

This fork is the user's main Monocode installation at
`/Applications/Monocode.app` (`dev.usemono.gpui`). It uses the migrated data in
`~/Library/Application Support/Monocode Development/`; retain that path because
provider credentials and the phone's Keychain identity depend on it.

New local builds are **Monocode Preview.app** (`dev.usemono.gpui.preview`).
For every local Preview package, copy the main setup into a new private
`Monocode Preview <build>-<timestamp>-<suffix>` data directory and retain
Preview-only chats from the previous profile. The bundle selects that copy.
Providers, chats, projects, preferences, usage, attachments and mobile identity
must be available for review; original profiles remain unchanged. Copied
automation definitions are paused to prevent duplicate runs. Earlier Preview
profiles and bundles are retained. Keep test/new builds separate
from the main app; do not overwrite the main installation as an incidental
build step. To package an intentional main-app update, the macOS bundle script
accepts `main` as its fifth argument. Default local packaging is `preview`.
The explicit `distribution` role exists only for the upstream packaging flow.

The original `/Applications/MonoCode.app` was uninstalled. Do not remove its
`com.monocode.desktop` data: it is a backup and some imported histories retain
exact source bindings into its provider-account homes.
