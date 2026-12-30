use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::{EnvFilter, prelude::*};

use joons_check::collector::collect_local_snapshot;
use joons_check::config::load_config;
use joons_check::error::CheckError;
use joons_check::ip::{IpOutput, collect_local_ip};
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
        /// Output JSON (the default keeps the stable v1 SSH peer shape).
        #[arg(long)]
        json: bool,
        /// Include locally available observation times in JSON (not for legacy SSH peers).
        #[arg(long, requires = "json")]
        with_observed_at: bool,
    },
    /// Run the read-only MCP server over stdio.
    Serve,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    // rmcp logs full request/response bodies, including errors at WARN.
    // A verbose environment setting must not re-enable those events.
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::filter::filter_fn(|meta| {
            meta.target().split("::").next() != Some("rmcp")
                && !meta
                    .module_path()
                    .is_some_and(|path| path.starts_with("rmcp::"))
        }))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_target(false),
        )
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
            "  {}  state={}  elapsed={}ms  cpu={}  mem_avail={}  error={} phase={}",
            row.id,
            state,
            row.elapsed_ms,
            cpu,
            mem,
            err,
            row.failure_phase.unwrap_or("-")
        );
    }
}

// Older Check peers reject unknown fields when reading the default CLI JSON.
fn ip_cli_json(mut output: IpOutput, with_observed_at: bool) -> serde_json::Result<String> {
    for row in &mut output.results {
        row.clear_diagnostics();
        if !with_observed_at {
            row.observed_at_epoch_s = None;
        }
    }
    serde_json::to_string(&output)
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
        Command::Ip {
            alias,
            json,
            with_observed_at,
        } => {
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
                    ip_cli_json(output, with_observed_at)
                        .map_err(|e| CheckError::InvalidRequest(e.to_string()))?
                );
            } else {
                for row in &output.results {
                    println!(
                        "  {}  state={}  ip={}  country={}  city={}  zone={}  error={}  phase={}  code={}",
                        row.id,
                        row.state,
                        row.public_ip.as_deref().unwrap_or("-"),
                        row.country_code.as_deref().unwrap_or("-"),
                        row.city.as_deref().unwrap_or("-"),
                        row.zone,
                        row.error.as_deref().unwrap_or("-"),
                        row.failure_phase.as_deref().unwrap_or("-"),
                        row.error_code.as_deref().unwrap_or("-")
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

#[cfg(test)]
mod ip_wire_tests {
    use super::ip_cli_json;
    use joons_check::ip::IpOutput;
    use serde_json::{Value, json};

    #[test]
    fn legacy_peer_wire_is_unchanged_and_old_samples_remain_undated() {
        let old = json!({
            "schema_version": 1, "scope": "local", "elapsed_ms": 10,
            "results": [{
                "id":"local", "elapsed_ms":10, "state":"ok",
                "public_ip":"192.0.2.1","country_code":"US","country_name":null,
                "region":null,"city":null,"latitude":null,"longitude":null,"zone":"global",
                "source":"dbip-city-lite","attribution":"fixture","error":null
            }]
        });
        let mut new_reader: IpOutput = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(new_reader.results[0].observed_at_epoch_s, None);
        assert_eq!(serde_json::to_value(&new_reader).unwrap(), old);
        new_reader.results[0].observed_at_epoch_s = Some(1234);
        let legacy_output: Value =
            serde_json::from_str(&ip_cli_json(new_reader.clone(), false).unwrap()).unwrap();
        assert_eq!(legacy_output, old);
        let opt_in: Value =
            serde_json::from_str(&ip_cli_json(new_reader.clone(), true).unwrap()).unwrap();
        assert_eq!(opt_in["results"][0]["observed_at_epoch_s"], 1234);
        assert_eq!(serde_json::to_value(new_reader).unwrap(), opt_in);
    }

    #[test]
    fn rpc_diagnostics_do_not_change_the_cli_wire() {
        use joons_check::{ip::IpReport, schema::Scope};
        let mut report = IpReport::error("fixture", 9, "echo HTTP 502");
        report.failure_phase = Some("IP_ECHO_HTTP".into());
        report.error_code = Some("HTTP_ERROR".into());
        report.http_status = Some(502);
        for observed in [true, false] {
            let output = IpOutput::new(Scope::Local, 9, vec![report.clone()]);
            let data: Value =
                serde_json::from_str(&ip_cli_json(output, observed).unwrap()).unwrap();
            let row = &data["results"][0];
            for name in ["failure_phase", "error_code", "http_status"] {
                assert!(row.get(name).is_none(), "{name}");
            }
            assert_eq!(row["error"], "echo HTTP 502");
            assert_eq!(row.get("observed_at_epoch_s").is_some(), observed);
        }
    }
}
