use mcp_gateway::{gateway::Gateway, upstream::GatewayError};
use rmcp::{ServiceExt, model::*};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct Harness {
    dir: tempfile::TempDir,
    path: PathBuf,
    gateway: Gateway,
}
impl Harness {
    fn new(extra: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gateway.toml");
        std::fs::write(
            &path,
            format!("version=1\n{}", server(dir.path(), "a", extra)),
        )
        .unwrap();
        let gateway = Gateway::load(path.clone()).unwrap();
        Self { dir, path, gateway }
    }
    fn events(&self, id: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(id)).unwrap_or_default()
    }
    async fn run(&self, name: &str, value: Value) -> Result<CallToolResult, GatewayError> {
        self.gateway
            .execute(name, value, CancellationToken::new())
            .await
    }
}
fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_gateway-fixture"))
}
fn server(dir: &Path, id: &str, extra: &str) -> String {
    format!(
        "[servers.{id}]\ndescription='deterministic fixture {id}'\nkeywords=['testing']\ntransport='stdio'\ncommand={}\nargs=[{}]\n{extra}\n",
        json!(fixture()),
        json!(dir.join(id))
    )
}
fn allow(names: &[&str]) -> String {
    format!(
        "policies=[{}]",
        names
            .iter()
            .map(|n| format!("{{operation='tool',name='{n}',permission='allow'}}"))
            .collect::<Vec<_>>()
            .join(",")
    )
}
fn call(name: &str) -> Value {
    json!({"server":"a","operation":"tool","name":name,"arguments":{}})
}

