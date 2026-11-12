# Device installation and build identity

This fork is the user's main Monocode installation at
`/Applications/Monocode.app` (`dev.usemono.gpui`). It uses the migrated data in
`~/Library/Application Support/Monocode Development/`; retain that path because
provider credentials and the phone's Keychain identity depend on it.

New local builds are **Monocode Preview.app** (`dev.usemono.gpui.preview`).
Reuse the installed Preview's existing data directory for local updates so
Claude Web sign-in, chats and context survive. The user explicitly requested
no more fresh profiles or repeated sign-in on 11 November 2026.
Create a fresh private setup only for a first installation or explicitly
requested isolated testing; retain Preview-only chats when copying a setup.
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
