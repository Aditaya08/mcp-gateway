use clap::{Parser, Subcommand};
use mcp_gateway::{
    config::{Config, default_path},
    gateway::Gateway,
};
use rmcp::ServiceExt;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Session-local lazy MCP gateway")]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Serve {
        #[arg(long)]
        codex_config: Option<PathBuf>,
    },
    Check,
    Status,
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    Setup {
        #[command(subcommand)]
        command: SetupCommand,
    },
}

#[derive(Subcommand)]
enum SetupCommand {
    Codex {
        #[arg(long,conflicts_with_all=["apply","rollback"])]
        dry_run: bool,
        #[arg(long, conflicts_with = "rollback")]
        apply: bool,
        #[arg(long)]
        rollback: Option<String>,
        #[arg(long)]
        codex_config: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum AuthCommand {
    Login { server: String },
    Logout { server: String },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let path = cli.config.map(Ok).unwrap_or_else(default_path)?;
    match cli.command {
        Command::Setup {
            command:
                SetupCommand::Codex {
                    dry_run: _,
                    apply,
                    rollback,
                    codex_config,
                },
        } => {
            let target = codex_config
                .map(Ok)
                .unwrap_or_else(mcp_gateway::codex::default_config)?;
            if let Some(id) = rollback {
                mcp_gateway::codex::rollback(&target, &id)?;
                eprintln!("Gateway registration rolled back; unrelated edits preserved.");
            } else {
                let binary = std::env::current_exe()?;
                let path = std::path::absolute(path)?;
                if apply {
                    match mcp_gateway::codex::apply(&target, &binary, &path)? {
                        Some(id) => eprintln!(
                            "Registered gateway only. Backup ID: {id}. No existing integration disabled."
                        ),
                        None => eprintln!("Gateway already registered; no changes."),
                    }
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&mcp_gateway::codex::report(
                            &target, &binary, &path
                        )?)?
                    );
                }
            }
        }
        Command::Auth { command } => {
            use rmcp::transport::auth::CredentialStore;
            let config = Config::read(&path)?;
            match command {
                AuthCommand::Login { server } => {
                    let target = config
                        .servers
                        .get(&server)
                        .ok_or_else(|| anyhow::anyhow!("unknown server"))?;
                    tokio::time::timeout(
                        std::time::Duration::from_secs(360),
                        mcp_gateway::auth::login(&server, target),
                    )
                    .await
                    .map_err(|_| anyhow::anyhow!("OAuth login timed out"))??;
                }
                AuthCommand::Logout { server } => {
                    let target = config
                        .servers
                        .get(&server)
                        .ok_or_else(|| anyhow::anyhow!("unknown server"))?;
                    let store = mcp_gateway::auth::Store::for_server(&server, target)?;
                    let _guard = store.acquire_refresh_guard().await?;
                    store.clear().await?;
                    eprintln!(
                        "Gateway credentials removed. Subsequent OAuth requests require login."
                    );
                }
            }
        }
        Command::Check => {
            let config = Config::read(&path)?;
            println!(
                "valid: {} servers; exact target policy defaults to deny",
                config.servers.len()
            );
        }
        Command::Status => {
            let gateway = Gateway::load(path)?;
            let result = gateway
                .execute(
                    "status",
                    serde_json::json!({}),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await?;
            println!("{}", serde_json::to_string(&result.structured_content)?);
        }
        Command::Serve { codex_config } => {
            let gateway = Gateway::load_with_codex(path, codex_config)?;
            let service = gateway
                .clone()
                .serve(rmcp::transport::stdio_pipes())
                .await?;
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::select! {
                _ = service.waiting() => {},
                _ = tokio::signal::ctrl_c() => {},
                _ = term.recv() => {},
            }
            gateway.shutdown().await;
        }
    }
    Ok(())
}
