//! Single bounded stdio exchange. Argus is the only executable launched
//! and only the official MCP interface is used. Never relay free-form text.
use super::{Data, ErrorCode, History, Metric, Overview, View};
use ErrorCode::InvalidReply;
use serde_json::{Value, json};
use std::{io, path::Path, process::Stdio, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PROTOCOL: &str = "2025-06-18";
const LIMIT: usize = 256 * 1024;
const MIB: f64 = 1_048_576.0;

type Result<T> = std::result::Result<T, ErrorCode>;

fn params(view: View, now: OffsetDateTime) -> Result<Value> {
    let (hours, points) = match view {
        View::Overview => return Ok(json!({"name":"get_overview","arguments":{}})),
        View::Hour => (1, 12),
        View::Day => (24, 24),
        View::Week => (168, 28),
        View::Month => (720, 30),
    };
    let from = (now - time::Duration::hours(hours))
        .format(&Rfc3339)
        .map_err(|_| ErrorCode::Unavailable)?;
    let to = now.format(&Rfc3339).map_err(|_| ErrorCode::Unavailable)?;
    Ok(json!({"name":"get_history_series","arguments":{
        "keys":["cpu","gpu","memUsed","memTotal"],"points":points,"from":from,"to":to
    }}))
}

pub(super) async fn query(app: &Path, view: View) -> Result<Data> {
    let body = exchange(app, params(view, OffsetDateTime::now_utc())?).await?;
    aggregate(&body, view)
}

pub(super) fn check_program(app: &Path) -> io::Result<()> {
    if !app.is_absolute() || !app.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(())
}

pub(super) fn program_error(err: io::Error) -> ErrorCode {
    match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => ErrorCode::NotInstalled,
        io::ErrorKind::PermissionDenied => ErrorCode::AccessDenied,
        _ => ErrorCode::Unavailable,
    }
}

pub(super) async fn exchange(app: &Path, call: Value) -> Result<Value> {
    // Windows can report an invalid working directory before looking up
    // the executable. Validate both before spawning, including direct calls.
    check_program(app).map_err(program_error)?;
    tokio::time::timeout(Duration::from_secs(12), async {
        let calls=[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":PROTOCOL,"capabilities":{},"clientInfo":{"name":"JOONS-Check","version":crate::REVISION}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":call}),
        ];
        let mut child=crate::background_async(app)
            .arg("--mcp")
            .current_dir(app.parent().ok_or(ErrorCode::NotInstalled)?)
            .kill_on_drop(true)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().map_err(program_error)?;
        let mut stdin=child.stdin.take().ok_or(ErrorCode::Unavailable)?;
        for call in calls {
            stdin.write_all(format!("{call}\n").as_bytes()).await.map_err(|_| ErrorCode::Unavailable)?;
        }
        drop(stdin);
        let mut raw=Vec::new();
        child.stdout.take().ok_or(ErrorCode::Unavailable)?.take((LIMIT+1)as u64).read_to_end(&mut raw).await.map_err(|_|ErrorCode::Unavailable)?;
        if raw.len()>LIMIT {return Err(InvalidReply)}
        if !child.wait().await.map_err(|_|ErrorCode::Unavailable)?.success(){return Err(ErrorCode::Unavailable)}
        decode_body(&raw)
    }).await.map_err(|_|ErrorCode::Timeout)?
}

fn failure(s: &str) -> ErrorCode {
    for (prefix, code) in [
        ("Argus is not running", ErrorCode::NotRunning),
        ("AI access is turned off", ErrorCode::AccessDisabled),
        ("Argus is busy", ErrorCode::Busy),
        ("Argus did not answer", ErrorCode::AccessDenied),
        ("Nothing was recorded", ErrorCode::NoHistory),
        ("History is not available", ErrorCode::NoHistory),
        ("Nothing recorded", ErrorCode::NoHistory),
        ("No such metrics in this range", ErrorCode::NoHistory),
    ] {
        if s.starts_with(prefix) {
            return code;
        }
    }
    ErrorCode::Unavailable
}

#[cfg(test)]
fn decode(raw: &[u8], view: View) -> Result<Data> {
    aggregate(&decode_body(raw)?, view)
}

fn decode_body(raw: &[u8]) -> Result<Value> {
    if raw.len() > LIMIT {
        return Err(InvalidReply);
    }
    let mut lines = raw
        .split(|c| *c == b'\n')
        .filter(|l| !l.trim_ascii().is_empty());
    let mut response = |id: u8| -> Result<Value> {
        let mut msg: Value =
            serde_json::from_slice(lines.next().ok_or(InvalidReply)?).map_err(|_| InvalidReply)?;
        if msg["jsonrpc"] != "2.0"
            || msg["id"] != id
            || msg.get("error").is_some()
            || !msg["result"].is_object()
        {
            return Err(InvalidReply);
        }
        Ok(msg["result"].take())
    };
    let init = response(1)?;
    if init["protocolVersion"] != PROTOCOL || init["serverInfo"]["name"] != "argus" {
        return Err(InvalidReply);
    }
    let result = response(2)?;
    if lines.next().is_some()
        || result["content"].as_array().map(Vec::len) != Some(1)
        || result["content"][0]["type"] != "text"
    {
        return Err(InvalidReply);
    }
    let text = result["content"][0]["text"].as_str().ok_or(InvalidReply)?;
    if result["isError"].as_bool().ok_or(InvalidReply)? {
        return Err(failure(text));
    }
    let body: Value = serde_json::from_str(text).map_err(|_| InvalidReply)?;
    if !body.is_object() {
        return Err(InvalidReply);
    }
    Ok(body)
}

