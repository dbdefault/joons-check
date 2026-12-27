use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

use assert_cmd::Command;
use joons_check::config::Config;
#[cfg(unix)]
use joons_check::config::HostConfig;
use joons_check::error::HostErrorCode;
use joons_check::schema::{HostReport, HostState, ListOutput, Scope, StatusOutput};
#[cfg(unix)]
use joons_check::ssh::{RunnerOptions, collect_fleet_snapshot, collect_host_snapshot};
use tempfile::TempDir;

fn bin_cmd() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("joons-check"))
}

#[test]
fn metric_presence_is_consistent_between_ok_and_partial() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/host.json")).unwrap();
    let complete = &fixture["results"][0];
    let metrics = [
        "cpu_usage_percent",
        "cpu_sample_ms",
        "memory_total_bytes",
        "memory_available_bytes",
        "uptime_seconds",
        "disks",
    ];
    for mask in 0..(1 << metrics.len()) {
        let mut value = complete.clone();
        for (idx, key) in metrics.iter().enumerate() {
            if mask & (1 << idx) != 0 {
                value[key] = serde_json::Value::Null;
            }
        }
        let mut report: HostReport = serde_json::from_value(value).unwrap();
        assert_eq!(report.validate().is_ok(), mask == 0, "ok {mask}");
        report.state = HostState::Partial;
        assert_eq!(
            report.validate().unwrap_err(),
            "partial state requires error_code METRIC_UNAVAILABLE"
        );
        report.error_code = Some(HostErrorCode::MetricUnavailable);
        assert_eq!(report.validate().is_ok(), mask != 0, "partial {mask}");
    }
}

