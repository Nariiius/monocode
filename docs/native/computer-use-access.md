# Computer Use access

The desktop manager offers Manual, Agent and Full computer controls.

- Manual lists visible application windows for local operation.
- Agent grants the selected application only. Other apps are refused.
- Full computer explicitly grants the agent access across desktop applications,
  including window discovery, inspection, screenshots, typing and pointer actions.
  No application selection is required. iOS and Android retain separate grants.

Stop revokes every grant and invalidates stale actions and accessibility references.
Opening or minimizing the pane does not create or expand a grant. Closing the
manager revokes control. Full computer is an in-memory choice, not a saved default.

The window picker uses visible, nontransparent standard windows. Thin helper
surfaces are omitted; unnamed backing surfaces are hidden when the app has a
named window. Untitled apps get one representative window. Matching duplicate
surfaces are collapsed, while distinct document windows remain available.

Agents should read the CLI help from the Preview executable; the main installed
app does not acquire these capabilities until it is intentionally updated.
