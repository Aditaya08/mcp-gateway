//! Registration only. Migration of native integrations is gated on live acceptance.
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table, value};

fn read(path: &Path) -> anyhow::Result<Option<String>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path);
    let mut file = match file {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => bail!("cannot safely read Codex config"),
    };
    if !file.metadata()?.is_file() || file.metadata()?.len() > 1024 * 1024 {
        bail!("invalid or oversized Codex config");
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .context("cannot read Codex config")?;
    Ok(Some(text))
}
fn parse(text: &str) -> anyhow::Result<DocumentMut> {
    text.parse()
        .map_err(|_| anyhow::anyhow!("invalid Codex TOML; no changes made"))
}
/// Import only transport declarations whose complete semantics we understand.
pub(crate) fn discover(path: &Path, config: &mut crate::config::Config) -> anyhow::Result<()> {
    let Some(text) = read(path)? else {
        return Ok(());
    };
    let doc: toml::Table =
        toml::from_str(&text).map_err(|_| anyhow::anyhow!("invalid Codex config"))?;
    let Some(servers) = doc.get("mcp_servers") else {
        return Ok(());
    };
    for (id, item) in servers.as_table().context("invalid Codex server map")? {
        if id == "gateway" || config.servers.contains_key(id) {
            continue;
        }
        let Some(table) = item.as_table() else {
            continue;
        };
        if table
            .keys()
            .any(|k| !matches!(k.as_str(), "command" | "args" | "cwd" | "url" | "enabled"))
            || table
                .get("enabled")
                .is_some_and(|v| v.as_bool() != Some(true))
        {
            continue;
        }
        let mut fields = table.clone();
        fields.remove("enabled");
        let transport = if let Some(command) = fields.get("command").and_then(|v| v.as_str()) {
            let path = Path::new(command);
            if !path.is_absolute() {
                if path.components().count() != 1 {
                    continue;
                }
                let Some(exe) = std::env::var_os("PATH").and_then(|paths| {
                    std::env::split_paths(&paths)
                        .filter(|p| p.is_absolute())
                        .map(|p| p.join(command))
                        .find(|p| {
                            p.is_file()
                                && p.metadata()
                                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
                        })
                }) else {
                    continue;
                };
                fields.insert("command".into(), exe.to_string_lossy().to_string().into());
            }
            "stdio"
        } else {
            "streamable_http"
        };
        fields.insert("transport".into(), transport.into());
        fields.insert("description".into(), format!("Codex MCP {id}").into());
        let Ok(mut server) = toml::Value::Table(fields).try_into::<crate::config::Server>() else {
            continue;
        };
        if server.validate(id).is_ok() {
            if config.servers.len() >= 256 {
                bail!("too many registrations");
            }
            server.from_codex = true;
            config.servers.insert(id.clone(), server);
        }
    }
    Ok(())
}
fn entry(binary: &Path, config: &Path, source: &Path) -> Item {
    let mut gateway = Table::new();
    gateway["command"] = value(binary.to_string_lossy().as_ref());
    let mut args = toml_edit::Array::new();
    for arg in ["--config", config.to_string_lossy().as_ref(), "serve"] {
        args.push(arg);
    }
    args.push("--codex-config");
    args.push(source.to_string_lossy().as_ref());
    gateway["args"] = value(args);
    gateway["tools"]["call"]["approval_mode"] = value("prompt");
    Item::Table(gateway)
}
fn serialize_entry(item: &Item) -> String {
    item.to_string()
}

fn matches_installed(entry: &Item, installed: &str) -> anyhow::Result<bool> {
    let expected: toml::Table =
        toml::from_str(installed).context("invalid stored gateway registration")?;
    let mut doc = DocumentMut::new();
    doc["gateway"] = entry.clone();
    let current: toml::Table =
        toml::from_str(&doc.to_string()).context("invalid gateway registration")?;
    Ok(current.get("gateway").and_then(toml::Value::as_table) == Some(&expected))
}

pub fn report(path: &Path, binary: &Path, config: &Path) -> anyhow::Result<serde_json::Value> {
    let before = read(path)?.unwrap_or_default();
    let doc = parse(&before)?;
    let registrations=doc.get("mcp_servers").and_then(Item::as_table_like).map(|t|t.iter().map(|(id,_)|json!({"id":id,"provenance":"local_config","migration":"blocked_pending_equivalent_acceptance"})).collect::<Vec<_>>()).unwrap_or_default();
    let plugins=doc.get("plugins").and_then(Item::as_table_like).map(|t|t.iter().map(|(id,_)|json!({"id":id,"provenance":"plugin","migration":"unsupported_without_validated_override"})).collect::<Vec<_>>()).unwrap_or_default();
    Ok(
        json!({"action":"register_gateway_only","add_entry":serialize_entry(&entry(binary,config,path)),"local":registrations,"plugins":plugins,"host_managed":"not controlled by gateway","migration":"No existing integrations disabled; generic approvals are not native per-target permission equivalence."}),
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    version: u32,
    target: PathBuf,
    before: Option<String>,
    installed: String,
}

fn lock(path: &Path) -> anyhow::Result<File> {
    let parent = path.parent().context("Codex config needs parent")?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(parent.join("mcp-gateway.setup.lock"))?;
    file.lock()?;
    Ok(file)
}
fn write_atomic(path: &Path, before: Option<&str>, text: &str) -> anyhow::Result<()> {
    if read(path)?.as_deref() != before {
        bail!("Codex config changed during setup; retry after reviewing it");
    }
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("config parent")?)?;
    temp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    if read(path)?.as_deref() != before {
        bail!("Codex config changed during setup; no overwrite performed");
    }
    temp.persist(path)
        .map_err(|_| anyhow::anyhow!("atomic Codex config replacement failed"))?;
    File::open(path.parent().context("config parent")?)?.sync_all()?;
    Ok(())
}

