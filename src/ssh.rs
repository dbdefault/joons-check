use std::ffi::OsString;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::SCHEMA_VERSION;
use crate::collector::collect_local_report;
use crate::config::HostConfig;
use crate::error::HostErrorCode;
use crate::ip::{IpOutput, IpReport, collect_local_ip};
use crate::schema::{HostReport, Scope, StatusOutput};

pub const MAX_CONCURRENCY: usize = 6;
pub const HOST_TIMEOUT: Duration = Duration::from_millis(5000);
pub const FLEET_BUDGET: Duration = Duration::from_millis(6000);
pub const MAX_RESPONSE_BYTES: usize = 65_536;
pub const MAX_STDERR_BYTES: usize = 8_192;
pub const FIXED_REMOTE_COMMAND: &str = "joons-check local --json";
pub const IP_REMOTE_COMMAND: &str = "joons-check ip --json";

/// Runtime limits and OpenSSH executable configuration.
#[derive(Debug, Clone)]
pub struct RunnerOptions {
    pub ssh_program: OsString,
    /// When true, invokes `ssh_program` with strict OpenSSH flags; false is used only by tests with mock scripts.
    pub use_openssh_flags: bool,
    pub max_concurrency: usize,
    pub host_timeout: Duration,
    pub fleet_budget: Duration,
    pub max_response_bytes: usize,
}

/// Operator override for a millisecond deadline, e.g.
/// `JOONS_CHECK_HOST_TIMEOUT_MS=20000`. Cold SSH connections to far hosts can
/// take longer than the default deadline, so the deployment that owns the
/// hosts may raise it without a code change. Invalid or out-of-range values
/// fall back to the default.
fn env_deadline(name: &str, default: Duration) -> Duration {
    parse_deadline_ms(std::env::var(name).ok().as_deref(), default)
}

fn parse_deadline_ms(value: Option<&str>, default: Duration) -> Duration {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(ms) if (1_000..=120_000).contains(&ms) => Duration::from_millis(ms),
        _ => default,
    }
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            ssh_program: OsString::from("ssh"),
            use_openssh_flags: true,
            max_concurrency: MAX_CONCURRENCY,
            host_timeout: env_deadline("JOONS_CHECK_HOST_TIMEOUT_MS", HOST_TIMEOUT),
            fleet_budget: env_deadline("JOONS_CHECK_FLEET_BUDGET_MS", FLEET_BUDGET),
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

fn build_ssh_command(opts: &RunnerOptions, ssh_alias: &str) -> Command {
    build_ssh_command_for(opts, ssh_alias, FIXED_REMOTE_COMMAND)
}

fn build_ssh_command_for(opts: &RunnerOptions, ssh_alias: &str, remote_command: &str) -> Command {
    let mut cmd = crate::background_async(&opts.ssh_program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if opts.use_openssh_flags {
        if remote_command == FIXED_REMOTE_COMMAND {
            cmd.arg("-v");
        }
        // SSH connection reuse: ControlMaster is not supported by Windows OpenSSH,
        // so enable it only on Unix. Failure falls back to a plain connection.
        #[cfg(not(windows))]
        cmd.args([
            "-o",
            "ControlMaster=auto",
            "-o",
            "ControlPath=~/.ssh/joons-check-%r@%h:%p",
            "-o",
            "ControlPersist=600",
        ]);
        // ConnectTimeout follows the host deadline so a raised deadline is
        // not cut short while the cold connection is still being opened.
        let connect_timeout = format!(
            "ConnectTimeout={}",
            opts.host_timeout.as_secs().clamp(4, 30)
        );
        cmd.args([
            "-n",
            "-T",
            "-x",
            "-a",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            connect_timeout.as_str(),
            "--",
            ssh_alias,
            remote_command,
        ]);
    } else {
        cmd.args([ssh_alias, remote_command]);
    }
    cmd
}

async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut limited = reader.take((limit + 1) as u64);
    limited.read_to_end(&mut buf).await?;
    let exceeded = buf.len() > limit;
    if exceeded {
        buf.truncate(limit);
    }
    Ok((buf, exceeded))
}

