# JOONS 3.0 · JOONS Check 261218

[Maintainer guide and quick recovery](MAINTENANCE.md) — start here for scope, configuration, diagnosis, and safe verification.

An on-demand, read-only Windows and Linux host snapshot module for AI clients and operators. Built in Rust (edition 2024) under the MIT license, JOONS Check collects CPU, memory, fixed-disk, and uptime counters locally via `sysinfo` and across configured hosts in parallel over system OpenSSH.

The core snapshot tools work on demand. An optional [Windows Argus integration](docs/argus.md) offers aggregate measurements and history through `check.argus` and ten detailed read-only operations through `check.argus_query`. Detailed reads may include application names and process IDs. Its companion runs for the lifetime of that app when a non-interactive collector needs it.

## Features

For isolated Release checks only, `JOONS_CONTRACT_PROBE=1` makes `serve` accept only `{}`. List and status use bundled examples; IP and Argus return explicit unavailable reports. No inventory, SSH, public IP lookup or host measurement is used. Do not enable this in production.

- **Standalone local snapshot**: `joons-check local --json` requires no configuration file.
- **Parallel fleet collection**: queries up to 32 configured hosts concurrently over system OpenSSH with a 4.0s per-host deadline, 4.5s overall fleet budget, and 64 KiB per-host response limit. Deployments whose cold SSH connections take longer can raise both deadlines with `JOONS_CHECK_HOST_TIMEOUT_MS` and `JOONS_CHECK_FLEET_BUDGET_MS` (1000–120000 ms; invalid values fall back to the defaults).
- **Read-only MCP server**: `joons-check serve` exposes four read-only tools (`check.list`, `check.status`, `check.ip`, `check.argus`) over stdio with structured JSON output.
- **Zero-trust inventory boundary**: only aliases declared in the operator-owned TOML file can be queried; OpenSSH runs with `-n -T -x -a`, `BatchMode=yes`, `StrictHostKeyChecking=yes`, `ClearAllForwardings=yes`, and the fixed remote command `joons-check local --json`.

## Installation

### From release archives

Download the archive for your platform (`windows-x86_64` or `linux-x86_64`) together with `SHA256SUMS`, verify the checksum, and place `joons-check` (or `joons-check.exe`) on your `PATH`:

```bash
# Linux (x86_64)
sha256sum -c SHA256SUMS
chmod +x joons-check
```

```powershell
# Windows (x86_64)
Get-FileHash .\joons-check.exe -Algorithm SHA256
```

For remote fleet queries, install the `joons-check` binary on each target host so `joons-check local --json` is resolvable in the remote non-interactive SSH `PATH`. Remote Windows hosts require an already-configured OpenSSH Server and pre-verified `known_hosts` entries.

### Build from source

Requires Rust 1.95+ (edition 2024):

```bash
cargo build --release --locked
```

To embed an explicit 40-character commit hash:

```bash
JOONS_BUILD_SHA=$(git rev-parse HEAD) cargo build --release --locked
```

## Configuration

Remote host aliases are stored outside the repository in an operator-owned TOML file. Unknown keys, duplicate IDs, reserved ID `local`, and malformed SSH aliases are rejected.

Default location:
- **Linux**: `$XDG_CONFIG_HOME/joons-check/hosts.toml` or `~/.config/joons-check/hosts.toml`
- **Windows**: `%APPDATA%\joons-check\hosts.toml`
- **Override**: `--config <PATH>` flag or `JOONS_CHECK_CONFIG` environment variable

Example `hosts.toml`:

```toml
[[hosts]]
id = "seattle"
local = true

[[hosts]]
id = "shanghai"
ssh_alias = "joons-shanghai"

[[hosts]]
id = "office"
ssh_alias = "office-readonly"
```

`local = true` marks this machine itself: fleet status/IP include it
under its id, so no separate local call is needed. Keep this inventory
in sync with the gateway host registry plus search-only hosts such as
Shanghai.

Keep private SSH hostnames, accounts, and keys in your local `~/.ssh/config` and `~/.ssh/known_hosts`. Never commit real inventories or credentials.

## CLI Usage

```bash
joons-check local --json
joons-check list
joons-check list --json
joons-check host office
joons-check host office --json
joons-check fleet --json
joons-check serve
```

Pass `--config /path/to/hosts.toml` before any subcommand to use a custom inventory file.

## MCP Server

Launch `joons-check serve` over stdio. Standard output is reserved exclusively for MCP JSON-RPC frames; diagnostic logs (`tracing`) are written to standard error (`RUST_LOG=info` for verbose logs).

Example MCP client configuration:

```json
{
  "mcpServers": {
    "joons-check": {
      "command": "joons-check",
      "args": ["serve"]
    }
  }
}
```

