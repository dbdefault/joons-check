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
use crate::ip::{IpOutput, IpReport, collect_local_ip_report};
use crate::schema::{HostReport, Scope, StatusOutput};

pub const MAX_CONCURRENCY: usize = 32;
pub const HOST_TIMEOUT: Duration = Duration::from_millis(4000);
pub const FLEET_BUDGET: Duration = Duration::from_millis(4500);
pub const MAX_RESPONSE_BYTES: usize = 65_536;
pub const MAX_STDERR_BYTES: usize = 65_536;
pub const FIXED_REMOTE_COMMAND: &str = "joons-check local --json";
// The CLI omits observation timestamps unless asked, to keep the legacy v1 wire.
pub const IP_REMOTE_COMMAND: &str = "joons-check ip --json --with-observed-at";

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
        // Capture a bounded set of SSH milestones for status and IP checks.
        // No diagnostic text is returned to callers or written to the log.
        cmd.arg("-v");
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

#[derive(Debug, thiserror::Error)]
enum CaptureError {
    #[error("response exceeds the configured limit")]
    OutputLimit,
    #[error("collection deadline exceeded")]
    Deadline,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Default)]
struct Capture {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Capture {
    async fn read<T>(
        &mut self,
        stdout: impl tokio::io::AsyncRead + Unpin,
        mut stderr: impl tokio::io::AsyncRead + Unpin,
        response_limit: usize,
        diagnostic_limit: usize,
        wait: impl Future<Output = std::io::Result<T>>,
    ) -> Result<T, CaptureError> {
        // Fail immediately on byte N+1. Waiting for stderr EOF first can
        // deadlock when the child is blocked writing more stdout.
        let response = async {
            let mut reader = stdout.take((response_limit as u64).saturating_add(1));
            if reader.read_to_end(&mut self.stdout).await? > response_limit {
                return Err(CaptureError::OutputLimit);
            }
            Ok(())
        };
        let diagnostics = async {
            (&mut stderr)
                .take(diagnostic_limit as u64)
                .read_to_end(&mut self.stderr)
                .await?;
            // Keep just the bounded prefix while allowing the writer to exit.
            tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
            Ok::<_, CaptureError>(())
        };
        let complete = async {
            let (_, status) =
                tokio::try_join!(response, async { wait.await.map_err(CaptureError::Io) })?;
            Ok::<_, CaptureError>(status)
        };

        // A verbose OpenSSH ControlPersist master can retain stderr long
        // after its client exits. Only the client's exit and stdout EOF
        // are required. Drain stderr while it runs to avoid backpressure.
        tokio::pin!(diagnostics, complete);
        tokio::select! {
            biased;
            result = &mut diagnostics => {
                result?;
                complete.await
            }
            result = &mut complete => {
                let status = result?;
                // Collect diagnostics queued between the last poll and exit.
                // Never wait for more bytes from a detached process.
                tokio::select! {
                    biased;
                    result = diagnostics => result?,
                    () = std::future::ready(()) => {}
                }
                Ok(status)
            }
        }
    }

