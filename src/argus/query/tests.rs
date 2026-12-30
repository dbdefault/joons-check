use super::super::ErrorCode;
use super::{Query, State, direct, projection};
use serde_json::{Value, json};
use std::path::Path;
const TIME: &str = "2026-12-27T11:58:20Z";
const NOW: i64 = 1_798_380_000;

fn checked(arg: Value, body: Value) -> Value {
    let q = Query::parse(arg).unwrap();
    let params = q.params(NOW, None).unwrap();
    let v =
        serde_json::to_value(projection::decode(&q, &params["arguments"], body).unwrap()).unwrap();
    assert!(!v.to_string().contains("do-not-pass"));
    v
}

#[test]
fn device_ids_are_local_and_only_numbered_aliases_cross_the_pipe() {
    let mut body = json!({"metrics":[
        {"key":"cpu","unit":"percent","first":TIME,"last":TIME,"label":"do-not-pass"},
        {"key":"disk.do-not-pass.active","unit":"percent","device":"do-not-pass"},
        {"key":"nic.do-not-pass.receive","unit":"bytesPerSecond","label":"do-not-pass"},
        {"key":"disk.do-not-pass.response","unit":"milliseconds"},
        {"key":"unknown.do-not-pass","unit":"unknown"}
    ]});
    let metrics = checked(json!({"operation":"list_history_metrics"}), body.clone());
    assert_eq!(metrics["metrics"]["metrics"][1]["key"], "disk.0.active");
    assert_eq!(metrics["metrics"]["metrics"].as_array().unwrap().len(), 4);
    let q = Query::parse(
        json!({"operation":"get_history_series","keys":["cpu","disk.0.active"],"points":2}),
    )
    .unwrap();
    let catalog = projection::lookup(&body).unwrap();
    assert_eq!(q.params(NOW, None).unwrap()["name"], "list_history_metrics");
    let call = q.params(NOW, Some(&catalog)).unwrap();
    assert_eq!(
        call["arguments"]["keys"],
        json!(["cpu", "disk.do-not-pass.active"])
    );
    body = json!({"bucketSeconds":10,"at":[TIME],"gaps":[],"series":{
        "disk.do-not-pass.active":{"mean":[0],"max":[0],"unit":"percent"},
        "nic.do-not-pass.receive":{"mean":[0],"max":[0],"unit":"bytesPerSecond"}
    }});
    let series =
        serde_json::to_value(projection::decode(&q, &call["arguments"], body.clone()).unwrap())
            .unwrap();
    assert_eq!(series["series"]["unavailable"], json!(["cpu"]));
    assert!(!series.to_string().contains("do-not-pass"));
    body["series"]["disk.do-not-pass.active"]["max"] = json!([]);
    assert!(projection::decode(&q, &call["arguments"], body).is_err());
}

#[test]
fn preserve_only_safe_fields_and_verify_process_identity() {
    let info = json!({"pid":321,"name":"sample.exe","sampledAt":TIME,"cpuPercent":2.4,"gpuPercent":0.0,"privateMemoryMiB":36,
        "company":"do-not-pass","path":"do-not-pass","windows":["do-not-pass"],"commandLine":"do-not-pass","description":"do-not-pass"});
    let args = json!({"operation":"get_process","pid":321});
    let safe = checked(args.clone(), info.clone());
    assert_eq!(safe["process"]["name"], "sample.exe");
    let mut other = info;
    other["pid"] = json!(455);
    let q = Query::parse(args).unwrap();
    assert!(projection::decode(&q, &json!({}), other).is_err());
    let services = checked(
        json!({"operation":"list_services","offset":1,"limit":1}),
        json!({"total":8,"running":5,"matched":2,"services":[
            {"name":"do-not-pass","state":"stopped","startType":"manual"},
            {"name":"sample","state":"running","startType":"auto","displayName":"do-not-pass"}
        ]}),
    );
    assert_eq!(services["services"]["services"][0]["name"], "sample");
    for name in [
        "C:\\folder\\do-not-pass",
        "http://do-not-pass",
        "foo@host",
        "bad\ntext",
        "Bearer do-not-pass",
        "github_pat_do-not-pass",
        "192.0.2.1",
    ] {
        let response = checked(
            json!({"operation":"list_startup_items"}),
            json!({
            "items":[{"name":name,"program":"do-not-pass","publisher":"do-not-pass","enabled":true}]}),
        );
        assert!(response["startup"]["items"][0]["name"].is_null());
    }
}

