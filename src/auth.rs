use crate::config::Server;
use futures::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::{
        auth::{
            AuthError, AuthorizationManager, AuthorizationRequest, CredentialRefreshGuard,
            CredentialStore, OAuthState, StoredCredentials,
        },
        streamable_http_client::{
            StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
            StreamableHttpResponseLimits,
        },
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};

fn storage_error() -> AuthError {
    AuthError::CredentialStoreError("gateway credential storage failed".into())
}

#[derive(Clone)]
pub struct Store {
    directory: PathBuf,
    key: String,
}
impl Store {
    pub fn for_server(id: &str, server: &Server) -> Result<Self, AuthError> {
        let root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .ok_or_else(storage_error)?;
        let oauth = server
            .oauth
            .as_ref()
            .ok_or(AuthError::AuthorizationRequired)?;
        let identity = format!("{id}\0{}\0{:?}", server.url.as_deref().unwrap_or(""), oauth);
        Ok(Self {
            directory: root.join("mcp-gateway/auth"),
            key: Sha256::digest(identity.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        })
    }
    fn prepare(&self) -> Result<(), AuthError> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .map_err(|_| storage_error())?;
        let meta = std::fs::symlink_metadata(&self.directory).map_err(|_| storage_error())?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err(storage_error());
        }
        Ok(())
    }
    fn path(&self) -> PathBuf {
        self.directory.join(format!("{}.json", self.key))
    }
}
#[async_trait::async_trait]
impl CredentialStore for Store {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        self.prepare()?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.path());
        let file = match file {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(storage_error()),
        };
        let meta = file.metadata().map_err(|_| storage_error())?;
        if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > 64 * 1024 {
            return Err(storage_error());
        }
        serde_json::from_reader(file)
            .map(Some)
            .map_err(|_| storage_error())
    }
    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        self.prepare()?;
        let mut file =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|_| storage_error())?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| storage_error())?;
        serde_json::to_writer(file.as_file_mut(), &credentials).map_err(|_| storage_error())?;
        file.as_file().sync_all().map_err(|_| storage_error())?;
        file.persist(self.path()).map_err(|_| storage_error())?;
        File::open(&self.directory)
            .and_then(|f| f.sync_all())
            .map_err(|_| storage_error())
    }
    async fn clear(&self) -> Result<(), AuthError> {
        self.prepare()?;
        match std::fs::remove_file(self.path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(storage_error()),
        }
    }
    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        self.prepare()?;
        let path = self.directory.join(format!("{}.lock", self.key));
        let file = tokio::task::spawn_blocking(move || {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)?;
            file.lock()?;
            Ok::<_, std::io::Error>(file)
        })
        .await
        .map_err(|_| storage_error())?
        .map_err(|_| storage_error())?;
        Ok(Some(CredentialRefreshGuard::new(file)))
    }
}

pub async fn manager(id: &str, server: &Server) -> Result<AuthorizationManager, AuthError> {
    let url = server
        .url
        .as_deref()
        .ok_or(AuthError::AuthorizationRequired)?;
    let mut manager = AuthorizationManager::new(url).await?;
    manager.set_credential_store(Store::for_server(id, server)?);
    Ok(manager)
}

