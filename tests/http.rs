use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use mcp_gateway::{config::Config, gateway::Gateway};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Counts {
    requests: AtomicUsize,
    calls: AtomicUsize,
    inits: AtomicUsize,
    auth: AtomicUsize,
}
async fn endpoint(
    State(c): State<Arc<Counts>>,
    headers: HeaderMap,
    Json(p): Json<Value>,
) -> Response {
    c.requests.fetch_add(1, Ordering::SeqCst);
    if headers.get("x-fixture-auth").and_then(|h| h.to_str().ok())
        == std::env::var("PATH").ok().as_deref()
    {
        c.auth.fetch_add(1, Ordering::SeqCst);
    }
    let result = match p["method"].as_str().unwrap_or("") {
        "initialize" => {
            c.inits.fetch_add(1, Ordering::SeqCst);
            json!({"protocolVersion":p["params"]["protocolVersion"],"capabilities":{"tools":{},"resources":{},"prompts":{}},"serverInfo":{"name":"fixture","version":"1"}})
        }
        "tools/list" => json!({"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}),
        "tools/call" => {
            c.calls.fetch_add(1, Ordering::SeqCst);
            if p["params"]["name"] == "expire" {
                return StatusCode::NOT_FOUND.into_response();
            }
            if p["params"]["name"] == "protocol_error" {
                return Json(json!({"jsonrpc":"2.0","id":p["id"],"error":{"code":-32602,"message":"fixture bad target","data":{"fixture":true}}})).into_response();
            }
            json!({"content":[{"type":"text","text":"echo"}],"structuredContent":{"echo":p["params"]["arguments"]}})
        }
        "resources/read" => {
            json!({"contents":[{"uri":p["params"]["uri"],"mimeType":"text/plain","text":"fixture resource"}]})
        }
        "prompts/get" => {
            json!({"description":"fixture prompt","messages":[{"role":"user","content":{"type":"text","text":"fixture prompt text"}}]})
        }
        _ if p.get("id").is_none() => return StatusCode::ACCEPTED.into_response(),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":p["id"],"result":result})).into_response()
}

async fn execute(
    g: &Gateway,
    operation: &str,
    name: &str,
    arguments: Value,
) -> Result<rmcp::model::CallToolResult, mcp_gateway::upstream::GatewayError> {
    g.execute(
        "call",
        json!({"server":"http","operation":operation,"name":name,"arguments":arguments}),
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn http_cold_auth_reuse_operations_and_expiration_non_replay() -> anyhow::Result<()> {
    let counts = Arc::new(Counts::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/mcp", post(endpoint))
        .with_state(counts.clone());
    let stop = CancellationToken::new();
    let stopped = stop.clone();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(stopped.cancelled_owned())
            .await
    });
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        format!(
            "version=1\n[servers.http]\ndescription='HTTP fixture'\ntransport='streamable_http'\nurl='http://{address}/mcp'\nheaders={{x-fixture-auth='PATH'}}\npolicies=[{{operation='tool',name='echo',permission='allow'}},{{operation='tool',name='expire',permission='allow'}},{{operation='tool',name='protocol_error',permission='allow'}},{{operation='resource',name='fixture://r',permission='allow'}},{{operation='prompt',name='greet',permission='allow'}}]\n"
        ),
    )?;
    let gateway = Gateway::load(path)?;
    let outcome = async {
        gateway
            .execute("search", json!({"query":"HTTP"}), CancellationToken::new())
            .await?;
        gateway
            .execute("status", json!({}), CancellationToken::new())
            .await?;
        assert_eq!(counts.requests.load(Ordering::SeqCst), 0);
        for _ in 0..2 {
            execute(&gateway, "tool", "echo", json!({"hello":"world"})).await?;
        }
        assert_eq!(counts.inits.load(Ordering::SeqCst), 1);
        assert_eq!(counts.calls.load(Ordering::SeqCst), 2);
        assert!(counts.auth.load(Ordering::SeqCst) >= 3);
        let resource = execute(&gateway, "resource", "fixture://r", json!({})).await?;
        assert_eq!(
            resource.structured_content.unwrap()["result"]["contents"][0]["uri"],
            "fixture://r"
        );
        let prompt = execute(&gateway, "prompt", "greet", json!({"name":"world"})).await?;
        assert_eq!(
            prompt.structured_content.unwrap()["result"]["messages"][0]["content"]["type"],
            "text"
        );
        assert!(
            execute(&gateway, "prompt", "greet", json!({"name":42}))
                .await
                .is_err()
        );
        assert!(
            execute(
                &gateway,
                "resource",
                "fixture://r",
                json!({"unexpected":true})
            )
            .await
            .is_err()
        );
        assert!(
            execute(&gateway, "tool", "protocol_error", json!({}))
                .await
                .is_err()
        );
        assert!(
            execute(&gateway, "tool", "expire", json!({}))
                .await
                .is_err()
        );
        assert_eq!(counts.calls.load(Ordering::SeqCst), 4);
        assert_eq!(counts.inits.load(Ordering::SeqCst), 1);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    gateway.shutdown().await;
    stop.cancel();
    task.await??;
    outcome
}

#[test]
fn http_configuration_rejects_insecure_and_mixed_fields() {
    for extra in [
        "url='http://example.com/mcp'",
        "url='https://user:password@example.com/mcp'",
        "url='https://example.com/mcp?token=secret'",
        "url='https://example.com/mcp'\ncommand='/bin/true'",
        "url='https://example.com/mcp'\nheaders={Host='PATH'}",
    ] {
        assert!(
            Config::parse(&format!(
                "version=1\n[servers.a]\ndescription='test'\ntransport='streamable_http'\n{extra}"
            ))
            .is_err()
        );
    }
}

#[tokio::test]
async fn http_redirects_do_not_forward_headers() -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let redirects = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/mcp",
            post(|| async { (StatusCode::TEMPORARY_REDIRECT, [("location", "/leak")]) }),
        )
        .route(
            "/leak",
            post({
                let redirects = redirects.clone();
                move || {
                    let redirects = redirects.clone();
                    async move {
                        redirects.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        format!(
            "version=1\n[servers.http]\ndescription='redirect fixture'\ntransport='streamable_http'\nurl='http://{address}/mcp'\nheaders={{authorization='PATH'}}\n"
        ),
    )?;
    let g = Gateway::load(path)?;
    assert!(
        g.execute(
            "describe",
            json!({"server":"http"}),
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    assert_eq!(redirects.load(Ordering::SeqCst), 0);
    g.shutdown().await;
    task.abort();
    let _ = task.await;
    Ok(())
}
