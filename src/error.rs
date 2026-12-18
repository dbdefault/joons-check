use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Structured per-host error codes defined by `schema/host-report.schema.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HostErrorCode {
    MetricUnavailable,
    DeadlineExceeded,
    TransportFailed,
    AccessDenied,
    HostKeyRejected,
    IncompatibleSchema,
    CollectorMissing,
    InvalidResponse,
    OutputLimit,
    CollectionFailed,
    BudgetExhausted,
}

impl HostErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MetricUnavailable => "METRIC_UNAVAILABLE",
            Self::DeadlineExceeded => "DEADLINE_EXCEEDED",
            Self::TransportFailed => "TRANSPORT_FAILED",
            Self::AccessDenied => "ACCESS_DENIED",
            Self::HostKeyRejected => "HOST_KEY_REJECTED",
            Self::IncompatibleSchema => "INCOMPATIBLE_SCHEMA",
            Self::CollectorMissing => "COLLECTOR_MISSING",
            Self::InvalidResponse => "INVALID_RESPONSE",
            Self::OutputLimit => "OUTPUT_LIMIT",
            Self::CollectionFailed => "COLLECTION_FAILED",
            Self::BudgetExhausted => "BUDGET_EXHAUSTED",
        }
    }
}

/// Top-level structured errors for invalid requests, configuration, and I/O.
#[derive(Debug, Error)]
pub enum CheckError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("unknown host alias: {0}")]
    UnknownHost(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
