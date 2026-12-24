# Monocode mobile

The Expo app lives in this directory and has its own npm dependencies and lockfile. The app pairs with the desktop over QUIC and shows its real workspace. Use a Node.js LTS release for development.

## Run locally

From the repository root:

```bash
cd mobile
npm ci
npm run ios
```

`npm run ios` first builds the Rust connection library, then creates and installs the development build in an iOS simulator, then starts Metro. It requires Xcode 27.1 or newer (including the iOS 27.1 SDK for hinge observation) and an installed iOS Simulator runtime (Xcode > Settings > Components). For Android, install Android Studio and start an emulator, install an Android NDK, set `ANDROID_NDK_HOME`, then use `npm run android`. Rust and rustup must be installed for both platforms. Use `npm run ios -- --device` or `npm run android -- --device` to build for a connected physical device. A physical iPhone needs Developer Mode enabled and a unique `ios.bundleIdentifier` in `app.json`.

After the first build, use `npm start` for everyday TypeScript and JavaScript changes. Press `i` or `a` in the Expo terminal to open the installed development build in a simulator or emulator. Rebuild after adding native modules, changing `app.json`, or upgrading Expo. Regenerate native folders with `npx expo prebuild --clean` before rebuilding in those cases. The generated `ios/` and `android/` folders are ignored by Git.

## Rebuild on a connected iPhone

The weekly local rebuild used for the iPhone can be run from Monocode's project
root with:

```sh
cd mobile
npm run rebuild:iphone
```

The command builds the Rust transport for a physical iPhone, regenerates the
ignored iOS project from the current Expo config, then builds and installs a
standalone Release app. The JavaScript bundle is embedded, so Metro is not
needed after installation. If more than one device is connected, set
`IOS_DEVICE` to the intended device name or UDID, for example
`IOS_DEVICE="Sai's iPhone" npm run rebuild:iphone`.

For local signing, it defaults to `com.saitarun.monocode`, the bundle ID used
by the earlier Personal Team build. This overrides the production bundle ID
only for this local command; EAS builds continue to use the ID in `app.json`.
If that Personal Team ID is no longer available, choose one in Xcode that the
team can register and pass it as `IOS_BUNDLE_IDENTIFIER` when running the
command. Reusing the installed app's ID updates that app; a different ID
installs a separate app.

The Live Activity extension has its own provisioning profile under the same
team. The first build with the extension needs your existing Apple Account
signed in under **Xcode → Settings → Apple Accounts** so Xcode can provision
the `.activity` bundle ID.

For a physical install, connect and unlock the iPhone, trust this Mac, and keep
Developer Mode enabled. Xcode must have a valid Apple development team selected
for the app's bundle identifier; a free personal team is enough for local
development signing. The first install may also ask you to trust that developer
certificate on the phone. The script removes the `aps-environment` entitlement
that the Expo Notifications plugin adds, because personal teams cannot sign
APNs. As a result, remote push delivery is unavailable in this local build;
the app's local notification fallback remains available. TestFlight/App Store
builds retain the APNs entitlement and use the separate EAS production workflow
below. The script does not switch to demo mode. It cleans and recreates only the
generated, Git-ignored `ios/` project; source files and app data are left alone.

The routes are in `src/app/`:

- `_layout.tsx` gates the workspace behind pairing and keeps one navigation stack inside `WorkspaceLayout`. A projects/recent-sessions sidebar appears when the container has at least 740 points of usable width; narrower containers keep compact navigation. This width-based behavior also applies to tablets and wide Android windows.
- `project/[projectId]/index.tsx` is the new session screen for a project.
- `project/[projectId]/session/[sessionId].tsx` is a session transcript.
- `mono/[monoId].tsx` is a mono's conversation.

On iPhone Duo running iOS 27.1 or newer, folding in portrait to an opening of about 120° or less focuses the visible chat composer. A slight bend does not trigger it; opening past 150° rearms it. Dismissing the keyboard keeps it dismissed until you leave and re-enter that posture. Folding while the composer is unavailable or a sheet/menu is presented does not defer focus until later. Other devices keep manual keyboard focus. In Device Hub, disable **Device → Keyboard → Simulate Hardware Keyboard** to test the onscreen keyboard.

The sidebar and pane resizing preserve the mounted conversation and draft. Native transcript scroll anchoring still needs simulator/device validation; mocked React tests establish component identity rather than native scroll offsets.

## Pair with desktop

Run the desktop app from the repository root, open **Settings → Mobile**, enable mobile access and choose **Pair device**. Scan the code in the mobile app, then choose the projects and monos to include. You can select nothing and choose later. **Mobile Settings → Projects and monos** changes the selection at any time; choices are remembered per desktop, including after reconnecting.

