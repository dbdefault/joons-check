//! Typed, bounded outputs. No paths, command lines, titles, device IDs or provider free text.
use super::super::ErrorCode;
use super::request::{Operation, metric_key};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub(crate) struct Report {
    pub schema_version: u8,
    pub operation: Operation,
    #[serde(flatten)]
    pub(super) state: State,
}
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum State {
    Ok {
        data: Box<Answer>,
    },
    Unavailable {
        error_code: ErrorCode,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

impl State {
    pub(super) fn unavailable(error_code: ErrorCode) -> Self {
        Self::Unavailable {
            error_code,
            message: error_code.message().map(str::to_owned),
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Answer {
    Overview(Overview),
    Processes(Processes),
    Process(Process),
    Metrics(Metrics),
    Series(Series),
    Events(Events),
    HistoryProcesses(HistoryProcesses),
    Moment(Moment),
    Services(Services),
    Startup(Startup),
}

#[derive(Serialize, JsonSchema, Debug)]
#[serde(transparent)]
pub(super) struct Label(Option<String>);
impl<'de> Deserialize<'de> for Label {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let name = Option::<String>::deserialize(reader)?;
        Ok(Self(name.filter(|x| {
            let lower = x.to_ascii_lowercase();
            let bytes = x.as_bytes();
            !bytes.is_empty()
                && bytes.len() <= 64
                && bytes[0].is_ascii_alphanumeric()
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b"._- ()+".contains(b))
                && !x.contains("..")
                && !x.contains("  ")
                && !x.trim_end().ends_with('.')
                && x.parse::<std::net::IpAddr>().is_err()
                && !lower
                    .split([' ', '.'])
                    .any(|s| s.len() >= 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && ![
                    "github_pat_",
                    "ghp_",
                    "gho_",
                    "ghs_",
                    "ghu_",
                    "ghr_",
                    "sk-",
                    "xoxb-",
                    "xoxp-",
                    "token",
                    "secret",
                    "password",
                    "api_key",
                    "apikey",
                    "bearer ",
                ]
                .iter()
                .any(|s| lower.contains(s))
        })))
    }
}

#[derive(Serialize, JsonSchema, Debug)]
#[serde(transparent)]
pub(super) struct Timestamp(String);
impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let text = String::deserialize(reader)?;
        let t = OffsetDateTime::parse(&text, &Rfc3339)
            .map_err(|_| serde::de::Error::custom("invalid time"))?;
        t.format(&Rfc3339)
            .map(Self)
            .map_err(|_| serde::de::Error::custom("invalid time"))
    }
}

#[derive(Serialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(transparent)]
pub(super) struct Key(String);
impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let key = String::deserialize(reader)?;
        if metric_key(&key) {
            Ok(Self(key))
        } else {
            Err(serde::de::Error::custom("invalid metric key"))
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Unit {
    Percent,
    Bytes,
    BytesPerSecond,
    Celsius,
    Watts,
    Milliwatts,
    Volts,
    Megahertz,
    Rpm,
    Count,
    Milliseconds,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) enum Resource {
    Cpu,
    CpuTemperature,
    Memory,
    Gpu,
    Network,
    Disk,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) enum Flag {
    Suspended,
    EfficiencyMode,
    Elevated,
}

// Match Argus's field spelling. Only listed fields are ever serialized.
// Missing optional readings are different from measured zero.
macro_rules! fields {
    ($name:ident { $($field:ident:$ty:ty),* $(,)? })=>{
        #[allow(non_snake_case)]
        #[derive(Debug,Serialize,Deserialize,JsonSchema)]
        pub(crate) struct $name {$(pub(super) $field:$ty,)*}
    }
}
fields!(Overview{
    sampledAt:Timestamp,sampleAgeSeconds:f64,uptimeHours:f64,cpu:Cpu,memory:Memory,
    processes:Counts,history:Coverage,disks:Vec<Disk>,networkAdapters:Vec<Adapter>,
    batteries:Vec<Battery>,gpus:Vec<Gpu>,suspectedLeaks:Vec<Leak>,perProcessNetwork:Option<bool>
});
fields!(Cpu{cores:Option<u32>,logicalProcessors:u32,usagePercent:f64,kernelPercent:Option<f64>,
    busiestLogicalProcessorPercent:Option<f64>,clockMHz:Option<f64>,packageCelsius:Option<f64>,
    packageWatts:Option<f64>,thermalThrottling:Option<bool>});
fields!(Memory{totalMiB:f64,usedMiB:f64,availableMiB:f64,usedPercent:f64,committedMiB:Option<f64>,
    commitLimitMiB:Option<f64>,cachedMiB:Option<f64>,hottestModuleCelsius:Option<f64>});
fields!(Counts{count:u32,threads:Option<u64>,handles:Option<u64>});
fields!(Coverage{recording:bool,from:Option<Timestamp>,to:Option<Timestamp>});
fields!(Disk{index:Option<u32>,ssd:Option<bool>,sizeGiB:Option<f64>,activePercent:Option<f64>,
    readKiBps:Option<f64>,writeKiBps:Option<f64>,responseMs:Option<f64>,celsius:Option<f64>});
fields!(Adapter{linkMbps:Option<u64>,receiveKiBps:Option<f64>,sendKiBps:Option<f64>});
fields!(Battery{percent:Option<f64>,state:Option<Label>,pluggedIn:Option<bool>});
fields!(Gpu{usagePercent:Option<f64>,dedicatedUsedMiB:Option<f64>,dedicatedTotalMiB:Option<f64>,
    sharedUsedMiB:Option<f64>,celsius:Option<f64>,hotspotCelsius:Option<f64>,memoryCelsius:Option<f64>,watts:Option<f64>});
fields!(Leak{pid:Option<u32>,name:Option<Label>,kind:Option<Label>,count:Option<u64>,growth:Option<f64>,since:Option<Timestamp>});
fields!(Processes{sampledAt:Timestamp,matched:u32,shown:u32,groups:Option<u32>,processes:Option<Vec<Live>>,programs:Option<Vec<Live>>});
fields!(Live{pid:Option<u32>,name:Label,processes:Option<u32>,startedAt:Option<Timestamp>,cpuPercent:f64,
    memoryMiB:f64,diskReadKiBps:Option<f64>,diskWriteKiBps:Option<f64>,networkKiBps:Option<f64>,
    gpuPercent:f64,gpuMemoryMiB:Option<f64>,flags:Option<Vec<Flag>>});
fields!(Process{pid:u32,name:Label,sampledAt:Timestamp,startedAt:Option<Timestamp>,parent:Option<Parent>,
    children:Option<Children>,elevated:Option<bool>,ownsWindow:Option<bool>,windowsComponent:Option<bool>,
    suspended:Option<bool>,efficiencyMode:Option<bool>,basePriority:Option<i32>,cpuPercent:f64,
    cpuTimeSeconds:Option<f64>,privateMemoryMiB:f64,workingSetMiB:Option<f64>,commitMiB:Option<f64>,
    ioReadKiBps:Option<f64>,ioWriteKiBps:Option<f64>,diskReadKiBps:Option<f64>,diskWriteKiBps:Option<f64>,
    networkReceiveKiBps:Option<f64>,networkSendKiBps:Option<f64>,gpuPercent:f64,gpuDedicatedMiB:Option<f64>,
    gpuSharedMiB:Option<f64>,threads:Option<u32>,handles:Option<u64>,suspectedLeak:Option<Leak>,
    architecture:Option<Label>,signature:Option<Label>});
fields!(Parent {
    pid: u32,
    name: Label
});
fields!(Children { count: u32 });
fields!(Metrics{metrics:Vec<Metric>});
fields!(Metric{key:Key,unit:Unit,first:Option<Timestamp>,last:Option<Timestamp>});
fields!(Series{bucketSeconds:u32,at:Vec<Timestamp>,series:Vec<Column>,gaps:Vec<Gap>,unavailable:Vec<Key>});
fields!(Column{key:Key,unit:Unit,mean:Vec<Option<f64>>,max:Vec<Option<f64>>});
fields!(Gap {
    from: Timestamp,
    to: Timestamp
});
fields!(Events{found:u32,truncated:bool,events:Vec<Event>});
#[allow(non_snake_case)]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum Event {
    HighUsage {
        resource: Resource,
        from: Timestamp,
        to: Timestamp,
        peak: f64,
        peakAt: Timestamp,
        topProgram: Option<Top>,
    },
    NotRecorded {
        from: Timestamp,
        to: Timestamp,
    },
}
fields!(Top {
    name: Label,
    sharePercent: f64
});
fields!(HistoryProcesses{recordedSeconds:u64,listed:u32,processes:Vec<Historical>});
fields!(Historical{pid:Option<u32>,name:Label,startedAt:Option<Timestamp>,cpuAveragePercent:f64,
    cpuPeakPercent:f64,memoryPeakMiB:f64,diskReadMiB:Option<f64>,diskWriteMiB:Option<f64>,
    networkMiB:Option<f64>,gpuAveragePercent:f64,gpuMemoryPeakMiB:Option<f64>,firstSeen:Timestamp,lastSeen:Timestamp});
fields!(Moment{at:Timestamp,spanSeconds:f64,system:Vec<Reading>,processes:Vec<Live>,programCount:Option<u32>,mostProcesses:Vec<Program>});
fields!(Program {
    name: Label,
    processes: u32
});
fields!(Reading{key:Key,value:Option<f64>});
fields!(Services{total:u32,running:u32,matched:u32,offset:u32,services:Vec<Service>});
fields!(Service{name:Label,state:Label,startType:Label,pid:Option<u32>,sharedProcess:Option<bool>});
fields!(Startup{total:u32,offset:u32,items:Vec<StartupItem>});
fields!(StartupItem{name:Label,enabled:Option<bool>,needsAdmin:Option<bool>,programExists:Option<bool>,triggers:Option<Vec<Label>>});