#[test]
fn filters_untrusted_context_from_each_history_response() {
    let m = checked(
        json!({"operation":"get_history_moment","at_epoch_s":1780000000}),
        json!({
        "at":TIME,"spanSeconds":5,"system":{"cpu":3.4,"gpu.do-not-pass.util":5,"do-not-pass":42},
        "processes":[],"mostProcesses":[],"note":"do-not-pass"}),
    );
    assert_eq!(m["moment"]["system"].as_array().unwrap().len(), 2);
    let e = checked(
        json!({"operation":"find_history_events"}),
        json!({"found":1,"truncated":false,"events":[{"kind":"notRecorded","from":TIME,"to":TIME,"reason":"do-not-pass"}]}),
    );
    assert_eq!(e["events"]["events"][0]["kind"], "notRecorded");
    let ranked = checked(
        json!({"operation":"get_history_processes","sort_by":"cpuPeak"}),
        json!({"listed":0,"recordedSeconds":4,"processes":[],"note":"do-not-pass"}),
    );
    assert_eq!(ranked["history_processes"]["listed"], 0);
    let running = checked(
        json!({"operation":"list_processes","by_name":true}),
        json!({"matched":3,"groups":1,"sampledAt":TIME,"shown":1,"programs":[{"name":"sample.exe","processes":3,"cpuPercent":5,"gpuPercent":0,"memoryMiB":23,"note":"do-not-pass"}]}),
    );
    assert_eq!(running["processes"]["programs"][0]["processes"], 3);
}

#[tokio::test]
async fn missing_program_fails_before_querying_any_other_executable() {
    let q = Query::parse(json!({"operation":"list_services"})).unwrap();
    let r = direct(Path::new("missing-program-directory/argus.exe"), &q).await;
    assert!(matches!(
        r.state,
        State::Unavailable {
            error_code: ErrorCode::NotInstalled,
            ..
        }
    ));
}
#[test]
fn reject_responses_for_other_operations() {
    let q = Query::parse(json!({"operation":"list_services"})).unwrap();
    assert!(!super::probe().matches_request(&q));
    let data = projection::decode(
        &q,
        &json!({}),
        json!({"total":0,"matched":0,"running":0,"services":[]}),
    )
    .unwrap();
    let reply = super::Report {
        schema_version: 1,
        operation: q.operation,
        state: State::Ok {
            data: Box::new(data),
        },
    };
    let bytes = serde_json::to_vec(&reply).unwrap();
    let round: super::Report = serde_json::from_slice(&bytes).unwrap();
    assert!(round.matches_request(&q));
    assert!(!round.matches_request(&Query::parse(json!({})).unwrap()));
}
#[test]
fn invalid_enum_fields_name_allowed_values_without_echoing_input() {
    for (arg, expected) in [
        (
            json!({"operation": "secret-example"}),
            "operation must be one of: get_overview, list_processes, get_process, list_history_metrics, get_history_series, find_history_events, get_history_processes, get_history_moment, list_services, list_startup_items",
        ),
        (
            json!({"operation": "list_processes", "sort_by": "secret-example"}),
            "sort_by must be one of: cpu, memory, disk, network, gpu, cpuPeak",
        ),
        (
            json!({"operation": "list_services", "state": "secret-example"}),
            "state must be one of: all, running, stopped",
        ),
    ] {
        let error = Query::parse(arg).unwrap_err();
        assert_eq!(error, expected);
        assert!(!error.contains("secret-example"));
    }
}

#[test]
fn invalid_limit_and_offset_report_their_allowed_ranges() {
    for (arg, expected) in [
        (
            json!({"operation": "list_processes", "limit": 0}),
            "limit must be an integer between 1 and 100",
        ),
        (
            json!({"operation": "list_processes", "limit": 101}),
            "limit must be an integer between 1 and 100",
        ),
        (
            json!({"operation": "find_history_events", "limit": 51}),
            "limit must be an integer between 1 and 50 for find_history_events",
        ),
        (
            json!({"operation": "list_startup_items", "offset": -1}),
            "offset must be an integer between 0 and 10000",
        ),
        (
            json!({"operation": "list_services", "offset": 10001}),
            "offset must be an integer between 0 and 10000",
        ),
        (
            json!({"operation": "list_processes", "limit": 1.5}),
            "limit must be an integer between 1 and 100",
        ),
    ] {
        assert_eq!(Query::parse(arg).unwrap_err(), expected);
    }
}

#[test]
fn detailed_overview_is_typed_and_does_not_expose_adapter_labels() {
    let body = json!({
        "sampledAt":TIME,"sampleAgeSeconds":0.3,"uptimeHours":3,
        "cpu":{"name":"do-not-pass","logicalProcessors":8,"usagePercent":42.5,"packageCelsius":68},
        "memory":{"usedMiB":2048,"totalMiB":8192,"availableMiB":6144,"usedPercent":25},
        "disks":[{"model":"do-not-pass","activePercent":2.4}],
        "gpus":[{"name":"do-not-pass","usagePercent":20}],
        "networkAdapters":[{"name":"do-not-pass","receiveKiBps":0.2}],
        "batteries":[{"percent":50,"pluggedIn":true}],
        "processes":{"count":158},"suspectedLeaks":[],"history":{"recording":true}
    });
    let safe = checked(json!({}), body.clone());
    assert_eq!(safe["overview"]["cpu"]["packageCelsius"], 68.0);
    let mut malformed = body;
    malformed["cpu"]["usagePercent"] = json!(200);
    assert!(projection::decode(&Query::parse(json!({})).unwrap(), &json!({}), malformed).is_err());
}
