# Kiro CLI connection plan

Verified on 2026-11-10 against the installed `kiro-cli 3.1.0`.

## Current result

`kiro-cli acp --agent-engine=v3 --auth-method=cli` negotiates ACP protocol 1
and creates an authenticated session using the existing Builder ID login.
Monocode's native provider passed a real two-turn streaming conversation and
loaded its prior session to recall the first turn. The supervised file-write
check requested approval and completed only after approval; the read-only check
rejected the write and left no file behind.

The native picker reads the authenticated `kiro-cli chat --list-models --format json --agent-engine=v3` catalog (22 models on this account), including real model IDs,
context sizes and the default model. A startup ACP response omitting models is
not the catalog. Model changes use V3 `session/set_config_option` with `model`,
including before a new session advertises that option. Explicit Haiku selection
and resume were live-verified. Supervised and read-only sessions set autopilot
off; permission approvals are one-time decisions.

Account credits are read without inference through `_kiro/account/getUsage` on a
short-lived V3 CLI process. CLI 3.1 implements this documented method without
advertising it in `extensionMethods`; unsupported-method errors get explicit
version guidance. The reader shows actual credit amounts, allowance, remaining
credits, plan, reset date and overage status. Credits are never presented as USD
per million tokens. It does not open or copy Kiro's credential database.

The provider uses the default CLI login. Separate isolated Kiro accounts are not
supported. Credential files are not copied into provider metadata. Cancellation
and all mode/effort combinations have not yet been live-verified.

## Reproduce

```sh
python3 scripts/probe-kiro-acp.py --session
cargo build --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-core --example provider_smoke
crates/monocode-gpui/target/debug/examples/provider_smoke kiro --models
crates/monocode-gpui/target/debug/examples/provider_smoke kiro --usage
MONOCODE_KIRO_MODEL=default crates/monocode-gpui/target/debug/examples/provider_smoke kiro
MONOCODE_KIRO_MODEL=default crates/monocode-gpui/target/debug/examples/provider_smoke kiro --approval
MONOCODE_KIRO_MODEL=default crates/monocode-gpui/target/debug/examples/provider_smoke kiro --readonly
```

The conversation and permission probes make subscription/inference requests.
If login expires, use `kiro-cli login` through the provider's normal flow.

## Sources

- [Official Kiro ACP reference](https://kiro.dev/docs/cli/acp/)
- [Official V3 ACP migration guide](https://kiro.dev/docs/cli/v3/acp-migration/)
- Installed CLI `kiro-cli acp --help` and the live initialization/session probe.

The installed help and online documentation differ on the implicit default
engine. This plan names V3 explicitly and relies on negotiated capabilities.