| Tool | Read-Only | Input Schema | Output Schema |
| --- | --- | --- | --- |
| `check.list` | Yes | [list-input.schema.json](schema/list-input.schema.json) | [list-output.schema.json](schema/list-output.schema.json) |
| `check.status` | Yes | [status-input.schema.json](schema/status-input.schema.json) | [status-output.schema.json](schema/status-output.schema.json) |
| `check.ip` | Yes | [status-input.schema.json](schema/status-input.schema.json) | Measured public egress IP and available geolocation for each selected host. See [IP check](#ip-check). |
| `check.argus` | Yes | [argus-input.schema.json](schema/argus-input.schema.json) | [Windows aggregate counters and history](docs/argus.md) |

Example `check.status` arguments:
- `{}` or `{"scope": "local"}` — local machine snapshot
- `{"scope": "host", "id": "office"}` — single configured alias
- `{"scope": "fleet"}` — all configured aliases in configuration order

## Collection & Performance Contract

- Selective `sysinfo` refresh: samples CPU twice on the same `System` instance across `MINIMUM_CPU_UPDATE_INTERVAL`.
- Monotonic `elapsed_ms` and UTC RFC 3339 (`Z`) `observed_at`.
  For a remote status report, the caller measures `results[].elapsed_ms` from
  SSH startup through command completion, including the remote collection.
  The full client round trip and the CPU sample window (`cpu_sample_ms`)
  are separate measurements.
- Integer byte counts with `available <= total` enforced for memory and every disk.
- Opaque, deterministic local fixed volume IDs (`vol1`, `vol2`, ...); network and removable media are excluded.
- Unreadable metrics return `null` with `state: "partial"` and `error_code: "METRIC_UNAVAILABLE"`.
- Per-host failures (timeouts, transport errors, schema mismatch, output limit, budget exhaustion) are reported in-envelope without failing other hosts. A timeout (`DEADLINE_EXCEEDED`) never assumes power loss.

Performance targets:
- Local snapshot p95: `<= 1.0s`
- 6 healthy hosts in parallel: `<= 2.0s`
- Fleet including stalled/unresponsive hosts: `<= 4.5s`
- Individual host deadline: `4.0s`
- Max concurrency: `32`
- Max response size per host: `64 KiB`

## Local Verification

Read [STANDARD.md](STANDARD.md) and [module.json](module.json). Run all local checks before opening a PR:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
python3 tests/contracts.py
```

Contract tests require Python 3.10+ with `jsonschema[format]>=4,<5`.

## License

MIT — see [LICENSE](LICENSE).

## IP check

`check.ip` / `joons-check ip [alias|fleet] --json` measures the public IP (pure `curl` to icanhazip.com) and location from the DB-IP Lite MMDB database (CC BY 4.0, no key; IP geolocation by DB-IP). Place `dbip-city-lite.mmdb` next to the executable or set `JOONS_DBIP_MMDB`. Result includes country and a `china`/`global` zone label. Route by measured exit zone, not physical location; the AI procedure is `search.guide` in joons-search.


The default `joons-check ip --json` remains compatible with strict v1 SSH peers. Remote IP checks request `--with-observed-at`, and the MCP `check.ip` tool returns available observation timestamps. Rows from an older peer may have no observation time; missing times are not inferred.

### IP failure diagnostics

Inspect each `check.ip` result independently. On failure, the MCP row
includes `failure_phase` and `error_code` next to the existing `error`.
An observed HTTP rejection also includes `http_status`. These fields are
available in the human CLI as phase, code and error text. The JSON CLI
retains the strict v1 wire format for older collectors. A successful
search and a successful exit measurement are independent observations.

| Symptom | Where to check |
| --- | --- |
| `QUEUE` | The fleet budget expired before the check could start. |
| `SSH_AUTH` or `HOST_KEY` | Review the configured identity or host key with the operator. |
| `REMOTE_COMMAND` or `REMOTE_RESPONSE` | Check the authorized collector command and its single local v1 response. |
| `IP_ECHO_DNS`, `IP_ECHO_CONNECT` or `IP_ECHO_TLS` | Check name resolution, connectivity or certificate validation on the measured host. |
| `IP_ECHO_HTTP` | The external service returned an HTTP error. Older collectors may report curl exit 22 without a status number. |
| `GEOLOCATION` | Keep the measured IP. Check the local MMDB before inferring a region. |

A timeout reports the last observed SSH milestone if available. `UNKNOWN`
means that no reliable milestone was recorded. A local entry in a named
or fleet check is subject to the per-host timeout and the remaining fleet
budget. The echo request uses a fixed URL with curl startup files disabled.
The results omit raw SSH diagnostics, HTTP headers and response bodies.

### Status failure diagnostics

The human CLI and a supplemental MCP text block report the last SSH
milestone observed on a failed check.status call. The strict structured
status response and the remote JSON contract are unchanged. The diagnostic
block contains failure_phases with only alias, elapsed_ms, phase and error_code.
SSH_CONNECT, SSH_HANDSHAKE, SSH_AUTH, SESSION_SETUP, REMOTE_COMMAND and
RESPONSE_STARTED are progress observations, not proof that a host is offline.
NAME_RESOLUTION and HOST_KEY identify explicit failures. FLEET_QUEUE means
no slot was available before the budget expired. UNKNOWN preserves ambiguity.
Never persist raw SSH diagnostic output.

Both remote checks require the SSH client to exit and its response stream
to close within the deadline. On Unix a shared connection can outlive the
client and keep the diagnostic stream open. This no longer delays a
completed response or forces a retry on the first call.

The supplemental check.status text also includes host_history with last_success_at in UTC per alias. Only fully healthy responses update it. Unseen hosts start with null. History is atomically saved next to the inventory in hosts.last-ok.json under a separate file lock. Only aliases and UTC timestamps are stored. If storage is busy, corrupt or unavailable, history_scope reports process instead of persistent. Remove the history file while stopped before reassigning an alias.
