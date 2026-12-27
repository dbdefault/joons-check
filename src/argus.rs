//! Read aggregate counters through the official Argus MCP client in its own
//! Windows session. The public tool has no arbitrary command or file input.
use std::sync::{Arc, LazyLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[cfg(any(windows, test))]
mod account;
#[cfg(any(windows, test))]
mod bridge;
#[cfg(windows)]
mod desktop;
#[cfg(any(windows, test))]
mod image;
pub(crate) mod query;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum View {
    #[default]
    Overview,
    #[serde(rename = "history_1h")]
    Hour,
    #[serde(rename = "history_24h")]
    Day,
    #[serde(rename = "history_7d")]
    Week,
    #[serde(rename = "history_30d")]
    Month,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    #[serde(default)]
    view: View,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ErrorCode {
    IsolatedProbe,
    WindowsOnly,
    NotInstalled,
    SessionRequired,
    NotRunning,
    AccessDisabled,
    AccessDenied,
    Busy,
    NoHistory,
    InvalidReply,
    Timeout,
    Unavailable,
}

/// Only these numeric counters may leave the desktop. In particular, there
/// are no fields holding application, disk, adapter, user or machine names.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Overview {
    sample_age_seconds: f64,
    uptime_hours: f64,
    cpu_percent: f64,
    cpu_logical_processors: u32,
    memory_total_mib: f64,
    memory_used_mib: f64,
    memory_used_percent: f64,
    process_count: u32,
    gpu_peak_percent: Option<f64>,
    history_recording: bool,
    history_from_epoch_s: Option<i64>,
    history_to_epoch_s: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Metric {
    mean: Vec<Option<f64>>,
    max: Vec<Option<f64>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct History {
    bucket_seconds: u32,
    at_epoch_s: Vec<i64>,
    gaps: u32,
    cpu_percent: Option<Metric>,
    gpu_percent: Option<Metric>,
    memory_used_mib: Option<Metric>,
    memory_total_mib: Option<Metric>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Reading {
    Ok { data: Data },
    Unavailable { error_code: ErrorCode },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Data {
    Overview(Overview),
    History(Box<History>),
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Report {
    schema_version: u8,
    view: View,
    #[serde(flatten)]
    reading: Reading,
}

fn report(view: View, result: Result<Data, ErrorCode>) -> Report {
    let reading = match result {
        Ok(data) => Reading::Ok { data },
        Err(error_code) => Reading::Unavailable { error_code },
    };
    Report {
        schema_version: 1,
        view,
        reading,
    }
}

pub(crate) fn probe() -> Report {
    report(View::Overview, Err(ErrorCode::IsolatedProbe))
}

pub(crate) async fn read(input: Input) -> Report {
    #[cfg(windows)]
    let result = desktop::read(input.view).await;
    #[cfg(not(windows))]
    let result = Err(ErrorCode::WindowsOnly);
    report(input.view, result)
}

pub(crate) static OUTPUT_SCHEMA: LazyLock<Arc<Map<String, Value>>> = LazyLock::new(|| {
    let schema = schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<Report>();
    let Value::Object(map) = schema.to_value() else {
        unreachable!("Argus schema must be an object");
    };
    Arc::new(map)
});

/// Companion entry point. The PID is a local lifetime guard, never MCP input.
#[cfg(windows)]
pub async fn run_session(pid: u32) -> std::io::Result<()> {
    desktop::serve(pid).await
}
