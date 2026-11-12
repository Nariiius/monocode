# Priority 2–5 reference-source comparison

Reference checkouts are kept outside the Monocode repository in the workspace's
`Reference Sources` directory. They are read as implementation evidence, not as
instructions for the Monocode workspace. Native Monocode navigation, controls,
theme, focus and persistence rules remain the product interface.

| Reference | Public repository | Inspected commit |
| --- | --- | --- |
| T3 Code | https://github.com/pingdotgg/t3code | `8b44f42b14c8e273156474a924ccf29680dd7857` |
| Orca | https://github.com/stablyai/orca | `974bb4a7cab99cb9735b493d348a33a2b465cd7e` |
| Empryo public engine | https://github.com/proxysoul/Empryo | `c27dac116d2ee1637abfc6634bebf08b5c379454` |

T3 Code and Orca have MIT license files. The inspected Empryo repository has a
Business Source License and describes the public SoulForge engine rather than
the full current desktop application. No Empryo source is copied into Monocode.
Reference comparisons below describe behavior and independently implemented
fixes; any verbatim third-party code incorporated requires its own attribution.

The requested scope remains Priorities 2 through 5 only. Runtime-dependent
features are tested with disposable local fixtures where possible; source
comparison does not establish live provider, device or hardware compatibility.

## Priority 2: context, cache and memory

Inspected Empryo `src/core/llm/cache-support.ts`,
`src/core/context/soul-map-snapshot.ts`, `src/core/context/manager.ts`, and
`src/core/memory/recall.ts` at the commit above. The public engine owns its
prompt construction, cache-prefix lifecycle and embedding retrieval. Monocode
routes through independent provider harnesses, so those internals cannot be
presented as observed provider state. Its inspector keeps supplied-file hashes
and actual request metrics separate from disk inventory, labels configured TTLs
as estimates, and exposes provider controls only when advertised. Memory
retrieval is explicitly local keyword ranking, not an inferred embedding service.
No restricted implementation code was copied or translated.

The comparison also checked Monocode's configuration/persistence boundary:
rapid inspector edits are queued, stale worktree refreshes are discarded, and
project-policy changes merge transactionally against the latest saved settings
so another open inspector's unrelated routes or pins survive. Named-pipe and
special-file sources are rejected before a routed request can block. Regression
coverage is in `diagnostics::tests` and the native inspector policy test.

## Priority 3: document semantics

Inspected Orca
`src/renderer/src/components/editor/csv/csv-text-document.ts`,
`csv-text-document.test.ts`, `csv-serialization.ts`, and
`resources/notebook/kernel-bridge.py`; also T3 Code
`apps/web/src/components/files/NotebookPreview.tsx` and
`DelimitedTablePreview.tsx`. These comparisons concern file behavior and bounded
resource use; Monocode retains its existing native pane/chrome and independently
written document models.

Orca's CSV round-trip cases exposed a concrete Monocode defect: adding a final
empty row to a file without a final newline serialized as only a terminator,
so reopening lost the new row. Monocode now writes that ambiguous final record
as a quoted empty value, preserving it through another parse. The model
regression also covers retaining an empty record after deleting its following
row. Existing lexical quoting, BOM, delimiter, ragged-row and newline tests
remain in place.

T3 Code bounds mounted notebook cells and HTML browsing contexts. Monocode's
bounded table views already page rows and columns and edit large values in a
separate plain-text field. Notebook output mounting and execution remain
separate: opening a saved notebook does not run code, and HTML outputs use
opaque sandbox frames without the application bridge. The local Jupyter bridge
has explicit execution trust, environment selection, interrupt and shutdown.
Reference behavior is evidence for targeted regression checks, not a claim that
T3's read-only notebook viewer and Monocode's executable editor are identical.

The follow-up fixes preserve each CSV record's original CRLF, CR or LF terminator,
including mixed files, through native loading and structured saves. Newly added
records use the file's preferred terminator. Notebook editing now mounts at most
20 cells per page while execution results for offscreen cells remain in the
notebook model. Outputs appear in batches of ten; rich HTML is opened explicitly
in an opaque sandbox, with at most sixteen active frames. Paging, offscreen
execution, mixed terminators and output limits have executable regressions.

## Priority 4 — computer use and emulator bridges

Inspected Orca files at the commit above:

- `src/main/computer/computer-provider-action-validation.ts`: app/window-specific
  targets and validated actions.
- `src/main/emulator/android/android-capability-operations.ts`,
  `android-adb-result.ts`, `android-permissions.ts`, `android-logcat.ts`: runtime
  permission operations, one-shot filtered log reads, and tool-level failures
  that can occur despite a successful subprocess exit.
