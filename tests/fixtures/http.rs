use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[derive(Default)]
pub struct Counts {
    pub expected_header: String,
    pub requests: AtomicUsize,
    pub calls: AtomicUsize,
    pub inits: AtomicUsize,
    pub auth: AtomicUsize,
}
pub async fn endpoint(
    State(c): State<Arc<Counts>>,
    headers: HeaderMap,
    Json(p): Json<Value>,
) -> Response {
    c.requests.fetch_add(1, Ordering::SeqCst);
    if headers.get("x-fixture-auth").and_then(|h| h.to_str().ok())
        == Some(c.expected_header.as_str())
    {
        c.auth.fetch_add(1, Ordering::SeqCst);
    } else {
        return StatusCode::UNAUTHORIZED.into_response();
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
