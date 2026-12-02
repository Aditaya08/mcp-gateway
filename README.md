# MCP Gateway

A session-local Rust gateway that keeps configured MCP servers disconnected until
Codex selects one. Codex sees four fixed tools—`search`, `describe`, `call`, and
`status`—while the gateway handles lazy connections, exact-target policies, and
connection reuse.

The current release targets Linux Codex. It supports stdio and Streamable HTTP
upstreams, resource reads, prompt retrieval, independent OAuth, live configuration
reloads, and backup-backed Codex registration and rollback.

## Requirements

- Linux
- Rust and Cargo 1.92 or newer
- Codex CLI 0.172.0 or a compatible newer version

## Install

From this checkout:

```bash
cargo install --locked --path . --bin mcp-gateway
```

Create `~/.config/mcp-gateway/config.toml`:

```toml
version = 1
```

This minimal configuration enables discovery of compatible MCP registrations from
Codex. Automatically discovered servers remain denied for execution until an exact
target policy is added to the gateway configuration.

Register the gateway with Codex once:

```bash
mcp-gateway check
mcp-gateway setup codex --dry-run
mcp-gateway setup codex --apply
codex mcp get gateway
```

Save the backup ID printed by `--apply`, then open a new Codex session. Codex starts
one gateway process for that session when needed. You do not run a separate daemon.

## Run from the checkout

To validate the configuration and run the gateway directly:

```bash
cargo run --locked --release --bin mcp-gateway -- --config ~/.config/mcp-gateway/config.toml check
cargo run --locked --release --bin mcp-gateway -- --config ~/.config/mcp-gateway/config.toml serve
```

`serve` uses MCP over standard input and output, so normal use is through Codex.
Press `Ctrl+C` to stop a manually started process.

## Configure an upstream

The gateway denies actions by default. Each permitted tool, resource, or prompt
needs an exact policy entry:

```toml
version = 1

[servers.notes]
description = "Search local notes"
keywords = ["notes", "search"]
transport = "stdio"
command = "/absolute/path/to/notes-mcp"
policies = [
  { operation = "tool", name = "find_note", permission = "allow" },
]
```

Search and status calls do not start the upstream. Describing a selected tool or
making an allowed call starts it lazily, and later calls reuse that connection.
Configuration additions and compatible `codex mcp add` registrations become
discoverable in the same Codex thread.

For HTTP headers and stdio environment variables, configuration values name the
environment variable containing the secret. Secrets are resolved only when the
server activates and are never stored in the configuration file.

## OAuth

OAuth credentials use the gateway's independent credential store:

```bash
mcp-gateway auth login SERVER_ID
mcp-gateway auth logout SERVER_ID
```

The gateway does not read Codex's private credential database.

## Roll back Codex registration

Use the backup ID printed during setup:

```bash
mcp-gateway setup codex --rollback BACKUP_ID
```

Rollback removes the gateway registration while preserving unrelated edits made
after installation. Restart Codex afterward.

## Verify the project

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
cargo build --locked --release --bin mcp-gateway
cargo audit
```

The controlled Codex probes can also be run locally:

```bash
cargo build --locked --bins --features fixtures
cargo run --locked --example codex_probe
cargo run --locked --example codex_approval_probe
```

These probes use temporary Codex homes and controlled fixtures. They do not modify
the user's live Codex configuration.

## Current boundaries

- Automatically discovered Codex entries are available for discovery and schema
  inspection. Execution still requires an explicit exact-target gateway policy.
- Plugin-provided servers, hosted connectors, and registrations with unsupported
  permission or authentication settings remain native.
- `approval_required` target mappings remain blocked because direct app-server calls
  do not provide the same approval evidence as model-dispatched calls.
- Small-fixture measurements showed fewer cold MCP processes through the gateway,
  alongside higher resident memory and call latency. No general performance or token
  savings claim is made.
- OpenCode and Claude Code adapters are future milestones.

See [PRD.md](PRD.md) for configuration and product behavior, and
[VALIDATION.md](VALIDATION.md) for the exact acceptance evidence and limitations.
