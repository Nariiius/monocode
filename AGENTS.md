# Device installation and build identity

This fork is the user's main Monocode installation at
`/Applications/Monocode.app` (`dev.usemono.gpui`). It uses the migrated data in
`~/Library/Application Support/Monocode Development/`; retain that path because
provider credentials and the phone's Keychain identity depend on it.

New local builds are **Monocode Preview.app** (`dev.usemono.gpui.preview`) with
their own **Monocode Preview** data directory. Keep test/new builds separate
from the main app; do not overwrite the main installation as an incidental
build step. To package an intentional main-app update, the macOS bundle script
accepts `main` as its fifth argument. Default local packaging is `preview`.
The explicit `distribution` role exists only for the upstream packaging flow.

The original `/Applications/MonoCode.app` was uninstalled. Do not remove its
`com.monocode.desktop` data: it is a backup and some imported histories retain
exact source bindings into its provider-account homes.
