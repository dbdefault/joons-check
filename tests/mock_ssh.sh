#!/usr/bin/env sh
alias="$1"
case "$alias" in
  detached_denial)
    sleep 2 >/dev/null &
    echo "Permission denied (publickey)." >&2
    exit 255
    ;;
  detached_ip)
    sleep 2 >/dev/null &
    echo '{"schema_version":1,"scope":"local","elapsed_ms":1,"results":[{"id":"local","elapsed_ms":1,"state":"ok","public_ip":"192.0.2.1","zone":"unknown","source":"dbip-city-lite","attribution":"fixture"}]}'
    exit 0
    ;;
  open_response)
    sleep 2 2>/dev/null &
    exit 0
    ;;
  closed_streams)
    exec sleep 2 >/dev/null 2>/dev/null
    ;;
  detached_status|ok_alias)
    if [ "$alias" = detached_status ]; then sleep 2 >/dev/null & fi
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
