//! Only these ten reads can be issued. Validate again at the desktop boundary.
#[cfg(any(windows, test))]
use super::ErrorCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
    #[default]
    GetOverview,
    ListProcesses,
    GetProcess,
    ListHistoryMetrics,
    GetHistorySeries,
    FindHistoryEvents,
    GetHistoryProcesses,
    GetHistoryMoment,
    ListServices,
    ListStartupItems,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Sort {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
    CpuPeak,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ServiceState {
    All,
    Running,
    Stopped,
}

#[derive(Debug, Serialize)]
pub(crate) struct Query {
    #[serde(default)]
    pub operation: Operation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort_by: Option<Sort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_name: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name_contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<ServiceState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_epoch_s: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_epoch_s: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at_epoch_s: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<usize>,
}
const DAY: i64 = 86400;
const FIELDS: [&str; 13] = [
    "operation",
    "pid",
    "limit",
    "offset",
    "sort_by",
    "by_name",
    "name_contains",
    "state",
    "from_epoch_s",
    "to_epoch_s",
    "at_epoch_s",
    "keys",
    "points",
];
const OPERATION_VALUES: &str = "operation must be one of: get_overview, list_processes, get_process, list_history_metrics, get_history_series, find_history_events, get_history_processes, get_history_moment, list_services, list_startup_items";
const SORT_VALUES: &str = "sort_by must be one of: cpu, memory, disk, network, gpu, cpuPeak";
const STATE_VALUES: &str = "state must be one of: all, running, stopped";
const KEY_VALUES: &str = "keys must contain 1 to 8 unique metric keys of at most 32 characters each; use list_history_metrics for valid keys";

pub(super) fn global_key(key: &str) -> bool {
    matches!(
        key,
        "cpu"
            | "cpuPeak"
            | "cpuKernel"
            | "cpuClock"
            | "cpuPower"
            | "cpuTemp"
            | "cpuVoltage"
            | "memUsed"
            | "memTotal"
            | "commitUsed"
            | "commitLimit"
            | "memCached"
            | "memCompressed"
            | "pagedPool"
            | "nonpagedPool"
            | "memoryTemp"
            | "processes"
            | "threads"
            | "handles"
            | "diskRead"
            | "diskWrite"
            | "netReceive"
            | "netSend"
            | "gpu"
            | "battery"
            | "batteryRate"
            | "batteryVoltage"
            | "batteryTemp"
    )
}

pub(super) fn device_field(group: &str, field: &str) -> bool {
    match group {
        "disk" => matches!(field, "read" | "write" | "active" | "response" | "temp"),
        "nic" => matches!(field, "receive" | "send"),
        "gpu" => matches!(
            field,
            "util"
                | "dedicated"
                | "shared"
                | "dedicatedTotal"
                | "sharedTotal"
                | "temp"
                | "power"
                | "clock"
                | "fan"
                | "hotspot"
                | "memoryTemp"
        ),
        "fan" => field == "rpm",
        _ => false,
    }
}
pub(super) fn metric_key(key: &str) -> bool {
    if global_key(key) {
        return true;
    }
    let mut it = key.split('.');
    let (Some(group), Some(n), Some(field), None) = (it.next(), it.next(), it.next(), it.next())
    else {
        return false;
    };
    device_field(group, field) && n.parse::<u8>().is_ok_and(|v| n == v.to_string())
}
fn epoch(t: i64) -> bool {
    (946_684_800..=4_102_444_800).contains(&t)
}

impl Query {
    pub(crate) fn parse(value: Value) -> Result<Self, String> {
        let Some(raw) = value.as_object() else {
            return Err("arguments must be an object".into());
        };
        if raw.keys().any(|key| !FIELDS.contains(&key.as_str())) {
            return Err(
                "unsupported argument; check.argus_query accepts only its documented fields".into(),
            );
        }
        if raw.values().any(Value::is_null) {
            return Err("optional fields must be omitted instead of null".into());
        }
        let operation = match raw.get("operation") {
            None => Operation::GetOverview,
            Some(Value::String(name)) => match name.as_str() {
                "get_overview" => Operation::GetOverview,
                "list_processes" => Operation::ListProcesses,
                "get_process" => Operation::GetProcess,
                "list_history_metrics" => Operation::ListHistoryMetrics,
                "get_history_series" => Operation::GetHistorySeries,
                "find_history_events" => Operation::FindHistoryEvents,
                "get_history_processes" => Operation::GetHistoryProcesses,
                "get_history_moment" => Operation::GetHistoryMoment,
                "list_services" => Operation::ListServices,
                "list_startup_items" => Operation::ListStartupItems,
                _ => return Err(OPERATION_VALUES.into()),
            },
            Some(_) => return Err(OPERATION_VALUES.into()),
        };
        let pid = match raw.get("pid") {
            None => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or("pid must be an integer between 0 and 4294967295")?,
            ),
        };
        let limit = match raw.get("limit") {
            None => None,
            Some(value) => {
                let max = if operation == Operation::FindHistoryEvents {
                    50
                } else {
                    100
                };
                let valid = value
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .filter(|v| (1..=max).contains(v));
                Some(valid.ok_or_else(|| {
                    if max == 50 {
                        "limit must be an integer between 1 and 50 for find_history_events"
                            .to_string()
                    } else {
                        "limit must be an integer between 1 and 100".to_string()
                    }
                })?)
            }
        };
        let offset = match raw.get("offset") {
            None => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .filter(|v| *v <= 10000)
                    .ok_or("offset must be an integer between 0 and 10000")?,
            ),
        };
        let sort_by = match raw.get("sort_by") {
            None => None,
            Some(Value::String(name)) => Some(match name.as_str() {
                "cpu" => Sort::Cpu,
                "memory" => Sort::Memory,
                "disk" => Sort::Disk,
                "network" => Sort::Network,
                "gpu" => Sort::Gpu,
                "cpuPeak" => Sort::CpuPeak,
                _ => return Err(SORT_VALUES.into()),
            }),
            Some(_) => return Err(SORT_VALUES.into()),
        };
        let by_name = match raw.get("by_name") {
            None => None,
            Some(value) => Some(value.as_bool().ok_or("by_name must be true or false")?),
        };
        let name_contains = match raw.get("name_contains") {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .ok_or("name_contains must be 1 to 48 ASCII characters")?
                    .to_owned(),
            ),
        };
        let state = match raw.get("state") {
            None => None,
            Some(Value::String(name)) => Some(match name.as_str() {
                "all" => ServiceState::All,
                "running" => ServiceState::Running,
                "stopped" => ServiceState::Stopped,
                _ => return Err(STATE_VALUES.into()),
            }),
            Some(_) => return Err(STATE_VALUES.into()),
        };
        let timestamp = |key: &str| -> Result<Option<i64>, String> {
            match raw.get(key) {
                None => Ok(None),
                Some(value) => value
                    .as_i64()
                    .map(Some)
                    .ok_or_else(|| format!("{key} must be an integer Unix timestamp in seconds")),
            }
        };
        let from_epoch_s = timestamp("from_epoch_s")?;
        let to_epoch_s = timestamp("to_epoch_s")?;
        let at_epoch_s = timestamp("at_epoch_s")?;
        let keys = match raw.get("keys") {
            None => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| KEY_VALUES.to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(_) => return Err(KEY_VALUES.into()),
        };
        let points = match raw.get("points") {
            None => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or("points must be an integer between 1 and 200")?,
            ),
        };
        let q = Self {
            operation,
            pid,
            limit,
            offset,
            sort_by,
            by_name,
            name_contains,
            state,
            from_epoch_s,
            to_epoch_s,
            at_epoch_s,
            keys,
            points,
        };
        q.validate(OffsetDateTime::now_utc().unix_timestamp())?;
        Ok(q)
    }

    pub fn row_limit(&self) -> usize {
        use Operation::*;
        self.limit.unwrap_or(match self.operation {
            ListServices | ListStartupItems => 50,
            FindHistoryEvents => 20,
            _ => 15,
        })
    }

    fn validate(&self, now: i64) -> Result<(), String> {
        use Operation::*;
        let op = self.operation;
        let process = matches!(op, ListProcesses | GetHistoryProcesses);
        let range = matches!(
            op,
            ListHistoryMetrics | GetHistorySeries | FindHistoryEvents | GetHistoryProcesses
        );
        let service = op == ListServices;
        let series = op == GetHistorySeries;
        let offset = self.offset.unwrap_or(0);
        let limit = self.row_limit();
        if self.pid.is_some() != (op == GetProcess) {
            return Err(if op == GetProcess {
                "pid is required for get_process".into()
            } else {
                "pid is only allowed for get_process".into()
            });
        }
        if self.at_epoch_s.is_some() != (op == GetHistoryMoment) {
            return Err(if op == GetHistoryMoment {
                "at_epoch_s is required for get_history_moment".into()
            } else {
                "at_epoch_s is only allowed for get_history_moment".into()
            });
        }
        if self.at_epoch_s.is_some_and(|t| !epoch(t) || t > now) {
            return Err("at_epoch_s must be a UTC Unix timestamp from 946684800 through 4102444800 and not in the future".into());
        }
        if self.limit.is_some()
            && !matches!(
                op,
                ListProcesses
                    | GetHistoryProcesses
                    | GetHistoryMoment
                    | FindHistoryEvents
                    | ListServices
                    | ListStartupItems
            )
        {
            return Err("limit is only allowed for list_processes, get_history_processes, get_history_moment, find_history_events, list_services, or list_startup_items".into());
        }
        if !(1..=100).contains(&limit) {
            return Err("limit must be an integer between 1 and 100".into());
        }
        if op == FindHistoryEvents && limit > 50 {
            return Err("limit must be an integer between 1 and 50 for find_history_events".into());
        }
        if self.offset.is_some() && !matches!(op, ListStartupItems | ListServices) {
            return Err("offset is only allowed for list_services or list_startup_items".into());
        }
        if offset > 10000 {
            return Err("offset must be an integer between 0 and 10000".into());
        }
        if service && offset + limit > 300 {
            return Err("offset plus limit must not exceed 300 for list_services".into());
        }
        if self.sort_by.is_some() && !process {
            return Err(
                "sort_by is only allowed for list_processes or get_history_processes".into(),
            );
        }
        if self.sort_by == Some(Sort::CpuPeak) && op != GetHistoryProcesses {
            return Err("sort_by cpuPeak is only allowed for get_history_processes".into());
        }
        if self.by_name.is_some() && op != ListProcesses {
            return Err("by_name is only allowed for list_processes".into());
        }
        if self.state.is_some() && !service {
            return Err("state is only allowed for list_services".into());
        }
        if self.name_contains.is_some() && !matches!(op, ListProcesses | ListServices) {
            return Err("name_contains is only allowed for list_processes or list_services".into());
        }
        if (self.from_epoch_s.is_some() || self.to_epoch_s.is_some()) && !range {
            return Err("from_epoch_s and to_epoch_s are only allowed for list_history_metrics, get_history_series, find_history_events, or get_history_processes".into());
        }
        if self.keys.is_some() != series {
            return Err(if series {
                "keys is required for get_history_series".into()
            } else {
                "keys is only allowed for get_history_series".into()
            });
        }
        if self
            .points
            .is_some_and(|v| !series || !(1..=200).contains(&v))
        {
            return Err(if series {
                "points must be an integer between 1 and 200".into()
            } else {
                "points is only allowed for get_history_series".into()
            });
        }
        if let Some(name) = &self.name_contains
            && (!(1..=48).contains(&name.len())
                || !name.as_bytes()[0].is_ascii_alphanumeric()
                || name.contains("..")
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._ -".contains(&b)))
        {
            return Err("name_contains must be 1 to 48 ASCII characters starting with a letter or digit, using only letters, digits, spaces, dots, underscores, or hyphens".into());
        }
        if let Some(keys) = &self.keys
            && (!(1..=8).contains(&keys.len())
                || keys
                    .iter()
                    .enumerate()
                    .any(|(i, k)| k.len() > 32 || !metric_key(k) || keys[..i].contains(k)))
        {
            return Err(KEY_VALUES.into());
        }
        if range {
            let to = self.to_epoch_s.unwrap_or(now);
            if !epoch(to) || to > now {
                return Err("to_epoch_s must be a UTC Unix timestamp from 946684800 through 4102444800 and not in the future".into());
            }
            let from = self.from_epoch_s.unwrap_or(to - DAY);
            if !epoch(from) {
                return Err(
                    "from_epoch_s must be a UTC Unix timestamp from 946684800 through 4102444800"
                        .into(),
                );
            }
            if !(1..=30 * DAY).contains(&(to - from)) {
                return Err(
                    "from_epoch_s and to_epoch_s must span between 1 second and 30 days".into(),
                );
            }
        }
        Ok(())
    }
}

