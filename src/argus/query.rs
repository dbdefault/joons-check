//! Separately addressable detailed reads keep the original numeric API unchanged.
mod output;
#[cfg(any(windows, test))]
mod projection;
mod request;
#[cfg(windows)]
use super::desktop;

use super::ErrorCode;
pub(crate) use output::Report;
use output::State;
use request::Operation;
pub(crate) use request::Query;
use serde_json::{Map, Value};
use std::sync::{Arc, LazyLock};

pub(crate) static OUTPUT_SCHEMA: LazyLock<Arc<Map<String, Value>>> = LazyLock::new(|| {
    let schema = schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<Report>();
    let Value::Object(map) = schema.to_value() else {
        unreachable!("Argus query schema must be an object")
    };
    Arc::new(map)
});

impl Report {
    pub(super) fn unavailable(operation: Operation, error_code: ErrorCode) -> Self {
        Self {
            schema_version: 1,
            operation,
            state: State::Unavailable { error_code },
        }
    }
}

pub(crate) fn probe() -> Report {
    Report::unavailable(Operation::GetOverview, ErrorCode::IsolatedProbe)
}
pub(crate) async fn read(q: Query) -> Report {
    #[cfg(windows)]
    {
        desktop::detail(q).await
    }
    #[cfg(not(windows))]
    {
        Report::unavailable(q.operation, ErrorCode::WindowsOnly)
    }
}

#[cfg(any(windows, test))]
pub(super) async fn direct(app: &std::path::Path, q: &Query) -> Report {
    let query = async {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let mut call = q.params(now, None)?;
        if call["name"] == "list_history_metrics" && q.operation == Operation::GetHistorySeries {
            let metrics = super::bridge::exchange(app, call).await?;
            let catalog = projection::lookup(&metrics)?;
            call = q.params(now, Some(&catalog))?;
        }
        let body = super::bridge::exchange(app, call.clone()).await?;
        projection::decode(q, &call["arguments"], body)
    };
    let state = match tokio::time::timeout(std::time::Duration::from_secs(13), query).await {
        Ok(Ok(answer)) => State::Ok {
            data: Box::new(answer),
        },
        Ok(Err(error_code)) => State::Unavailable { error_code },
        Err(_) => State::Unavailable {
            error_code: ErrorCode::Timeout,
        },
    };
    Report {
        schema_version: 1,
        operation: q.operation,
        state,
    }
}

#[cfg(any(windows, test))]
impl Report {
    pub(super) fn matches_request(&self, q: &Query) -> bool {
        use Operation::*;
        use output::Answer::*;
        if self.schema_version != 1 || self.operation != q.operation {
            return false;
        }
        let State::Ok { data } = &self.state else {
            return true;
        };
        match (q.operation, &**data) {
            (GetOverview, Overview(_)) | (ListHistoryMetrics, Metrics(_)) => true,
            (GetProcess, Process(p)) => Some(p.pid) == q.pid,
            (ListProcesses, Processes(p)) => {
                p.shown as usize <= q.row_limit()
                    && p.programs.is_some() == q.by_name.unwrap_or(false)
            }
            (GetHistorySeries, Series(s)) => {
                s.at.len() <= q.points.unwrap_or(60) && s.series.len() <= 8
            }
            (FindHistoryEvents, Events(e)) => e.events.len() <= q.row_limit(),
            (GetHistoryProcesses, HistoryProcesses(l)) => l.processes.len() <= q.row_limit(),
            (GetHistoryMoment, Moment(m)) => m.processes.len() <= q.row_limit(),
            (ListServices, Services(s)) => s.services.len() <= q.row_limit(),
            (ListStartupItems, Startup(s)) => s.items.len() <= q.row_limit(),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
