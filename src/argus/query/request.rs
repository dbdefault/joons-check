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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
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
    pub(crate) fn parse(value: Value) -> Option<Self> {
        let raw = value.as_object()?;
        if raw.values().any(Value::is_null) {
            return None;
        }
        let q: Self = serde_json::from_value(value).ok()?;
        q.valid(OffsetDateTime::now_utc().unix_timestamp())
            .then_some(q)
    }

    pub fn row_limit(&self) -> usize {
        use Operation::*;
        self.limit.unwrap_or(match self.operation {
            ListServices | ListStartupItems => 50,
            FindHistoryEvents => 20,
            _ => 15,
        })
    }

    fn valid(&self, now: i64) -> bool {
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
        if self.pid.is_some() != (op == GetProcess)
            || self.at_epoch_s.is_some() != (op == GetHistoryMoment)
            || self.at_epoch_s.is_some_and(|t| !epoch(t) || t > now)
            || self.limit.is_some()
                && !matches!(
                    op,
                    ListProcesses
                        | GetHistoryProcesses
                        | GetHistoryMoment
                        | FindHistoryEvents
                        | ListServices
                        | ListStartupItems
                )
            || !(1..=100).contains(&limit)
            || op == FindHistoryEvents && limit > 50
            || self.offset.is_some() && !matches!(op, ListStartupItems | ListServices)
            || offset > 10000
            || service && offset + limit > 300
            || self.sort_by.is_some() && !process
            || self.sort_by == Some(Sort::CpuPeak) && op != GetHistoryProcesses
            || self.by_name.is_some() && op != ListProcesses
            || self.state.is_some() && !service
            || self.name_contains.is_some() && !matches!(op, ListProcesses | ListServices)
            || (self.from_epoch_s.is_some() || self.to_epoch_s.is_some()) && !range
            || self.keys.is_some() != series
            || self
                .points
                .is_some_and(|v| !series || !(1..=200).contains(&v))
        {
            return false;
        }
        if let Some(name) = &self.name_contains
            && (!(1..=48).contains(&name.len())
                || !name.as_bytes()[0].is_ascii_alphanumeric()
                || name.contains("..")
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._ -".contains(&b)))
        {
            return false;
        }
        if let Some(keys) = &self.keys
            && (!(1..=8).contains(&keys.len())
                || keys
                    .iter()
                    .enumerate()
                    .any(|(i, k)| k.len() > 32 || !metric_key(k) || keys[..i].contains(k)))
        {
            return false;
        }
        if range {
            let to = self.to_epoch_s.unwrap_or(now);
            if !epoch(to) || to > now {
                return false;
            }
            let from = self.from_epoch_s.unwrap_or(to - DAY);
            if !epoch(from) || !(1..=30 * DAY).contains(&(to - from)) {
                return false;
            }
        }
        true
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
        if !self.valid(now) {
            return Err(ErrorCode::InvalidReply);
        }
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
