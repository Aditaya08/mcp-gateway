# Decisions and compatibility gates

Status distinguishes accepted product choices from unverified technical assumptions.
Record later changes with date, rationale, consequences, and superseded decision.

## Accepted — separate projects, 2026-12-01

The gateway and capability-router are independent Rust projects. Earlier discussion
combined them; the final user-approved structure separates repositories and plans.
Gateway documentation must not make the router a runtime or installation dependency.

## Accepted — small session-local gateway

Use stdio toward Codex and one gateway process per session. Use Tokio and the
official rmcp SDK as client and server. A shared daemon would introduce cross-session
authorization and lifecycle complexity before the basic workflow is validated.
Select the published SDK version only after verifying features, MSRV, and advisories.

## Accepted — automatic connections, separate execution permissions

The user explicitly selected automatic activation. Do not ask whether a configured
server may be loaded. Approval to connect does not grant permission for every tool.
Connection initialization/authentication can still require a legitimate login flow.

## Accepted — fixed gateway tools, metadata-first discovery

Expose search, describe, call, and status. Use explicit server/tool identities,
not dynamically published upstream schemas requiring Codex to refresh its tool list.
Cold search uses declared metadata; learning unknown live schemas necessarily
requires connecting the selected server. An offline catalog cannot know every
unqueried server's tools. Return bounded ranked matches, not the whole inventory.

## Accepted — compatibility before migration

Do not edit plugin caches, reuse undocumented credential storage, or silently
disable host-managed integrations. Back up supported config, prove replacement,
then migrate only compatible registrations. Preserve an escape path to native use.

## Accepted — release sequence

Codex implementation and validation, then local release commit, then OpenCode and
Claude Code adapters. Hermes remains an assessment. GitHub publication follows
selection of owner/repository, visibility, and license; none was provided yet.

## Must prove — permissions through a generic call tool

Codex sees the gateway's tool identity rather than the original upstream tool.
Its original per-tool approvals do not automatically transfer. Use an explicit
gateway policy with deny-by-default target permissions and retain Codex approval on
the gateway call entry point initially. Import only policy semantics that can be
represented faithfully. Reject a migration if it would weaken an existing rule.
Unknown targets are denied. A client-specific adapter must demonstrate enforcement
before relaxing generic approvals. Test allowed, approval-required, and denied
paths; merely putting permission instructions in a skill is not enforcement.

## Must prove — OAuth and server-to-client features

Test SDK OAuth using an independent credential store/login flow and mock provider
before claiming compatibility with real servers. Preserve TLS validation and avoid
cross-origin credential forwarding. Do not advertise sampling, roots, elicitation,
or subscriptions until the selected SDK and client path forward them correctly.
Fail with an actionable unsupported-feature error when a required path is absent.

## Must prove — limits on controlling installed plugins

Inventory local, plugin, and host-managed registrations separately. Supported
configuration overrides may work differently for plugin servers. Verify effective
startup behavior with process/network counters rather than inferring it from TOML.
An incompatible integration remains native and is documented as an exception.

## Not decided because not yet measured

No performance claim, token-savings percentage, SDK version, exact existing MCP
migration success, or future-client compatibility is established. Implementation
must add evidence rather than converting these unknowns into assumed facts.

## Selected — published SDK and permission boundary, 2026-12-01

Crates.io reports rmcp 3.12.0, MSRV 1.88; local Rust 1.92 satisfies it. Pin the
SDK exactly and commit the dependency lockfile. Use call_tool_once rather than
automatic multi-round calls. No mutation replay is implemented by the gateway.
The fixture executable is behind `fixtures`; all-features checks exercise it.

Codex 0.172.0 direct app-server probing confirmed the fixed interface and same-thread
activation with no model turn. Direct tool calls did not request approval with
`approval_mode='prompt'`; this is not proof of the model permission path. Default
target policy is deny, exact allow is explicit administrator permission, and
approval_required is blocked. Live migration is not authorized by probe success.
No private Codex credentials are accessed: the probe uses a new temporary home.

Codex model dispatch uses a namespace for gateway tools. Controlled acceptance established per-invocation generic approval including target arguments. Continue blocking approval_required mappings because direct app-server calls can reach the gateway without that model approval. Keep native integrations enabled.

## Automatic discovery of local Codex registrations

Read the setup target's top-level mcp_servers on gateway requests. Import compatible
enabled stdio and Streamable HTTP declarations into memory. Explicit gateway
entries win name collisions. Automatic entries have no allowed actions. Keep
native registrations intact and skip entries with unrepresented settings,
including auth and tool restrictions. Plugin and hosted registrations stay native.
