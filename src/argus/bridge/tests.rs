use super::*;

fn response(value: Value) -> Vec<u8> {
    let init = json!({"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"argus"},"protocolVersion":PROTOCOL}});
    let data = json!({"jsonrpc":"2.0","id":2,"result":{"isError":false,"content":[{"type":"text","text":value.to_string()}]}});
    format!("{init}\r\n{data}\r\n").into_bytes()
}
fn overview() -> Value {
    json!({"sampleAgeSeconds":0.9,"uptimeHours":1.2,
        "cpu":{"name":"private","logicalProcessors":16,"usagePercent":6.3},
        "memory":{"totalMiB":4096.0,"usedMiB":1000,"usedPercent":24.4},
        "gpus":[{"name":"private","usagePercent":54.2}],"processes":{"count":212},
        "networkAdapters":[{"ip":"private"}],"suspectedLeaks":[{"cmd":"private"}],
        "history":{"from":"2026-12-20T00:00:00+08:00","to":null,"recording":true}})
}
#[test]
fn masks_sensitive_fields_and_rejects_invalid_measurements() {
    let data = decode(&response(overview()), View::Overview).unwrap();
    let out = serde_json::to_value(data).unwrap();
    assert!(!out.to_string().contains("private"));
    assert_eq!(out["overview"]["process_count"], 212);
    assert_eq!(out["overview"]["gpu_peak_percent"], 54.2);
    for invalid in [
        json!(101),
        json!(-1),
        json!("18"),
        json!({"name":"private"}),
    ] {
        let mut body = overview();
        body["cpu"]["usagePercent"] = invalid;
        assert_eq!(
            decode(&response(body), View::Overview).unwrap_err(),
            ErrorCode::InvalidReply
        );
    }
}
#[test]
fn sparse_history_uses_mib_and_preserves_gaps_without_text() {
    let mut data = json!({"bucketSeconds":3600,"at":["2026-12-21T14:15:01Z","2026-12-21T15:15:01Z"],
        "gaps":[{"reason":"private"}],"series":{
        "cpu":{"unit":"percent","max":[3.5,null],"mean":[1.2,null]},
        "memUsed":{"unit":"bytes","mean":[4194304,1048576],"max":[8388608,2097152]},
        "private":{"unit":"bytes","mean":[1,1],"max":[1,1]}}});
    let out = serde_json::to_value(decode(&response(data.clone()), View::Day).unwrap()).unwrap();
    assert!(!out.to_string().contains("private"));
    assert_eq!(out["history"]["gaps"], 1);
    assert_eq!(out["history"]["memory_used_mib"]["mean"], json!([4.0, 1.0]));
    assert_eq!(out["history"]["cpu_percent"]["mean"], json!([1.2, null]));
    data["series"]["cpu"]["mean"] = json!([5]);
    assert!(decode(&response(data.clone()), View::Day).is_err());
    data["series"]["cpu"]["mean"] = json!([1, 1]);
    data["at"] = json!(["not a timestamp", "2026-12-21T15:15:01Z"]);
    assert!(decode(&response(data), View::Day).is_err());
}
#[test]
fn requests_and_failure_codes_are_fixed() {
    let now = OffsetDateTime::from_unix_timestamp(1_798_000_000).unwrap();
    for (view, count) in [
        (View::Hour, 12),
        (View::Day, 24),
        (View::Week, 28),
        (View::Month, 30),
    ] {
        let params = params(view, now).unwrap();
        assert_eq!(params["name"], "get_history_series");
        assert_eq!(params["arguments"]["points"], count);
        assert_eq!(
            params["arguments"]["keys"],
            json!(["cpu", "gpu", "memUsed", "memTotal"])
        );
    }
    assert_eq!(
        params(View::Overview, now).unwrap(),
        json!({"name":"get_overview","arguments":{}})
    );
    for (text, expected) in [
        ("Argus is not running.", ErrorCode::NotRunning),
        ("AI access is turned off", ErrorCode::AccessDisabled),
        ("Argus is busy", ErrorCode::Busy),
        ("Argus did not answer", ErrorCode::AccessDenied),
        ("Nothing was recorded in this range.", ErrorCode::NoHistory),
        ("sensitive", ErrorCode::Unavailable),
    ] {
        assert_eq!(failure(text), expected);
    }
    for msg in [
        vec![],
        b"[]".to_vec(),
        b"{}\n{}".to_vec(),
        vec![b'a'; LIMIT + 1],
    ] {
        assert!(decode(&msg, View::Overview).is_err());
    }
}
#[tokio::test]
async fn missing_program_is_not_an_empty_success() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("missing-program.exe");
    assert_eq!(
        query(&path, View::Overview).await.unwrap_err(),
        ErrorCode::NotInstalled
    );
}

#[tokio::test]
async fn missing_parent_or_directory_instead_of_program_is_not_installed() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("absent").join("argus.exe");
    let directory = root.path().join("argus.exe");
    std::fs::create_dir(&directory).unwrap();
    for app in [missing, directory] {
        assert!(app.is_absolute());
        assert_eq!(
            query(&app, View::Overview).await.unwrap_err(),
            ErrorCode::NotInstalled
        );
    }
}

#[test]
fn inaccessible_program_and_missing_directory_are_distinct() {
    for (kind, expected) in [
        (io::ErrorKind::NotADirectory, ErrorCode::NotInstalled),
        (io::ErrorKind::PermissionDenied, ErrorCode::AccessDenied),
        (io::ErrorKind::Other, ErrorCode::Unavailable),
    ] {
        assert_eq!(program_error(kind.into()), expected);
    }
}