/// Classifies a non-zero SSH or remote collector exit using exit status and
/// unambiguous standard OpenSSH/shell stderr markers without locale-specific strings.
///
/// Note: On Windows OpenSSH Server with `cmd.exe`, missing commands typically return
/// exit code `1` rather than `9009`. When a remote shell returns `1` with localized or
/// ambiguous stderr, this function intentionally keeps `COLLECTION_FAILED` rather than
/// guessing `COLLECTOR_MISSING` without sufficient evidence.
fn classify_nonzero_exit(exit_code: Option<i32>, stderr_text: &str) -> HostErrorCode {
    let lower = stderr_text.to_ascii_lowercase();

    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
        || lower.contains("offending")
        || lower.contains("known_hosts")
    {
        return HostErrorCode::HostKeyRejected;
    }

    if lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("too many authentication failures")
    {
        return HostErrorCode::AccessDenied;
    }

    if matches!(exit_code, Some(127) | Some(9009))
        || lower.contains("command not found")
        || lower.contains("is not recognized as an internal or external command")
        || lower.contains("is not recognized as the name of a cmdlet")
    {
        return HostErrorCode::CollectorMissing;
    }

    if exit_code == Some(255)
        || lower.contains("could not resolve hostname")
        || lower.contains("connection refused")
        || lower.contains("connection timed out")
        || lower.contains("no route to host")
        || lower.contains("network is unreachable")
        || lower.contains("connection closed")
        || lower.contains("connection reset")
    {
        return HostErrorCode::TransportFailed;
    }

    HostErrorCode::CollectionFailed
}

fn parse_and_validate_remote_response(
    host_id: &str,
    elapsed_ms: u64,
    stdout_bytes: &[u8],
) -> HostReport {
    let raw_value: serde_json::Value = match serde_json::from_slice(stdout_bytes) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(host = host_id, error = %e, "invalid JSON from remote collector");
            return HostReport::error(host_id, elapsed_ms, HostErrorCode::InvalidResponse);
        }
    };

    if let Some(version) = raw_value.get("schema_version")
        && version.as_u64() != Some(u64::from(SCHEMA_VERSION))
    {
        return HostReport::error(host_id, elapsed_ms, HostErrorCode::IncompatibleSchema);
    }

    let envelope: StatusOutput = match serde_json::from_value(raw_value) {
        Ok(env) => env,
        Err(e) => {
            tracing::warn!(host = host_id, error = %e, "remote response failed envelope decoding");
            return HostReport::error(host_id, elapsed_ms, HostErrorCode::InvalidResponse);
        }
    };

    if envelope.schema_version != SCHEMA_VERSION {
        return HostReport::error(host_id, elapsed_ms, HostErrorCode::IncompatibleSchema);
    }

    if envelope.scope != Scope::Local || envelope.results.len() != 1 {
        return HostReport::error(host_id, elapsed_ms, HostErrorCode::InvalidResponse);
    }

    let mut report = envelope.results.into_iter().next().unwrap();
    report.id = host_id.to_string();
    report.elapsed_ms = elapsed_ms;

    if let Err(reason) = report.validate() {
        tracing::warn!(host = host_id, reason = %reason, "remote host report failed invariant check");
        return HostReport::error(host_id, elapsed_ms, HostErrorCode::InvalidResponse);
    }

    report
}

fn ssh_phase(errors: &[u8], has_output: bool) -> &'static str {
    if has_output {
        return "RESPONSE_STARTED";
    }
    let mut phase = "UNKNOWN";
    for line in String::from_utf8_lossy(errors).lines() {
        let s = line.to_ascii_lowercase();
        if s.contains("could not resolve hostname") {
            return "NAME_RESOLUTION";
        }
        if s.contains("connection refused")
            || s.contains("no route to host")
            || s.contains("network is unreachable")
            || s.contains("connect to host") && s.contains("timed out")
        {
            return "SSH_CONNECT";
        }
        if s.contains("debug1: connecting to ") {
            phase = "SSH_CONNECT";
        }
        if s.contains("debug1: connection established") || s.contains("banner exchange") {
            phase = "SSH_HANDSHAKE";
        }
        if s.contains("debug1: authentications that can continue")
            || s.contains("debug1: offering public key")
        {
            phase = "SSH_AUTH";
        }
        if s.contains("authenticated to ") || s.contains("debug1: auto-mux: trying existing master")
        {
            phase = "SESSION_SETUP";
        }
        if s.contains("debug1: sending command:")
            || s.contains("mux_client_request_session: master session id")
        {
            phase = "REMOTE_COMMAND";
        }
    }
    phase
}

