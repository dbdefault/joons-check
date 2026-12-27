//! The IP check must distinguish the remote command, IP service and location DB.
//! All programs are deterministic test doubles in a private directory.
#![cfg(unix)]
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use tempfile::tempdir;
use tokio::process::Command;

async fn request(scope: &str, ssh: &str, curl: &str) -> Value {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    for (name, body) in [("ssh", ssh), ("curl", curl)] {
        let p = root.join(name);
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let cfg = root.join("hosts.toml");
    fs::write(
        &cfg,
        "[[hosts]]\nid='here'\nlocal=true\n[[hosts]]\nid='other'\nssh_alias='example'\n",
    )
    .unwrap();
    let mmdb = root.join("stub.mmdb");
    fs::write(&mmdb, b"invalid").unwrap();
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("joons-check"));
    cmd.current_dir(root)
        .arg("--config")
        .arg(&cfg)
        .arg("serve")
        .env("PATH", root)
        .env("JOONS_DBIP_MMDB", mmdb)
        .env("JOONS_CHECK_HOST_TIMEOUT_MS", "1000")
        .env("JOONS_CHECK_FLEET_BUDGET_MS", "1000")
        .env_remove("JOONS_CONTRACT_PROBE")
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let mut args = json!({"scope":scope});
    if scope == "host" {
        args["id"] = json!("other");
    }
    let q =
        CallToolRequestParams::new("check.ip").with_arguments(args.as_object().unwrap().clone());
    let reply = tokio::time::timeout(Duration::from_millis(1900), client.call_tool(q))
        .await
        .expect("the fleet budget must cover local echo work")
        .unwrap();
    let value = reply.structured_content.unwrap();
    assert!(!value.to_string().contains("PRIVATE_FIXTURE"));
    client.cancel().await.unwrap();
    value["results"][0].clone()
}

#[tokio::test]
async fn ssh_access_denial_is_distinct_from_an_http_rejection() {
    for (stderr, exit, phase) in [
        ("Permission denied (publickey)", 255, "SSH_AUTH"),
        (
            "debug1: Sending command: joons-check ip --json\nsh: permission denied",
            126,
            "REMOTE_COMMAND",
        ),
    ] {
        let ssh = format!("echo '{stderr} PRIVATE_FIXTURE' >&2; exit {exit}");
        let r = request("host", &ssh, "exit 1").await;
        assert_eq!(r["failure_phase"], phase);
        assert_eq!(r["error_code"], "ACCESS_DENIED");
        assert_eq!(r["error"], "ACCESS_DENIED");
        assert!(r.get("http_status").is_none());
    }
    let r = request(
        "local",
        "exit 1",
        "echo PRIVATE_FIXTURE; echo JOONS_HTTP:403; exit 22",
    )
    .await;
    assert_eq!(r["failure_phase"], "IP_ECHO_HTTP");
    assert_eq!(r["error_code"], "HTTP_ERROR");
    assert_eq!(r["http_status"], 403);
    assert!(r["public_ip"].is_null());
}

#[tokio::test]
async fn failed_geolocation_keeps_the_measured_address() {
    let r = request("local", "exit 1", "echo 192.0.2.3; echo JOONS_HTTP:200").await;
    assert_eq!(r["state"], "partial");
    assert_eq!(r["zone"], "unknown");
    assert_eq!(r["public_ip"], "192.0.2.3");
    assert_eq!(r["failure_phase"], "GEOLOCATION");
    assert_eq!(r["error_code"], "MMDB_OPEN_FAILED");
}

#[tokio::test]
async fn fleet_budget_includes_the_local_echo() {
    let row = request("fleet", "exit 1", "exec /bin/sleep 4").await;
    assert_eq!(row["state"], "timeout");
    assert_eq!(row["error_code"], "DEADLINE_EXCEEDED");
    assert_eq!(row["failure_phase"], "IP_ECHO");
}

#[tokio::test]
async fn remote_ip_service_failure_does_not_become_an_ssh_failure() {
    let v = json!({"schema_version":1,"scope":"local","elapsed_ms":1,"results":[{
        "id":"local","state":"error","elapsed_ms":1,"zone":"unknown",
        "source":"dbip-city-lite","attribution":"fixture","error":"echo HTTP 502"
    }]});
    let r = request("host", &format!("echo '{v}'"), "exit 1").await;
    assert_eq!(r["id"], "other");
    assert_eq!(r["http_status"], 502);
    assert_eq!(r["failure_phase"], "IP_ECHO_HTTP");
    assert_eq!(r["error_code"], "HTTP_ERROR");
}

#[tokio::test]
async fn invalid_and_self_diagnosed_responses_are_not_trusted() {
    let row = json!({"id":"local","elapsed_ms":1,"state":"error","zone":"unknown",
        "source":"dbip-city-lite","attribution":"fixture","error":"PRIVATE_FIXTURE"});
    for patch in [
        json!({"state":"ok","error":null}),
        json!({"failure_phase":"SSH_AUTH"}),
        json!({"error_code":"ACCESS_DENIED"}),
        json!({"http_status":403}),
    ] {
        let mut response = row.clone();
        response
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let body = json!({"schema_version":1,"scope":"local","elapsed_ms":1,"results":[response]});
        let result = request("host", &format!("echo '{body}'"), "exit 1").await;
        assert_eq!(result["failure_phase"], "REMOTE_RESPONSE");
        assert_eq!(result["error_code"], "INVALID_RESPONSE");
        assert!(result["public_ip"].is_null());
    }
}

#[tokio::test]
async fn remote_deadline_reports_observed_progress_without_forwarding_stderr() {
    let row = request(
        "host",
        "echo 'debug1: connecting to PRIVATE_FIXTURE' >&2; exec /bin/sleep 4",
        "exit 1",
    )
    .await;
    assert_eq!(row["state"], "timeout");
    assert_eq!(row["failure_phase"], "SSH_CONNECT");
    assert_eq!(row["error_code"], "DEADLINE_EXCEEDED");
}
