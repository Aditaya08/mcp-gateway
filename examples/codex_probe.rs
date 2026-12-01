//! Direct app-server probe, without model turns or access to the user's Codex home.
#[path = "../tests/fixtures/http.rs"]
mod http_fixture;
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};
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

struct Session {
    process: tokio::process::Child,
    probe: Probe,
    thread: String,
}

impl Session {
    async fn start(
        home: &std::path::Path,
        cwd: &std::path::Path,
        gateway: bool,
    ) -> anyhow::Result<Self> {
        let mut command = tokio::process::Command::new("codex");
        if gateway {
            command.args([
                "-c",
                r#"mcp_servers.gateway.env.GATEWAY_TEST_HEADER="fixture-only""#,
            ]);
        }
        let mut process = command
            .args(["app-server", "--stdio"])
            .env("CODEX_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut probe = Probe {
            input: process.stdin.take().context("stdin")?,
            output: BufReader::new(process.stdout.take().context("stdout")?).lines(),
            id: 0,
        };
        probe.request("initialize", json!({"clientInfo":{"name":"gateway-probe","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await?;
        probe
            .input
            .write_all(b"{\"method\":\"initialized\"}\n")
            .await?;
        let thread = probe
            .request("thread/start", json!({"cwd":cwd,"ephemeral":true}))
            .await?["thread"]["id"]
            .as_str()
            .context("thread ID")?
            .to_owned();
        Ok(Self {
            process,
            probe,
            thread,
        })
    }
    async fn tools(&mut self) -> anyhow::Result<Value> {
        self.probe
            .request("mcpServerStatus/list", json!({"threadId":self.thread}))
            .await
    }
    async fn call(&mut self, server: &str, tool: &str, arguments: Value) -> anyhow::Result<Value> {
        self.probe
            .request(
                "mcpServer/tool/call",
                json!({"threadId":self.thread,"server":server,"tool":tool,"arguments":arguments}),
            )
            .await
    }
    async fn close(mut self) -> anyhow::Result<()> {
        drop(self.probe);
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(5), self.process.wait()).await
        {
            anyhow::ensure!(status?.success(), "Codex shutdown failed");
        } else {
            self.process.kill().await?;
            bail!("Codex did not exit on EOF");
        }
        Ok(())
    }
}

fn events(path: &std::path::Path) -> anyhow::Result<(u32, Vec<String>)> {
    let contents = std::fs::read_to_string(path)?;
    let mut records = Vec::new();
    let mut pid = None;
    for line in contents.lines() {
        let (event, value) = line.split_once(' ').context("fixture event")?;
        let value = value.parse()?;
        anyhow::ensure!(
            pid.replace(value).is_none_or(|prior| prior == value),
            "multiple fixture PIDs"
        );
        records.push(event.to_owned());
    }
    Ok((pid.context("no marker PID")?, records))
}

async fn stopped(pid: u32) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while PathBuf::from(format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("fixture PID survived shutdown")?;
    Ok(())
}

// Summed resident memory of the two test executables beneath this app-server.
fn fixture_memory(pid: u32) -> anyhow::Result<(usize, u64)> {
    let mut pending = vec![pid];
    let mut count = 0;
    let mut rss = 0;
    while let Some(parent) = pending.pop() {
        for task in std::fs::read_dir(format!("/proc/{parent}/task"))? {
            for child in std::fs::read_to_string(task?.path().join("children"))?.split_whitespace()
            {
                let pid = child.parse::<u32>()?;
                pending.push(pid);
                let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
                if status
                    .lines()
                    .any(|s| matches!(s, "Name:\tmcp-gateway" | "Name:\tgateway-fixture"))
                {
                    eprintln!(
                        "benchmark child pid={pid} parent={parent} {}",
                        status.lines().next().unwrap_or("")
                    );
                    count += 1;
                    rss += status
                        .lines()
                        .find_map(|l| l.strip_prefix("VmRSS:"))
                        .and_then(|v| v.split_whitespace().next())
                        .context("missing VmRSS")?
                        .parse::<u64>()?;
                }
            }
        }
    }
    Ok((count, rss))
}

async fn compare(target: &std::path::Path) -> anyhow::Result<()> {
    for gateway in [false, true] {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("config.toml");
        let config = dir.path().join("gateway.toml");
        let mut registrations = String::new();
        for id in ["a", "b"] {
            let table = if gateway { "servers" } else { "mcp_servers" };
            registrations.push_str(&format!(
                "[{table}.{id}]\ncommand={}\nargs=[{}]\n",
                json!(target.join("gateway-fixture")),
                json!(dir.path().join(id))
            ));
            if gateway {
                registrations.push_str("description='fixture'\ntransport='stdio'\npolicies=[{operation='tool',name='echo',permission='allow'}]\n");
            }
        }
        if gateway {
            std::fs::write(&config, format!("version=1\n{registrations}"))?;
            mcp_gateway::codex::apply(&source, &target.join("mcp-gateway"), &config)?;
        } else {
            std::fs::write(&source, registrations)?;
        }
        for cache_run in [1, 2] {
            let mut session = Session::start(dir.path(), dir.path(), false).await?;
            let listing = session.tools().await?;
            let entries = listing["data"].as_array().context("server list")?;
            let bytes: usize = entries
                .iter()
                .map(|e| serde_json::to_vec(&e["tools"]).map(|v| v.len()))
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .sum();
            let (processes, rss) = fixture_memory(session.process.id().context("Codex PID")?)?;
            let mut times = Vec::new();
            for _ in 0..11 {
                let start = std::time::Instant::now();
                let result = if gateway {
                    session.call("gateway","call",json!({"server":"a","operation":"tool","name":"echo","arguments":{"n":1}})).await?
                } else {
                    session.call("a", "echo", json!({"n":1})).await?
                };
                anyhow::ensure!(result["structuredContent"]["arguments"]["n"] == 1);
                times.push(start.elapsed().as_micros());
            }
            session.close().await?;
            println!(
                "{}",
                json!({"gateway":gateway,"cache_run":cache_run,"listed_schema_bytes":bytes,"cold_processes":processes,"cold_rss_kib":rss,"first_echo_us":times[0],"warm_echo_us":times[1..]})
            );
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let executable = std::env::current_exe()?;
    let target = executable
        .parent()
        .and_then(std::path::Path::parent)
        .context("target profile directory")?;
    if std::env::args().nth(1).as_deref() == Some("--compare") {
        return compare(target).await;
    }
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("gateway.toml");
    let fixture = target.join("gateway-fixture");
    let mut config_text = "version=1\n".to_string();
    for id in ["a", "b"] {
        config_text.push_str(&format!("[servers.{id}]\ndescription='fixture {id}'\ntransport='stdio'\ncommand={}\nargs=[{}]\npolicies=[{{operation='tool',name='echo',permission='allow'}}]\n",json!(fixture),json!(dir.path().join(id))));
    }
    let counts = Arc::new(http_fixture::Counts {
        expected_header: "fixture-only".into(),
        ..Default::default()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = axum::Router::new()
        .route("/mcp", axum::routing::post(http_fixture::endpoint))
        .with_state(counts.clone());
    let http_task = tokio::spawn(async move { axum::serve(listener, app).await });
    config_text.push_str(&format!("[servers.http]\ndescription='remote test'\ntransport='streamable_http'\nurl='http://{address}/mcp'\nheaders={{x-fixture-auth='GATEWAY_TEST_HEADER'}}\npolicies=[{{operation='resource',name='fixture://r',permission='allow'}},{{operation='prompt',name='greet',permission='allow'}}]\n"));
    std::fs::write(&config, &config_text)?;
    let codex_home = dir.path().join("codex");
    std::fs::create_dir(&codex_home)?;
    let source = codex_home.join("config.toml");
    let backup = mcp_gateway::codex::apply(&source, &target.join("mcp-gateway"), &config)?
        .context("backup")?;
    let mut session = Session::start(&codex_home, dir.path(), true).await?;
    let listing = session.tools().await?;
    let tools = listing["data"][0]["tools"]
        .as_object()
        .context("gateway tools")?;
    anyhow::ensure!(
        tools.len() == 4
            && ["search", "status", "describe", "call"]
                .iter()
                .all(|name| tools.contains_key(*name))
    );
    let search = session
        .call("gateway", "search", json!({"query":"fixture"}))
        .await?;
    anyhow::ensure!(
        search["structuredContent"]["matches"]
            .as_array()
            .context("matches")?
            .len()
            == 2
    );
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    anyhow::ensure!(!a.exists() && !b.exists());
    for id in ["a", "b"] {
        let result = session
            .call("gateway", "describe", json!({"server":id,"tool":"echo"}))
            .await?;
        anyhow::ensure!(result["structuredContent"]["tool"]["name"] == "echo");
        for seq in [1, 2] {
            let result = session
                .call(
                    "gateway",
                    "call",
                    json!({"server":id,"operation":"tool","name":"echo","arguments":{"seq":seq}}),
                )
                .await?;
            anyhow::ensure!(result["structuredContent"]["arguments"]["seq"] == seq);
        }
        anyhow::ensure!(events(&dir.path().join(id))?.1 == ["start", "call:echo", "call:echo"]);
        if id == "a" {
            anyhow::ensure!(!b.exists());
        }
    }
    let first_pid = events(&a)?.0;
    let before = std::fs::read_to_string(&a)?;
    let mut second = Session::start(&codex_home, dir.path(), true).await?;
    let echo = second
        .call(
            "gateway",
            "call",
            json!({"server":"a","operation":"tool","name":"echo","arguments":{"session":2}}),
        )
        .await?;
    anyhow::ensure!(echo["structuredContent"]["arguments"]["session"] == 2);
    let after = std::fs::read_to_string(&a)?;
    let mut lines = after
        .strip_prefix(&before)
        .context("fixture history changed")?
        .lines();
    let second_pid = lines
        .next()
        .and_then(|l| l.strip_prefix("start "))
        .context("second session did not start its own fixture")?
        .parse::<u32>()?;
    anyhow::ensure!(
        second_pid != first_pid
            && lines.next() == Some(format!("call:echo {second_pid}").as_str())
            && lines.next().is_none()
    );
    second.close().await?;
    stopped(second_pid).await?;
    let echo = session
        .call(
            "gateway",
            "call",
            json!({"server":"a","operation":"tool","name":"echo","arguments":{"session":1}}),
        )
        .await?;
    anyhow::ensure!(
        echo["structuredContent"]["arguments"]["session"] == 1
            && std::fs::read_to_string(&a)?.lines().last()
                == Some(format!("call:echo {first_pid}").as_str())
    );
    let added_marker = dir.path().join("added");
    let added = tokio::process::Command::new("codex")
        .env("CODEX_HOME", &codex_home)
        .args(["mcp", "add", "added", "--"])
        .arg(fixture)
        .arg(&added_marker)
        .output()
        .await?;
    anyhow::ensure!(added.status.success());
    let search = session
        .call("gateway", "search", json!({"query":"added"}))
        .await?;
    anyhow::ensure!(
        search["structuredContent"]["matches"][0]["provenance"] == "codex_config"
            && !added_marker.exists()
    );
    let schema = session
        .call(
            "gateway",
            "describe",
            json!({"server":"added","tool":"echo"}),
        )
        .await?;
    anyhow::ensure!(
        schema["structuredContent"]["tool"]["name"] == "echo"
            && events(&added_marker)?.1 == ["start"]
    );
    anyhow::ensure!(counts.requests.load(Ordering::SeqCst) == 0);
    let resource = session
        .call(
            "gateway",
            "call",
            json!({"server":"http","operation":"resource","name":"fixture://r","arguments":{}}),
        )
        .await?;
    anyhow::ensure!(
        resource["structuredContent"]["result"]["contents"][0]["text"] == "fixture resource",
        "resource failed: {resource}"
    );
    let prompt=session.call("gateway","call",json!({"server":"http","operation":"prompt","name":"greet","arguments":{"name":"world"}})).await?;
    anyhow::ensure!(
        prompt["structuredContent"]["result"]["messages"][0]["content"]["text"]
            == "fixture prompt text"
    );
    anyhow::ensure!(
        counts.inits.load(Ordering::SeqCst) == 1
            && counts.auth.load(Ordering::SeqCst) == counts.requests.load(Ordering::SeqCst)
    );
    session.close().await?;
    for pid in [first_pid, events(&b)?.0, events(&added_marker)?.0] {
        stopped(pid).await?;
    }
    mcp_gateway::codex::rollback(&source, &backup)?;
    let mut native = Session::start(&codex_home, dir.path(), false).await?;
    let listing = native.tools().await?;
    let servers = listing["data"].as_array().context("native registrations")?;
    anyhow::ensure!(servers.len() == 1 && servers[0]["name"] == "added");
    let response = native.call("added", "echo", json!({"native":true})).await?;
    anyhow::ensure!(response["structuredContent"]["arguments"]["native"] == true);
    native.close().await?;
    http_task.abort();
    let _ = http_task.await;
    println!(
        "Verified cold discovery, A/B selection and reuse, same-thread codex mcp add, authenticated HTTP resource and prompt, fixture PID cleanup, rollback, and native echo."
    );
    Ok(())
}
