# Cursor subscription usage

Monocode reads the existing Cursor CLI login from the OS Keychain, then legacy
CLI auth.json, then the IDE state database opened read-only. Expired credentials
are not refreshed or written; the user signs in through cursor-agent. Tokens
stay in process memory and request headers and never enter provider metadata,
logs, arguments or saved quota snapshots.

The reader requests Cursor's dashboard usage-summary and current-period-usage
routes using that account's session cookie, Origin and Referer headers. HTTP
redirects are disabled. Split Cursor Models and Other Models pools retain their
billing-cycle resets. For unified or sub-monthly plans, current-period numbers
replace stale monthly summary figures. Missing/disabled pools are not displayed
as zero usage, and team-wide spending is not attributed to the individual.
Unlimited plans show their status without an invented quota bar.

These are account allowances, separate from Monocode's locally recorded session
token history. API prices for the underlying models are not subscription quota.

Verified on 2026-11-10 against the existing signed-in student account. Run the
opt-in read-only check with:

```sh
crates/monocode-gpui/target/debug/examples/provider_smoke cursor --usage
```

The dashboard endpoints are not a stable public CLI contract. Errors identify
sign-in, network, rate limit and unsupported responses without returning a
fabricated quota. No dashboard credentials are sent outside cursor.com.