#[tokio::test]
async fn fixed_surface_and_same_session_lazy_activation() -> anyhow::Result<()> {
    let h = Harness::new(&allow(&["echo"]));
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let gateway = h.gateway.clone();
    let serving = tokio::spawn(async move { gateway.serve(server_io).await });
    let mut client = ClientConfig::default().serve(client_io).await?;
    let mut server = serving.await??;
    let tools = client.list_tools(None).await?;
    assert_eq!(
        tools
            .tools
            .iter()
            .map(|t| t.name.as_ref())
            .collect::<Vec<_>>(),
        ["search", "describe", "call", "status"]
    );
    for (name, value) in [
        ("search", json!({"query":"unmatched"})),
        ("status", json!({})),
    ] {
        client
            .call_tool_once(
                CallToolRequestParams::new(name).with_arguments(value.as_object().unwrap().clone()),
            )
            .await?;
    }
    assert!(h.events("a").is_empty());
    client
        .call_tool_once(
            CallToolRequestParams::new("describe").with_arguments(
                json!({"server":"a","tool":"echo"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await?;
    for _ in 0..2 {
        let result = client
            .call_tool_once(
                CallToolRequestParams::new("call")
                    .with_arguments(call("echo").as_object().unwrap().clone()),
            )
            .await?;
        assert!(matches!(result, CallToolResponse::Complete(r) if r.is_error != Some(true)));
    }
    assert_eq!(h.events("a").matches("start ").count(), 1);
    assert_eq!(h.events("a").matches("call:echo ").count(), 2);
    client.close().await?;
    server.close().await?;
    h.gateway.shutdown().await;
    assert!(h.events("a").contains("exit "));
    Ok(())
}

#[tokio::test]
async fn deny_before_activation_and_invalid_arguments() {
    let h = Harness::new("");
    assert!(matches!(
        h.run("call", call("mutate")).await,
        Err(GatewayError::Denied)
    ));
    assert!(matches!(
        h.run(
            "call",
            json!({"server":"missing","operation":"tool","name":"x"})
        )
        .await,
        Err(GatewayError::UnknownServer)
    ));
    assert!(
        h.run("search", json!({"query":"x","limit":21}))
            .await
            .is_err()
    );
    assert!(
        h.run(
            "call",
            json!({"server":"a","operation":"arbitrary","name":"x"})
        )
        .await
        .is_err()
    );
    assert!(h.events("a").is_empty());
}

#[tokio::test]
async fn narrow_schemas_content_fidelity_and_tool_errors() {
    let h = Harness::new(&allow(&["content", "error"]));
    let list = h
        .run("describe", json!({"server":"a","limit":2}))
        .await
        .unwrap();
    let matches = list.structured_content.unwrap()["matches"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(matches.len(), 2);
    assert!(matches[0].get("inputSchema").is_none());
    let exact = h
        .run("describe", json!({"server":"a","tool":"echo"}))
        .await
        .unwrap();
    assert!(exact.structured_content.unwrap()["tool"]["inputSchema"].is_object());
    let content = h.run("call", call("content")).await.unwrap();
    let value = serde_json::to_value(content).unwrap();
    assert_eq!(value["content"][1]["type"], "image");
    assert_eq!(value["content"][2]["resource"]["uri"], "fixture://one");
    assert_eq!(value["structuredContent"]["answer"], 42);
    assert_eq!(
        h.run("call", call("error")).await.unwrap().is_error,
        Some(true)
    );
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn simultaneous_first_calls_start_once() {
    let h = Harness::new(&allow(&["echo"]));
    let (a, b, c) = tokio::join!(
        h.run("call", call("echo")),
        h.run("call", call("echo")),
        h.run("call", call("echo"))
    );
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
    assert_eq!(h.events("a").matches("start ").count(), 1);
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn timeout_does_not_replay_mutations_and_connection_stays_usable() {
    let h = Harness::new(&format!(
        "call_timeout_ms=200\n{}",
        allow(&["mutate_then_wait", "echo"])
    ));
    assert!(matches!(
        h.run("call", call("mutate_then_wait")).await,
        Err(GatewayError::Timeout)
    ));
    h.run("call", call("echo")).await.unwrap();
    assert_eq!(
        h.events("a")
            .lines()
            .filter(|l| l.starts_with("mutation "))
            .count(),
        1
    );
    assert_eq!(h.events("a").matches("start ").count(), 1);
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn reload_add_invalid_snapshot_and_policy_revocation() {
    let h = Harness::new(&allow(&["echo"]));
    h.run("call", call("echo")).await.unwrap();
    let original = std::fs::read_to_string(&h.path).unwrap();
    std::fs::write(
        &h.path,
        format!("{original}{}", server(h.dir.path(), "b", "")),
    )
    .unwrap();
    let result = h.run("search", json!({"query":"fixture"})).await.unwrap();
    assert_eq!(
        result.structured_content.unwrap()["matches"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(h.events("b").is_empty());
    std::fs::write(&h.path, "version=").unwrap();
    let status = h.run("status", json!({})).await.unwrap();
    assert_eq!(status.structured_content.unwrap()["reload_error"], true);
    h.run("call", call("echo")).await.unwrap();
    std::fs::write(
        &h.path,
        format!("version=1\n{}", server(h.dir.path(), "a", "")),
    )
    .unwrap();
    assert!(matches!(
        h.run("call", call("echo")).await,
        Err(GatewayError::Denied)
    ));
    assert!(h.events("a").contains("exit "));
    assert_eq!(h.events("a").matches("call:echo ").count(), 2);
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn result_size_limit_is_explicit() {
    let h = Harness::new(&format!("result_limit=10\n{}", allow(&["echo"])));
    assert!(matches!(
        h.run("call", call("echo")).await,
        Err(GatewayError::TooLarge)
    ));
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn cancellation_before_dispatch_is_cold() {
    let h = Harness::new(&allow(&["echo"]));
    let ct = CancellationToken::new();
    ct.cancel();
    assert!(matches!(
        h.gateway.execute("call", call("echo"), ct).await,
        Err(GatewayError::Cancelled)
    ));
    assert!(h.events("a").is_empty());
}

async fn wait_event(h: &Harness, event: &str) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !h.events("a").contains(event) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fixture event");
}

#[tokio::test]
async fn saturation_cancellation_and_shutdown_release_owned_children() {
    let h = Harness::new(&format!(
        "concurrency=1\nqueue=0\n{}",
        allow(&["wait", "echo"])
    ));
    let ct = CancellationToken::new();
    let g = h.gateway.clone();
    let cancelled = ct.clone();
    let task = tokio::spawn(async move { g.execute("call", call("wait"), cancelled).await });
    wait_event(&h, "call:wait ").await;
    assert!(matches!(
        h.run("call", call("echo")).await,
        Err(GatewayError::Busy)
    ));
    ct.cancel();
    assert!(matches!(task.await.unwrap(), Err(GatewayError::Cancelled)));
    h.run("call", call("echo")).await.unwrap();
    h.gateway.shutdown().await;
    assert!(h.events("a").contains("exit "));
    assert!(matches!(
        h.run("call", call("echo")).await,
        Err(GatewayError::Cancelled)
    ));
}

#[tokio::test]
async fn changed_connection_drains_inflight_before_replacement() {
    use futures::FutureExt;
    let h = Harness::new(&allow(&["wait", "echo"]));
    let ct = CancellationToken::new();
    let g = h.gateway.clone();
    let cancelled = ct.clone();
    let task = tokio::spawn(async move { g.execute("call", call("wait"), cancelled).await });
    wait_event(&h, "call:wait ").await;
    std::fs::write(
        &h.path,
        format!(
            "version=1\n{}",
            server(h.dir.path(), "a", &allow(&["echo"]))
        ),
    )
    .unwrap();
    let reload = h.run("status", json!({}));
    tokio::pin!(reload);
    assert!(reload.as_mut().now_or_never().is_none());
    assert_eq!(h.events("a").matches("start ").count(), 1);
    ct.cancel();
    assert!(matches!(task.await.unwrap(), Err(GatewayError::Cancelled)));
    reload.await.unwrap();
    assert!(h.events("a").contains("exit "));
    h.run("call", call("echo")).await.unwrap();
    assert_eq!(h.events("a").matches("start ").count(), 2);
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn crash_after_mutation_is_not_replayed_and_later_request_reconnects() {
    let h = Harness::new(&allow(&["crash_after_mutation", "echo"]));
    assert!(h.run("call", call("crash_after_mutation")).await.is_err());
    assert_eq!(
        h.events("a")
            .lines()
            .filter(|l| l.starts_with("mutation "))
            .count(),
        1
    );
    h.run("call", call("echo")).await.unwrap();
    assert_eq!(h.events("a").matches("start ").count(), 2);
    assert_eq!(
        h.events("a")
            .lines()
            .filter(|l| l.starts_with("mutation "))
            .count(),
        1
    );
    h.gateway.shutdown().await;
}

#[tokio::test]
async fn missing_secret_and_spawn_failure_are_sanitized() {
    let h = Harness::new("env={TOKEN='MCP_GATEWAY_TEST_MISSING_CREDENTIAL_74912'}");
    let e = h.run("describe", json!({"server":"a"})).await.unwrap_err();
    assert!(matches!(e, GatewayError::MissingSecret));
    assert!(!e.to_string().contains("74912"));
    assert!(h.events("a").is_empty());
    let invalid = std::fs::read_to_string(&h.path)
        .unwrap()
        .replace(fixture().to_str().unwrap(), "/missing executable")
        .replace(
            "env={TOKEN='MCP_GATEWAY_TEST_MISSING_CREDENTIAL_74912'}",
            "",
        );
    std::fs::write(&h.path, invalid).unwrap();
    assert!(matches!(
        h.run("describe", json!({"server":"a"})).await,
        Err(GatewayError::Connect)
    ));
}

#[tokio::test]
async fn stdio_binary_protocol_and_eof_cleanup() -> anyhow::Result<()> {
    let h = Harness::new(&allow(&["echo"]));
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_mcp-gateway"));
    command.arg("--config").arg(&h.path).arg("serve");
    let transport = rmcp::transport::TokioChildProcess::new(command)?;
    let mut client = ClientConfig::default().serve(transport).await?;
    assert_eq!(client.list_tools(None).await?.tools.len(), 4);
    assert!(h.events("a").is_empty());
    client
        .call_tool_once(
            CallToolRequestParams::new("call")
                .with_arguments(call("echo").as_object().unwrap().clone()),
        )
        .await?;
    client.close_with_timeout(Duration::from_secs(10)).await?;
    assert!(h.events("a").contains("exit "));
    Ok(())
}

#[tokio::test]
async fn codex_addition_is_discovered_without_restart() -> anyhow::Result<()> {
    let mut h = Harness::new("");
    let source = h.dir.path().join("codex.toml");
    h.gateway = Gateway::load_with_codex(h.path.clone(), Some(source.clone()))?;
    let registration = format!(
        "command={}\nargs=[{}]\n",
        json!(fixture()),
        json!(h.dir.path().join("added"))
    );
    std::fs::write(
        &source,
        format!(
            "[mcp_servers.added]\n{registration}[mcp_servers.disabled]\n{registration}enabled=false\n[mcp_servers.restricted]\n{registration}disabled_tools=['echo']\n"
        ),
    )?;
    let result = h
        .run("search", json!({"query":"codex"}))
        .await?
        .structured_content
        .unwrap();
    assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    assert_eq!(result["matches"][0]["server"], "added");
    assert_eq!(result["matches"][0]["provenance"], "codex_config");
    assert!(
        h.run(
            "call",
            json!({"server":"added","operation":"tool","name":"echo","arguments":{}})
        )
        .await
        .is_err()
    );
    assert!(h.events("added").is_empty());
    h.run("describe", json!({"server":"added","tool":"echo"}))
        .await?;
    assert!(h.events("added").contains("start"));
    std::fs::write(source, "")?;
    assert!(
        h.run("describe", json!({"server":"added","tool":"echo"}))
            .await
            .is_err()
    );
    h.gateway.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn termination_signals_close_owned_stdio_children() -> anyhow::Result<()> {
    for signal in ["INT", "TERM"] {
        let h = Harness::new("");
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_mcp-gateway"));
        command.arg("--config").arg(&h.path).arg("serve");
        let transport = rmcp::transport::TokioChildProcess::new(command)?;
        let pid = transport.id().unwrap();
        let client = ClientConfig::default().serve(transport).await?;
        client
            .call_tool_once(
                CallToolRequestParams::new("describe").with_arguments(
                    json!({"server":"a","tool":"echo"})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await?;
        assert!(
            tokio::process::Command::new("kill")
                .args(["--signal", signal, &pid.to_string()])
                .status()
                .await?
                .success()
        );
        tokio::time::timeout(Duration::from_secs(10), client.waiting()).await??;
        assert!(h.events("a").contains("exit "));
    }
    Ok(())
}
