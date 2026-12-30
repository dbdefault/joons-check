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

const VIEW_VALUES: &str =
    "view must be one of: overview, history_1h, history_24h, history_7d, history_30d";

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

#[derive(Debug)]
pub(crate) struct Input {
    view: View,
}

impl Input {
    pub(crate) fn parse(value: Value) -> Result<Self, String> {
        let Some(raw) = value.as_object() else {
            return Err("arguments must be an object with an optional view".into());
        };
        if raw.keys().any(|key| key != "view") {
            return Err(
                "unsupported argument; check.argus accepts only the optional view field".into(),
            );
        }
        let view = match raw.get("view") {
            None => View::default(),
            Some(Value::String(name)) => match name.as_str() {
                "overview" => View::Overview,
                "history_1h" => View::Hour,
                "history_24h" => View::Day,
                "history_7d" => View::Week,
                "history_30d" => View::Month,
                _ => return Err(VIEW_VALUES.into()),
            },
            Some(_) => return Err(VIEW_VALUES.into()),
        };
        Ok(Self { view })
    }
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

impl ErrorCode {
    pub(super) fn message(self) -> Option<&'static str> {
        match self {
            Self::IsolatedProbe => None,
            Self::WindowsOnly => {
                Some("Argus monitoring is only available on Windows hosts (such as JOONS-BRAIN).")
            }
            Self::NotInstalled => Some("Argus is not installed on this Windows host."),
            Self::SessionRequired => Some(
                "Start Argus and the local session companion on the signed-in Windows desktop.",
            ),
            Self::NotRunning => Some("Argus is not running on the selected Windows host."),
            Self::AccessDisabled => {
                Some("AI access is disabled in Argus settings. Enable it on the Windows host.")
            }
            Self::AccessDenied => Some(
                "Access to Argus was denied. Verify the account, desktop session and installation directories.",
            ),
            Self::Busy => Some("Argus is busy. Retry after the current request completes."),
            Self::NoHistory => {
                Some("No recorded Argus history is available for the requested range.")
            }
            Self::InvalidReply => Some("Argus returned an invalid or incomplete response."),
            Self::Timeout => Some("Argus did not respond before the timeout."),
            Self::Unavailable => {
                Some("Argus monitoring is unavailable on the selected Windows host.")
            }
        }
    }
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
    Ok {
        data: Data,
    },
    Unavailable {
        error_code: ErrorCode,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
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
        Err(error_code) => Reading::Unavailable {
            error_code,
            message: error_code.message().map(str::to_owned),
        },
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unavailable_reports_explain_the_failure_without_probe_message() {
        for (code, message) in [
            (
                ErrorCode::WindowsOnly,
                "Argus monitoring is only available on Windows hosts (such as JOONS-BRAIN).",
            ),
            (
                ErrorCode::NotInstalled,
                "Argus is not installed on this Windows host.",
            ),
            (
                ErrorCode::Timeout,
                "Argus did not respond before the timeout.",
            ),
            (
                ErrorCode::Busy,
                "Argus is busy. Retry after the current request completes.",
            ),
        ] {
            let value = serde_json::to_value(report(View::Overview, Err(code))).unwrap();
            assert_eq!(value["state"], "unavailable");
            assert_eq!(value["message"], message);
            assert_eq!(value["error_code"], serde_json::to_value(code).unwrap());
        }
        let probe = serde_json::to_value(probe()).unwrap();
        assert!(probe.get("message").is_none());
        assert_eq!(probe["error_code"], "ISOLATED_PROBE");
    }

    #[test]
    fn invalid_view_names_every_allowed_value_without_echoing_input() {
        for bad in [
            json!({"view": "secret-example"}),
            json!({"view": 65535}),
            json!({"view": null}),
            json!({"view": ["history_1h"]}),
        ] {
            let error = Input::parse(bad).unwrap_err();
            assert_eq!(
                error,
                "view must be one of: overview, history_1h, history_24h, history_7d, history_30d"
            );
            assert!(!error.contains("secret-example"));
        }
        for view in [
            "overview",
            "history_1h",
            "history_24h",
            "history_7d",
            "history_30d",
        ] {
            assert!(Input::parse(json!({"view": view})).is_ok());
        }
    }
}