/// Queries one remote host over OpenSSH within the given deadline.
pub async fn collect_remote_host(
    host: &HostConfig,
    opts: &RunnerOptions,
    deadline: Duration,
) -> HostReport {
    let started = Instant::now();

    let mut cmd = build_ssh_command(opts, &host.ssh_alias);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(host = %host.id, error = %e, "failed to spawn ssh process");
            return HostReport::error(
                &host.id,
                started.elapsed().as_millis() as u64,
                HostErrorCode::TransportFailed,
            );
        }
    };

    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");

    let max_bytes = opts.max_response_bytes;
    // Retain partial buffers across cancellation. Never log SSH diagnostics.
    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let work = async {
        let mut out = (&mut stdout).take((max_bytes + 1) as u64);
        let mut err = (&mut stderr).take(65536);
        let (out_res, err_res) =
            tokio::join!(out.read_to_end(&mut out_buf), err.read_to_end(&mut err_buf));
        let stdout_exceeded = out_res? > max_bytes;
        err_res?;
        let stdout_bytes = out_buf.clone();
        let stderr_bytes = err_buf.clone();
        if stdout_exceeded {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Ok::<_, std::io::Error>((None, stdout_bytes, stderr_bytes, true));
        }

        let status = child.wait().await?;
        Ok((Some(status), stdout_bytes, stderr_bytes, false))
    };

    match tokio::time::timeout(deadline, work).await {
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            {
                let mut r = HostReport::timeout(&host.id, started.elapsed().as_millis() as u64);
                r.failure_phase = Some(ssh_phase(&err_buf, !out_buf.is_empty()));
                r
            }
        }
        Ok(Err(e)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            tracing::warn!(host = %host.id, error = %e, "ssh I/O error");
            HostReport::error(
                &host.id,
                started.elapsed().as_millis() as u64,
                HostErrorCode::TransportFailed,
            )
        }
        Ok(Ok((_, _, _, true))) => HostReport::error(
            &host.id,
            started.elapsed().as_millis() as u64,
            HostErrorCode::OutputLimit,
        ),
        Ok(Ok((Some(status), stdout_bytes, stderr_bytes, false))) => {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if status.success() {
                parse_and_validate_remote_response(&host.id, elapsed_ms, &stdout_bytes)
            } else {
                let stderr_text = String::from_utf8_lossy(&stderr_bytes);
                let safe_lines = stderr_text
                    .lines()
                    .filter(|s| !s.starts_with("debug"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let code = classify_nonzero_exit(status.code(), &safe_lines);
                tracing::debug!(
                    host = %host.id,
                    exit_code = ?status.code(),
                    error_code = code.as_str(),
                    "remote ssh command failed"
                );
                {
                    let mut r = HostReport::error(&host.id, elapsed_ms, code);
                    r.failure_phase = Some(match code {
                        HostErrorCode::AccessDenied => "SSH_AUTH",
                        HostErrorCode::HostKeyRejected => "HOST_KEY",
                        HostErrorCode::CollectorMissing => "REMOTE_COMMAND",
                        _ => ssh_phase(&stderr_bytes, !stdout_bytes.is_empty()),
                    });
                    r
                }
            }
        }
        Ok(Ok((None, _, _, false))) => HostReport::error(
            &host.id,
            started.elapsed().as_millis() as u64,
            HostErrorCode::TransportFailed,
        ),
    }
}

/// Queries a single configured host and wraps it in a `scope = "host"` envelope.
pub async fn collect_host_snapshot(host: &HostConfig, opts: &RunnerOptions) -> StatusOutput {
    let started = Instant::now();
    let report = if host.local {
        let mut report = collect_local_report().await;
        report.id = host.id.clone();
        report
    } else {
        collect_remote_host(host, opts, opts.host_timeout).await
    };
    StatusOutput::new(
        Scope::Host,
        started.elapsed().as_millis() as u64,
        vec![report],
    )
}