/// Receives a single loopback redirect; PKCE/state/issuer validation belongs to the SDK.
pub async fn login(id: &str, server: &Server) -> anyhow::Result<()> {
    let oauth = server
        .oauth
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("server has no OAuth configuration"))?;
    let store =
        Store::for_server(id, server).map_err(|_| anyhow::anyhow!("OAuth storage unavailable"))?;
    let _guard = store
        .acquire_refresh_guard()
        .await
        .map_err(|_| anyhow::anyhow!("OAuth storage unavailable"))?;
    let listener =
        tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, oauth.redirect_port)).await?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );
    let mut state = OAuthState::Unauthorized(
        manager(id, server)
            .await
            .map_err(|_| anyhow::anyhow!("OAuth initialization failed"))?,
    );
    let mut request = AuthorizationRequest::new(redirect.clone()).with_scopes(oauth.scopes.clone());
    if let Some(client_id) = &oauth.client_id {
        request = request.with_preregistered_client(client_id.clone());
    }
    state
        .start_authorization(request)
        .await
        .map_err(|_| anyhow::anyhow!("OAuth discovery/registration failed"))?;
    eprintln!(
        "Open this URL to authorize the gateway:\n{}",
        state
            .get_authorization_url()
            .await
            .map_err(|_| anyhow::anyhow!("OAuth URL unavailable"))?
    );
    let callback = async {
        loop {
            let (mut stream, _) = listener.accept().await?;
            let mut data = Vec::new();
            let target = loop {
                let mut buf = [0; 1024];
                let n = stream.read(&mut buf).await?;
                if n == 0 {
                    anyhow::bail!("OAuth callback closed");
                }
                data.extend_from_slice(&buf[..n]);
                if data.len() > 8192 {
                    anyhow::bail!("OAuth callback too large");
                }
                if data.windows(4).any(|w| w == b"\r\n\r\n") {
                    let line = std::str::from_utf8(&data)?
                        .lines()
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("invalid callback"))?;
                    let mut parts = line.split_whitespace();
                    if parts.next() != Some("GET") {
                        anyhow::bail!("invalid callback method");
                    }
                    break parts
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("invalid callback target"))?
                        .to_owned();
                }
            };
            if !target.starts_with("/callback?") {
                stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                continue;
            }
            let url = format!("{}{target}", redirect.trim_end_matches("/callback"));
            let result = state.handle_callback_url(&url).await;
            let body = "Return to the gateway terminal now.\n";
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await?;
            result.map_err(|_| {
                anyhow::anyhow!("OAuth callback rejected; credentials were not authorized")
            })?;
            return Ok::<_, anyhow::Error>(());
        }
    };
    tokio::time::timeout(Duration::from_secs(300), callback)
        .await
        .map_err(|_| anyhow::anyhow!("OAuth login timed out"))??;
    eprintln!("Gateway login complete.");
    Ok(())
}

