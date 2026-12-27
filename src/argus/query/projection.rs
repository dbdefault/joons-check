//! Convert one successful Argus reply to the Check data model before IPC.
use super::super::{ErrorCode, bridge};
use super::output::*;
use super::request::{Operation, Query, device_field, global_key};
use ErrorCode::InvalidReply;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, ErrorCode>;

fn typed<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| InvalidReply)
}
fn array<'a>(b: &'a Value, key: &str, max: usize) -> Result<&'a Vec<Value>> {
    b[key]
        .as_array()
        .filter(|a| a.len() <= max)
        .ok_or(InvalidReply)
}
fn check(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(InvalidReply)
}

// Generate ordinals independently for each device class. Resolve each metric
// again against the catalog for the requested range, never cache device IDs.
fn device(raw: &str) -> Option<(&str, &str, &str)> {
    if raw.len() > 512 || raw.chars().any(char::is_control) {
        return None;
    }
    let (group, rest) = raw.split_once('.')?;
    let (id, field) = if group == "fan" {
        (rest, "rpm")
    } else {
        rest.rsplit_once('.')?
    };
    (!id.is_empty() && device_field(group, field)).then_some((group, id, field))
}

fn aliases<'a>(keys: impl Iterator<Item = &'a str>) -> Result<BTreeMap<&'a str, String>> {
    let keys: Vec<_> = keys.collect();
    check(keys.len() <= 1024)?;
    let mut devices: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for &key in &keys {
        if let Some((group, id, _)) = device(key) {
            devices.entry(group).or_default().insert(id);
        }
    }
    let mut out = BTreeMap::new();
    for key in keys {
        let alias = if global_key(key) {
            key.to_owned()
        } else if let Some((group, id, field)) = device(key) {
            let idx = devices[group]
                .iter()
                .position(|s| *s == id)
                .ok_or(InvalidReply)?;
            check(idx <= 255)?;
            format!("{group}.{idx}.{field}")
        } else {
            continue;
        };
        check(out.insert(key, alias).is_none())?;
    }
    Ok(out)
}
fn catalog(body: &Value) -> Result<BTreeMap<&str, String>> {
    let rows = array(body, "metrics", 1024)?;
    let keys = rows
        .iter()
        .map(|row| row["key"].as_str().ok_or(InvalidReply))
        .collect::<Result<Vec<_>>>()?;
    aliases(keys.into_iter())
}
pub(super) fn lookup(body: &Value) -> Result<BTreeMap<String, String>> {
    Ok(catalog(body)?
        .into_iter()
        .map(|(k, v)| (v, k.to_owned()))
        .collect())
}

fn metrics(body: &Value) -> Result<Answer> {
    let names = catalog(body)?;
    let mut rows = Vec::new();
    for x in array(body, "metrics", 1024)? {
        let raw = x["key"].as_str().ok_or(InvalidReply)?;
        if let Some(alias) = names.get(raw) {
            rows.push(typed(
                json!({"key":alias,"unit":x["unit"],"first":x["first"],"last":x["last"]}),
            )?);
        }
    }
    Ok(Answer::Metrics(Metrics { metrics: rows }))
}

fn series(q: &Query, params: &Value, body: &Value) -> Result<Answer> {
    let at = array(body, "at", q.points.unwrap_or(60))?;
    check(!at.is_empty())?;
    let times = at
        .iter()
        .map(bridge::timestamp)
        .collect::<Result<Vec<i64>>>()?;
    check(times.windows(2).all(|v| v[0] < v[1]))?;
    let requested = q.keys.as_ref().ok_or(InvalidReply)?;
    let sent = array(params, "keys", 8)?;
    check(sent.len() == requested.len())?;
    let mut columns = Vec::new();
    let mut missing = Vec::new();
    let available = body["series"].as_object().ok_or(InvalidReply)?;
    for (alias, key) in requested.iter().zip(sent) {
        let Some(row) = available.get(key.as_str().ok_or(InvalidReply)?) else {
            missing.push(typed(json!(alias))?);
            continue;
        };
        let column: Column =
            typed(json!({"key":alias,"unit":row["unit"],"mean":row["mean"],"max":row["max"]}))?;
        check(column.mean.len() == at.len() && column.max.len() == at.len())?;
        for item in column.mean.iter().chain(&column.max).flatten() {
            check(item.is_finite() && item.abs() <= 1.0e18)?;
            if column.unit == Unit::Percent {
                check((0.0..=100.0).contains(item))?
            }
        }
        columns.push(column);
    }
    if columns.is_empty() {
        return Err(ErrorCode::NoHistory);
    }
    let bucket_seconds: u32 = typed(body["bucketSeconds"].clone())?;
    check(bucket_seconds > 0)?;
    array(body, "gaps", 1024)?;
    Ok(Answer::Series(Series {
        at: typed(body["at"].clone())?,
        bucketSeconds: bucket_seconds,
        series: columns,
        gaps: typed(body["gaps"].clone())?,
        unavailable: missing,
    }))
}

fn moment(q: &Query, mut body: Value) -> Result<Answer> {
    array(&body, "processes", q.row_limit())?;
    array(&body, "mostProcesses", 10)?;
    let raw = body["system"].as_object().ok_or(InvalidReply)?;
    let map = aliases(raw.keys().map(String::as_str))?;
    let rows: Vec<Value> = map
        .into_iter()
        .map(|(key, alias)| json!({"key":alias,"value":raw[key]}))
        .collect();
    body["system"] = Value::Array(rows);
    typed(body).map(Answer::Moment)
}

fn page(q: &Query, mut body: Value, services: bool) -> Result<Answer> {
    let key = if services { "services" } else { "items" };
    let offset = q.offset.unwrap_or(0);
    let rows = array(&body, key, if services { 300 } else { 10000 })?;
    let size = rows.len();
    let selected = rows
        .iter()
        .skip(offset)
        .take(q.row_limit())
        .cloned()
        .collect();
    body[key] = Value::Array(selected);
    body["offset"] = json!(offset);
    if services {
        check(size <= q.row_limit() + offset)?;
        typed(body).map(Answer::Services)
    } else {
        body["total"] = json!(size);
        typed(body).map(Answer::Startup)
    }
}

pub(super) fn decode(q: &Query, params: &Value, body: Value) -> Result<Answer> {
    use Operation::*;
    match q.operation {
        GetOverview => {
            bridge::overview(&body)?;
            for field in [
                "disks",
                "networkAdapters",
                "batteries",
                "gpus",
                "suspectedLeaks",
            ] {
                array(&body, field, 256)?;
            }
            typed(body).map(Answer::Overview)
        }
        ListProcesses => {
            let (k, other) = if q.by_name == Some(true) {
                ("programs", "processes")
            } else {
                ("processes", "programs")
            };
            let rows = array(&body, k, q.row_limit())?;
            check(body.get(other).is_none() && body["shown"].as_u64() == Some(rows.len() as u64))?;
            typed(body).map(Answer::Processes)
        }
        GetProcess => {
            check(body["pid"].as_u64() == q.pid.map(u64::from))?;
            typed(body).map(Answer::Process)
        }
        ListHistoryMetrics => metrics(&body),
        GetHistorySeries => series(q, params, &body),
        FindHistoryEvents => {
            array(&body, "events", q.row_limit())?;
            typed(body).map(Answer::Events)
        }
        GetHistoryProcesses => {
            array(&body, "processes", q.row_limit())?;
            typed(body).map(Answer::HistoryProcesses)
        }
        GetHistoryMoment => moment(q, body),
        ListServices => page(q, body, true),
        ListStartupItems => page(q, body, false),
    }
}
