use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use joons_check::schema::{ListOutput, Scope, StatusOutput};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::process::Command;

#[tokio::test]
async fn isolated_probe_ignores_inventory_and_external_ip() {
    let tmp = TempDir::new().unwrap();
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("joons-check"));
    cmd.arg("--config")
        .arg(tmp.path().join("missing.toml"))
        .arg("serve")
        .env("JOONS_CONTRACT_PROBE", "1")
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    for (tool, expected) in [
        ("check.list", include_str!("../fixtures/list.json")),
        ("check.status", include_str!("../fixtures/local.json")),
    ] {
        let reply = client
            .call_tool(CallToolRequestParams::new(tool))
            .await
            .unwrap();
        let mut expected_val = serde_json::from_str::<Value>(expected).unwrap();
        if tool == "check.status" {
            expected_val["results"][0]["build_commit"] = json!(joons_check::BUILD_COMMIT);
        }
        assert_eq!(reply.structured_content.unwrap(), expected_val);
    }
    let fleet = CallToolRequestParams::new("check.ip")
        .with_arguments(Map::from_iter([("scope".into(), json!("fleet"))]));
    assert!(client.call_tool(fleet).await.is_err());
    let ip = client
        .call_tool(CallToolRequestParams::new("check.ip"))
        .await
        .unwrap();
    let data = ip.structured_content.unwrap();
    assert_eq!(data["results"][0]["error"], "isolated contract probe");
    assert!(data["results"][0]["public_ip"].is_null());
    let _ = client.cancel().await;
}

#[tokio::test]
async fn mcp_stdio_exposes_exact_three_read_only_tools_and_valid_schemas() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("hosts.toml");
    fs::write(
        &cfg_path,
        r#"
[[hosts]]
id = "office"
ssh_alias = "office-readonly"

[[hosts]]
id = "lab"
ssh_alias = "lab-readonly"
"#,
    )
    .unwrap();

    let exe = assert_cmd::cargo::cargo_bin!("joons-check");
    let mut cmd = Command::new(exe);
    cmd.args(["--config", cfg_path.to_str().unwrap(), "serve"])
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let (transport, _) = TokioChildProcess::builder(cmd)
        .stderr(Stdio::null())
        .process_tree_cleanup(true)
        .spawn()
        .expect("spawn joons-check serve");

    let client = tokio::time::timeout(Duration::from_secs(10), ().serve(transport))
        .await
        .expect("initialize timeout")
        .expect("initialize mcp");

    // 1. Verify exact tool set and read-only annotations
    let tools = client.list_all_tools().await.expect("list_all_tools");
    assert_eq!(tools.len(), 3, "must expose exactly three tools");

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let list_in_schema: Value = serde_json::from_str(
        &fs::read_to_string(root.join("schema/list-input.schema.json")).unwrap(),
    )
    .unwrap();
    let list_out_schema: Value = serde_json::from_str(
        &fs::read_to_string(root.join("schema/list-output.schema.json")).unwrap(),
    )
    .unwrap();
    let status_in_schema: Value = serde_json::from_str(
        &fs::read_to_string(root.join("schema/status-input.schema.json")).unwrap(),
    )
    .unwrap();
    let status_out_schema: Value = serde_json::from_str(
        &fs::read_to_string(root.join("schema/status-output.schema.json")).unwrap(),
    )
    .unwrap();

    let list_tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "check.list")
        .expect("check.list present");
    assert_eq!(
        list_tool
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint),
        Some(true)
    );
    assert_eq!(
        Value::Object(list_tool.input_schema.as_ref().clone()),
        list_in_schema
    );
    assert_eq!(
        list_tool
            .output_schema
            .as_ref()
            .map(|m| Value::Object(m.as_ref().clone())),
        Some(list_out_schema)
    );

    let status_tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "check.status")
        .expect("check.status present");
    assert_eq!(
        status_tool
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint),
        Some(true)
    );
    assert_eq!(
        Value::Object(status_tool.input_schema.as_ref().clone()),
        status_in_schema
    );
    assert_eq!(
        status_tool
            .output_schema
            .as_ref()
            .map(|m| Value::Object(m.as_ref().clone())),
        Some(status_out_schema)
    );

    let ip_tool = tools.iter().find(|t| t.name == "check.ip").unwrap();
    let ip_schema = ip_tool.output_schema.as_ref().expect("check.ip output");
    assert_eq!(ip_schema["type"], "object");
    assert_eq!(ip_schema["properties"]["results"]["type"], "array");
    assert_eq!(
        ip_tool.annotations.as_ref().and_then(|a| a.open_world_hint),
        Some(true)
    );
    assert!(
        status_tool
            .description
            .as_deref()
            .unwrap()
            .contains("last successful")
    );
    let timing = status_tool.description.as_deref().unwrap();
    for detail in ["elapsed_ms", "SSH", "cpu_sample_ms", "client round trip"] {
        assert!(timing.contains(detail), "{detail}");
    }
    assert_eq!(ip_tool.input_schema, status_tool.input_schema);
    assert_eq!(
        ip_tool.annotations.as_ref().and_then(|a| a.read_only_hint),
        Some(true)
    );

    // 2. Call check.list
    let list_res = client
        .call_tool(CallToolRequestParams::new("check.list"))
        .await
        .expect("call check.list");
    assert_ne!(list_res.is_error, Some(true));
    let list_val = list_res.structured_content.expect("structured_content");
    let list_out: ListOutput = serde_json::from_value(list_val).unwrap();
    assert_eq!(list_out.schema_version, 1);
    assert_eq!(list_out.hosts, vec!["office", "lab"]);

    // 3. Call check.status with default {} -> local
    let local_res = client
        .call_tool(CallToolRequestParams::new("check.status"))
        .await
        .expect("call check.status {}");
    assert_ne!(local_res.is_error, Some(true));
    let local_val = local_res.structured_content.expect("structured_content");
    let local_out: StatusOutput = serde_json::from_value(local_val).unwrap();
    assert_eq!(local_out.schema_version, 1);
    assert_eq!(local_out.scope, Scope::Local);
    assert_eq!(local_out.results.len(), 1);
    assert_eq!(local_out.results[0].id, "local");
    local_out.results[0].validate().expect("valid local report");

    // 4. Reject invalid check.status requests before spawning
    let invalid_cases = [
        json!({"scope": "host"}),
        json!({"id": "office"}),
        json!({"scope": "fleet", "id": "office"}),
        json!({"scope": "host", "id": "local"}),
        json!({"scope": "host", "id": "not_in_config"}),
        json!({"command": "whoami"}),
    ];
    for case in invalid_cases {
        let map: Map<String, Value> = case.as_object().unwrap().clone();
        let err = client
            .call_tool(CallToolRequestParams::new("check.status").with_arguments(map))
            .await;
        assert!(err.is_err(), "expected invalid_params error for {case}");
    }

    // Do not echo operator configuration or private paths over MCP.
    fs::write(&cfg_path, "unknown_field = 'PRIVATE_MARKER'").unwrap();
    for (tool, args) in [
        ("check.list", json!({})),
        ("check.status", json!({"scope":"fleet"})),
        ("check.status", json!({"scope":"host","id":"lab"})),
    ] {
        let err = client
            .call_tool(
                CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("Host configuration unavailable or invalid"));
        assert!(!err.contains("PRIVATE_MARKER"));
    }
    let _ = client.cancel().await;
}