Pairing codes expire after 15 minutes and work once. The shared Rust module uses QUIC and mutually authenticated TLS 1.3, with the desktop identity pinned by the code. Long-lived private keys are stored in the desktop OS keyring and the phone’s SecureStore. Desktop settings list paired devices and let you revoke them. Selection controls what appears on the phone; a paired device has workspace access.

Remote connections go directly to the desktop. Automatic NAT-PMP/UPnP router mapping is enabled when mobile access is first enabled. A restrictive router or carrier NAT can require a reachable VPN address or manual UDP forwarding to port **38416**. Configure the remote address before generating a code. The desktop must remain awake and running.

Workspace lists refresh while the phone is active. Opening a conversation reads recent history from the desktop and supports paging back through older turns, active conversation updates, text sending, starting sessions and stopping turns. Updated native hosts expose structured questions that can be answered from the phone; tool approvals still require the desktop. The changes view supports diff inspection, staging, commits, push/pull and pull-request actions when the host advertises them. The app retains the workspace list for offline navigation and keeps failed-send drafts; it does not queue commands offline.

### iPhone session Live Activity

In the rebuilt iPhone app, turn on **Settings → Notifications → Session Live Activity**. The Lock Screen and expanded Dynamic Island show up to four sessions from your selected workspace, with titles, projects, and status. Approval and input requests come first, followed by running and recently ended turns. The counts include every active session and request for attention. Tap the Lock Screen card to open its first session, or tap a specific row in the expanded Dynamic Island.

The activity starts while Monocode is open and keeps the last session status on the Lock Screen. It marks the status stale after about a minute without a refresh. Reopen Monocode to pick up changes from the paired desktop. The Personal Team build has local Live Activities and no Apple push entitlement. Session alert preferences are separate.

The transport is an Expo local native module in `modules/monocode-link`, built by `scripts/build-native-link.mjs`. **Expo Go cannot load it**; rebuild the development app after changing native code. `npm run native:ios` and `npm run native:android` build the library separately. Generated native libraries and platform folders are ignored by Git.

## Switch provider accounts

Tap the model in the composer, then **Account**, to choose a Claude Code or Codex profile saved on your desktop. Each provider keeps its own selection. Choosing another account from an existing chat opens a new conversation with the same model and permissions; the original stays in history. Add accounts and complete sign-in in desktop **Settings → Accounts**.

The account card also shows the desktop footer's usage windows, percentages and reset times. Tap **Refresh** or pull down in the model picker to reload usage for the provider's accounts.

## EAS development builds

Run EAS commands from `mobile/`. The iOS development and production profiles pin the Xcode 27.1 build image in `eas.json`; the simulator profile inherits it. Changes to the native transcript or hinge observer require a new native build, rather than only an EAS Update. The build input must include the root Cargo workspace and its path dependencies. The `eas-build-pre-install` hook installs the pinned Rust toolchain and builds the native transport before CocoaPods/Gradle runs.

The `development` profile builds for Android or physical iOS devices; `development-simulator` builds for the iOS simulator. EAS requires an Expo account, and physical iOS distribution requires Apple signing credentials.

```bash
npx eas-cli@latest login
npx eas-cli@latest build --platform ios --profile development-simulator
# or: npx eas-cli@latest build --platform android --profile development
```

Install the completed development build, then run `npm start` to connect it to Metro.

## Check the project

```bash
npx tsc --noEmit
npm run lint
```

The desktop app at the repository root remains a separate npm project.


## Local UI demo

Set `EXPO_PUBLIC_DEMO_MODE=1` for both prebuild and Metro to review sample
projects, recent sessions, transcripts, file changes and model choices without
pairing a desktop. The config gives this build the separate **Monocode Demo**
name and `dev.usemono.mobile.demo` iOS bundle identifier.

The demo uses local data and canned replies; it never connects to a desktop or
model. It is disabled in release JavaScript bundles. Normal builds without the
flag keep the existing pairing flow. To start Metro for an installed demo build:

```sh
EXPO_PUBLIC_DEMO_MODE=1 npm start -- --dev-client
```


The redesign adds native PDF, video and HTML preview dependencies. Rebuild the
native client after updating dependencies; an older installed client cannot load
these modules or the new iOS message-action flag through JavaScript alone. The
native transcript and JavaScript fallback both expose guarded edit/fork actions;
retry is available for eligible failed turns through the session menu.

Run `npx vitest run` alongside typecheck and lint. The Vitest configuration allows
only the repository parent needed for `tests/mobile/` protocol round trips.
Current acceptance evidence and pending device checks are recorded in
[`docs/mobile-redesign/STATUS.md`](../docs/mobile-redesign/STATUS.md).
