use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::{Value, json};
use tokio::process::Command;

const TOOL: &str = "check.argus_query";
fn request(v: Value) -> CallToolRequestParams {
    CallToolRequestParams::new(TOOL).with_arguments(v.as_object().unwrap().clone())
}

#[tokio::test]
async fn argus_query_registers_just_the_official_read_only_calls() {
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("joons-check"));
    cmd.arg("serve")
        .env("JOONS_CONTRACT_PROBE", "1")
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let t = tools
        .iter()
        .find(|v| v.name == TOOL)
        .expect("missing Argus query");
    assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
    assert_eq!(
        t.annotations.as_ref().unwrap().destructive_hint,
        Some(false)
    );
    assert_eq!(t.input_schema["additionalProperties"], false);
    assert_eq!(
        t.input_schema["properties"]["operation"]["enum"],
        json!([
            "get_overview",
            "list_processes",
            "get_process",
            "list_history_metrics",
            "get_history_series",
            "find_history_events",
            "get_history_processes",
            "get_history_moment",
            "list_services",
            "list_startup_items"
        ])
    );
    assert!(t.output_schema.is_some());
    let response = client.call_tool(request(json!({}))).await.unwrap();
    assert_eq!(
        response.structured_content.unwrap(),
        json!({"schema_version":1,"operation":"get_overview","state":"unavailable","error_code":"ISOLATED_PROBE"})
    );
    assert!(
        client
            .call_tool(request(json!({"operation":"get_overview"})))
            .await
            .is_err()
    );
    let _ = client.cancel().await;
}

#[tokio::test]
async fn rejects_irrelevant_or_unsafe_arguments_without_echoing_them() {
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("joons-check"));
    cmd.args(["--config", "missing-argus-config", "serve"])
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    for bad in [
        json!({"operation":"kill_process","pid":12}),
        json!({"operation":"get_process"}),
        json!({"operation":"get_process","pid":-1}),
        json!({"operation":"list_processes","sort_by":"cpuPeak"}),
        json!({"operation":"list_services","limit":999}),
        json!({"operation":"list_services","name_contains":"C:\\never-echo"}),
        json!({"operation":"list_services","name_contains":"--never-echo"}),
        json!({"operation":"list_processes","name_contains":"never-echo\n"}),
        json!({"operation":"list_processes","limit":0}),
        json!({"operation":"get_history_moment"}),
        json!({"operation":"get_history_series","keys":[]}),
        json!({"operation":"get_history_series","keys":["cpu","cpu"]}),
        json!({"operation":"get_history_series","keys":["name.never-echo"]}),
        json!({"operation":"get_history_series","points":201}),
        json!({"operation":"get_history_processes","from_epoch_s":1780000000,"to_epoch_s":1770000000}),
        json!({"operation":"find_history_events","from_epoch_s":1700000000,"to_epoch_s":1780000000}),
        json!({"operation":"list_startup_items","command":"never-echo"}),
        json!({"operation":"get_overview","pid":1}),
        json!({"target_pc":"never-echo"}),
        json!({"arguments":{}}),
        json!({"limit":null}),
        json!({"operation":null}),
    ] {
        let err = client
            .call_tool(request(bad))
            .await
            .expect_err("must reject");
        assert!(
            err.to_string()
                .contains("invalid check.argus_query arguments")
        );
        assert!(!err.to_string().contains("never-echo"));
    }
    #[cfg(not(windows))]
    for valid in [
        json!({}),
        json!({"operation":"list_processes","sort_by":"cpu","limit":2,"by_name":true}),
        json!({"operation":"get_process","pid":1}),
        json!({"operation":"list_history_metrics"}),
        json!({"operation":"get_history_series","keys":["cpuTemp","disk.0.active","gpu.0.util","batteryVoltage"],"points":5}),
        json!({"operation":"find_history_events","limit":20}),
        json!({"operation":"get_history_processes","sort_by":"cpuPeak"}),
        json!({"operation":"get_history_moment","at_epoch_s":1780000000}),
        json!({"operation":"list_services","state":"running","name_contains":"Argus"}),
        json!({"operation":"list_startup_items","limit":3,"offset":5}),
    ] {
        let answer = client
            .call_tool(request(valid))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(answer["state"], "unavailable");
        assert_eq!(answer["error_code"], "WINDOWS_ONLY");
        assert_eq!(
            answer["message"],
            "Argus monitoring is only available on Windows hosts (such as JOONS-BRAIN)."
        );
    }
    let _ = client.cancel().await;
}
