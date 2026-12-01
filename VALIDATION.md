# Validation matrix and evidence

## Status

Implementation underway. Stdio fixtures and a direct Codex probe have run; full
release acceptance, model approval behavior, and migration remain pending.
The matrix below lists requirements; only the evidence log establishes passes.
This matrix is deliberately broader than earlier Rust/design examples. It covers
supported behaviors and boundaries; it cannot exhaust every external MCP server.

## Automated scenarios

| Area | Scenarios | Observable acceptance |
|---|---|---|
| Cold startup | initialize, tools/list, search, status, no matches | Zero upstream starts and network requests; fixed gateway tools only |
| Discovery | unrelated tasks, ambiguous description, many servers, new registration, duplicate tool names | Bounded relevant results; qualified identities; new server searchable without restart |
| Schemas | exact name, metadata narrowing, missing tool, large catalog, changed schema | Only selected schemas returned; actionable errors; no whole-catalog expansion |
| Stdio | command args with spaces, custom cwd, env reference, spawn failure, malformed protocol | Correct direct execution, no shell injection, bounded failures and cleanup |
| HTTP | successful stream, unreachable host, TLS failure, timeout, malformed response, unsupported transport | Explicit errors, valid TLS, no unnecessary connection on search |
| Auth | absent secret, header/env auth, OAuth login/expiry/refresh/denial/logout, redirect | Independent scoped auth, no credential leakage, no auth call during cold discovery |
| Policy | allow, deny, approval-required adapter, unknown server/tool/operation, changed policy | Denied calls never reach upstream; no implicit policy widening |
| Lifecycle | simultaneous first calls, connection reuse, disconnect, crash, timeout, cancellation | One activation per server; bounded queue/concurrency; no orphan children |
| Mutation safety | connection loss after upstream mutation; timeout before response | Counter changes at most once; gateway does not silently retry |
| Results | text, image, structured content, embedded resources, MCP tool error, oversized output | Types/error distinction preserved; explicit size error |
| Resource/prompt | URI resource read, prompt arguments, missing resource/prompt, denied access | SDK operation and matching operation policy used |
| Feature negotiation | sampling, elicitation, roots, subscriptions, unsupported protocol version | Unsupported requirements fail clearly; no unimplemented capability advertised |
| Reload | add/remove/change server, invalid partial config, in-flight call during edit | Last valid snapshot retained; calls drain; new connections use new config |
| Isolation | two gateway processes, repeated test runs, own-server registration | No policy/state bleed or recursion; no shared credentials by accident |
| Shutdown | EOF, SIGINT, SIGTERM, child stuck closing | Bounded orderly cleanup of gateway-owned processes |
| Setup/rollback | dry run, repeated apply, interrupted apply, later user edits, plugin update | No cache edits; backups; no clobbering; conservative conflict report |

Use Rust fixture servers and temporary directories/homes. Assert starts, requests,
mutation counts, and child cleanup directly. Avoid tests that merely match headings
or reproduce implementation branches. Use property tests for parser/identity/policy
boundaries when they add coverage beyond selected examples.

## Live Codex acceptance

1. Record version, baseline config selection, process count, and model-visible tools.
2. Install the gateway for a controlled test session. A first restart to register
   the gateway is allowed; later upstream selection must use this same session.
3. Run a task requiring no MCP and confirm no upstream activation.
4. Select fixture A, describe its tool, and call it. Confirm A starts exactly once,
   fixture B stays stopped, and no loading confirmation is requested.
5. Reuse A, then select B. Confirm independent connections without session restart.
6. Test native approval on gateway calls and gateway target-policy denial. Demonstrate
   that denied mutation never reaches the fixture and existing restrictions are not lost.
7. Add fixture C to gateway config during the session; search and use it without restart.
8. Test an HTTP/auth fixture and resource/prompt operations. Record protocol limitations.
9. Shut down and prove owned test processes exit. Restore setup and verify native use.
10. Migrate real integrations one at a time only after equivalent compatibility checks.

Tests of task-based agent selection should include development, debugging, research,
writing, design, data inspection, mixed workflows, ambiguous needs, and task changes.
The gateway provides discovery; model relevance is a separate observed behavior.

## Measurement method

Use the same configured fixture set and task for baseline and gateway. Record initial
schema/catalog bytes, model token counts when reliable telemetry is available,
process count, resident memory, cold activation latency, and warm call latency.
Report method, sample count, and environment. Byte counts or tokenizer estimates are
not actual billed-token counts. Remote server infrastructure costs are not local RAM.
Report limitations and regressions alongside savings; do not set invented targets.

