# JOONS 3.0 · JOONS Check 261218

An on-demand, read-only Windows and Linux snapshot for AI clients. This MIT preview publishes the contract and synthetic examples. The collector, SSH transport and executable packages are pending. No daemon, history, dashboard, health score or remediation.

## Use the contract

Read [the shared module standard](STANDARD.md), [the module manifest](module.json) and [the mixed fleet response](fixtures/fleet.json). Use Python 3.10+ with jsonschema 4.x for the specification tests.

    python -m pip install "jsonschema[format]>=4,<5"
    python tests/contracts.py

The planned CLI exposes local --json, list, host <alias>, fleet --json and serve. A standalone local snapshot needs no configuration. The stdio server exposes exactly two read-only tools. Structured results must match the corresponding output schema.

| Tool | Input | Output |
| --- | --- | --- |
| check.list | [Empty object](schema/list-input.schema.json) | [Inventory aliases in configuration order](schema/list-output.schema.json), no connections |
| check.status | [Local by default, explicit host or fleet](schema/status-input.schema.json) | [Snapshot](schema/status-output.schema.json) with one [row](schema/host-report.schema.json) per selected host |

Examples are `{}`, `{"scope":"host","id":"office"}` and `{"scope":"fleet"}`. Reserve local for this machine. Validate host membership before spawning a process. Reject invalid requests and configuration errors. Return per-host collection failures in a valid envelope. Preserve order, including skipped hosts. Set BUDGET_EXHAUSTED when no slot was available. A timeout gives no evidence of a power failure.

## Collection contract

Use sysinfo selective refresh. Sample CPU twice on the same System across MINIMUM_CPU_UPDATE_INTERVAL. Report elapsed milliseconds from monotonic clocks and observed_at in UTC RFC 3339. Byte counts are integers. Available memory and storage cannot exceed total capacity. Use opaque stable volume IDs for local fixed volumes, excluding network and removable media. Empty disks means a successful empty enumeration. Missing readings are null with METRIC_UNAVAILABLE. Failed requests have null metrics. Distinguish transport errors only when supported by evidence. Preserve the collector revision and build commit when measured. Reject incompatible wire versions independently of build revisions.

Read trusted, operator-owned TOML with unknown keys denied. Keep SSH destinations, keys and accounts outside the public repository.

    [[hosts]]
    id = "office"
    ssh_alias = "office-readonly"

Use system OpenSSH with a trusted alias, no stdin, PTY or forwarding, BatchMode and strict known-host checks. Run only the fixed remote command `joons-check local --json`. Never interpolate client strings. Require existing access including OpenSSH Server on remote Windows. Never enable services or accept keys automatically. Validate the remote local envelope and assign its inventory ID at the coordinator. Limit responses to 64 KiB per host. Bound concurrency to six and terminate children on cancellation or timeout. No retries.

Performance targets for six hosts are local p95 within one second, all online within two seconds, 2.5 seconds per host and three seconds overall including stalled hosts. Publish measurements only after native Windows and Linux testing. Keep partial and failed samples in timing reports.