/// Refresh before sending, never replay a POST after a provider rejects it.
#[derive(Clone)]
pub struct OAuthClient {
    client: reqwest::Client,
    manager: Arc<Mutex<AuthorizationManager>>,
    store: Store,
}
impl OAuthClient {
    pub fn new(client: reqwest::Client, manager: AuthorizationManager, store: Store) -> Self {
        Self {
            client,
            manager: Arc::new(Mutex::new(manager)),
            store,
        }
    }
    async fn token(&self) -> Result<Option<String>, StreamableHttpError<reqwest::Error>> {
        if self.store.load().await?.is_none() {
            return Err(AuthError::AuthorizationRequired.into());
        }
        Ok(Some(self.manager.lock().await.get_access_token().await?))
    }
}
impl StreamableHttpClient for OAuthClient {
    type Error = reqwest::Error;
    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _auth: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.client
            .post_message(uri, message, session, self.token().await?, headers)
            .await
    }
    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _auth: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.client
            .post_message_with_response_limits(
                uri,
                message,
                session,
                self.token().await?,
                headers,
                limits,
            )
            .await
    }
    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _auth: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        self.client
            .delete_session(uri, session, self.token().await?, headers)
            .await
    }
    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _auth: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<
        BoxStream<'static, Result<sse_stream::Sse, sse_stream::Error>>,
        StreamableHttpError<Self::Error>,
    > {
        self.client
            .get_stream(uri, session, last, self.token().await?, headers)
            .await
    }
    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _auth: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        max: usize,
    ) -> Result<
        BoxStream<'static, Result<sse_stream::Sse, sse_stream::Error>>,
        StreamableHttpError<Self::Error>,
    > {
        self.client
            .get_stream_with_max_sse_event_size(
                uri,
                session,
                last,
                self.token().await?,
                headers,
                max,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn credentials_are_private_atomic_and_reject_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            directory: dir.path().join("auth"),
            key: "fixture".into(),
        };
        assert!(store.load().await.unwrap().is_none());
        store
            .save(StoredCredentials::new("fixture".into(), None, vec![], None))
            .await
            .unwrap();
        assert_eq!(store.load().await.unwrap().unwrap().client_id, "fixture");
        assert_eq!(
            std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        store.clear().await.unwrap();
        std::os::unix::fs::symlink(dir.path().join("other"), store.path()).unwrap();
        assert!(store.load().await.is_err());
    }

    #[tokio::test]
    async fn oauth_pkce_state_refresh_and_no_post_replay() -> anyhow::Result<()> {
        use axum::{
            Json, Router,
            http::StatusCode,
            routing::{get, post},
        };
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let resource = format!("{origin}/mcp");
        let token_calls = Arc::new(AtomicUsize::new(0));
        let post_calls = Arc::new(AtomicUsize::new(0));
        let app=Router::new()
            .route("/.well-known/oauth-protected-resource/mcp",get({let origin=origin.clone();let resource=resource.clone();move || {let origin=origin.clone();let resource=resource.clone();async move {Json(json!({"resource":resource,"authorization_servers":[origin],"scopes_supported":["read"]}))}}}))
            .route("/.well-known/oauth-authorization-server",get({let origin=origin.clone();move || {let origin=origin.clone();async move {Json(json!({"issuer":origin,"authorization_endpoint":format!("{origin}/authorize"),"token_endpoint":format!("{origin}/token"),"response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],"token_endpoint_auth_methods_supported":["none"],"code_challenge_methods_supported":["S256"],"scopes_supported":["read"]}))}}}))
            .route("/token",post({let calls=token_calls.clone();move || {let calls=calls.clone();async move {calls.fetch_add(1,Ordering::SeqCst);Json(json!({"access_token":"fixture-access","refresh_token":"fixture-refresh","token_type":"Bearer","expires_in":3600,"scope":"read"}))}}}))
            .route("/mcp",post({let calls=post_calls.clone();move || {let calls=calls.clone();async move {calls.fetch_add(1,Ordering::SeqCst);(StatusCode::UNAUTHORIZED,[("www-authenticate","Bearer error=\"invalid_token\"")])}}}));
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let dir = tempfile::tempdir()?;
        let store = Store {
            directory: dir.path().join("auth"),
            key: "oauth-fixture".into(),
        };
        let result=async {
            let mut manager=AuthorizationManager::new(resource.clone()).await?;
            manager.set_credential_store(store.clone());
            let mut state=OAuthState::Unauthorized(manager);
            state.start_authorization(AuthorizationRequest::new("http://127.0.0.1:43210/callback").with_preregistered_client("fixture-client").with_scopes(["read"])).await?;
            let authorize=reqwest::Url::parse(&state.get_authorization_url().await?)?;
            let params:HashMap<_,_>=authorize.query_pairs().into_owned().collect();
            assert_eq!(params["code_challenge_method"],"S256");
            assert!(params.contains_key("code_challenge"));
            let mut callback=reqwest::Url::parse("http://127.0.0.1:43210/callback")?;
            callback.query_pairs_mut().append_pair("code","fixture-code").append_pair("state",&params["state"]).append_pair("iss",&origin);
            state.handle_callback_url(callback.as_str()).await?;
            assert_eq!(token_calls.load(Ordering::SeqCst),1);
            let stored=store.load().await?.expect("stored credentials");
            let mut expired=serde_json::to_value(stored)?;
            expired["token_received_at"]=json!(0);
            expired["token_response"]["expires_in"]=json!(1);
            store.save(serde_json::from_value(expired)?).await?;
            let mut manager=AuthorizationManager::new(resource.clone()).await?;
            manager.set_credential_store(store.clone());
            assert!(manager.initialize_from_store().await?);
            assert_eq!(manager.get_access_token().await?,"fixture-access");
            assert_eq!(token_calls.load(Ordering::SeqCst),2);
            let http=reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never()).build()?;
            let client=OAuthClient::new(http,manager,store.clone());
            let message:ClientJsonRpcMessage=serde_json::from_value(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"mutate","arguments":{}}}))?;
            assert!(client.post_message(resource.clone().into(),message,None,None,HashMap::new()).await.is_err());
            assert_eq!(post_calls.load(Ordering::SeqCst),1);
            assert_eq!(token_calls.load(Ordering::SeqCst),2);
            store.clear().await?;
            assert!(store.load().await?.is_none());
            Ok::<_,anyhow::Error>(())
        }.await;
        task.abort();
        let _ = task.await;
        result
    }
}
