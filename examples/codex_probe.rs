//! Direct app-server probe, without model turns or access to the user's Codex home.
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout};

struct Probe {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    id: u64,
}
impl Probe {
    async fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.id += 1;
        self.input
            .write_all(
                format!(
                    "{}\n",
                    json!({"id":self.id,"method":method,"params":params})
                )
                .as_bytes(),
            )
            .await?;
        loop {
            let line = tokio::time::timeout(Duration::from_secs(30), self.output.next_line())
                .await??
                .context("Codex EOF")?;
            let value: Value = serde_json::from_str(&line)?;
            if value["id"] == self.id {
                if value.get("error").is_some() {
                    bail!("{method} failed: {}", value["error"]);
                }
                return Ok(value["result"].clone());
            }
            // No approvals are silently answered by this test harness.
            if value.get("id").is_some() && value.get("method").is_some() {
                bail!("unexpected server request: {}", value["method"]);
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = root.join("target/debug");
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("events");
    let config = dir.path().join("gateway.toml");
    std::fs::write(
        &config,
        format!(
            "version=1\n[servers.fixture]\ndescription='controlled fixture'\ntransport='stdio'\ncommand={}\nargs=[{}]\npolicies=[{{operation='tool',name='echo',permission='allow'}}]\n",
            json!(target.join("gateway-fixture")),
            json!(marker)
        ),
    )?;
    let codex_home = dir.path().join("codex");
    std::fs::create_dir(&codex_home)?;
    std::fs::write(
        codex_home.join("config.toml"),
        format!(
            "[mcp_servers.gateway]\ncommand={}\nargs=['--config',{},'serve']\n[mcp_servers.gateway.tools.call]\napproval_mode='prompt'\n",
            json!(target.join("mcp-gateway")),
            json!(config)
        ),
    )?;
    let mut child = tokio::process::Command::new("codex")
        .args(["app-server", "--stdio"])
        .env("CODEX_HOME", &codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let outcome = async {
        let mut probe = Probe { input: child.stdin.take().context("stdin")?, output: BufReader::new(child.stdout.take().context("stdout")?).lines(), id: 0 };
        probe.request("initialize", json!({"clientInfo":{"name":"gateway-probe","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await?;
        probe.input.write_all(b"{\"method\":\"initialized\"}\n").await?;
        let thread = probe.request("thread/start",json!({"cwd":root,"ephemeral":true})).await?;
        let thread_id = thread["thread"]["id"].as_str().context("thread ID")?;
        let status = probe.request("mcpServerStatus/list",json!({"threadId":thread_id})).await?;
        println!("Codex MCP status: {}",status);
        if marker.exists() { bail!("cold discovery started fixture"); }
        for (tool, arguments) in [
            ("search",json!({"query":"fixture"})),
            ("describe",json!({"server":"fixture","tool":"echo"})),
            ("call",json!({"server":"fixture","operation":"tool","name":"echo","arguments":{}})),
            ("call",json!({"server":"fixture","operation":"tool","name":"mutate","arguments":{}})),
        ] {
            let result = probe.request("mcpServer/tool/call",json!({"threadId":thread_id,"server":"gateway","tool":tool,"arguments":arguments})).await?;
            println!("{tool}: {result}");
        }
        println!("Fixture events: {}",std::fs::read_to_string(&marker)?);
        Ok::<_,anyhow::Error>(())
    }.await;
    child.kill().await?;
    child.wait().await?;
    outcome
}