#[test]
fn cli_local_json_satisfies_contract_invariants() {
    let assert = bin_cmd().args(["local", "--json"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let output: StatusOutput = serde_json::from_str(&stdout).expect("valid StatusOutput JSON");

    assert_eq!(output.schema_version, 1);
    assert_eq!(output.scope, Scope::Local);
    assert_eq!(output.results.len(), 1);

    let row = &output.results[0];
    assert_eq!(row.id, "local");
    assert!(matches!(row.state, HostState::Ok | HostState::Partial));
    assert!(
        row.validate().is_ok(),
        "validation failed: {:?}",
        row.validate()
    );
}

#[test]
fn cli_list_preserves_order_and_matches_snapshot() {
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

[[hosts]]
id = "desk"
ssh_alias = "desk-readonly"
"#,
    )
    .unwrap();

    let assert = bin_cmd()
        .args(["--config", cfg_path.to_str().unwrap(), "list", "--json"])
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let parsed: ListOutput = serde_json::from_str(&stdout).unwrap();
    insta::assert_json_snapshot!(parsed, @r#"
    {
      "schema_version": 1,
      "hosts": [
        "office",
        "lab",
        "desk"
      ]
    }
    "#);
}

#[test]
fn cli_host_rejects_reserved_invalid_and_unknown_aliases() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("hosts.toml");
    fs::write(
        &cfg_path,
        r#"
[[hosts]]
id = "office"
ssh_alias = "office-readonly"
"#,
    )
    .unwrap();

    for bad in ["local", "unknown_host", "-o", "user@example", "127.0.0.1"] {
        bin_cmd()
            .args([
                "--config",
                cfg_path.to_str().unwrap(),
                "host",
                bad,
                "--json",
            ])
            .assert()
            .failure();
    }
}

#[test]
fn config_rejects_unknown_keys_duplicates_and_bad_aliases() {
    assert!(Config::from_toml_str("extra = 1\n").is_err());
    assert!(
        Config::from_toml_str(
            r#"
[[hosts]]
id = "local"
ssh_alias = "box"
"#
        )
        .is_err()
    );
    assert!(
        Config::from_toml_str(
            r#"
[[hosts]]
id = "office"
ssh_alias = "-oProxyCommand=bad"
"#
        )
        .is_err()
    );
    assert!(
        Config::from_toml_str(
            r#"
[[hosts]]
id = "office"
ssh_alias = "a"

[[hosts]]
id = "office"
ssh_alias = "b"
"#
        )
        .is_err()
    );
}

#[test]
fn fixed_fixtures_deserialize_and_validate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let list_raw = fs::read_to_string(root.join("fixtures/list.json")).unwrap();
    let list: ListOutput = serde_json::from_str(&list_raw).unwrap();
    assert_eq!(list.schema_version, 1);

    for name in ["local.json", "host.json", "fleet.json"] {
        let raw = fs::read_to_string(root.join("fixtures").join(name)).unwrap();
        let snap: StatusOutput = serde_json::from_str(&raw).unwrap();
        assert_eq!(snap.schema_version, 1);
        for row in &snap.results {
            row.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}

#[test]
fn error_and_timeout_reports_match_inline_snapshots() {
    let timeout = HostReport::timeout("lab", 2500);
    assert!(timeout.validate().is_ok());
    insta::assert_json_snapshot!(timeout, @r#"
    {
      "id": "lab",
      "elapsed_ms": 2500,
      "state": "timeout",
      "platform": null,
      "revision": null,
      "build_commit": null,
      "observed_at": null,
      "cpu_usage_percent": null,
      "cpu_sample_ms": null,
      "memory_total_bytes": null,
      "memory_available_bytes": null,
      "uptime_seconds": null,
      "disks": null,
      "error_code": "DEADLINE_EXCEEDED"
    }
    "#);

    let err = HostReport::error("remote", 120, HostErrorCode::TransportFailed);
    assert!(err.validate().is_ok());
    insta::assert_json_snapshot!(err, @r#"
    {
      "id": "remote",
      "elapsed_ms": 120,
      "state": "error",
      "platform": null,
      "revision": null,
      "build_commit": null,
      "observed_at": null,
      "cpu_usage_percent": null,
      "cpu_sample_ms": null,
      "memory_total_bytes": null,
      "memory_available_bytes": null,
      "uptime_seconds": null,
      "disks": null,
      "error_code": "TRANSPORT_FAILED"
    }
    "#);
}

#[cfg(unix)]
fn create_mock_ssh(dir: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script = dir.join("mock_ssh.sh");
    let body = r#"#!/usr/bin/env sh
alias="$1"
case "$alias" in
  ok_alias)
    cat <<'EOF'
{"schema_version":1,"scope":"local","elapsed_ms":10,"results":[{"id":"local","elapsed_ms":10,"state":"ok","platform":"linux","revision":"261218","build_commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","observed_at":"2026-12-18T09:00:00Z","cpu_usage_percent":12.5,"cpu_sample_ms":205,"memory_total_bytes":8589934592,"memory_available_bytes":4294967296,"uptime_seconds":1023,"disks":[{"id":"vol1","total_bytes":200000000000,"available_bytes":25000000000}],"error_code":null}]}
EOF
    exit 0
    ;;
  partial_alias)
    cat <<'EOF'
{"schema_version":1,"scope":"local","elapsed_ms":10,"results":[{"id":"local","elapsed_ms":10,"state":"partial","platform":"windows","revision":"261218","build_commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","observed_at":"2026-12-18T09:00:00Z","cpu_usage_percent":null,"cpu_sample_ms":null,"memory_total_bytes":8589934592,"memory_available_bytes":4294967296,"uptime_seconds":1023,"disks":[],"error_code":"METRIC_UNAVAILABLE"}]}
EOF
    exit 0
    ;;
  connect_wait) echo "debug1: Connecting to example" >&2; exec sleep 3 ;;
  auth_wait) echo "debug1: Authentications that can continue: publickey" >&2; exec sleep 3 ;;
  exec_wait) echo "debug1: Sending command: example" >&2; exec sleep 3 ;;
  read_wait) printf "{" ; exec sleep 3 ;;
  timeout_alias)
    sleep 3
    exit 0
    ;;
  bad_json_alias)
    printf 'not json at all'
    exit 0
    ;;
  schema_v2_alias)
    printf '{"schema_version":2,"scope":"local","elapsed_ms":1,"results":[]}'
    exit 0
    ;;
  exceed_and_hold)
    printf '%129s' ''
    exec sleep 3
    ;;
  exact_limit) printf '%128s' '' ;;
  noisy_denial)
    echo "Permission denied (publickey)." >&2
    i=0
    while [ "$i" -lt 128 ]; do printf '%4096s' '' >&2; i=$((i+1)); done
    exit 255
    ;;
  oversize_alias)
    python3 -c 'print("x" * 70000)'
    exit 0
    ;;
  hostkey_alias)
    echo "Host key verification failed." >&2
    exit 255
    ;;
  remote_denial)
    echo "debug1: Sending command: joons-check local --json" >&2
    echo "sh: joons-check: Permission denied" >&2
    exit 126
    ;;
  denied_alias)
    echo "Permission denied (publickey)." >&2
    exit 255
    ;;
  missing_alias)
    echo "bash: joons-check: command not found" >&2
    exit 127
    ;;
  transport_alias)
    echo "ssh: connect to host example port 22: Connection refused" >&2
    exit 255
    ;;
  *)
    exit 1
    ;;
esac
"#;
    fs::write(&script, body).unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();
    script
}

