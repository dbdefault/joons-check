use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::json;
use tokio::process::Command;

#[tokio::test]
async fn argus_uses_a_closed_read_only_contract_and_has_an_offline_probe() {
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("joons-check"));
    cmd.args(["--config", "missing-config-for-argus", "serve"])
        .env("JOONS_CONTRACT_PROBE", "1")
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools
        .iter()
        .find(|t| t.name == "check.argus")
        .expect("check.argus is missing");
    assert_eq!(
        tool.annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );
    assert_eq!(tool.input_schema["additionalProperties"], false);
    assert!(tool.output_schema.is_some());
    let result = client
        .call_tool(CallToolRequestParams::new("check.argus"))
        .await
        .unwrap();
    assert_eq!(
        result.structured_content.unwrap(),
        json!({"schema_version":1,"view":"overview","state":"unavailable","error_code":"ISOLATED_PROBE"})
    );
    let _ = client.cancel().await;
}

#[tokio::test]
async fn invalid_argus_requests_never_echo_data_or_launch_programs() {
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("joons-check"));
    cmd.args(["--config", "missing-config-for-argus", "serve"])
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    for bad in [
        json!({"view":"secret-example"}),
        json!({"path":"secret-example"}),
        json!({"scope":"fleet"}),
        json!({"arguments":{"pid":1}}),
        json!({"view":null}),
        json!({"tool":"list_processes"}),
        json!({"id":"secret-example"}),
        json!({"view":"history_30d","points":65535}),
    ] {
        let request = CallToolRequestParams::new("check.argus")
            .with_arguments(bad.as_object().unwrap().clone());
        let error = client
            .call_tool(request)
            .await
            .expect_err("must reject untrusted input");
        assert!(error.to_string().contains("invalid check.argus arguments"));
        assert!(!error.to_string().contains("secret-example"));
    }
    #[cfg(not(windows))]
    for view in [
        "overview",
        "history_1h",
        "history_24h",
        "history_7d",
        "history_30d",
    ] {
        let req = CallToolRequestParams::new("check.argus")
            .with_arguments(json!({"view":view}).as_object().unwrap().clone());
        let out = client
            .call_tool(req)
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            out,
            json!({"schema_version":1, "view":view, "state":"unavailable", "error_code":"WINDOWS_ONLY", "message":"Argus monitoring is only available on Windows hosts (such as JOONS-BRAIN)."})
        );
    }
    let _ = client.cancel().await;
}
