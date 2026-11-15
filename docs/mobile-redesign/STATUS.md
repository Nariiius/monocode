# Mobile redesign verification status

The goal is blocked on runtime-review access: finish the agreed release, test
it, then present a review build for feedback. Implementation is in the working tree; there is no release or
production-acceptance claim yet.

## Work and acceptance

- [x] Implement the sessions home, Files entry and Usage/Limits navigation.
- [x] Add the agreed preview readers, including native PDF/video and sandboxed HTML.
- [x] Share composer completions with desktop and handle asynchronous native catalogs.
- [x] Add message edit/fork/retry with desktop eligibility and guarded history changes.
- [x] Expose Activity and Queue/Steer with revision checks and receipt deduplication.
- [x] Finish the full mobile and desktop automated validation gates against final source.
- [x] Build and inspect the new iOS native client.
- [x] Verify iPhone simulator UI, gesture navigation, swipe-to-files, and file preview readers.
- [ ] Verify narrow/wide, light/dark, keyboard, native transcript and older-desktop states.
- [ ] Verify a real paired desktop and reconcile Usage/Limits, files and chat controls.
- [x] Present the final review build and any material remaining limits to the user.

## Verified automated checks

- `npx tsc --noEmit`: passed on the final mobile source.
- `npx expo lint`: passed without warnings.
- `npx vitest run`: 277 tests passed across 43 files, including the cross-tree
  watch protocol suite, message menus, queue/reconnect/conflict behavior,
  completion polling, file-transfer cancellation and UTF-8 boundaries.
- `npx expo-doctor`: all 21 checks passed after aligning SDK 57 patch versions.
- `npm run native:check`: passed (30 build-script tests; 1,093 core tests;
  1,139 app tests; 3 integration tests), including formatting and strict Clippy.
  The standard suites retain 3 core and 23 app ignored tests; this is not a
  claim that every opt-in test was executed.
- `scripts/test-native-codex-workflows.py`: all three hermetic provider workflows
  passed, including phone-triggered native rewind, desktop edit/fork and retry.
- `npm run native:ios`: rebuilt all three native-link targets successfully.
- iOS development JavaScript export: 2,654 modules bundled, assets copied.
- All nine SVG drafts parse as XML. `git diff --check` passes.
- Desktop native-dev build, Preview packaging and strict signature verification:
  passed. The package points to the existing `Monocode Preview` directory.
  The installed old Preview bundle referred to a missing historical profile;
  packaging therefore explicitly reused the surviving existing profile and
  disabled setup copying. No profile was created or reset.
- The iOS simulator native build and final SDK-patch rebuild passed. The review
  app is `artifacts/mobile-demo-build/Build/Products/Debug-iphonesimulator/MonocodeDemo.app`.
- Review archives are under `artifacts/mobile-redesign-review/`. These remain
  development builds; the iOS client loads its JavaScript through Metro.

Logs are in `artifacts/mobile-redesign-*.log`. These are automated/source checks;
manual simulator and real-pairing acceptance remains pending.

## Review access

The user requested that the agent test the iPhone simulator only. Desktop
Monocode Preview validation is delegated to the user and will be covered by a
manual checklist after simulator review. Desktop OS permissions and simultaneous
grants are no longer requested.

The final `dev.usemono.mobile.demo` client was installed and launched, and Metro
started on localhost:8081. UI acceptance has not yet been established. The user
must switch Computer Use from Full computer to the iPhone 17 Pro simulator
(`075C5078-8484-4EA0-B6B0-1B555B653B76`) only; the latest simulator request still
returns “outside the application's or device's agent grant.” The task board is
connected and reflects this simulator-first plan.

The main app and its data are preserved. Desktop review builds use Preview and
its existing profile; the iOS demo uses its separate bundle identifier. The
first-release exclusions remain those in HANDOFF.md §12 and FORMAT-SUPPORT.md.
