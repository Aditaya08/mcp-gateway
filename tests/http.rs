use axum::{Router, http::StatusCode, routing::post};
#[path = "fixtures/http.rs"]
mod http_fixture;
use http_fixture::{Counts, endpoint};
use mcp_gateway::{config::Config, gateway::Gateway};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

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
    let counts = Arc::new(Counts {
        expected_header: std::env::var("PATH")?,
        ..Counts::default()
    });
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

#[tokio::test]
async fn oauth_cli_login_denial_logout_and_relogin() -> anyhow::Result<()> {
    use anyhow::Context;
    use axum::{Json, routing::get};
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let resource = format!("{origin}/mcp");
    let metadata = json!({"issuer":origin,"authorization_endpoint":format!("{origin}/authorize"),"token_endpoint":format!("{origin}/token"),"response_types_supported":["code"],"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]});
    let protected = json!({"resource":resource,"authorization_servers":[origin]});
    let app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(move || async { Json(protected) }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || async { Json(metadata) }),
        )
        .route(
            "/token",
            post(|| async {
                Json(json!({"access_token":"test-token","token_type":"Bearer","expires_in":3600}))
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("gateway.toml");
    std::fs::write(
        &config,
        format!(
            "version=1\n[servers.remote]\ndescription='test'\ntransport='streamable_http'\nurl='{resource}'\noauth={{client_id='test-client'}}\n"
        ),
    )?;
    let command = |action: &str| {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_mcp-gateway"));
        cmd.env("XDG_STATE_HOME", dir.path())
            .arg("--config")
            .arg(&config)
            .args(["auth", action, "remote"])
            .kill_on_drop(true);
        cmd
    };
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        for allow in [false, true, true] {
            let mut login = command("login").stderr(Stdio::piped()).spawn()?;
            let mut lines = BufReader::new(login.stderr.take().context("stderr")?).lines();
            let authorize = loop {
                let line = lines.next_line().await?.context("missing login URL")?;
                if let Ok(url) = reqwest::Url::parse(&line) {
                    break url;
                }
            };
            let params: std::collections::HashMap<_, _> =
                authorize.query_pairs().into_owned().collect();
            let mut redirect = reqwest::Url::parse(&params["redirect_uri"])?;
            redirect
                .query_pairs_mut()
                .append_pair("state", &params["state"])
                .append_pair("iss", &origin);
            if allow {
                redirect
                    .query_pairs_mut()
                    .append_pair("code", "fixture-code");
            } else {
                redirect
                    .query_pairs_mut()
                    .append_pair("error", "access_denied");
            }
            reqwest::get(redirect).await?;
            assert_eq!(login.wait().await?.success(), allow);
            if allow {
                assert!(command("logout").output().await?.status.success());
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    task.abort();
    let _ = task.await;
    outcome?
}

#[tokio::test]
async fn bad_http_responses_and_connection_timeouts_fail_activation() -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/invalid", post(|| async { "invalid MCP response" }))
        .route(
            "/wait",
            post(|| async { std::future::pending::<String>().await }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("gateway.toml");
    for url in [
        format!("http://{address}/invalid"),
        format!("https://{address}/invalid"),
        format!("http://{address}/wait"),
    ] {
        std::fs::write(
            &path,
            format!(
                "version=1\n[servers.http]\ndescription='fixture'\ntransport='streamable_http'\nurl='{url}'\nconnect_timeout_ms=200\n"
            ),
        )?;
        let gateway = Gateway::load(path.clone())?;
        assert!(
            gateway
                .execute(
                    "describe",
                    json!({"server":"http"}),
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
        gateway.shutdown().await;
    }
    task.abort();
    let _ = task.await;
    Ok(())
}