#[cfg(any(windows, test))]
impl Query {
    pub(super) fn params(
        &self,
        now: i64,
        metric_map: Option<&std::collections::BTreeMap<String, String>>,
    ) -> Result<Value, ErrorCode> {
        use Operation::*;
        use serde_json::json;
        use time::format_description::well_known::Rfc3339;
        fn date(t: i64) -> Result<String, ErrorCode> {
            OffsetDateTime::from_unix_timestamp(t)
                .ok()
                .and_then(|d| d.format(&Rfc3339).ok())
                .ok_or(ErrorCode::InvalidReply)
        }
        self.validate(now).map_err(|_| ErrorCode::InvalidReply)?;
        let mut args = json!({});
        let mut op = self.operation;
        match op {
            GetOverview | ListStartupItems => {}
            GetProcess => args["pid"] = json!(self.pid),
            GetHistoryMoment => {
                args["at"] = json!(date(self.at_epoch_s.ok_or(ErrorCode::InvalidReply)?)?);
                args["limit"] = json!(self.row_limit());
            }
            ListServices | ListProcesses => {
                args["limit"] = json!(self.offset.unwrap_or(0) + self.row_limit());
                if let Some(v) = self.sort_by {
                    args["sortBy"] = json!(v)
                }
                if let Some(v) = self.by_name {
                    args["byName"] = json!(v)
                }
                if let Some(v) = self.state {
                    args["state"] = json!(v)
                }
                if let Some(v) = &self.name_contains {
                    args["nameContains"] = json!(v)
                }
            }
            ListHistoryMetrics | GetHistorySeries | FindHistoryEvents | GetHistoryProcesses => {
                let to = self.to_epoch_s.unwrap_or(now);
                args["to"] = json!(date(to)?);
                args["from"] = json!(date(self.from_epoch_s.unwrap_or(to - DAY))?);
                if matches!(op, FindHistoryEvents | GetHistoryProcesses) {
                    args["limit"] = json!(self.row_limit())
                }
                if let Some(v) = self.sort_by {
                    args["sortBy"] = json!(v)
                }
                if let Some(keys) = &self.keys {
                    if metric_map.is_none() && keys.iter().any(|k| !global_key(k)) {
                        op = ListHistoryMetrics;
                    } else {
                        let mut resolved = Vec::new();
                        for k in keys {
                            let raw = if global_key(k) {
                                k
                            } else {
                                metric_map
                                    .and_then(|m| m.get(k))
                                    .ok_or(ErrorCode::NoHistory)?
                            };
                            resolved.push(raw);
                        }
                        args["keys"] = json!(resolved);
                        args["points"] = json!(self.points.unwrap_or(60));
                    }
                }
            }
        }
        Ok(json!({"name":op,"arguments":args}))
    }
}