- `src/main/emulator/simulator-device-hub-input.ts`: simulator input may be
  blocked by another controller; availability is runtime-dependent.
- Empryo `src/types/index.ts`, `src/core/agents/forge.ts` and
  `src/core/llm/provider-options.ts` expose provider computer-tool options in the
  inspected public engine; they do not establish full desktop-manager parity.

No reference UI or restricted Empryo implementation was copied. Monocode keeps
its native application page, fields, focus, tab navigation, Stop control and
profile-owned MCP endpoint. Its controller has explicit app/device grants,
secure text over stdin, bounded actions, stale AX reference checks, process-group
cancellation, and recorded timing with app/window identity resolution.

This comparison found and corrected three concrete Android gaps independently:

1. Runtime permission grant/revoke and bounded logcat reads now have native
   controls and typed MCP actions. Package/permission identifiers and log filters
   are validated, and logs stop after at most 2,000 lines.
2. Install, launch and UI-dump output is checked for reported failures even when
   adb exits successfully. A rejected action is not presented as complete.
3. Every accessibility dump uses a unique device filename, checks completion,
   reads the new XML only, and removes its temporary file where cancellation
   permits. The manager now displays XML/log results as well as screenshots.

The final audit also requires uiautomator's completion message to name that
exact new file; empty output or a previous path is rejected. A failed file read
still attempts cleanup before reporting its error. Regression coverage includes
both the Android tool's historical `hierchary` spelling and stale-path rejection.

Platform command semantics were checked against the
[Android adb reference](https://developer.android.com/tools/adb) and
[Android logcat reference](https://developer.android.com/tools/logcat).
Simulator touch, text, gestures, buttons, rotation and accessibility reads use an
optional idb adapter pinned to a selected UDID, following the
[idb UI command reference](https://fbidb.io/idb/ui/) and
[UDID examples](https://fbidb.io/idb/guided-tour/). Lifecycle and captures use
simctl. Missing dependencies or OS grants remain explicit in Monocode's manager;
opening the page never grants OS control or operates a live device.

Validation covers grants, secure recording redaction, recorded timing, stale
completion rejection, process cancellation, app/window replay identity, adb
semantic failure handling, permission/filter bounds, and MCP authorization.
Live accessibility actions, background input, connected devices and OS permission
prompts remain user-environment checks; comparing source does not verify them.

## Conversation link routing

Orca's `browser-link-destination.ts`, `link-open-request.ts`, and
`app-http-link-open.ts` were inspected for worktree identity and stale requests.
Monocode independently routes HTTP conversation links through its shell using
an opt-in per-worktree browser preference. Option-click inverts that choice;
the transcript menu also offers explicit Monocode/System Browser destinations.
The default remains the system browser. Credential-bearing URLs are rejected
by the shared browser address validator. Each click captures its worktree and
navigation revision, and a newer click supersedes a pending preference read.

## Priority 5 — embedded browser and design mode

Inspected Orca's `browser-address-bar-suggestions.ts`,
`browser-link-destination.ts`, `browser-devtools-dock.ts`,
`BrowserDevToolsDock.tsx` and CDP screenshot helpers at the recorded commit.
Its MIT license permits inspection; these additions use independently written
Rust/GPUI controls and WebKit bindings, without importing its React interface.

The comparison led to these changes in Monocode:

- The native address field offers at most six distinct matching recent URLs,
  newest first, excluding internal schemes and credential-bearing URLs.
- Design annotations capture the selected element's visible rectangle instead
  of attaching an unrelated full-page image. Coordinate validation rejects
  invisible/invalid elements, clips to the viewport, scales local WebKit
  snapshots and accounts for remote page scroll offsets.
- Console/network/DOM tools have a draggable native divider and a separate
  native tools window. Page hit testing is suspended during the divider drag
  so a WebKit child cannot swallow it. The system Web Inspector remains
  available for full engine debugging.
- Conversation link routing has an explicit worktree preference, defaults to
  the existing system browser behavior, and supports a modifier override.
  Opening a link waits for the correct profile load; a failed profile load
  cannot reuse or autosave another worktree's tabs. Agent ownership still
  prevents an unsolicited navigation.

Regressions cover worktree preference isolation, URL suggestion ordering and
redaction, capture clipping, queued link replacement and agent ownership.
The existing remote-browser smoke test exercises a disposable local Chrome
DevTools connection; it does not establish external FIDO hardware, third-party
site compatibility or live remote-host configuration. WebKit content-script
extensions expose supported scripts only, rather than claiming Chromium
background-worker or extension-API compatibility.