    async fn wait(
        &mut self,
        mut child: tokio::process::Child,
        deadline: Duration,
        response_limit: usize,
        diagnostic_limit: usize,
    ) -> Result<std::process::ExitStatus, CaptureError> {
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        let work = self.read(
            stdout,
            stderr,
            response_limit,
            diagnostic_limit,
            child.wait(),
        );
        let result = tokio::time::timeout(deadline, work)
            .await
            .unwrap_or(Err(CaptureError::Deadline));
        if result.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        result
    }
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

fn exit_diagnostic(status: Option<i32>, capture: &Capture) -> (HostErrorCode, &'static str) {
    // Debug lines contain configuration and connection milestones, not
    // failure reasons. Classify only the non-debug diagnostic text.
    let diagnostic = String::from_utf8_lossy(&capture.stderr)
        .lines()
        .filter(|line| !line.starts_with("debug"))
        .collect::<Vec<_>>()
        .join("\n");
    let code = classify_nonzero_exit(status, &diagnostic);
    let progress = ssh_phase(&capture.stderr, !capture.stdout.is_empty());
    let phase = match code {
        HostErrorCode::AccessDenied
            if status == Some(126) || matches!(progress, "REMOTE_COMMAND" | "RESPONSE_STARTED") =>
        {
            "REMOTE_COMMAND"
        }
        HostErrorCode::AccessDenied => "SSH_AUTH",
        HostErrorCode::HostKeyRejected => "HOST_KEY",
        HostErrorCode::CollectorMissing => "REMOTE_COMMAND",
        _ => progress,
    };
    (code, phase)
}

/// Queries one remote host over OpenSSH within the given deadline.
pub async fn collect_remote_host(
    host: &HostConfig,
    opts: &RunnerOptions,
    deadline: Duration,
) -> HostReport {
    let started = Instant::now();

    let mut cmd = build_ssh_command(opts, &host.ssh_alias);
    let child = match cmd.spawn() {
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

    let mut captured = Capture::default();
    match captured
        .wait(child, deadline, opts.max_response_bytes, MAX_STDERR_BYTES)
        .await
    {
        Err(CaptureError::Deadline) => {
            let mut r = HostReport::timeout(&host.id, started.elapsed().as_millis() as u64);
            r.failure_phase = Some(ssh_phase(&captured.stderr, !captured.stdout.is_empty()));
            r
        }
        Err(CaptureError::Io(e)) => {
            tracing::warn!(host = %host.id, error = %e, "ssh I/O error");
            HostReport::error(
                &host.id,
                started.elapsed().as_millis() as u64,
                HostErrorCode::TransportFailed,
            )
        }
        Err(CaptureError::OutputLimit) => HostReport::error(
            &host.id,
            started.elapsed().as_millis() as u64,
            HostErrorCode::OutputLimit,
        ),
        Ok(status) => {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if status.success() {
                parse_and_validate_remote_response(&host.id, elapsed_ms, &captured.stdout)
            } else {
                let (code, phase) = exit_diagnostic(status.code(), &captured);
                tracing::debug!(
                    host = %host.id,
                    exit_code = ?status.code(),
                    error_code = code.as_str(),
                    "remote ssh command failed"
                );
                {
                    let mut r = HostReport::error(&host.id, elapsed_ms, code);
                    r.failure_phase = Some(phase);
                    r
                }
            }
        }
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
    let elapsed = || started.elapsed().as_millis() as u64;
    let fail = |phase: &str, code: &str| IpReport::error(&host.id, elapsed(), code).at(phase, code);
    let mut cmd = build_ssh_command_for(opts, &host.ssh_alias, IP_REMOTE_COMMAND);
    let Ok(child) = cmd.spawn() else {
        return fail("SSH_SPAWN", "TRANSPORT_FAILED");
    };
    let mut captured = Capture::default();
    match captured
        .wait(child, deadline, opts.max_response_bytes, MAX_STDERR_BYTES)
        .await
    {
        Err(CaptureError::Deadline) => {
            let mut report = fail(
                ssh_phase(&captured.stderr, !captured.stdout.is_empty()),
                "DEADLINE_EXCEEDED",
            );
            report.state = "timeout".into();
            report
        }
        Err(CaptureError::Io(_)) => fail("SSH_IO", "TRANSPORT_FAILED"),
        Err(CaptureError::OutputLimit) => fail("REMOTE_RESPONSE", "OUTPUT_LIMIT"),
        Ok(status) if !status.success() => {
            let (code, phase) = exit_diagnostic(status.code(), &captured);
            fail(phase, code.as_str())
        }
        Ok(_) => {
            let invalid = || fail("REMOTE_RESPONSE", "INVALID_RESPONSE");
            let Ok(env) = serde_json::from_slice::<IpOutput>(&captured.stdout) else {
                return invalid();
            };
            if env.schema_version != SCHEMA_VERSION
                || env.scope != Scope::Local
                || env.results.len() != 1
            {
                return invalid();
            }
            let mut report = env.results.into_iter().next().unwrap();
            // Do not accept a peer's diagnosis of our connection or an
            // unmeasured address represented as a successful result.
            if report.failure_phase.is_some()
                || report.error_code.is_some()
                || report.http_status.is_some()
                || !report.valid_measurement()
            {
                return invalid();
            }
            report.id = host.id.clone();
            report.elapsed_ms = elapsed();
            report.measurement()
        }
    }
}

async fn bounded_local_ip(id: &str, deadline: Duration) -> IpReport {
    let started = Instant::now();
    match tokio::time::timeout(deadline, collect_local_ip_report(id)).await {
        Ok(row) => row,
        Err(_) => {
            let mut row = IpReport::error(
                id,
                started.elapsed().as_millis() as u64,
                "DEADLINE_EXCEEDED",
            )
            .at("IP_ECHO", "DEADLINE_EXCEEDED");
            row.state = "timeout".into();
            row
        }
    }
}

pub async fn collect_host_ip(host: &HostConfig, opts: &RunnerOptions) -> IpOutput {
    let started = Instant::now();
    let report = if host.local {
        bounded_local_ip(&host.id, opts.host_timeout).await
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
                    return IpReport::error(&host.id, 0, "BUDGET_EXHAUSTED")
                        .at("QUEUE", "BUDGET_EXHAUSTED");
                }
                let remaining = fleet_deadline.saturating_duration_since(now);
                let permit = match tokio::time::timeout(remaining, sem.acquire_owned()).await {
                    Ok(Ok(p)) => p,
                    _ => {
                        return IpReport::error(&host.id, 0, "BUDGET_EXHAUSTED")
                            .at("QUEUE", "BUDGET_EXHAUSTED");
                    }
                };
                let remaining = fleet_deadline.saturating_duration_since(Instant::now());
                let report = if remaining.is_zero() {
                    IpReport::error(&host.id, 0, "BUDGET_EXHAUSTED").at("QUEUE", "BUDGET_EXHAUSTED")
                } else if host.local {
                    bounded_local_ip(&host.id, opts.host_timeout.min(remaining)).await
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
            Err(_) => results.push(
                IpReport::error(
                    host_id,
                    started.elapsed().as_millis() as u64,
                    "COLLECTION_FAILED",
                )
                .at("COLLECTOR", "COLLECTION_FAILED"),
            ),
        }
    }
    IpOutput::new(Scope::Fleet, started.elapsed().as_millis() as u64, results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stream_limits_are_independent_of_pipe_capacity() {
        let mut capture = Capture::default();
        let (_writer, open_stderr) = tokio::io::duplex(1);
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            capture.read(
                &b"12345"[..],
                open_stderr,
                4,
                2,
                std::future::pending::<std::io::Result<()>>(),
            ),
        )
        .await
        .expect("stderr is deliberately open");
        assert!(matches!(result, Err(CaptureError::OutputLimit)));
        assert_eq!(capture.stdout.len(), 5);

        let mut capture = Capture::default();
        let noisy = vec![b'x'; 1024 * 1024];
        capture
            .read(&b"1234"[..], &noisy[..], 4, 2, std::future::ready(Ok(())))
            .await
            .unwrap();
        assert_eq!(capture.stdout, b"1234");
        assert_eq!(capture.stderr, b"xx");
    }

    #[tokio::test]
    async fn capture_keeps_diagnostics_queued_on_exit() {
        use tokio::io::AsyncWriteExt;
        let mut capture = Capture::default();
        let (mut writer, stderr) = tokio::io::duplex(64);
        let exit = async {
            writer.write_all(b"denied").await?;
            Ok(7)
        };
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            capture.read(&b"ok"[..], stderr, 2, 4, exit),
        )
        .await
        .expect("diagnostic stream is deliberately open")
        .unwrap();
        assert_eq!(result, 7);
        assert_eq!(capture.stdout, b"ok");
        assert_eq!(capture.stderr, b"deni");
    }

    #[test]
    fn remote_ip_command_requests_observation_timestamps() {
        let opts = RunnerOptions {
            use_openssh_flags: false,
            ..Default::default()
        };
        let args: Vec<String> = build_ssh_command_for(&opts, "tokyo", IP_REMOTE_COMMAND)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["tokyo", "joons-check ip --json --with-observed-at"]);
    }

    #[test]
    fn default_host_probe_bounds_avoid_offline_stalls() {
        let opts = RunnerOptions {
            use_openssh_flags: true,
            host_timeout: HOST_TIMEOUT,
            fleet_budget: FLEET_BUDGET,
            max_concurrency: MAX_CONCURRENCY,
            ..Default::default()
        };
        assert!(
            opts.host_timeout <= Duration::from_secs(4),
            "per-host deadline must bound unresponsive hosts"
        );
        assert!(
            opts.fleet_budget <= Duration::from_secs(5),
            "fleet deadline must bound total wait"
        );
        assert!(
            opts.max_concurrency >= 8,
            "six online hosts plus two offline hosts must start together"
        );
        let args: Vec<String> = build_ssh_command_for(&opts, "tokyo", FIXED_REMOTE_COMMAND)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let connect = args
            .iter()
            .find_map(|a| a.strip_prefix("ConnectTimeout="))
            .expect("ConnectTimeout flag present")
            .parse::<u64>()
            .expect("integer ConnectTimeout");
        assert!(Duration::from_secs(connect) <= HOST_TIMEOUT);
    }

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
