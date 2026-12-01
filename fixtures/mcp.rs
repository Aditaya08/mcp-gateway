//! Controlled MCP fixture. The marker contains events and PIDs, never credentials.
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use std::{io::Write, path::PathBuf};

#[derive(Clone)]
struct Fixture {
    marker: PathBuf,
}
impl Fixture {
    fn record(&self, event: &str) -> std::io::Result<()> {
        writeln!(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.marker)?,
            "{event} {}",
            std::process::id()
        )
    }
}
impl ServerHandler for Fixture {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = [
            "echo",
            "mutate",
            "mutate_then_wait",
            "crash_after_mutation",
            "wait",
            "error",
            "content",
        ]
        .into_iter()
        .map(|n| {
            Tool::new(
                n,
                format!("fixture {n}"),
                serde_json::Map::from_iter([("type".into(), "object".into())]),
            )
        })
        .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }
    async fn call_tool(
        &self,
        p: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.record(&format!("call:{}", p.name))
            .map_err(|_| ErrorData::internal_error("fixture marker", None))?;
        let result = match p.name.as_ref() {
            "echo" => CallToolResult::structured(serde_json::json!({"arguments":p.arguments})),
            "mutate" | "mutate_then_wait" | "crash_after_mutation" => {
                self.record("mutation").map_err(|_| ErrorData::internal_error("fixture marker", None))?;
                if p.name == "mutate_then_wait" { ctx.ct.cancelled().await; }
                if p.name == "crash_after_mutation" { std::process::exit(23); }
                CallToolResult::success(vec![ContentBlock::text("mutated")])
            }
            "wait" => { ctx.ct.cancelled().await; CallToolResult::success(vec![]) }
            "error" => CallToolResult::error(vec![ContentBlock::text("fixture tool error")]),
            "content" => serde_json::from_value(serde_json::json!({"content":[{"type":"text","text":"hello"},{"type":"image","data":"AA==","mimeType":"image/png"},{"type":"resource","resource":{"uri":"fixture://one","text":"resource"}}],"structuredContent":{"answer":42},"isError":false})).map_err(|_| ErrorData::internal_error("fixture content",None))?,
            _ => return Err(ErrorData::invalid_params("unknown fixture tool", None)),
        };
        Ok(result.into())
    }
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let marker = std::env::args_os()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("marker argument required"))?;
    let fixture = Fixture {
        marker: marker.into(),
    };
    fixture.record("start")?;
    fixture
        .clone()
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    fixture.record("exit")?;
    Ok(())
}
