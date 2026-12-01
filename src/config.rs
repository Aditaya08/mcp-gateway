use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("configuration cannot be read")]
    Read,
    #[error("invalid configuration syntax or fields")]
    Parse,
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
}

#[derive(Clone, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub servers: BTreeMap<String, Server>,
}

#[derive(Clone, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub transport: Transport,
    #[serde(default)]
    pub args: Vec<String>,
    pub command: Option<PathBuf>,
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub oauth: Option<OAuth>,
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub policies: Vec<Policy>,
    #[serde(default = "connect_timeout")]
    pub connect_timeout_ms: u64,
    #[serde(default = "call_timeout")]
    pub call_timeout_ms: u64,
    #[serde(default = "concurrency")]
    pub concurrency: usize,
    #[serde(default = "queue")]
    pub queue: usize,
    #[serde(default = "result_limit")]
    pub result_limit: usize,
}
fn connect_timeout() -> u64 {
    30_000
}
fn call_timeout() -> u64 {
    60_000
}
fn concurrency() -> usize {
    8
}
fn queue() -> usize {
    32
}
fn result_limit() -> usize {
    4 * 1024 * 1024
}

#[derive(Clone, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct OAuth {
    pub client_id: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub redirect_port: u16,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Stdio,
    StreamableHttp,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Tool,
    Resource,
    Prompt,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Allow,
    Deny,
    ApprovalRequired,
}

#[derive(Clone, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub operation: Operation,
    pub name: String,
    pub permission: Permission,
}

impl Server {
    pub fn permits(&self, operation: Operation, name: &str) -> bool {
        self.policies.iter().any(|p| {
            p.operation == operation && p.name == name && p.permission == Permission::Allow
        })
    }
}

