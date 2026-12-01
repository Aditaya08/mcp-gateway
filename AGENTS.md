# Working instructions

This repository implements a Rust MCP gateway, initially for Linux Codex. Read
`HANDOFF.md` first, then `PRD.md`, `IMPLEMENTATION_PLAN.md`, and `DECISIONS.md`.
Read relevant parts of `VALIDATION.md` before implementing a milestone. These six
documents are the project's preparation and continuity system; keep them in sync.

## Defaults

- Apply Ponytail at its full/default level unless the user opts out. Keep the
  implementation small while completing every accepted requirement.
- Find and read installed Rust development/testing skills. At preparation time
  they were `~/.codex/plugins/cache/ecc/ecc/2.2.3/skills/rust-patterns/SKILL.md`
  and `rust-testing/SKILL.md`. Locate current versions if those paths change.
  Ponytail was at `~/.codex/plugins/cache/ponytail/ponytail/5.3.3/skills/ponytail/SKILL.md`.
- Use Rust for application code and executable project helpers. No Python or
  dependency on inotifywait. Shell commands in documentation and CI are fine.
- Use the official Rust MCP SDK, published dependencies, and a committed lockfile.
  Verify current versions, advisories, feature flags, and toolchain requirements.
- Prefer typed state/errors, bounded queues, cancellation, and explicit ownership.
  Avoid production panics and unsafe code unless a demonstrated need justifies it.
- Keep secrets, user configuration, generated catalogs, local logs, and build
  artifacts out of Git. Use sanitized examples and test credentials.

## Boundaries

The capability-router is a separate project at `~/Desktop/capability-router`.
Neither project may require the other to work. Do not implement it here.

Connecting a configured MCP automatically is authorized behavior. This does not
authorize actions through that MCP. Preserve execution approvals and restrictions.
Do not present a generic gateway call as equivalent to native per-tool permissions
without evidence. Fail closed when a required permission cannot be enforced.

Do not edit plugin cache files or read/copy Codex's private credential database.
Use supported configuration and independent gateway authentication flows.
Do not disable a live integration before its replacement passes acceptance.

## Work and continuity

Proceed through the implementation milestones without asking whether to continue.
Record scope-changing decisions in `DECISIONS.md`; update progress and bugs in
`HANDOFF.md`. Record exact verification commands and outcomes in `VALIDATION.md`.
Inspect Git status before edits and commits; never include unrelated changes.

When reliable context telemetry reaches 70% usage, finish the current safe unit,
checkpoint documents, and supply a continuation prompt. If telemetry is unavailable,
say so; checkpoint each milestone and before compaction/handoff instead of guessing.
Never abandon processes or leave a half-applied configuration migration at a checkpoint.

Run appropriate checks after meaningful changes. Before the Codex release commit:
`cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`,
`cargo test --all-targets --all-features`, and a supported dependency vulnerability
check. Also build the release binary and perform the documented live acceptance test.
If a feature combination is intentionally incompatible, document and test supported
combinations instead of silently dropping checks.

No implementation exists at initial handoff. Do not describe planned behavior as
working. Never fabricate measurements, passing tests, or compatibility results.
After a validated Codex implementation is committed, add OpenCode and Claude Code
in separate adapter milestones. Hermes is an assessment only until supported.
GitHub publication is later: first resolve destination, visibility, and license.

If this project gains `graphify-out/graph.json`, follow inherited Graphify query
instructions before code exploration and run `graphify update .` after code changes.
