# Gateway handoff

## Current state

Linux Codex 0.172.0 passed controlled release acceptance, including automatic discovery
after `codex mcp add`, independent concurrent sessions, authenticated HTTP,
resource/prompt results, approval/denial, shutdown, rollback and restored native use.
The installation walkthrough is in PRD.md. The performance comparison and test
boundaries are in VALIDATION.md. No live user configuration was migrated.

## User intent and fixed choices

- Rust gateway; no Python helpers. First target Linux Codex.
- Automatic on-demand MCP connection, with no prompt merely to load a server.
- Keep action permissions; reduce context overhead as well as unused server startup.
- Ponytail is used by default. Rust skills already exist in the installed ECC bundle.
- Capability-router is independently implemented at `~/Desktop/capability-router`.
- Complete and commit Codex support first; OpenCode/Claude Code afterward; Hermes uncertain.
- GitHub publication later, after implementation/validation and resolving destination,
  visibility, and license. No GitHub destination or license has been chosen.
- Broad scenario coverage, not tests constrained to the user's illustrative examples.

## Next action

Future adapter work starts with an isolated OpenCode feasibility milestone. Inspect
the installed client's permissions and fixture activation before any adapter changes.
Retain native entries wherever equivalence is unproven. Claude Code follows in
a separate milestone. Reliable context telemetry unavailable. No live backup,
running test service or migration in progress.

## Verified environment at preparation

- User home `/home/aditaya`; Desktop exists.
- Rust/Cargo 1.92.0 and Codex CLI 0.172.0 were observed; recheck before use.
- Codex config includes direct Figma, REA, and Unicorn Studio entries and enabled
  plugins. These are inventory clues, not validated migration targets.
- No exact context-utilization telemetry was available to the preparing agent.
  Do not infer that the 70% threshold has been crossed.

## Fresh-session implementation prompt

> Work in `/home/aditaya/Desktop/mcp-gateway`. Read `AGENTS.md`, `HANDOFF.md`,
> `PRD.md`, `IMPLEMENTATION_PLAN.md`, `DECISIONS.md`, and relevant parts of
> `VALIDATION.md`. Inspect Git status and current versions before changes.
>
> Implement the independent Rust MCP gateway. Use Ponytail by default and find/read
> the installed Rust implementation and testing guidance. Follow the milestones.
> Keep upstreams disconnected during offline discovery; automatically connect only
> selected servers, without a prompt merely to load them. Preserve action permissions.
>
> Prove same-session activation and permission handling using controlled fixtures
> before migrating any live integration. Validate transport/authentication, protocol
> results, resources/prompts, lifecycle, cancellation, cleanup, and mutation non-replay.
> Preserve plugin caches, secrets, unrelated configuration, and rollback.
>
> Maintain progress, decisions, bugs, and test evidence in the designated documents.
> Checkpoint at 70% context usage only if reliable telemetry exists; otherwise at
> milestones and before handoff. Complete and commit validated Codex support before
> other client adapters. Resolve GitHub destination, visibility, and license before
> publishing. Report observed results and compatibility limits honestly.

## Update at each checkpoint

Replace current-state/next-action sections with actual progress. Record last tested
commit, exact passed/failed commands, uncommitted changes, running processes, backup
locations, blockers, and the next executable step. Keep this file a current handoff,
not a duplicate transcript or a second requirements specification.
