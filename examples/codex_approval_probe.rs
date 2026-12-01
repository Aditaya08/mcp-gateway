//! Codex model-dispatch test driven by a deterministic local Responses fixture.
//! No language model, account credentials, or production endpoint is used.
use anyhow::{Context, bail};
use axum::{
    Json, Router,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct Model {
    sent: AtomicUsize,
    case: AtomicUsize,
}
async fn responses(
    axum::extract::State(model): axum::extract::State<Arc<Model>>,
    Json(request): Json<Value>,
) -> Response {
    let first = model.sent.fetch_add(1, Ordering::SeqCst) == 0;
    let item = if first && model.case.load(Ordering::SeqCst) != 3 {
        let namespace = request["tools"]
            .as_array()
            .and_then(|tools| {
                tools
                    .iter()
                    .find(|t| t["type"] == "namespace" && t["name"] == "mcp__gateway")
            })
            .and_then(|t| t["name"].as_str());
        let target = if model.case.load(Ordering::SeqCst) == 2 {
            "mutate"
        } else {
            "echo"
        };
        json!({"type":"function_call","id":"fc_fixture","call_id":"call_fixture","namespace":namespace,"name":"call","arguments":json!({"server":"fixture","operation":"tool","name":target,"arguments":{}}).to_string()})
    } else {
        json!({"type":"message","id":"msg_fixture","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Fixture complete.","annotations":[]}]})
    };
    let mut sse = String::new();
    for event in [
        json!({"type":"response.created","response":{"id":"resp_fixture"}}),
        json!({"type":"response.output_item.added","output_index":0,"item":item}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_fixture","status":"completed","output":[item],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
    ] {
        sse.push_str(&format!("data: {event}\n\n"));
    }
    ([("content-type", "text/event-stream")], sse).into_response()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let executable = std::env::current_exe()?;
    let target = executable
        .parent()
        .and_then(std::path::Path::parent)
        .context("target profile directory")?;
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("events");
    let config = dir.path().join("gateway.toml");
    std::fs::write(
        &config,
        format!(
            "version=1\n[servers.fixture]\ndescription='approval fixture'\ntransport='stdio'\ncommand={}\nargs=[{}]\npolicies=[{{operation='tool',name='echo',permission='allow'}}]\n",
            json!(target.join("gateway-fixture")),
            json!(marker)
        ),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let model = Arc::new(Model {
        sent: 0.into(),
        case: 0.into(),
    });
    let app = Router::new()
        .route("/responses", post(responses))
        .with_state(model.clone());
    let http = tokio::spawn(async move { axum::serve(listener, app).await });
    let codex_home = dir.path().join("codex");
    std::fs::create_dir(&codex_home)?;
    std::fs::write(
        codex_home.join("config.toml"),
        format!(
            "model='gpt-5.1-codex'\nmodel_provider='fixture'\n[model_providers.fixture]\nname='fixture'\nbase_url='http://{address}'\nwire_api='responses'\nrequires_openai_auth=false\n[mcp_servers.gateway]\ncommand={}\nargs=['--config',{},'serve']\n[mcp_servers.gateway.tools.call]\napproval_mode='prompt'\n",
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
    let result=async {
        let mut input=child.stdin.take().context("stdin")?;
        let mut lines=BufReader::new(child.stdout.take().context("stdout")?).lines();
        input.write_all(format!("{}\n",json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"gateway-approval-fixture","version":"1"},"capabilities":{"experimentalApi":true}}})).as_bytes()).await?;
        while let Some(line)=lines.next_line().await? {let v:Value=serde_json::from_str(&line)?;if v["id"]==1 {if v.get("error").is_some(){bail!("initialize: {}",v["error"]);}break;}}
        input.write_all(format!("{{\"method\":\"initialized\"}}\n{}\n",json!({"id":2,"method":"thread/start","params":{"cwd":root,"ephemeral":true,"approvalPolicy":"untrusted"}})).as_bytes()).await?;
        let thread=loop {let line=lines.next_line().await?.context("EOF")?;let v:Value=serde_json::from_str(&line)?;if v["id"]==2 {if v.get("error").is_some(){bail!("thread/start: {}",v["error"]);}break v["result"]["thread"]["id"].as_str().context("thread id")?.to_owned();}};
        for case in [3, 0, 1, 2] {
            let instruction = if case == 3 {"Write a short greeting."} else {"Run the deterministic gateway fixture call."};
            model.case.store(case,Ordering::SeqCst);
            model.sent.store(0,Ordering::SeqCst);
            input.write_all(format!("{}\n",json!({"id":10+case,"method":"turn/start","params":{"threadId":thread,"input":[{"type":"text","text":instruction}]}})).as_bytes()).await?;
            let mut approvals=0;
            let turn=async {
                loop {
                    let line=lines.next_line().await?.context("Codex EOF during turn")?;
                    let v:Value=serde_json::from_str(&line)?;
                    if v.get("method").is_some() && v.get("id").is_some() {
                        println!("case {case} server request: {} {}",v["method"],v["params"]);
                        if v["method"]!="mcpServer/elicitation/request" {bail!("unexpected server request");}
                        approvals+=1;
                        let action=if case==0 {"decline"}else{"accept"};
                        input.write_all(format!("{}\n",json!({"id":v["id"],"result":{"action":action,"content":null}})).as_bytes()).await?;
                    }else if v["method"]=="turn/completed" {
                        println!("case {case}: {}",v["params"]["turn"]["status"]);
                        if v["params"]["turn"]["status"]!="completed" {bail!("turn failed: {}",v["params"]["turn"]["error"]);}
                        break;
                    }else if v.get("error").is_some() {bail!("Codex error: {}",v["error"]);}
                }
                Ok::<_,anyhow::Error>(())
            };
            tokio::time::timeout(Duration::from_secs(30),turn).await??;
            println!("case {case}: {approvals} approval requests");
            if approvals != usize::from(case != 3) {bail!("unexpected approval count");}
            if case==3 && marker.exists() {bail!("plain task started upstream");}
            if case==0 && marker.exists() {bail!("declined call reached upstream");}
        }
        let events=std::fs::read_to_string(&marker)?;
        if events.lines().filter(|l|l.starts_with("call:echo ")).count()!=1 || events.contains("mutation ") {bail!("fixture execution mismatch");}
        println!("Native model-dispatch approvals and target denial verified with deterministic fixture.");
        Ok::<_,anyhow::Error>(())
    }.await;
    child.kill().await?;
    child.wait().await?;
    http.abort();
    let _ = http.await;
    result
}