/// Queries all configured hosts concurrently (bounded by `max_concurrency` and `fleet_budget`),
/// preserving exact configuration order.
pub async fn collect_fleet_snapshot(hosts: &[HostConfig], opts: &RunnerOptions) -> StatusOutput {
    let started = Instant::now();
    if hosts.is_empty() {
        return StatusOutput::new(Scope::Fleet, 0, Vec::new());
    }

    let fleet_deadline = started + opts.fleet_budget;
    let semaphore = Arc::new(Semaphore::new(opts.max_concurrency.max(1)));
    let opts = Arc::new(opts.clone());

    let mut handles = Vec::with_capacity(hosts.len());
    for host in hosts.iter().cloned() {
        let host_id = host.id.clone();
        let sem = Arc::clone(&semaphore);
        let opts = Arc::clone(&opts);
        let handle = tokio::spawn(async move {
            let now = Instant::now();
            if now >= fleet_deadline {
                return HostReport::error(&host.id, 0, HostErrorCode::BudgetExhausted);
            }
            let remaining_for_slot = fleet_deadline.saturating_duration_since(now);
            let permit = match tokio::time::timeout(remaining_for_slot, sem.acquire_owned()).await {
                Ok(Ok(p)) => p,
                _ => {
                    return HostReport::error(&host.id, 0, HostErrorCode::BudgetExhausted);
                }
            };

            let after_slot = Instant::now();
            if after_slot >= fleet_deadline {
                drop(permit);
                return HostReport::error(&host.id, 0, HostErrorCode::BudgetExhausted);
            }
            let remaining = fleet_deadline.saturating_duration_since(after_slot);
            let effective_timeout = opts.host_timeout.min(remaining);
            let report = if host.local {
                let mut report = collect_local_report().await;
                report.id = host.id.clone();
                report
            } else {
                collect_remote_host(&host, &opts, effective_timeout).await
            };
            drop(permit);
            report
        });
        handles.push((host_id, handle));
    }

    let mut results = Vec::with_capacity(handles.len());
    for (host_id, handle) in handles {
        match handle.await {
            Ok(report) => results.push(report),
            Err(e) => {
                tracing::error!(host = %host_id, error = %e, "fleet worker task panicked");
                results.push(HostReport::error(
                    host_id,
                    started.elapsed().as_millis() as u64,
                    HostErrorCode::CollectionFailed,
                ));
            }
        }
    }

    StatusOutput::new(Scope::Fleet, started.elapsed().as_millis() as u64, results)
}

/// Queries one remote host's public IP/location over OpenSSH.
pub async fn collect_remote_ip(
    host: &HostConfig,
    opts: &RunnerOptions,
    deadline: Duration,
) -> IpReport {
    let started = Instant::now();
    let mut cmd = build_ssh_command_for(opts, &host.ssh_alias, IP_REMOTE_COMMAND);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return IpReport::error(
                &host.id,
                started.elapsed().as_millis() as u64,
                format!("ssh spawn failed: {e}"),
            );
        }
    };
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let max_bytes = opts.max_response_bytes;
    let work = async {
        let (out_res, err_res) = tokio::join!(
            read_bounded(&mut stdout, max_bytes),
            read_bounded(&mut stderr, MAX_STDERR_BYTES)
        );
        let (stdout_bytes, exceeded) = out_res?;
        let (stderr_bytes, _) = err_res?;
        if exceeded {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Ok::<_, std::io::Error>((None, stdout_bytes, stderr_bytes, true));
        }
        let status = child.wait().await?;
        Ok((Some(status), stdout_bytes, stderr_bytes, false))
    };
    match tokio::time::timeout(deadline, work).await {
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            let mut r = IpReport::error(
                &host.id,
                started.elapsed().as_millis() as u64,
                "DEADLINE_EXCEEDED",
            );
            r.state = "timeout".to_string();
            r
        }
        Ok(Err(e)) => IpReport::error(
            &host.id,
            started.elapsed().as_millis() as u64,
            format!("ssh I/O error: {e}"),
        ),
        Ok(Ok((_, _, _, true))) => IpReport::error(
            &host.id,
            started.elapsed().as_millis() as u64,
            "OUTPUT_LIMIT",
        ),
        Ok(Ok((Some(status), stdout_bytes, stderr_bytes, false))) => {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if !status.success() {
                let code =
                    classify_nonzero_exit(status.code(), &String::from_utf8_lossy(&stderr_bytes));
                return IpReport::error(&host.id, elapsed_ms, code.as_str());
            }
            match serde_json::from_slice::<IpOutput>(&stdout_bytes) {
                Ok(env)
                    if env.schema_version == SCHEMA_VERSION
                        && env.scope == Scope::Local
                        && env.results.len() == 1 =>
                {
                    let mut report = env.results.into_iter().next().unwrap();
                    report.id = host.id.clone();
                    report.elapsed_ms = elapsed_ms;
                    report
                }
                _ => IpReport::error(&host.id, elapsed_ms, "INVALID_RESPONSE"),
            }
        }
        Ok(Ok((None, _, _, false))) => IpReport::error(
            &host.id,
            started.elapsed().as_millis() as u64,
            "TRANSPORT_FAILED",
        ),
    }
}

pub async fn collect_host_ip(host: &HostConfig, opts: &RunnerOptions) -> IpOutput {
    let started = Instant::now();
    let report = if host.local {
        collect_local_ip(&host.id)
            .await
            .results
            .into_iter()
            .next()
            .unwrap()
    } else {
        collect_remote_ip(host, opts, opts.host_timeout).await
    };
    IpOutput::new(
        Scope::Host,
        started.elapsed().as_millis() as u64,
        vec![report],
    )
}

