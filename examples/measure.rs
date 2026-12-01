//! One controlled Linux fixture comparison; not a Codex token measurement.
use anyhow::Context;
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, ClientConfig},
    service::RunningService,
    transport::TokioChildProcess,
};
use serde_json::json;
use std::{path::Path, time::Instant};
type Client = RunningService<RoleClient, ClientConfig>;
async fn start(binary: &Path, args: &[String]) -> anyhow::Result<(Client, u32)> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(args);
    let transport = TokioChildProcess::new(cmd)?;
    let pid = transport.id().context("child PID")?;
    Ok((ClientConfig::default().serve(transport).await?, pid))
}
fn rss(pid: u32) -> anyhow::Result<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    text.lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next())
        .context("RSS")?
        .parse()
        .map_err(Into::into)
}
async fn warm(client: &Client, gateway: bool) -> anyhow::Result<Vec<f64>> {
    let mut times = Vec::new();
    for _ in 0..10 {
        let begin = Instant::now();
        let p = if gateway {
            CallToolRequestParams::new("call").with_arguments(
                json!({"server":"a","operation":"tool","name":"echo","arguments":{}})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            )
        } else {
            CallToolRequestParams::new("echo")
        };
        client.call_tool_once(p).await?;
        times.push(begin.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(times)
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let target = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .context("target directory")?
        .to_path_buf();
    let binary = target.join("mcp-gateway");
    let fixture = target.join("gateway-fixture");
    let dir = tempfile::tempdir()?;
    let begin = Instant::now();
    let (mut a, apid) = start(
        &fixture,
        &[dir.path().join("baseline-a").to_string_lossy().into_owned()],
    )
    .await?;
    let (mut b, bpid) = start(
        &fixture,
        &[dir.path().join("baseline-b").to_string_lossy().into_owned()],
    )
    .await?;
    let baseline_start = begin.elapsed().as_secs_f64() * 1000.0;
    let schemas = serde_json::to_vec(&a.list_tools(None).await?)?.len()
        + serde_json::to_vec(&b.list_tools(None).await?)?.len();
    let baseline_memory = rss(apid)? + rss(bpid)?;
    let baseline_warm = warm(&a, false).await?;
    a.close().await?;
    b.close().await?;
    let config = dir.path().join("gateway.toml");
    let mut text = String::from("version=1\n");
    for id in ["a", "b"] {
        text.push_str(&format!("[servers.{id}]\ndescription='fixture {id}'\ntransport='stdio'\ncommand={}\nargs=[{}]\npolicies=[{{operation='tool',name='echo',permission='allow'}}]\n",json!(fixture),json!(dir.path().join(id))));
    }
    std::fs::write(&config, text)?;
    let begin = Instant::now();
    let (mut gateway, gpid) = start(
        &binary,
        &[
            "--config".into(),
            config.to_string_lossy().into_owned(),
            "serve".into(),
        ],
    )
    .await?;
    let gateway_start = begin.elapsed().as_secs_f64() * 1000.0;
    let gateway_schema = serde_json::to_vec(&gateway.list_tools(None).await?)?.len();
    assert!(!dir.path().join("a").exists() && !dir.path().join("b").exists());
    let gateway_cold_memory = rss(gpid)?;
    let begin = Instant::now();
    gateway
        .call_tool_once(
            CallToolRequestParams::new("describe").with_arguments(
                json!({"server":"a","tool":"echo"})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ),
        )
        .await?;
    let activation = begin.elapsed().as_secs_f64() * 1000.0;
    let warm_times = warm(&gateway, true).await?;
    let marker = std::fs::read_to_string(dir.path().join("a"))?;
    let pid: u32 = marker
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .context("upstream PID")?
        .parse()?;
    let gateway_warm_memory = rss(gpid)? + rss(pid)?;
    assert!(!dir.path().join("b").exists());
    gateway.close().await?;
    let result = json!({"method":"one Linux debug-build fixture comparison; two configured fixtures, echo only A; driver RSS excluded; eager SDK baseline, not current Codex lazy startup; bytes are serialized tool listing, not tokens","samples":{"cold":1,"warm":10},"baseline":{"cold_owned_processes":2,"schema_bytes":schemas,"cold_rss_kib":baseline_memory,"startup_ms":baseline_start,"warm_call_ms":baseline_warm},"gateway":{"cold_owned_processes":1,"cold_upstreams":0,"warm_owned_processes":2,"schema_bytes":gateway_schema,"cold_rss_kib":gateway_cold_memory,"warm_rss_kib":gateway_warm_memory,"startup_ms":gateway_start,"activation_ms":activation,"warm_call_ms":warm_times}});
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
