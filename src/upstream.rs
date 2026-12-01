use crate::config::{Server, Transport};
use rmcp::{
    RoleClient, ServiceExt, model::ClientConfig, service::RunningService,
    transport::TokioChildProcess,
};
use std::{process::Stdio, sync::Arc, time::Duration};
use thiserror::Error;
use tokio::sync::{RwLock, RwLockReadGuard, Semaphore};

pub type Connection = RunningService<RoleClient, ClientConfig>;

#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("unknown server")]
    UnknownServer,
    #[error("target denied; exact allow policy required (approval_required is unsupported)")]
    Denied,
    #[error("server queue is full")]
    Busy,
    #[error("missing environment reference")]
    MissingSecret,
    #[error("upstream connection failed; check command and authentication locally")]
    Connect,
    #[error("operation timed out; outcome may be unknown; no retry was attempted")]
    Timeout,
    #[error("operation cancelled; outcome may be unknown; no retry was attempted")]
    Cancelled,
    #[error(
        "upstream protocol or transport failure; outcome may be unknown; no retry was attempted"
    )]
    Protocol,
    #[error("serialized result exceeds configured limit")]
    TooLarge,
    #[error("invalid arguments")]
    Arguments,
    #[error("requested target was not found")]
    NotFound,
    #[error("unsupported upstream feature or response")]
    Unsupported,
    #[error("upstream returned an MCP protocol error")]
    Mcp(rmcp::ErrorData),
}

pub(crate) fn protocol_error(error: rmcp::ServiceError) -> GatewayError {
    match error {
        rmcp::ServiceError::McpError(error) => GatewayError::Mcp(error),
        _ => GatewayError::Protocol,
    }
}

pub struct Upstream {
    id: String,
    pub config: Server,
    pub active: Semaphore,
    pub admitted: Semaphore,
    pub lifecycle: Arc<RwLock<()>>,
    connection: RwLock<Option<Connection>>,
    failed: std::sync::atomic::AtomicBool,
}

impl Upstream {
    pub fn invalidate(&self) {
        self.failed
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn new(id: String, config: Server) -> Arc<Self> {
        Arc::new(Self {
            id,
            active: Semaphore::new(config.concurrency),
            admitted: Semaphore::new(config.concurrency + config.queue),
            config,
            lifecycle: Arc::new(RwLock::new(())),
            connection: RwLock::new(None),
            failed: false.into(),
        })
    }
    pub fn state(&self) -> &'static str {
        if self.failed.load(std::sync::atomic::Ordering::Relaxed) {
            return "failed";
        }
        match self.connection.try_read() {
            Ok(c) if c.as_ref().is_some_and(|c| !c.is_closed()) => "ready",
            Ok(_) if self.failed.load(std::sync::atomic::Ordering::Relaxed) => "failed",
            Ok(_) => "disconnected",
            Err(_) => "connecting_or_closing",
        }
    }
    pub async fn connection(
        &self,
    ) -> Result<RwLockReadGuard<'_, Option<Connection>>, GatewayError> {
        let read = self.connection.read().await;
        if read.as_ref().is_some_and(|c| !c.is_closed())
            && !self.failed.load(std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(read);
        }
        drop(read);
        let mut write = self.connection.write().await;
        if write.as_ref().is_none_or(|c| c.is_closed())
            || self.failed.load(std::sync::atomic::Ordering::Relaxed)
        {
            if let Some(mut old) = write.take() {
                let _ = old.close_with_timeout(Duration::from_secs(8)).await;
            }
            let result = tokio::time::timeout(
                Duration::from_millis(self.config.connect_timeout_ms),
                self.connect(),
            )
            .await;
            let connection = match result {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => {
                    self.failed
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    return Err(e);
                }
                Err(_) => {
                    self.failed
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    return Err(GatewayError::Timeout);
                }
            };
            *write = Some(connection);
            self.failed
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(tokio::sync::RwLockWriteGuard::downgrade(write))
    }
    async fn connect(&self) -> Result<Connection, GatewayError> {
        if self.config.transport == Transport::StreamableHttp {
            use rmcp::transport::streamable_http_client::{
                StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
            };
            let url = self.config.url.as_ref().ok_or(GatewayError::Connect)?;
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_millis(self.config.connect_timeout_ms))
                .build()
                .map_err(|_| GatewayError::Connect)?;
            let mut config = StreamableHttpClientTransportConfig::with_uri(url.clone());
            // Session recovery can replay POSTs. Mutations must remain one-shot.
            config.reinit_on_expired_session = false;
            config.channel_buffer_capacity = self.config.concurrency + self.config.queue;
            config.max_concurrent_requests = self.config.concurrency;
            config.max_json_response_size = self.config.result_limit;
            config.max_sse_event_size = self.config.result_limit;
            config.max_error_response_size = 0;
            for (name, reference) in &self.config.headers {
                let value = std::env::var(reference).map_err(|_| GatewayError::MissingSecret)?;
                let mut value = reqwest::header::HeaderValue::from_str(&value)
                    .map_err(|_| GatewayError::MissingSecret)?;
                value.set_sensitive(true);
                config.custom_headers.insert(
                    reqwest::header::HeaderName::from_bytes(name.as_bytes())
                        .map_err(|_| GatewayError::Connect)?,
                    value,
                );
            }
            if self.config.oauth.is_some() {
                let mut manager = crate::auth::manager(&self.id, &self.config)
                    .await
                    .map_err(|_| GatewayError::Connect)?;
                if !manager
                    .initialize_from_store()
                    .await
                    .map_err(|_| GatewayError::Connect)?
                {
                    return Err(GatewayError::MissingSecret);
                }
                let store = crate::auth::Store::for_server(&self.id, &self.config)
                    .map_err(|_| GatewayError::Connect)?;
                let client = crate::auth::OAuthClient::new(client, manager, store);
                return ClientConfig::default()
                    .serve(StreamableHttpClientTransport::with_client(client, config))
                    .await
                    .map_err(|_| GatewayError::Connect);
            }
            return ClientConfig::default()
                .serve(StreamableHttpClientTransport::with_client(client, config))
                .await
                .map_err(|_| GatewayError::Connect);
        }
        let path = self.config.command.as_ref().ok_or(GatewayError::Connect)?;
        let mut command = tokio::process::Command::new(path);
        // Credentials are opt-in. Do not inherit the gateway's environment wholesale.
        command
            .env_clear()
            .args(&self.config.args)
            .kill_on_drop(true);
        for key in ["PATH", "HOME", "LANG", "TMPDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Some(cwd) = &self.config.cwd {
            command.current_dir(cwd);
        }
        for (key, reference) in &self.config.env {
            command.env(
                key,
                std::env::var_os(reference).ok_or(GatewayError::MissingSecret)?,
            );
        }
        // Upstream stderr is untrusted and may contain credentials.
        let (transport, _) = TokioChildProcess::builder(command)
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| GatewayError::Connect)?;
        ClientConfig::default()
            .serve(transport)
            .await
            .map_err(|_| GatewayError::Connect)
    }
    pub async fn close(&self) {
        let mut write = self.connection.write().await;
        if let Some(mut connection) = write.take() {
            let _ = connection.close_with_timeout(Duration::from_secs(8)).await;
        }
    }
}
