use std::collections::HashSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;

use crate::SCHEMA_VERSION;
use crate::error::{CheckError, HostErrorCode};

/// Validates an identifier against `^[a-z][a-z0-9_-]{0,31}$`.
pub fn is_valid_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Validates a 6-digit YYMMDD revision string.
pub fn is_valid_revision(value: &str) -> bool {
    value.len() == 6 && value.bytes().all(|b| b.is_ascii_digit())
}

/// Validates a 40-character lowercase hexadecimal Git commit SHA.
pub fn is_valid_commit(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validates a UTC RFC 3339 timestamp ending with `Z`.
pub fn is_valid_utc_timestamp(value: &str) -> bool {
    parse_utc_timestamp(value).is_some()
}

pub(crate) fn parse_utc_timestamp(value: &str) -> Option<time::OffsetDateTime> {
    if !value.ends_with('Z') {
        return None;
    }
    time::OffsetDateTime::parse(value, &Rfc3339).ok()
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListOutput {
    pub schema_version: u32,
    pub hosts: Vec<String>,
}

impl ListOutput {
    pub fn new(hosts: Vec<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            hosts,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Local,
    Host,
    Fleet,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusInput {
    #[serde(default)]
    pub scope: Option<Scope>,
    #[serde(default)]
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedStatusRequest {
    Local,
    Host(String),
    Fleet,
}

impl StatusInput {
    pub fn resolve(self) -> Result<ResolvedStatusRequest, CheckError> {
        match (self.scope, self.id) {
            (None, None) | (Some(Scope::Local), None) => Ok(ResolvedStatusRequest::Local),
            (Some(Scope::Fleet), None) => Ok(ResolvedStatusRequest::Fleet),
            (Some(Scope::Host), Some(id)) => {
                if !is_valid_id(&id) {
                    return Err(CheckError::InvalidRequest(format!(
                        "host id '{id}' does not match ^[a-z][a-z0-9_-]{{0,31}}$"
                    )));
                }
                if id == "local" {
                    return Err(CheckError::InvalidRequest(
                        "host id 'local' is reserved; use scope 'local'".to_string(),
                    ));
                }
                Ok(ResolvedStatusRequest::Host(id))
            }
            (Some(Scope::Host), None) => Err(CheckError::InvalidRequest(
                "scope 'host' requires an 'id' field".to_string(),
            )),
            (None, Some(_)) => Err(CheckError::InvalidRequest(
                "'id' requires scope 'host'".to_string(),
            )),
            (Some(Scope::Local), Some(_)) => Err(CheckError::InvalidRequest(
                "scope 'local' does not accept an 'id' field".to_string(),
            )),
            (Some(Scope::Fleet), Some(_)) => Err(CheckError::InvalidRequest(
                "scope 'fleet' does not accept an 'id' field".to_string(),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HostState {
    Ok,
    Partial,
    Timeout,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Linux,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiskInfo {
    pub id: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostReport {
    /// Local-only evidence. Do not change the host wire schema.
    #[serde(skip)]
    #[schemars(skip)]
    pub failure_phase: Option<&'static str>,
    pub id: String,
    pub elapsed_ms: u64,
    pub state: HostState,
    pub platform: Option<Platform>,
    pub revision: Option<String>,
    pub build_commit: Option<String>,
    pub observed_at: Option<String>,
    pub cpu_usage_percent: Option<f64>,
    pub cpu_sample_ms: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    pub uptime_seconds: Option<u64>,
    pub disks: Option<Vec<DiskInfo>>,
    pub error_code: Option<HostErrorCode>,
}

impl HostReport {
    pub fn timeout(id: impl Into<String>, elapsed_ms: u64) -> Self {
        Self {
            id: id.into(),
            elapsed_ms,
            state: HostState::Timeout,
            platform: None,
            revision: None,
            build_commit: None,
            observed_at: None,
            cpu_usage_percent: None,
            cpu_sample_ms: None,
            memory_total_bytes: None,
            memory_available_bytes: None,
            uptime_seconds: None,
            disks: None,
            error_code: Some(HostErrorCode::DeadlineExceeded),
            failure_phase: Some("UNKNOWN"),
        }
    }

    pub fn error(id: impl Into<String>, elapsed_ms: u64, error_code: HostErrorCode) -> Self {
        debug_assert!(
            !matches!(
                error_code,
                HostErrorCode::MetricUnavailable | HostErrorCode::DeadlineExceeded
            ),
            "invalid error_code for error state"
        );
        Self {
            id: id.into(),
            elapsed_ms,
            state: HostState::Error,
            platform: None,
            revision: None,
            build_commit: None,
            observed_at: None,
            cpu_usage_percent: None,
            cpu_sample_ms: None,
            memory_total_bytes: None,
            memory_available_bytes: None,
            uptime_seconds: None,
            disks: None,
            error_code: Some(error_code),
            failure_phase: if error_code == HostErrorCode::BudgetExhausted {
                Some("FLEET_QUEUE")
            } else {
                None
            },
        }
    }

    /// Validates all schema and semantic invariants for a `HostReport`.
    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_id(&self.id) {
            return Err(format!("invalid host id '{}'", self.id));
        }

        let validate_metadata = || -> Result<(), String> {
            if self.platform.is_none() {
                return Err("missing platform".to_string());
            }
            match self.revision.as_deref() {
                Some(rev) if is_valid_revision(rev) => {}
                _ => return Err("invalid or missing revision".to_string()),
            }
            match self.build_commit.as_deref() {
                Some(sha) if is_valid_commit(sha) => {}
                _ => return Err("invalid or missing build_commit".to_string()),
            }
            match self.observed_at.as_deref() {
                Some(ts) if is_valid_utc_timestamp(ts) => {}
                _ => return Err("invalid or missing observed_at".to_string()),
            }
            Ok(())
        };

        let validate_metrics = || -> Result<(), String> {
            if let Some(cpu) = self.cpu_usage_percent
                && (!cpu.is_finite() || !(0.0..=100.0).contains(&cpu))
            {
                return Err("cpu_usage_percent out of range [0, 100]".to_string());
            }
            if let Some(ms) = self.cpu_sample_ms
                && ms < 1
            {
                return Err("cpu_sample_ms must be >= 1".to_string());
            }
            if let (Some(avail), Some(total)) =
                (self.memory_available_bytes, self.memory_total_bytes)
                && avail > total
            {
                return Err("memory_available_bytes exceeds memory_total_bytes".to_string());
            }
            if let Some(disks) = &self.disks {
                let mut seen = HashSet::with_capacity(disks.len());
                for d in disks {
                    if !is_valid_id(&d.id) {
                        return Err(format!("invalid disk id '{}'", d.id));
                    }
                    if !seen.insert(&d.id) {
                        return Err(format!("duplicate disk id '{}'", d.id));
                    }
                    if d.available_bytes > d.total_bytes {
                        return Err(format!(
                            "disk '{}' available_bytes exceeds total_bytes",
                            d.id
                        ));
                    }
                }
            }
            Ok(())
        };

        let all_null = || {
            self.platform.is_none()
                && self.revision.is_none()
                && self.build_commit.is_none()
                && self.observed_at.is_none()
                && self.cpu_usage_percent.is_none()
                && self.cpu_sample_ms.is_none()
                && self.memory_total_bytes.is_none()
                && self.memory_available_bytes.is_none()
                && self.uptime_seconds.is_none()
                && self.disks.is_none()
        };

        match self.state {
            HostState::Ok => {
                if self.error_code.is_some() {
                    return Err("ok state must have null error_code".to_string());
                }
                validate_metadata()?;
                if self.cpu_usage_percent.is_none()
                    || self.cpu_sample_ms.is_none()
                    || self.memory_total_bytes.is_none()
                    || self.memory_available_bytes.is_none()
                    || self.uptime_seconds.is_none()
                    || self.disks.is_none()
                {
                    return Err("ok state requires all metrics to be non-null".to_string());
                }
                validate_metrics()?;
            }
            HostState::Partial => {
                if self.error_code != Some(HostErrorCode::MetricUnavailable) {
                    return Err("partial state requires error_code METRIC_UNAVAILABLE".to_string());
                }
                validate_metadata()?;
                let any_missing = self.cpu_usage_percent.is_none()
                    || self.cpu_sample_ms.is_none()
                    || self.memory_total_bytes.is_none()
                    || self.memory_available_bytes.is_none()
                    || self.uptime_seconds.is_none()
                    || self.disks.is_none();
                if !any_missing {
                    return Err("partial state requires at least one null metric".to_string());
                }
                validate_metrics()?;
            }
            HostState::Timeout => {
                if self.error_code != Some(HostErrorCode::DeadlineExceeded) {
                    return Err("timeout state requires error_code DEADLINE_EXCEEDED".to_string());
                }
                if !all_null() {
                    return Err(
                        "timeout state requires all metadata and metrics to be null".to_string()
                    );
                }
            }
            HostState::Error => {
                match self.error_code {
                    Some(
                        HostErrorCode::TransportFailed
                        | HostErrorCode::AccessDenied
                        | HostErrorCode::HostKeyRejected
                        | HostErrorCode::IncompatibleSchema
                        | HostErrorCode::CollectorMissing
                        | HostErrorCode::InvalidResponse
                        | HostErrorCode::OutputLimit
                        | HostErrorCode::CollectionFailed
                        | HostErrorCode::BudgetExhausted,
                    ) => {}
                    _ => {
                        return Err(
                            "error state requires a valid transport/collection error_code"
                                .to_string(),
                        );
                    }
                }
                if !all_null() {
                    return Err(
                        "error state requires all metadata and metrics to be null".to_string()
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusOutput {
    pub schema_version: u32,
    pub scope: Scope,
    pub elapsed_ms: u64,
    pub results: Vec<HostReport>,
}

impl StatusOutput {
    pub fn new(scope: Scope, elapsed_ms: u64, results: Vec<HostReport>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            scope,
            elapsed_ms,
            results,
        }
    }
}