## Evidence log template

For each implemented milestone record date, commit, command/workload, environment,
expected observation, actual observation, outcome, and any artifact path. Include
failing results and fixes. Keep logs sanitized; never store tokens or auth headers.

Initial entry: documentation only; functional and live acceptance pending.

### 2026-12-01 — initial stdio checkpoint (uncommitted)

- `rustc --version`, `cargo --version`, `codex --version`: 1.92.0, 1.92.0,
  codex-cli 0.172.0. `git log -3 --oneline`: unborn main, no commits.
- `cargo search rmcp --limit 3`, `cargo info rmcp@3.12.0`: latest 3.12.0,
  minimum Rust 1.88. Registry lookup initially failed sandbox DNS; escalated lookup
  and fetch succeeded. Installed Rust/Ponytail skill files read as required.
- `cargo check --all-targets`: passed after correcting SDK 3.12 names and cursor API.
- First `cargo test --all-targets --all-features`: 2 unit passes, 3 integration passes,
  7 integration failures caused by missing runnable example fixture. Moved fixture
  into explicit feature-gated binary; no passing claims based on failing tests.
- Subsequent `cargo test --all-targets --all-features`: **2 unit + 10 integration
  passes**. Checks cold discovery, fixed listing, same-session activation, reuse,
  concurrent first calls, exact denial, malformed requests, bounded schema output,
  text/image/embedded-resource/structured result preservation, MCP tool errors,
  timeout mutation non-replay, reload addition/invalid snapshot/policy revocation,
  result size limit, pre-dispatch cancellation, secret/spawn failure sanitization,
  stdio protocol and EOF cleanup. In-flight reload, queue saturation, crash, signal,
  HTTP/OAuth, and unsupported client feature coverage still pending.
- `codex app-server generate-json-schema --experimental --out /tmp/mcp-gateway-codex-schema`:
  succeeded; examined installed protocol rather than guessing app-server methods.
- `cargo run --example codex_probe`: passed direct app-server experiment. Fixed four
  tools discovered, zero cold starts, one later fixture start, one echo call, denied
  mutation returned isError and did not reach upstream. Same thread; no model turn.
  Prompt approval configured but no approval request observed on direct call path.
  Does NOT establish task-based selection or model-driven execution approvals.
- `cargo clippy --all-targets --all-features -- -D warnings`: failed on unnecessary
  lazy evaluation; changed then to then_some. Rerun pending at this checkpoint.
- `cargo audit --version`: initially absent. Installed cargo-audit 0.23.0 via
  `cargo install cargo-audit --locked --root /tmp/mcp-gateway-tools`; audit pending.

No live config edits/backups, remote, publication, or release commit. Temporary probe
configuration is removed by TempDir. No performance or token-saving claims yet.

### Stdio, HTTP, OAuth, setup and Codex approval checkpoint

- `cargo test --all-targets --all-features` passed 22 tests (6 unit, 13 gateway, 3 HTTP). The crash-after-mutation test exposed a stale connection. Invalidating it on transport failure made the subsequent explicit request reconnect without replay.
- `cargo run --example codex_approval_probe` passed with a loopback Responses fixture driving installed Codex. The first attempt used a flattened tool name and Codex reported unsupported call. Using namespace mcp__gateway and function call reached model dispatch. Codex prompted once per case. Decline caused zero upstream starts. Accept allowed exactly one echo. Accept on a locally denied mutation caused zero mutations. Direct app-server RPC remains a distinct path.
- `cargo build --release --bin mcp-gateway` succeeded. `/tmp/mcp-gateway-tools/bin/cargo-audit audit --no-fetch` scanned 267 crates against 1,593 advisories fetched this session. No vulnerabilities reported. One unmaintained dependency warning for chrono 0.4.45, RUSTSEC-2026-0543. A subsequent online database refresh failed DNS.
- `cargo run --example measure` measured two small fixture catalogs with one cold sample and ten warm calls. Eager SDK baseline: 2 cold processes, 17,580 KiB RSS, 1,236 schema bytes. Gateway: 1 cold process, zero upstreams, 20,860 KiB RSS, 1,302 schema bytes, 20.28 ms activation. Warm calls took 1.22–3.27 ms direct and 4.39–10.52 ms via gateway. Raw sample in ignored .local/measurements.json. This comparison does not quantify native Codex lazy startup or billed tokens.
