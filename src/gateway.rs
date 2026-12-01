use crate::{
    config::{Config, Operation},
    upstream::{GatewayError, Upstream, protocol_error},
};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

struct Snapshot {
    config: Config,
    servers: BTreeMap<String, Arc<Upstream>>,
    reload_error: bool,
}

#[derive(Clone)]
pub struct Gateway {
    path: PathBuf,
    codex_path: Option<PathBuf>,
    snapshot: Arc<Mutex<Snapshot>>,
    stopping: CancellationToken,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    limit: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Describe {
    server: String,
    tool: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    server: String,
    operation: Operation,
    name: String,
    #[serde(default)]
    arguments: JsonObject,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    server: Option<String>,
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, GatewayError> {
    serde_json::from_value(value).map_err(|_| GatewayError::Arguments)
}
fn limit(value: Option<usize>) -> Result<usize, GatewayError> {
    let value = value.unwrap_or(5);
    if (1..=20).contains(&value) {
        Ok(value)
    } else {
        Err(GatewayError::Arguments)
    }
}
fn structured(value: Value) -> CallToolResult {
    CallToolResult::structured(value)
}

impl Gateway {
    pub fn load(path: PathBuf) -> Result<Self, crate::config::ConfigError> {
        Self::load_with_codex(path, None)
    }
    pub fn load_with_codex(
        path: PathBuf,
        codex_path: Option<PathBuf>,
    ) -> Result<Self, crate::config::ConfigError> {
        let config = Self::read_config(&path, codex_path.as_deref())?;
        let servers = config
            .servers
            .iter()
            .map(|(id, s)| (id.clone(), Upstream::new(id.clone(), s.clone())))
            .collect();
        Ok(Self {
            path,
            codex_path,
            stopping: CancellationToken::new(),
            snapshot: Arc::new(Mutex::new(Snapshot {
                config,
                servers,
                reload_error: false,
            })),
        })
    }
    fn read_config(
        path: &std::path::Path,
        codex_path: Option<&std::path::Path>,
    ) -> Result<Config, crate::config::ConfigError> {
        let mut config = Config::read(path)?;
        if let Some(source) = codex_path {
            crate::codex::discover(source, &mut config)
                .map_err(|_| crate::config::ConfigError::Read)?;
        }
        Ok(config)
    }
    async fn reload(&self) {
        let mut snapshot = self.snapshot.lock().await;
        let config = match Self::read_config(&self.path, self.codex_path.as_deref()) {
            Ok(c) => c,
            Err(_) => {
                snapshot.reload_error = true;
                return;
            }
        };
        snapshot.reload_error = false;
        if snapshot.config == config {
            return;
        }
        for (id, upstream) in &snapshot.servers {
            if config.servers.get(id) != Some(&upstream.config) {
                // New calls cannot acquire this snapshot while existing calls drain.
                let _drained = upstream.lifecycle.write().await;
                upstream.close().await;
            }
        }
        snapshot
            .servers
            .retain(|id, u| config.servers.get(id) == Some(&u.config));
        for (id, server) in &config.servers {
            snapshot
                .servers
                .entry(id.clone())
                .or_insert_with(|| Upstream::new(id.clone(), server.clone()));
        }
        snapshot.config = config;
    }
    pub async fn shutdown(&self) {
        self.stopping.cancel();
        let snapshot = self.snapshot.lock().await;
        futures::future::join_all(snapshot.servers.values().map(|upstream| async move {
            let _drained = upstream.lifecycle.write().await;
            upstream.close().await;
        }))
        .await;
    }
    pub async fn execute(
        &self,
        name: &str,
        value: Value,
        ct: CancellationToken,
    ) -> Result<CallToolResult, GatewayError> {
        tokio::select! {
            biased;
            _ = self.stopping.cancelled() => Err(GatewayError::Cancelled),
            _ = ct.cancelled() => Err(GatewayError::Cancelled),
            result = self.dispatch(name, value) => result,
        }
    }
    async fn dispatch(&self, name: &str, value: Value) -> Result<CallToolResult, GatewayError> {
        self.reload().await;
        match name {
            "search" => {
                let p: Search = args(value)?;
                let count = limit(p.limit)?;
                let tokens: Vec<_> = p
                    .query
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                let s = self.snapshot.lock().await;
                let mut results: Vec<_> = s
                    .servers
                    .iter()
                    .filter_map(|(id, u)| {
                        let haystack = format!(
                            "{id} {} {}",
                            u.config.description,
                            u.config.keywords.join(" ")
                        )
                        .to_lowercase();
                        let score = tokens
                            .iter()
                            .filter(|t| haystack.contains(t.as_str()))
                            .count();
                        (tokens.is_empty() || score > 0).then_some((score, id, u))
                    })
                    .collect();
                results.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
                Ok(structured(
                    json!({"matches": results.into_iter().take(count).map(|(_,id,u)| json!({"server":id,"description":u.config.description,"keywords":u.config.keywords,"transport":u.config.transport,"provenance":if u.config.from_codex {"codex_config"} else {"gateway_config"},"state":u.state()})).collect::<Vec<_>>(), "reload_error":s.reload_error}),
                ))
            }
            "status" => {
                let p: Status = args(value)?;
                let s = self.snapshot.lock().await;
                if p.server
                    .as_ref()
                    .is_some_and(|id| !s.servers.contains_key(id))
                {
                    return Err(GatewayError::UnknownServer);
                }
                Ok(structured(
                    json!({"servers":s.servers.iter().filter(|(id,_)| p.server.as_ref().is_none_or(|wanted| wanted == *id)).map(|(id,u)| json!({"server":id,"state":u.state()})).collect::<Vec<_>>(),"reload_error":s.reload_error}),
                ))
            }
            "describe" => {
                let p: Describe = args(value)?;
                let count = limit(p.limit)?;
                let (u, _lease) = self.server(&p.server).await?;
                let _admitted = u.admitted.try_acquire().map_err(|_| GatewayError::Busy)?;
                let work = async {
                    let _active = u.active.acquire().await.map_err(|_| GatewayError::Busy)?;
                    let c = u.connection().await?;
                    let peer = c.as_ref().ok_or(GatewayError::Connect)?;
                    let mut cursor = None;
                    let mut seen = std::collections::BTreeSet::new();
                    let mut matches = Vec::new();
                    // Bound upstream pagination even when an untrusted server cycles cursors.
                    for _ in 0..64 {
                        let page = peer
                            .list_tools(
                                cursor.map(|c| {
                                    PaginatedRequestParams::default().with_cursor(Some(c))
                                }),
                            )
                            .await
                            .map_err(protocol_error)?;
                        for t in page.tools {
                            if p.tool.as_ref().is_some_and(|name| t.name == *name) {
                                return self
                                    .bounded(structured(json!({"server":p.server,"tool":t})), &u);
                            }
                            let q = p.query.as_deref().unwrap_or("").to_lowercase();
                            if p.tool.is_none()
                                && format!("{} {}", t.name, t.description.as_deref().unwrap_or(""))
                                    .to_lowercase()
                                    .contains(&q)
                            {
                                matches.push(json!({"name":t.name,"description":t.description}));
                                if matches.len() >= count {
                                    return self.bounded(
                                        structured(json!({"server":p.server,"matches":matches})),
                                        &u,
                                    );
                                }
                            }
                        }
                        match page.next_cursor {
                            Some(next) if seen.insert(next.clone()) => cursor = Some(next),
                            Some(_) => return Err(GatewayError::Protocol),
                            None => {
                                return if p.tool.is_some() {
                                    Err(GatewayError::NotFound)
                                } else {
                                    self.bounded(
                                        structured(json!({"server":p.server,"matches":matches})),
                                        &u,
                                    )
                                };
                            }
                        }
                    }
                    Err(GatewayError::TooLarge)
                };
                let result =
                    tokio::time::timeout(Duration::from_millis(u.config.call_timeout_ms), work)
                        .await
                        .map_err(|_| GatewayError::Timeout)?;
                if matches!(result, Err(GatewayError::Protocol)) {
                    u.invalidate();
                }
                result
            }
            "call" => {
                let p: Call = args(value)?;
                let (u, _lease) = self.server(&p.server).await?;
                if !u.config.permits(p.operation, &p.name) {
                    return Err(GatewayError::Denied);
                }
                if (p.operation == Operation::Resource && !p.arguments.is_empty())
                    || (p.operation == Operation::Prompt
                        && p.arguments.values().any(|v| !v.is_string()))
                {
                    return Err(GatewayError::Arguments);
                }
                let _admitted = u.admitted.try_acquire().map_err(|_| GatewayError::Busy)?;
                let work = async {
                    let _active = u.active.acquire().await.map_err(|_| GatewayError::Busy)?;
                    let c = u.connection().await?;
                    let peer = c.as_ref().ok_or(GatewayError::Connect)?;
                    let capabilities =
                        &peer.peer_info().ok_or(GatewayError::Protocol)?.capabilities;
                    // Single requests only: never drive MRTR rounds or replay mutations.
                    let result = match p.operation {
                        Operation::Tool => {
                            if capabilities.tools.is_none() {
                                return Err(GatewayError::Unsupported);
                            }
                            match peer
                                .call_tool_once(
                                    CallToolRequestParams::new(p.name).with_arguments(p.arguments),
                                )
                                .await
                                .map_err(protocol_error)?
                            {
                                CallToolResponse::Complete(result) => result,
                                _ => return Err(GatewayError::Unsupported),
                            }
                        }
                        Operation::Resource => {
                            if capabilities.resources.is_none() {
                                return Err(GatewayError::Unsupported);
                            }
                            match peer
                                .read_resource_once(ReadResourceRequestParams::new(p.name))
                                .await
                                .map_err(protocol_error)?
                            {
                                ReadResourceResponse::Complete(result) => {
                                    structured(json!({"operation":"resource","result":result}))
                                }
                                _ => return Err(GatewayError::Unsupported),
                            }
                        }
                        Operation::Prompt => {
                            if capabilities.prompts.is_none() {
                                return Err(GatewayError::Unsupported);
                            }
                            match peer
                                .get_prompt_once(
                                    GetPromptRequestParams::new(p.name).with_arguments(p.arguments),
                                )
                                .await
                                .map_err(protocol_error)?
                            {
                                GetPromptResponse::Complete(result) => {
                                    structured(json!({"operation":"prompt","result":result}))
                                }
                                _ => return Err(GatewayError::Unsupported),
                            }
                        }
                    };
                    self.bounded(result, &u)
                };
                let result =
                    tokio::time::timeout(Duration::from_millis(u.config.call_timeout_ms), work)
                        .await
                        .map_err(|_| GatewayError::Timeout)?;
                if matches!(result, Err(GatewayError::Protocol)) {
                    u.invalidate();
                }
                result
            }
            _ => Err(GatewayError::NotFound),
        }
    }
    async fn server(
        &self,
        id: &str,
    ) -> Result<(Arc<Upstream>, tokio::sync::OwnedRwLockReadGuard<()>), GatewayError> {
        let snapshot = self.snapshot.lock().await;
        let upstream = snapshot
            .servers
            .get(id)
            .cloned()
            .ok_or(GatewayError::UnknownServer)?;
        let lease = upstream.lifecycle.clone().read_owned().await;
        Ok((upstream, lease))
    }
    fn bounded(
        &self,
        result: CallToolResult,
        u: &Upstream,
    ) -> Result<CallToolResult, GatewayError> {
        if serde_json::to_vec(&result)
            .map_err(|_| GatewayError::Protocol)?
            .len()
            > u.config.result_limit
        {
            Err(GatewayError::TooLarge)
        } else {
            Ok(result)
        }
    }
}

pub fn tools() -> Vec<Tool> {
    let schemas = [
        (
            "search",
            "Search offline MCP server metadata without starting servers.",
            json!({"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":20}}),
            vec!["query"],
        ),
        (
            "describe",
            "Connect a selected server automatically. Return one named tool schema or bounded tool metadata.",
            json!({"server":{"type":"string"},"tool":{"type":"string"},"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":20}}),
            vec!["server"],
        ),
        (
            "call",
            "Execute one explicitly permitted target. Gateway policy and host approvals apply. Never retry ambiguous failures automatically.",
            json!({"server":{"type":"string"},"operation":{"type":"string","enum":["tool","resource","prompt"]},"name":{"type":"string"},"arguments":{"type":"object"}}),
            vec!["server", "operation", "name", "arguments"],
        ),
        (
            "status",
            "Inspect sanitized connection and reload status without starting servers.",
            json!({"server":{"type":"string"}}),
            vec![],
        ),
    ];
    schemas.into_iter().map(|(name,description,properties,required)| {
        let schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
        Tool::new(name, description, schema.as_object().cloned().unwrap_or_default())
    }).collect()
}

impl ServerHandler for Gateway {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = self
            .execute(
                &request.name,
                Value::Object(request.arguments.unwrap_or_default()),
                context.ct,
            )
            .await;
        Ok(match result {
            Ok(result) => result,
            Err(GatewayError::Mcp(error)) => return Err(error),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        }
        .into())
    }
}