#[cfg(unix)]
#[tokio::test]
async fn ssh_output_bound_does_not_wait_for_the_other_pipe_to_close() {
    use joons_check::ssh::{collect_remote_host, collect_remote_ip};
    let tmp = TempDir::new().unwrap();
    let opts = RunnerOptions {
        ssh_program: create_mock_ssh(tmp.path()).into_os_string(),
        use_openssh_flags: false,
        max_response_bytes: 128,
        ..Default::default()
    };
    for (alias, expected) in [
        ("exact_limit", HostErrorCode::InvalidResponse),
        ("exceed_and_hold", HostErrorCode::OutputLimit),
        ("noisy_denial", HostErrorCode::AccessDenied),
    ] {
        let host = HostConfig {
            id: "mock".into(),
            ssh_alias: alias.into(),
            local: false,
        };
        let deadline = Duration::from_secs(1);
        let (report, ip) = tokio::join!(
            collect_remote_host(&host, &opts, deadline),
            collect_remote_ip(&host, &opts, deadline)
        );
        assert_eq!(
            (report.error_code, ip.error.as_deref()),
            (Some(expected), Some(expected.as_str())),
            "{alias}"
        );
        assert!(report.validate().is_ok());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn fleet_handles_ok_partial_timeout_and_all_error_modes_in_order() {
    let tmp = TempDir::new().unwrap();
    let mock = create_mock_ssh(tmp.path());

    let opts = RunnerOptions {
        ssh_program: mock.into_os_string(),
        use_openssh_flags: false,
        max_concurrency: 6,
        host_timeout: Duration::from_millis(400),
        fleet_budget: Duration::from_millis(1200),
        max_response_bytes: 65_536,
    };

    let hosts = vec![
        HostConfig {
            id: "office".into(),
            ssh_alias: "ok_alias".into(),
            local: false,
        },
        HostConfig {
            id: "desk".into(),
            ssh_alias: "partial_alias".into(),
            local: false,
        },
        HostConfig {
            id: "lab".into(),
            ssh_alias: "timeout_alias".into(),
            local: false,
        },
        HostConfig {
            id: "badjson".into(),
            ssh_alias: "bad_json_alias".into(),
            local: false,
        },
        HostConfig {
            id: "v2node".into(),
            ssh_alias: "schema_v2_alias".into(),
            local: false,
        },
        HostConfig {
            id: "big".into(),
            ssh_alias: "oversize_alias".into(),
            local: false,
        },
    ];

    let snap = collect_fleet_snapshot(&hosts, &opts).await;
    assert_eq!(snap.schema_version, 1);
    assert_eq!(snap.scope, Scope::Fleet);
    let ids: Vec<_> = snap.results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["office", "desk", "lab", "badjson", "v2node", "big"]
    );

    for row in &snap.results {
        row.validate()
            .unwrap_or_else(|e| panic!("invalid row {}: {e}", row.id));
    }

    assert_eq!(snap.results[0].state, HostState::Ok);
    assert_eq!(snap.results[1].state, HostState::Partial);
    assert_eq!(
        snap.results[1].error_code,
        Some(HostErrorCode::MetricUnavailable)
    );
    assert_eq!(snap.results[2].state, HostState::Timeout);
    assert_eq!(
        snap.results[2].error_code,
        Some(HostErrorCode::DeadlineExceeded)
    );
    assert_eq!(
        snap.results[3].error_code,
        Some(HostErrorCode::InvalidResponse)
    );
    assert_eq!(
        snap.results[4].error_code,
        Some(HostErrorCode::IncompatibleSchema)
    );
    assert_eq!(snap.results[5].error_code, Some(HostErrorCode::OutputLimit));

    let hostkey = collect_host_snapshot(
        &HostConfig {
            id: "hk".into(),
            ssh_alias: "hostkey_alias".into(),
            local: false,
        },
        &opts,
    )
    .await;
    assert_eq!(
        hostkey.results[0].error_code,
        Some(HostErrorCode::HostKeyRejected)
    );

    let denied = collect_host_snapshot(
        &HostConfig {
            id: "dn".into(),
            ssh_alias: "denied_alias".into(),
            local: false,
        },
        &opts,
    )
    .await;
    assert_eq!(
        denied.results[0].error_code,
        Some(HostErrorCode::AccessDenied)
    );

    let missing = collect_host_snapshot(
        &HostConfig {
            id: "ms".into(),
            ssh_alias: "missing_alias".into(),
            local: false,
        },
        &opts,
    )
    .await;
    assert_eq!(
        missing.results[0].error_code,
        Some(HostErrorCode::CollectorMissing)
    );

    let transport = collect_host_snapshot(
        &HostConfig {
            id: "tr".into(),
            ssh_alias: "transport_alias".into(),
            local: false,
        },
        &opts,
    )
    .await;
    assert_eq!(
        transport.results[0].error_code,
        Some(HostErrorCode::TransportFailed)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn fleet_marks_skipped_hosts_budget_exhausted() {
    let tmp = TempDir::new().unwrap();
    let mock = create_mock_ssh(tmp.path());

    let opts = RunnerOptions {
        ssh_program: mock.into_os_string(),
        use_openssh_flags: false,
        max_concurrency: 1,
        host_timeout: Duration::from_millis(500),
        fleet_budget: Duration::from_millis(250),
        max_response_bytes: 65_536,
    };

    let hosts = vec![
        HostConfig {
            id: "slow1".into(),
            ssh_alias: "timeout_alias".into(),
            local: false,
        },
        HostConfig {
            id: "queued2".into(),
            ssh_alias: "ok_alias".into(),
            local: false,
        },
    ];

    let snap = collect_fleet_snapshot(&hosts, &opts).await;
    assert_eq!(snap.results.len(), 2);
    assert_eq!(snap.results[0].state, HostState::Timeout);
    assert_eq!(snap.results[1].state, HostState::Error);
    assert_eq!(
        snap.results[1].error_code,
        Some(HostErrorCode::BudgetExhausted)
    );
}
#[cfg(unix)]
#[tokio::test]
async fn timeout_progress_survives_cancellation() {
    let tmp = TempDir::new().unwrap();
    let mock = create_mock_ssh(tmp.path());
    let opts = RunnerOptions {
        ssh_program: mock.into_os_string(),
        use_openssh_flags: false,
        ..Default::default()
    };
    for (alias, expected) in [
        ("connect_wait", "SSH_CONNECT"),
        ("auth_wait", "SSH_AUTH"),
        ("exec_wait", "REMOTE_COMMAND"),
        ("read_wait", "RESPONSE_STARTED"),
        ("timeout_alias", "UNKNOWN"),
    ] {
        let host = HostConfig {
            id: "probe".into(),
            ssh_alias: alias.into(),
            local: false,
        };
        let report =
            joons_check::ssh::collect_remote_host(&host, &opts, Duration::from_millis(170)).await;
        assert_eq!(report.failure_phase, Some(expected));
        assert_eq!(report.error_code, Some(HostErrorCode::DeadlineExceeded));
        assert!(report.validate().is_ok());
        assert!(
            !serde_json::to_string(&report)
                .unwrap()
                .contains("failure_phase")
        );
    }
}

#[cfg(unix)]
#[test]
fn ip_local_scopes_preserve_report_and_timestamp_contract() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let cfg = dir.path().join("hosts.toml");
    fs::write(&cfg, "[[hosts]]\nid = \"desk\"\nlocal = true\n").unwrap();
    let curl = dir.path().join("curl");
    fs::write(&curl, "#!/bin/sh\necho \"$FIXTURE_IP\"\n").unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
    let mmdb = dir.path().join("invalid.mmdb");
    fs::write(&mmdb, "invalid").unwrap();
    for (echo, state) in [("invalid", "error"), ("192.0.2.1", "partial")] {
        for (arg, scope, id) in [
            ("local", "local", "local"),
            ("desk", "host", "desk"),
            ("fleet", "fleet", "desk"),
        ] {
            for observed in [false, true] {
                let mut cmd = bin_cmd();
                cmd.env("PATH", dir.path())
                    .env("FIXTURE_IP", echo)
                    .env("JOONS_DBIP_MMDB", &mmdb)
                    .arg("--config")
                    .arg(&cfg)
                    .args(["ip", arg, "--json"]);
                if observed {
                    cmd.arg("--with-observed-at");
                }
                let response = cmd.assert().success();
                let out: serde_json::Value =
                    serde_json::from_slice(&response.get_output().stdout).unwrap();
                assert_eq!(out["schema_version"], 1);
                assert_eq!(out["scope"], scope);
                assert_eq!(out["results"].as_array().unwrap().len(), 1);
                let row = &out["results"][0];
                assert_eq!(row["id"], id);
                assert_eq!(row["state"], state);
                assert!(row["error"].is_string());
                assert_eq!(
                    row["public_ip"].as_str(),
                    (state == "partial").then_some(echo)
                );
                assert_eq!(row.get("observed_at_epoch_s").is_some(), observed);
                assert!(out["elapsed_ms"].as_u64().unwrap() >= row["elapsed_ms"].as_u64().unwrap());
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn access_denied_after_login_is_a_remote_command_failure() {
    let tmp = TempDir::new().unwrap();
    let opts = RunnerOptions {
        ssh_program: create_mock_ssh(tmp.path()).into_os_string(),
        use_openssh_flags: false,
        ..Default::default()
    };
    for (alias, phase) in [
        ("denied_alias", "SSH_AUTH"),
        ("remote_denial", "REMOTE_COMMAND"),
    ] {
        let host = HostConfig {
            id: "fixture".into(),
            ssh_alias: alias.into(),
            local: false,
        };
        let report =
            joons_check::ssh::collect_remote_host(&host, &opts, Duration::from_secs(2)).await;
        assert_eq!(report.error_code, Some(HostErrorCode::AccessDenied));
        assert_eq!(report.failure_phase, Some(phase));
    }
}
