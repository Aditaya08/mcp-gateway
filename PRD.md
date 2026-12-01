# MCP gateway product requirements

## Problem and intended outcome

Many configured MCP integrations can add discovery/schema context, initialization
work, and local server processes even when a task never uses them. These costs are
different: model-visible schemas/results occupy context; local processes consume
CPU/RAM; calls can incur network latency and provider charges. Do not treat every
configured integration as necessarily contributing its entire schema on every turn.

Build a small local Rust gateway that Codex can keep available while upstream MCPs
remain disconnected until needed. The agent automatically selects and connects the
required integration without asking permission merely to load it. Later activation
must work within the existing session after initial gateway setup.

The user separately wants on-demand skill discovery; that is implemented in a
different repository and is not a gateway dependency. Ponytail remains the default
working style. Rust development and testing guidance is already installed locally.

## Audience and rollout

First: this user's Linux Codex setup. Preserve a standards-based interface suitable
for later clients. Complete, validate, and commit Codex support before implementing
OpenCode and Claude Code adapters. Assess Hermes feasibility separately.

This gateway controls connections it owns. It cannot shut down a remote provider's
server or assume control of host-managed ChatGPT connectors. Document integrations
that cannot be migrated rather than promising universal interception.

## Required behavior

1. Start one stdio gateway per Codex session. Initial tool listing exposes only a
   small fixed gateway interface, not all upstream tool definitions.
2. Index configured server names, descriptions, capability keywords, transports,
   and provenance without connecting to them. Search can return no matches.
3. Connect a selected server on demand. Describing a selected tool may need to
   initialize that server; plain metadata search and status must not.
4. Support upstream stdio and Streamable HTTP using SDK protocol negotiation.
   Explicitly reject unsupported legacy transports and capabilities.
5. Retrieve and return only relevant tool schemas. Avoid returning whole catalogs
   by default, including when a server has many tools.
6. Execute selected calls, preserve supported MCP result content and errors, reuse
   live connections, and support cancellation/timeouts and orderly shutdown.
7. Configure authentication through explicit env/header references and a supported
   OAuth login flow where necessary. Do not silently borrow Codex's OAuth tokens.
8. Keep loading automatic and action authorization separate. Preserve restrictions
   through validated policy mappings; unsupported mappings block migration.
9. Discover newly registered gateway servers in an existing session via atomic
   config reload. Adding a server must not start it. Changes to a connected server
   apply after its in-flight calls complete and a new connection is established.
10. Provide configuration validation, sanitized status, backup-backed Codex setup,
    rollback, and a clear unsupported-integration report.

## Success criteria

- A fresh session listing gateway tools starts zero configured upstream processes
  and makes zero upstream network requests.
- A task selects one server; only that server connects, without a loading prompt.
  Its selected tools work in the same session and a second call reuses the connection.
- Existing action restrictions remain enforced. Denied calls do not reach upstream.
- Crashes, cancellation, and ambiguous failures cannot silently duplicate mutations.
- Credentials never appear in tracked files, model-visible discovery, or diagnostics.
- Automated fixtures cover behavior across transports and failure modes; live Codex
  evidence demonstrates initial discovery and subsequent activation.
- Measurements compare the current baseline and gateway under the same workload,
  separating schema/context estimates, process count, memory, and latency.

## Non-goals for the Codex release

No shared daemon, cross-session upstream pool, public network service, UI dashboard,
automatic marketplace installation, whole-filesystem discovery, or replacement of
Codex's native sandbox. No promise that every MCP feature or hosted connector is
supported. Resource/prompt operations are explicit supported paths, not an excuse to
advertise unimplemented client capabilities such as sampling or elicitation.

## Research and verification status

Preparation observed `codex-cli 0.172.0`, `rustc 1.92.0`, and `cargo 1.92.0`.
Recheck these before implementation. No gateway compatibility has been tested.
The official config reference did not document a user-facing local MCP lazy-start
setting during preparation. Native deferred tool discovery and server lazy startup
are separate mechanisms; the former does not prove the latter.

Sources, reviewed 2026-12-01:

- [Codex configuration](https://learn.chatgpt.com/docs/config-file/config-reference)
- [Official Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk)
- [SDK authentication guidance](https://github.com/modelcontextprotocol/rust-sdk/blob/main/docs/OAUTH_SUPPORT.md)
- [Codex lazy-start feature discussion](https://github.com/openai/codex/issues/42242)
- [OpenAI workflow artifact guidance](https://developers.openai.com/cookbook/examples/codex/iterating-development-workflows-with-codex)
- [Long-running executable plans; archived recipe](https://developers.openai.com/cookbook/articles/codex_exec_plans)

Implementation recheck: installed Codex reports mcp_lazy_stdio_startup stable and enabled. Current [Codex MCP documentation](https://learn.chatgpt.com/docs/extend/mcp) describes lazy startup with a usable cached tool list. Measurements against eager SDK clients alone cannot establish savings over native Codex.
