use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use joons_check::collector::collect_local_snapshot;
use joons_check::config::load_config;
use joons_check::error::CheckError;
use joons_check::ip::collect_local_ip;
use joons_check::mcp::serve_stdio;
use joons_check::schema::{ListOutput, StatusOutput, is_valid_id};
use joons_check::ssh::{
    RunnerOptions, collect_fleet_ip, collect_fleet_snapshot, collect_host_ip, collect_host_snapshot,
};
use joons_check::{MODULE, REVISION};

#[derive(Parser)]
#[command(name = "joons-check", version = REVISION, about = MODULE)]
struct Cli {
    /// Path to operator-owned hosts.toml inventory file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Collect a read-only snapshot from the local machine.
    Local {
        /// Output contract-compliant JSON.
        #[arg(long)]
        json: bool,
    },
    /// List configured host aliases without contacting remote hosts.
    List {
        /// Output contract-compliant JSON.
        #[arg(long)]
        json: bool,
    },
    /// Collect a read-only snapshot from one configured host alias over OpenSSH.
    Host {
        /// Configured host alias from hosts.toml.
        alias: String,
        /// Output contract-compliant JSON.
        #[arg(long)]
        json: bool,
    },
    /// Collect read-only snapshots from all configured hosts in parallel.
    Fleet {
        /// Output contract-compliant JSON.
        #[arg(long)]
        json: bool,
    },
    /// Measure public IP and location (DB-IP Lite) for local, one host, or fleet.
    Ip {
        /// Configured host alias; omit for local, use 'fleet' for all hosts.
        alias: Option<String>,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run the read-only MCP server over stdio.
    Serve,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

fn format_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn print_status_human(output: &StatusOutput) {
    println!(
        "scope={} elapsed_ms={} hosts={}",
        match output.scope {
            joons_check::schema::Scope::Local => "local",
            joons_check::schema::Scope::Host => "host",
            joons_check::schema::Scope::Fleet => "fleet",
        },
        output.elapsed_ms,
        output.results.len()
    );
    for row in &output.results {
        let state = match row.state {
            joons_check::schema::HostState::Ok => "ok",
            joons_check::schema::HostState::Partial => "partial",
            joons_check::schema::HostState::Timeout => "timeout",
            joons_check::schema::HostState::Error => "error",
        };
        let cpu = row
            .cpu_usage_percent
            .map(|v| format!("{v:.1}%"))
            .unwrap_or_else(|| "-".to_string());
        let mem = match (row.memory_available_bytes, row.memory_total_bytes) {
            (Some(a), Some(t)) => format!("{} / {}", format_gib(a), format_gib(t)),
            _ => "-".to_string(),
        };
        let err = row
            .error_code
            .map(|c| c.as_str().to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  {}  state={}  elapsed={}ms  cpu={}  mem_avail={}  error={}",
            row.id, state, row.elapsed_ms, cpu, mem, err
        );
    }
}

async fn run(cli: Cli) -> Result<(), CheckError> {
    let runner_options = RunnerOptions::default();

    match cli.command {
        Command::Local { json } => {
            let output = collect_local_snapshot().await;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&output)
                        .map_err(|e| CheckError::InvalidRequest(e.to_string()))?
                );
            } else {
                print_status_human(&output);
            }
        }
        Command::List { json } => {
            let cfg = load_config(cli.config.as_deref())?;
            let output = ListOutput::new(cfg.host_ids());
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&output)
                        .map_err(|e| CheckError::InvalidRequest(e.to_string()))?
                );
            } else if output.hosts.is_empty() {
                println!("No hosts configured.");
            } else {
                for id in &output.hosts {
                    println!("{id}");
                }
            }
        }
        Command::Host { alias, json } => {
            if !is_valid_id(&alias) {
                return Err(CheckError::InvalidRequest(format!(
                    "invalid host alias '{alias}'"
                )));
            }
            if alias == "local" {
                return Err(CheckError::InvalidRequest(
                    "host alias 'local' is reserved; use 'joons-check local'".to_string(),
                ));
            }
            let cfg = load_config(cli.config.as_deref())?;
            let host = cfg
                .find_host(&alias)
                .ok_or_else(|| CheckError::UnknownHost(alias.clone()))?;
            let output = collect_host_snapshot(host, &runner_options).await;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&output)
                        .map_err(|e| CheckError::InvalidRequest(e.to_string()))?
                );
            } else {
                print_status_human(&output);
            }
        }
        Command::Fleet { json } => {
            let cfg = load_config(cli.config.as_deref())?;
            let output = collect_fleet_snapshot(&cfg.hosts, &runner_options).await;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&output)
                        .map_err(|e| CheckError::InvalidRequest(e.to_string()))?
                );
            } else {
                print_status_human(&output);
            }
        }
        Command::Ip { alias, json } => {
            let output = match alias.as_deref() {
                None | Some("local") => collect_local_ip("local").await,
                Some("fleet") => {
                    let cfg = load_config(cli.config.as_deref())?;
                    collect_fleet_ip(&cfg.hosts, &runner_options).await
                }
                Some(alias) => {
                    if !is_valid_id(alias) {
                        return Err(CheckError::InvalidRequest(format!(
                            "invalid host alias '{alias}'"
                        )));
                    }
                    let cfg = load_config(cli.config.as_deref())?;
                    let host = cfg
                        .find_host(alias)
                        .ok_or_else(|| CheckError::UnknownHost(alias.to_string()))?;
                    collect_host_ip(host, &runner_options).await
                }
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&output)
                        .map_err(|e| CheckError::InvalidRequest(e.to_string()))?
                );
            } else {
                for row in &output.results {
                    println!(
                        "  {}  state={}  ip={}  country={}  city={}  zone={}  error={}",
                        row.id,
                        row.state,
                        row.public_ip.as_deref().unwrap_or("-"),
                        row.country_code.as_deref().unwrap_or("-"),
                        row.city.as_deref().unwrap_or("-"),
                        row.zone,
                        row.error.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        Command::Serve => {
            serve_stdio(cli.config, runner_options)
                .await
                .map_err(|e| CheckError::InvalidRequest(format!("mcp server error: {e}")))?;
        }
    }

    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
