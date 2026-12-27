//! Public IP and location check.
//!
//! External IP: pure `curl` command against a public echo service.
//! Location: DB-IP Lite MMDB (CC BY 4.0, no key) read with the
//! `maxminddb` reader library. No custom geolocation logic; the
//! database result is returned as-is plus a china/global zone label
//! derived only from the database country code.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::SCHEMA_VERSION;
use crate::schema::Scope;

pub const ATTRIBUTION: &str = "IP geolocation by DB-IP (CC BY 4.0)";
pub const ECHO_URL: &str = "https://icanhazip.com";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IpReport {
    pub id: String,
    pub elapsed_ms: u64,
    pub state: String,
    pub public_ip: Option<String>,
    pub country_code: Option<String>,
    pub country_name: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// "china" when the database country is CN, "global" otherwise,
    /// "unknown" when location could not be determined.
    pub zone: String,
    pub source: String,
    pub attribution: String,
    pub error: Option<String>,
    /// MCP and human-readable CLI diagnostics. Omitted on the v1 SSH wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_epoch_s: Option<u64>,
}

impl IpReport {
    pub fn error(id: impl Into<String>, elapsed_ms: u64, error: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            elapsed_ms,
            state: "error".to_string(),
            public_ip: None,
            country_code: None,
            country_name: None,
            region: None,
            city: None,
            latitude: None,
            longitude: None,
            zone: "unknown".to_string(),
            source: "dbip-city-lite".to_string(),
            attribution: ATTRIBUTION.to_string(),
            error: Some(error.into()),
            failure_phase: None,
            error_code: None,
            http_status: None,
            observed_at_epoch_s: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs()),
        }
    }
    /// Stages come from the parent process, never the SSH peer or its stderr.
    pub(crate) fn at(mut self, phase: &str, code: &str) -> Self {
        self.failure_phase = Some(phase.into());
        self.error_code = Some(code.into());
        self
    }

    /// Older peers only send the original error string. Decode the known
    /// collector messages after a successful RPC, without guessing from an
    /// arbitrary error containing a status number or an SSH diagnostic.
    pub(crate) fn measurement(mut self) -> Self {
        let Some(reason) = self.error.as_deref() else {
            return self;
        };
        if let Some(status) = reason.strip_prefix("echo HTTP ").and_then(http_status)
            && !(200..300).contains(&status)
        {
            self.http_status = Some(status);
            return self.at("IP_ECHO_HTTP", "HTTP_ERROR");
        }
        let code = reason
            .strip_prefix("curl exited ")
            .map(|v| v.strip_prefix("exit status: ").unwrap_or(v));
        let (phase, error) = match (reason, code) {
            (_, Some("6")) => ("IP_ECHO_DNS", "NAME_RESOLUTION_FAILED"),
            (_, Some("7")) => ("IP_ECHO_CONNECT", "TRANSPORT_FAILED"),
            (_, Some("22")) => ("IP_ECHO_HTTP", "HTTP_ERROR"),
            (_, Some("35" | "51" | "60" | "77")) => ("IP_ECHO_TLS", "TLS_FAILED"),
            ("curl timed out", _) | (_, Some("28")) => ("IP_ECHO", "DEADLINE_EXCEEDED"),
            ("curl not found", _) => ("IP_ECHO", "EXECUTABLE_NOT_FOUND"),
            ("echo service returned invalid IPv4", _) => ("IP_ECHO", "INVALID_RESPONSE"),
            (s, _) if s.starts_with("curl ") => ("IP_ECHO", "ECHO_FAILED"),
            (s, _) if s.starts_with("DB-IP Lite MMDB not installed") => {
                ("GEOLOCATION", "MMDB_MISSING")
            }
            (s, _) if s.starts_with("MMDB open failed:") => ("GEOLOCATION", "MMDB_OPEN_FAILED"),
            (s, _) if s.starts_with("MMDB lookup failed:") => ("GEOLOCATION", "MMDB_LOOKUP_FAILED"),
            ("IP not found in DB-IP Lite database", _) => ("GEOLOCATION", "MMDB_NO_MATCH"),
            _ => ("COLLECTOR", "COLLECTION_FAILED"),
        };
        self.at(phase, error)
    }

    pub(crate) fn valid_measurement(&self) -> bool {
        let measured = self
            .public_ip
            .as_deref()
            .is_some_and(|s| s.parse::<std::net::Ipv4Addr>().is_ok());
        let failed = self.error.as_ref().is_some_and(|s| !s.trim().is_empty());
        match self.state.as_str() {
            "ok" => {
                measured
                    && self.error.is_none()
                    && self.zone == zone_for(self.country_code.as_deref())
            }
            "partial" => {
                measured && failed && self.zone == "unknown" && self.country_code.is_none()
            }
            "error" | "timeout" => {
                self.public_ip.is_none()
                    && failed
                    && self.zone == "unknown"
                    && self.country_code.is_none()
            }
            _ => false,
        }
    }

    pub fn clear_diagnostics(&mut self) {
        self.failure_phase = None;
        self.error_code = None;
        self.http_status = None;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IpOutput {
    pub schema_version: u32,
    pub scope: Scope,
    pub elapsed_ms: u64,
    pub results: Vec<IpReport>,
}

impl IpOutput {
    pub fn new(scope: Scope, elapsed_ms: u64, results: Vec<IpReport>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            scope,
            elapsed_ms,
            results,
        }
    }
}