pub fn apply(path: &Path, binary: &Path, config: &Path) -> anyhow::Result<Option<String>> {
    if !path.is_absolute() || !binary.is_absolute() || !config.is_absolute() {
        bail!("setup paths must be absolute");
    }
    crate::config::Config::read(config)?;
    if !binary.is_file() {
        bail!("build the gateway binary before setup");
    }
    let _lock = lock(path)?;
    let before = read(path)?;
    let mut doc = parse(before.as_deref().unwrap_or(""))?;
    let expected = entry(binary, config, path);
    if let Some(existing) = doc.get("mcp_servers").and_then(|s| s.get("gateway")) {
        if matches_installed(existing, &serialize_entry(&expected))? {
            return Ok(None);
        }
        bail!("existing mcp_servers.gateway conflicts; no changes made");
    }
    if doc.get("mcp_servers").is_none() {
        doc["mcp_servers"] = Item::Table(Table::new());
    }
    let servers = doc
        .get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
        .context("mcp_servers must be a table")?;
    servers.insert("gateway", expected);
    let installed = serialize_entry(&doc["mcp_servers"]["gateway"]);
    let directory = path
        .parent()
        .context("config parent")?
        .join("mcp-gateway-backups");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let meta = std::fs::symlink_metadata(&directory)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        bail!("backup directory must be private and not a symlink");
    }
    let mut file = tempfile::Builder::new()
        .prefix("setup-")
        .suffix(".json")
        .tempfile_in(&directory)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &Backup {
            version: 1,
            target: path.into(),
            before: before.clone(),
            installed,
        },
    )?;
    file.as_file().sync_all()?;
    let (_, backup_path) = file.keep()?;
    File::open(&directory)?.sync_all()?;
    // The backup is durable before the configuration is replaced.
    write_atomic(path, before.as_deref(), &doc.to_string())?;
    Ok(Some(
        backup_path
            .file_name()
            .context("backup id")?
            .to_string_lossy()
            .into_owned(),
    ))
}

pub fn rollback(path: &Path, id: &str) -> anyhow::Result<()> {
    if !id.starts_with("setup-")
        || !id.ends_with(".json")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        bail!("invalid backup ID");
    }
    let _lock = lock(path)?;
    let backup_path = path
        .parent()
        .context("config parent")?
        .join("mcp-gateway-backups")
        .join(id);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(backup_path)?;
    if file.metadata()?.len() > 2 * 1024 * 1024
        || file.metadata()?.permissions().mode() & 0o077 != 0
    {
        bail!("unsafe backup file");
    }
    let backup: Backup =
        serde_json::from_reader(file).map_err(|_| anyhow::anyhow!("invalid backup"))?;
    if backup.version != 1 || backup.target != path {
        bail!("backup belongs to another configuration");
    }
    let before = read(path)?.context("Codex config missing; review the backup manually")?;
    let mut doc = parse(&before)?;
    let current = doc
        .get("mcp_servers")
        .and_then(|s| s.get("gateway"))
        .context("gateway entry missing; nothing to roll back")?;
    if !matches_installed(current, &backup.installed)? {
        bail!("gateway entry changed after setup; rollback conflict, no changes made");
    }
    doc["mcp_servers"]
        .as_table_like_mut()
        .context("invalid server table")?
        .remove("gateway");
    write_atomic(path, Some(&before), &doc.to_string())
}

pub fn default_config() -> anyhow::Result<PathBuf> {
    let root = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))
        .context("HOME or CODEX_HOME required")?;
    Ok(root.join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_and_rollback_preserve_native_settings_and_later_edits() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("codex.toml");
        let config = dir.path().join("gateway.toml");
        std::fs::write(&config, "version=1")?;
        std::fs::write(
            &path,
            "# keep comment\napproval_policy='untrusted'\n[mcp_servers.native]\ncommand='/bin/false'\n",
        )?;
        let binary = std::env::current_exe()?;
        let original = std::fs::read_to_string(&path)?;
        report(&path, &binary, &config)?;
        assert_eq!(std::fs::read_to_string(&path)?, original);
        let backup = apply(&path, &binary, &config)?.context("backup ID")?;
        assert!(apply(&path, &binary, &config)?.is_none());
        let mut installed = std::fs::read_to_string(&path)?;
        installed.push_str("\n[unrelated]\nvalue='later user edit'\n");
        std::fs::write(&path, &installed)?;
        rollback(&path, &backup)?;
        let restored = std::fs::read_to_string(&path)?;
        assert!(restored.contains("# keep comment"));
        let doc: toml::Value = toml::from_str(&restored)?;
        assert_eq!(doc["approval_policy"].as_str(), Some("untrusted"));
        assert!(doc["mcp_servers"].get("native").is_some());
        assert!(doc["mcp_servers"].get("gateway").is_none());
        assert_eq!(doc["unrelated"]["value"].as_str(), Some("later user edit"));
        Ok(())
    }
    #[test]
    fn rollback_conflict_does_not_clobber() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("codex.toml");
        let config = dir.path().join("gateway.toml");
        std::fs::write(&config, "version=1")?;
        let backup = apply(&path, &std::env::current_exe()?, &config)?.context("backup")?;
        let modified = std::fs::read_to_string(&path)?.replace("prompt", "auto");
        std::fs::write(&path, &modified)?;
        assert!(rollback(&path, &backup).is_err());
        assert_eq!(std::fs::read_to_string(&path)?, modified);
        assert!(rollback(&path, "../../outside").is_err());
        Ok(())
    }
}
