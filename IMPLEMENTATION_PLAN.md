# Rust MCP gateway executable plan

## Outcome and entry conditions

Implement a standards-based local gateway that starts upstream MCPs only when
selected and keeps the initial model-visible tool surface small. This plan is
self-contained with PRD/decisions/validation in this repository. No source code,
Cargo package, dependency downloads, gateway installation, or live config changes
exist at initial preparation. Work does not depend on capability-router.

Baseline paths: Codex user config is `~/.codex/config.toml`; plugins were cached in
`~/.codex/plugins/cache/`; user skills in `~/.agents/skills`. Do not dump credential
files or unrelated config values into logs. Inspect only relevant configuration.
Use `git status --short` and read `HANDOFF.md` on every resumption.

## Architecture and minimum interfaces

Start with one Cargo package exposing a binary plus a testable library. Modules:
config (typed parsing, policy, reload), catalog (offline metadata/search), upstream
(transport/auth/session state), gateway (MCP interface), and codex (setup/rollback).
Split crates only if a concrete boundary requires it. Rust executable helpers only.

CLI commands: `serve`, `check`, `status`, `auth login <server>`, and
`setup codex --dry-run|--apply|--rollback <backup-id>`. Serve uses stdio; logs go to
stderr, never protocol stdout. Default config is
`$XDG_CONFIG_HOME/mcp-gateway/config.toml`, with normal `~/.config` fallback.
State/cache/auth paths follow XDG; secrets use restricted permissions and explicit
references, never generated plaintext examples or catalog fields.

Gateway MCP tools:

- `search { query, limit? }`: bounded matches containing server ID, description,
  capability keywords, transport, and connection state. Default limit 5, maximum 20.
  No upstream initialization or full schema return.
- `describe { server, tool? , query?, limit? }`: connect the selected server if needed;
  return one named schema or a bounded metadata match list to narrow tool selection.
  A bounded selected-server schema lookup must not dump all servers' definitions.
- `call { server, operation, name, arguments }`: operation is one of tool call,
  resource read, or prompt get. Validate the operation-specific payload and target
  policy, then forward it through the corresponding SDK method. Resource identity
  is its URI; prompt/tool identity is its name. No arbitrary protocol-method tunnel.
- `status { server? }`: sanitized connection/config/error state without connecting.

Use structured MCP error/result paths and preserve SDK content blocks. Never
flatten images, resources, or structured content into an unexplained string.
Policy keys include server, operation, and target identity; no cross-server ID reuse.

Configuration has a version plus a server map. Each server declares a stable ID,
human description/keywords, transport, command/argument vector or URL, optional
cwd/env/header references, timeout, and explicit operation policies. Use argument
vectors, not shell command interpolation. Resolve env references only on activation.
No credentials are returned by check/status. Default execution policy is deny;
configuration validation explains what must be permitted before use.

Initially use a 30-second connection timeout, 60-second call timeout, and maximum
8 concurrent calls per server with a bounded queue of 32. Make these configurable.
Cap serialized results at 4 MiB by default and return an explicit too-large error
rather than silently corrupting content. Compare these limits against real fixtures.

Use states disconnected, connecting, ready, failed, closing. A per-server shared
connection attempt prevents duplicate startups. Cancellation/timeout must release
permits and clean up failed initializations. Failed or timed-out calls are not
automatically replayed. Reconnect on a later explicit describe/call only.
No idle shutdown in the first release; close connections at session shutdown.

Reload configuration on each discovery/activation boundary after checking file
change. Validate the full new snapshot before atomic replacement; retain the last
valid snapshot on errors. Removed/changed connections stop accepting new calls,
drain existing calls, then close. New servers remain disconnected. A gateway must
never register itself as its own upstream.

## Milestones and acceptance

- [x] M0 — Establish SDK and Codex feasibility.
  Recheck Rust/Codex versions, SDK requirements/advisories, and effective MCP config.
  Prototype gateway initialize/list-tools and one fake stdio upstream. Prove that
  Codex sees the fixed tools and a later describe/call can activate the fake server
  in the same session. Inspect how Codex approves generic gateway calls. Record
  limitations before migrating any real integration. If a required SDK version
  needs a newer toolchain, pin a supported Rust toolchain and explain the change.
- [x] M1 — Bootstrap package, config, offline catalog, and policy.
  Add sanitized fixtures and typed validation. Search/status start no upstreams.
  Exercise valid/invalid config, unknown targets, policy denial, and atomic reload.
- [x] M2 — Implement lazy stdio lifecycle and fixed tools.
  Build a Rust fixture MCP exposing deterministic tools and a mutation counter.
  Exercise activation, schema narrowing, reuse, concurrency, cancellation, errors,
  process cleanup, content fidelity, and non-replay of ambiguous mutations.
- [x] M3 — Add Streamable HTTP and authentication.
  Use Rust mock HTTP/OAuth servers, test env/header auth and independent OAuth login,
  expiration, logout/reauthentication, redirect handling, and credential isolation.
  Implement resource/prompt operations with explicit policy and feature checks.
  Declare unsupported server-to-client capabilities honestly.
- [x] M4 — Implement conservative Codex setup and rollback.
  Inventory effective local/plugin/host registrations. Generate a sanitized migration
  report and dry-run diff. Keep inherited sandbox/approval settings unchanged. Apply
  only proven configuration changes with backups and restricted file permissions.
  Verify actual startup counts and tool permissions, not just generated config.
  Rollback restores gateway-owned edits without overwriting subsequent user changes;
  conflicting edits produce an actionable conflict report rather than clobbering.
- [x] M5 — Validate and commit Codex release.
  Complete VALIDATION.md, build release binary, add portable setup/usage documentation
  to existing docs, run checks and dependency audit, perform live acceptance, inspect
  tracked files for secrets/machine artifacts, update handoff, and commit verified work.
  Report unsupported integrations and measurements. Do not label incomplete migration
  as universal success. Future adapters begin only after this release commit.

## Verification commands

Run in this repository once Cargo files exist:

    cargo fmt --all -- --check
    cargo clippy --all-targets --all-features -- -D warnings
    cargo test --all-targets --all-features
    cargo build --release
    cargo audit

Use the published audit tool when available; otherwise record its absence and
obtain it through normal permission rules. Never mark an unrun audit as passed.
If compilation needs dependencies/network, use normal sandbox escalation rather
than bypassing it. Integration tests use controlled fixtures and temporary homes;
they must not modify live user config or call billable production endpoints.

## Continuity and recovery

After each milestone update the checklist, DECISIONS.md, HANDOFF.md, and validation
evidence. Include commands, observed outcomes, and reproducible failures. A clean
checkpoint has no abandoned test servers or half-applied migrations. Source may
be committed incrementally; the Codex release commit requires all acceptance gates.
Do not publish, create a remote, or choose a license without resolving those choices.

M4 addition: setup passes its exact Codex config path to serve. Runtime discovery
merges compatible local registrations on each request without rewriting the source.