#[derive(Debug, Deserialize)]
struct DbipRecord {
    country: Option<DbipCountry>,
    city: Option<DbipCity>,
    subdivisions: Option<Vec<DbipSubdivision>>,
    location: Option<DbipLocation>,
}
#[derive(Debug, Deserialize)]
struct DbipCountry {
    iso_code: Option<String>,
    names: Option<std::collections::HashMap<String, String>>,
}
#[derive(Debug, Deserialize)]
struct DbipCity {
    names: Option<std::collections::HashMap<String, String>>,
}
#[derive(Debug, Deserialize)]
struct DbipSubdivision {
    names: Option<std::collections::HashMap<String, String>>,
}
#[derive(Debug, Deserialize)]
struct DbipLocation {
    latitude: Option<f64>,
    longitude: Option<f64>,
}

fn en(names: &Option<std::collections::HashMap<String, String>>) -> Option<String> {
    names.as_ref().and_then(|m| m.get("en").cloned())
}

pub fn zone_for(country_code: Option<&str>) -> &'static str {
    match country_code {
        Some("CN") => "china",
        Some(_) => "global",
        None => "unknown",
    }
}

pub fn mmdb_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("JOONS_DBIP_MMDB")
        && !p.is_empty()
    {
        v.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        v.push(dir.join("dbip-city-lite.mmdb"));
    }
    if let Ok(home) = std::env::var("HOME") {
        v.push(PathBuf::from(&home).join(".local/share/joons-check/dbip-city-lite.mmdb"));
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        v.push(PathBuf::from(appdata).join("joons-check/dbip-city-lite.mmdb"));
    }
    v.push(PathBuf::from(
        "/usr/local/share/joons-check/dbip-city-lite.mmdb",
    ));
    v
}

fn http_status(s: &str) -> Option<u16> {
    if s.len() != 3 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|status| (100..600).contains(status))
}

async fn public_ip() -> Result<IpAddr, String> {
    // Keep curl's final HTTP status separate from the untrusted response.
    // Do not return headers, response bodies, curl diagnostics or proxy details.
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        crate::background_async("curl")
            .args([
                "-q",
                "-4",
                "-fsS",
                "--max-time",
                "4",
                "--max-filesize",
                "1024",
                "--write-out",
                "\\nJOONS_HTTP:%{http_code}",
                ECHO_URL,
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "curl timed out".to_string())?
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "curl not found".to_string()
        } else {
            "curl failed to run".to_string()
        }
    })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, status) = text
        .trim_end()
        .rsplit_once("\nJOONS_HTTP:")
        .map(|(body, s)| (body, http_status(s)))
        .unwrap_or_else(|| {
            (
                "",
                text.trim()
                    .strip_prefix("JOONS_HTTP:")
                    .and_then(http_status),
            )
        });
    if let Some(n) = status
        && !(200..300).contains(&n)
    {
        return Err(format!("echo HTTP {n}"));
    }
    if !out.status.success() {
        return Err(match out.status.code() {
            Some(code) => format!("curl exited {code}"),
            None => "curl terminated".to_string(),
        });
    }
    parse_echo(if status.is_some() { body } else { &text })
}

fn parse_echo(text: &str) -> Result<IpAddr, String> {
    text.trim()
        .parse::<std::net::Ipv4Addr>()
        .map(IpAddr::V4)
        .map_err(|_| "echo service returned invalid IPv4".to_owned())
}

type CachedMmdb = (
    PathBuf,
    u64,
    Option<SystemTime>,
    Arc<maxminddb::Reader<Vec<u8>>>,
);

fn cached_mmdb_reader(
    path: &Path,
) -> Result<Arc<maxminddb::Reader<Vec<u8>>>, maxminddb::MaxMindDbError> {
    static CACHE: OnceLock<Mutex<Option<CachedMmdb>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let modified = meta.and_then(|m| m.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((cp, cl, cm, reader)) = guard.as_ref()
        && cp == path
        && *cl == len
        && *cm == modified
    {
        return Ok(Arc::clone(reader));
    }
    let reader = Arc::new(maxminddb::Reader::open_readfile(path)?);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((path.to_path_buf(), len, modified, Arc::clone(&reader)));
    }
    Ok(reader)
}

pub async fn collect_local_ip(id: &str) -> IpOutput {
    let started = Instant::now();
    let report = collect_local_ip_report(id).await;
    IpOutput::new(
        Scope::Local,
        started.elapsed().as_millis() as u64,
        vec![report],
    )
}