impl Config {
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|_| ConfigError::Read)?;
        let mut text = String::new();
        file.take(1024 * 1024 + 1)
            .read_to_string(&mut text)
            .map_err(|_| ConfigError::Read)?;
        if text.len() > 1024 * 1024 {
            return Err(ConfigError::Invalid("configuration exceeds 1 MiB"));
        }
        Self::parse(&text)
    }
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(text).map_err(|_| ConfigError::Parse)?;
        config.validate()?;
        Ok(config)
    }
    fn validate(&self) -> Result<(), ConfigError> {
        if self.version != 1 {
            return Err(ConfigError::Invalid("unsupported version"));
        }
        if self.servers.len() > 256 {
            return Err(ConfigError::Invalid("too many servers"));
        }
        for (id, s) in &self.servers {
            if s.description.len() > 4096
                || s.keywords.len() > 32
                || s.keywords.iter().any(|k| k.len() > 128)
            {
                return Err(ConfigError::Invalid("server metadata exceeds limits"));
            }
            if id.is_empty()
                || id.len() > 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err(ConfigError::Invalid(
                    "server ID must contain 1-64 ASCII letters, digits, underscores or hyphens",
                ));
            }
            if s.transport == Transport::Stdio {
                let command = s
                    .command
                    .as_ref()
                    .ok_or(ConfigError::Invalid("stdio needs a command"))?;
                if !command.is_absolute() {
                    return Err(ConfigError::Invalid("command must be absolute"));
                }
                let resolved = std::fs::canonicalize(command).unwrap_or_else(|_| command.clone());
                if command.file_name().is_some_and(|n| n == "mcp-gateway")
                    || resolved.file_name().is_some_and(|n| n == "mcp-gateway")
                    || std::env::current_exe().ok().as_ref() == Some(&resolved)
                {
                    return Err(ConfigError::Invalid("gateway cannot be its own upstream"));
                }
                if s.url.is_some() || !s.headers.is_empty() || s.oauth.is_some() {
                    return Err(ConfigError::Invalid("HTTP fields on stdio server"));
                }
            } else {
                let url = reqwest::Url::parse(
                    s.url
                        .as_deref()
                        .ok_or(ConfigError::Invalid("HTTP needs URL"))?,
                )
                .map_err(|_| ConfigError::Invalid("invalid HTTP URL"))?;
                let loopback = url.host_str().is_some_and(|h| {
                    h == "localhost" || h.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
                });
                if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(ConfigError::Invalid(
                        "HTTP URL requires HTTPS (or loopback HTTP), no credentials, query or fragment",
                    ));
                }
                if s.command.is_some() || !s.args.is_empty() || s.cwd.is_some() || !s.env.is_empty()
                {
                    return Err(ConfigError::Invalid("stdio fields on HTTP server"));
                }
                for (name, reference) in &s.headers {
                    if s.oauth.is_some() && name.eq_ignore_ascii_case("authorization") {
                        return Err(ConfigError::Invalid(
                            "OAuth cannot be combined with authorization header",
                        ));
                    }
                    if reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err()
                        || !env_name(reference)
                        || [
                            "host",
                            "content-type",
                            "accept",
                            "mcp-session-id",
                            "mcp-protocol-version",
                            "last-event-id",
                            "connection",
                            "content-length",
                            "transfer-encoding",
                        ]
                        .contains(&name.to_ascii_lowercase().as_str())
                    {
                        return Err(ConfigError::Invalid(
                            "invalid or protocol-reserved HTTP header reference",
                        ));
                    }
                }
            }
            if s.cwd.as_ref().is_some_and(|p| !p.is_absolute()) {
                return Err(ConfigError::Invalid("cwd must be absolute"));
            }
            if !(1..=64).contains(&s.concurrency)
                || s.queue > 256
                || s.connect_timeout_ms == 0
                || s.call_timeout_ms == 0
                || s.result_limit == 0
                || s.result_limit > 16 * 1024 * 1024
            {
                return Err(ConfigError::Invalid("invalid limits"));
            }
            for (key, reference) in &s.env {
                if !env_name(key) || !env_name(reference) {
                    return Err(ConfigError::Invalid(
                        "env values must name environment variables",
                    ));
                }
            }
            for (i, p) in s.policies.iter().enumerate() {
                if p.name.is_empty() || p.name.contains('*') {
                    return Err(ConfigError::Invalid(
                        "policies require exact nonempty target identities",
                    ));
                }
                if s.policies[..i]
                    .iter()
                    .any(|old| old.operation == p.operation && old.name == p.name)
                {
                    return Err(ConfigError::Invalid("duplicate policy"));
                }
            }
        }
        Ok(())
    }
}
fn env_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

pub fn default_path() -> Result<PathBuf, ConfigError> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or(ConfigError::Invalid("HOME or XDG_CONFIG_HOME is required"))?;
    Ok(base.join("mcp-gateway/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    const VALID: &str = "version = 1\n[servers.a]\ndescription = 'fixture'\ntransport = 'stdio'\ncommand = '/bin/false'\n";
    #[test]
    fn strict_config_and_default_deny() {
        let c = Config::parse(VALID).unwrap();
        assert!(!c.servers["a"].permits(Operation::Tool, "write"));
        for suffix in [
            "unknown = true",
            "concurrency = 0",
            "env = {TOKEN = 'literal secret!'}",
            "policies = [{operation='tool', name='*', permission='allow'}]",
        ] {
            assert!(Config::parse(&format!("{VALID}{suffix}")).is_err());
        }
        assert!(Config::parse(&VALID.replace("stdio", "sse")).is_err());
        assert!(Config::parse(&VALID.replace("/bin/false", "/tmp/mcp-gateway")).is_err());
    }
    #[test]
    fn approval_required_is_not_allow() {
        let c = Config::parse(&format!(
            "{VALID}policies = [{{operation='tool',name='write',permission='approval_required'}}]"
        ))
        .unwrap();
        assert!(!c.servers["a"].permits(Operation::Tool, "write"));
    }
}