pub async fn collect_fleet_ip(hosts: &[HostConfig], opts: &RunnerOptions) -> IpOutput {
    let started = Instant::now();
    let fleet_deadline = started + opts.fleet_budget;
    let semaphore = Arc::new(Semaphore::new(opts.max_concurrency.max(1)));
    let opts = Arc::new(opts.clone());
    let mut handles = Vec::with_capacity(hosts.len());
    for host in hosts.iter().cloned() {
        let host_id = host.id.clone();
        let sem = Arc::clone(&semaphore);
        let opts = Arc::clone(&opts);
        handles.push((
            host_id,
            tokio::spawn(async move {
                let now = Instant::now();
                if now >= fleet_deadline {
                    return IpReport::error(&host.id, 0, "BUDGET_EXHAUSTED");
                }
                let remaining = fleet_deadline.saturating_duration_since(now);
                let permit = match tokio::time::timeout(remaining, sem.acquire_owned()).await {
                    Ok(Ok(p)) => p,
                    _ => return IpReport::error(&host.id, 0, "BUDGET_EXHAUSTED"),
                };
                let remaining = fleet_deadline.saturating_duration_since(Instant::now());
                let report = if host.local {
                    collect_local_ip(&host.id)
                        .await
                        .results
                        .into_iter()
                        .next()
                        .unwrap()
                } else {
                    collect_remote_ip(&host, &opts, opts.host_timeout.min(remaining)).await
                };
                drop(permit);
                report
            }),
        ));
    }
    let mut results = Vec::with_capacity(handles.len());
    for (host_id, handle) in handles {
        match handle.await {
            Ok(r) => results.push(r),
            Err(_) => results.push(IpReport::error(
                host_id,
                started.elapsed().as_millis() as u64,
                "COLLECTION_FAILED",
            )),
        }
    }
    IpOutput::new(Scope::Fleet, started.elapsed().as_millis() as u64, results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_override_parsing() {
        assert_eq!(
            parse_deadline_ms(Some("20000"), HOST_TIMEOUT),
            Duration::from_millis(20_000)
        );
        assert_eq!(parse_deadline_ms(None, HOST_TIMEOUT), HOST_TIMEOUT);
        assert_eq!(parse_deadline_ms(Some(""), HOST_TIMEOUT), HOST_TIMEOUT);
        assert_eq!(parse_deadline_ms(Some("abc"), HOST_TIMEOUT), HOST_TIMEOUT);
        assert_eq!(parse_deadline_ms(Some("10"), HOST_TIMEOUT), HOST_TIMEOUT);
        assert_eq!(
            parse_deadline_ms(Some("999999"), HOST_TIMEOUT),
            HOST_TIMEOUT
        );
    }

    #[tokio::test]
    async fn fleet_includes_local_host() {
        let hosts = vec![HostConfig {
            id: "seattle".to_string(),
            ssh_alias: String::new(),
            local: true,
        }];
        let out = collect_fleet_snapshot(&hosts, &RunnerOptions::default()).await;
        assert_eq!(out.results.len(), 1);
        assert_eq!(out.results[0].id, "seattle");
    }

    #[test]
    fn classify_exit_codes_without_locale_guessing() {
        assert_eq!(
            classify_nonzero_exit(Some(127), ""),
            HostErrorCode::CollectorMissing
        );
        assert_eq!(
            classify_nonzero_exit(Some(9009), ""),
            HostErrorCode::CollectorMissing
        );
        assert_eq!(
            classify_nonzero_exit(
                Some(1),
                "'joons-check' is not recognized as an internal or external command,"
            ),
            HostErrorCode::CollectorMissing
        );
        assert_eq!(
            classify_nonzero_exit(
                Some(1),
                "joons-check : The term 'joons-check' is not recognized as the name of a cmdlet"
            ),
            HostErrorCode::CollectorMissing
        );
        // Localized or ambiguous exit 1 stays COLLECTION_FAILED without locale string matching
        assert_eq!(
            classify_nonzero_exit(Some(1), "unknown localized error message"),
            HostErrorCode::CollectionFailed
        );
        assert_eq!(
            classify_nonzero_exit(Some(1), "config file not found"),
            HostErrorCode::CollectionFailed
        );
        assert_eq!(
            classify_nonzero_exit(Some(255), "Host key verification failed."),
            HostErrorCode::HostKeyRejected
        );
        assert_eq!(
            classify_nonzero_exit(Some(255), "Permission denied (publickey)."),
            HostErrorCode::AccessDenied
        );
        assert_eq!(
            classify_nonzero_exit(Some(255), "Connection refused"),
            HostErrorCode::TransportFailed
        );
    }
}