pub(crate) async fn collect_local_ip_report(id: &str) -> IpReport {
    let started = Instant::now();
    let report = match public_ip().await {
        Err(e) => IpReport::error(id, started.elapsed().as_millis() as u64, e),
        Ok(ip) => {
            let mut report = IpReport::error(id, 0, "");
            report.public_ip = Some(ip.to_string());
            report.error = None;
            let path = mmdb_candidates().into_iter().find(|p| p.exists());
            match path {
                None => {
                    report.state = "partial".to_string();
                    report.error = Some(
                        "DB-IP Lite MMDB not installed; download dbip-city-lite MMDB (CC BY 4.0) and set JOONS_DBIP_MMDB".to_string(),
                    );
                }
                Some(path) => match cached_mmdb_reader(&path) {
                    Err(e) => {
                        report.state = "partial".to_string();
                        report.error = Some(format!("MMDB open failed: {e}"));
                    }
                    Ok(reader) => match reader.lookup(ip).and_then(|r| r.decode::<DbipRecord>()) {
                        Ok(Some(rec)) => {
                            report.state = "ok".to_string();
                            if let Some(c) = &rec.country {
                                report.country_code = c.iso_code.clone();
                                report.country_name = en(&c.names);
                            }
                            report.city = rec.city.as_ref().and_then(|c| en(&c.names));
                            report.region = rec
                                .subdivisions
                                .as_ref()
                                .and_then(|s| s.first())
                                .and_then(|s| en(&s.names));
                            if let Some(loc) = &rec.location {
                                report.latitude = loc.latitude;
                                report.longitude = loc.longitude;
                            }
                            report.zone = zone_for(report.country_code.as_deref()).to_string();
                        }
                        Ok(None) => {
                            report.state = "partial".to_string();
                            report.error = Some("IP not found in DB-IP Lite database".to_string());
                        }
                        Err(e) => {
                            report.state = "partial".to_string();
                            report.error = Some(format!("MMDB lookup failed: {e}"));
                        }
                    },
                },
            }
            report.elapsed_ms = started.elapsed().as_millis() as u64;
            report
        }
    };
    report.measurement()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn echo_requires_ipv4() {
        assert_eq!(
            parse_echo("192.0.2.1\r\n").unwrap().to_string(),
            "192.0.2.1"
        );
        for bad in ["::1", "::ffff:192.0.2.1", "invalid", ""] {
            assert!(parse_echo(bad).is_err());
        }
    }
    #[test]
    fn zone_labels() {
        assert_eq!(zone_for(Some("CN")), "china");
        assert_eq!(zone_for(Some("US")), "global");
        assert_eq!(zone_for(Some("KR")), "global");
        assert_eq!(zone_for(None), "unknown");
    }

    #[test]
    fn collector_messages_do_not_imply_an_unobserved_http_status() {
        for (message, phase, code) in [
            ("curl exited exit status: 22", "IP_ECHO_HTTP", "HTTP_ERROR"),
            ("curl exited 6", "IP_ECHO_DNS", "NAME_RESOLUTION_FAILED"),
            ("curl exited 7", "IP_ECHO_CONNECT", "TRANSPORT_FAILED"),
            ("curl exited 60", "IP_ECHO_TLS", "TLS_FAILED"),
            ("curl not found", "IP_ECHO", "EXECUTABLE_NOT_FOUND"),
            (
                "DB-IP Lite MMDB not installed; fixture",
                "GEOLOCATION",
                "MMDB_MISSING",
            ),
            (
                "IP not found in DB-IP Lite database",
                "GEOLOCATION",
                "MMDB_NO_MATCH",
            ),
            (
                "MMDB lookup failed: HTTP 502",
                "GEOLOCATION",
                "MMDB_LOOKUP_FAILED",
            ),
            ("echo HTTP 403 extra", "COLLECTOR", "COLLECTION_FAILED"),
            ("echo HTTP 200", "COLLECTOR", "COLLECTION_FAILED"),
            ("echo HTTP 000", "COLLECTOR", "COLLECTION_FAILED"),
            ("error: echo HTTP 403", "COLLECTOR", "COLLECTION_FAILED"),
        ] {
            let row = IpReport::error("fixture", 1, message).measurement();
            assert_eq!(row.failure_phase.as_deref(), Some(phase), "{message}");
            assert_eq!(row.error_code.as_deref(), Some(code), "{message}");
            assert_eq!(row.http_status, None);
        }
    }

    #[test]
    fn remote_egress_requires_a_measurement_and_consistent_zone() {
        let mut row = IpReport::error("worker", 1, "fixture");
        assert!(row.valid_measurement());
        row.state = "ok".into();
        row.error = None;
        assert!(!row.valid_measurement());
        row.public_ip = Some("192.0.2.9".into());
        assert!(row.valid_measurement());
        row.country_code = Some("CN".into());
        assert!(!row.valid_measurement());
        row.zone = "china".into();
        assert!(row.valid_measurement());
        row.state = "partial".into();
        assert!(!row.valid_measurement());
    }
}