fn aggregate(body: &Value, view: View) -> Result<Data> {
    if view == View::Overview {
        overview(body).map(Data::Overview)
    } else {
        history(body).map(Box::new).map(Data::History)
    }
}

fn number(v: &Value, upper: f64) -> Result<f64> {
    v.as_f64()
        .filter(|x| (0.0..=upper).contains(x))
        .ok_or(InvalidReply)
}
fn count(v: &Value) -> Result<u32> {
    v.as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(InvalidReply)
}
pub(super) fn timestamp(v: &Value) -> Result<i64> {
    OffsetDateTime::parse(v.as_str().ok_or(InvalidReply)?, &Rfc3339)
        .map(|dt| dt.unix_timestamp())
        .map_err(|_| InvalidReply)
}
fn maybe_time(v: &Value) -> Result<Option<i64>> {
    (!v.is_null()).then(|| timestamp(v)).transpose()
}
pub(super) fn overview(b: &Value) -> Result<Overview> {
    let cpu = &b["cpu"];
    let mem = &b["memory"];
    let h = &b["history"];
    let total = number(&mem["totalMiB"], 1.0e12)?;
    let mut gpu: Option<f64> = None;
    for g in b["gpus"].as_array().ok_or(InvalidReply)? {
        let n = number(&g["usagePercent"], 100.0)?;
        gpu = Some(gpu.map_or(n, |p| n.max(p)));
    }
    Ok(Overview {
        sample_age_seconds: number(&b["sampleAgeSeconds"], 1.0e10)?,
        uptime_hours: number(&b["uptimeHours"], 1.0e8)?,
        cpu_percent: number(&cpu["usagePercent"], 100.0)?,
        cpu_logical_processors: count(&cpu["logicalProcessors"])?,
        memory_total_mib: total,
        memory_used_mib: number(&mem["usedMiB"], total)?,
        memory_used_percent: number(&mem["usedPercent"], 100.0)?,
        process_count: count(&b["processes"]["count"])?,
        gpu_peak_percent: gpu,
        history_recording: h["recording"].as_bool().ok_or(InvalidReply)?,
        history_from_epoch_s: maybe_time(&h["from"])?,
        history_to_epoch_s: maybe_time(&h["to"])?,
    })
}

fn metric(s: &Value, key: &str, len: usize, bytes: bool) -> Result<Option<Metric>> {
    let Some(col) = s.get(key) else {
        return Ok(None);
    };
    let (unit, scale, max) = if bytes {
        ("bytes", MIB, 1.0e18)
    } else {
        ("percent", 1.0, 100.0)
    };
    if col["unit"] != unit {
        return Err(InvalidReply);
    }
    let values = |kind: &str| -> Result<Vec<Option<f64>>> {
        let row = col[kind]
            .as_array()
            .filter(|r| r.len() == len)
            .ok_or(InvalidReply)?;
        row.iter()
            .map(|v| {
                (!v.is_null())
                    .then(|| number(v, max).map(|n| n / scale))
                    .transpose()
            })
            .collect()
    };
    Ok(Some(Metric {
        mean: values("mean")?,
        max: values("max")?,
    }))
}

fn history(b: &Value) -> Result<History> {
    let at = b["at"]
        .as_array()
        .filter(|v| (1..=30).contains(&v.len()))
        .ok_or(InvalidReply)?;
    let ts = at.iter().map(timestamp).collect::<Result<Vec<_>>>()?;
    if ts.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(InvalidReply);
    }
    let s = b["series"].as_object().ok_or(InvalidReply)?;
    if !["cpu", "gpu", "memUsed", "memTotal"]
        .iter()
        .any(|k| s.contains_key(*k))
    {
        return Err(ErrorCode::NoHistory);
    }
    let s = &b["series"];
    let n = ts.len();
    Ok(History {
        bucket_seconds: count(&b["bucketSeconds"])?,
        at_epoch_s: ts,
        gaps: b["gaps"].as_array().ok_or(InvalidReply)?.len() as u32,
        cpu_percent: metric(s, "cpu", n, false)?,
        gpu_percent: metric(s, "gpu", n, false)?,
        memory_used_mib: metric(s, "memUsed", n, true)?,
        memory_total_mib: metric(s, "memTotal", n, true)?,
    })
}

#[cfg(test)]
mod tests;
