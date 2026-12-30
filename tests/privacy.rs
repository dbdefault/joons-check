use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn rpc_failures_reach_the_caller_without_logging_private_fields() {
    for level in [None, Some("trace"), Some("rmcp::service=trace")] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("stderr");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_joons-check"));
        cmd.current_dir(dir.path())
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log).unwrap())
            .env_remove("RUST_LOG");
        if let Some(level) = level {
            cmd.env("RUST_LOG", level);
        }
        let mut child = cmd.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let marker = "private-fixture-689321";
        for message in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"test","version":"1"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":marker,"arguments":{"path":marker,"content":marker}}}),
        ] {
            writeln!(input, "{message}").unwrap();
            if let Some(id) = message.get("id") {
                let reply = lines
                    .by_ref()
                    .map(|s| serde_json::from_str::<Value>(&s.unwrap()).unwrap())
                    .find(|r| r.get("id") == Some(id))
                    .unwrap();
                if id == 2 {
                    assert!(reply["error"].is_object() || reply["result"]["isError"] == true);
                }
            }
        }
        drop(input);
        assert!(child.wait().unwrap().success());
        assert!(!std::fs::read_to_string(log).unwrap().contains(marker));
    }
}
