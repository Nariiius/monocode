# Freebuff model discovery

Monocode reads the signed-in account's current catalog from
`https://www.codebuff.com/api/v1/freebuff/models`, using catalog protocol 1 and
the CLI client identity. This replaces the fixed six-model list.

Only open models whose opening date has passed appear as selectable models.
Plan-locked rows stay out of the picker. The server's recommendation determines
the default, with an available fallback when necessary. Model names, effort
choices/defaults and context windows come from the response. Existing in-memory
catalog data remains available if a later refresh fails.

Only stable `m-...` keys enter Monocode's model catalog and saved selections.
Per-account model handles and catalog receipts are never stored in these model
objects; the Freebuff CLI fetches fresh handles when running a selected key.
The model picker does not describe wallet hours as token/API pricing.

The provider passes the selected stable key through `freebuffModelKey` and the
selected effort through `freebuffCatalogReasoningEfforts`, inside its private
invocation configuration. Original Freebuff settings remain unchanged. Legacy
Regular, Fast and Slow selections still resolve; Slow now maps to its distinct
current catalog row rather than the Regular row.

Verified 2026-11-10: the service listed 12 rows, eight open for the current
account: DeepSeek V4.1 Flash Fast, DeepSeek V4.1 Flash, DeepSeek V4.1 Flash Slow,
Solar Mini 4, Solar Pro 4, Glyph Cluster, Nemotron 3.5 Lightning and Beam 1.0.
This inventory is an observation, not a hardcoded list.

## Model sessions and allowance

Monocode retains Freebuff's resume records in a private, model-scoped directory
under `FREEBUFF_CONFIG_DIR/monocode-sessions` (normally
`~/.config/manicode/monocode-sessions`). Equivalent legacy and catalog model IDs
share the same directory. Chats continue to use the original shared history.
A turn holds a nonblocking lock: a concurrent chat using that model is asked to retry after
the current turn finishes rather than silently buying another hour. After a
reply or cancellation, the owned PTY is reaped without `/end-session`; Freebuff's
existing crash-recovery protocol can reclaim that admission on the next send.
Other models and standalone Freebuff terminals retain separate admissions.

The transcript announces an attempted reuse or the possibility of a new session
before sending, and records a durable notice when a new live admission appears,
including its remaining minutes. Provider confirmation and takeover prompts
remain interactive. Turns no longer stop at an arbitrary five-minute deadline;
startup/admission timeouts, cancellation, provider errors and completion remain
in effect. A failed connection retry only occurs before the message is accepted.

Freebuff is now supported by the native usage footer. Its read-only session GET
reports shared session pools, daily Freebucks, wallet balance and reset times.
When a saved instance is available, the GET names it (without a heartbeat or
admission mutation), allowing the server to report its active time remaining.
Server-reported session starts, fractional session units and Freebucks retain
their units: Monocode does not assume a five-start limit is five hours. Missing
quota is shown as unavailable, never as a fabricated allowance. Opening or
refreshing usage cannot purchase, end or renew a session.

Local verification uses fake CLI processes and JSON fixtures only. Live recovery,
quota responses and renewal notices must be checked after the account's exhausted
allowance resets; no live Freebuff requests were made for this change.
