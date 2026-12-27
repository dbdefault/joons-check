# Maintainer guide

## Quick recovery

1. Record the sanitized request, scope, affected IDs, result state, error, elapsed time and tested revision; do not publish inventories, IP addresses, hostnames, credentials or SSH details.
2. Separate local collection from named-host and fleet collection. `check.list` only reads the inventory; it does not prove a host is reachable. An omitted scope means local, not fleet.
3. Read the appropriate source path below and reproduce using synthetic configuration or mocks. For remote failures distinguish configuration, SSH, fixed collector, schema and deadline. A timeout is not evidence of power loss.
4. Keep each host's failure in its envelope; do not weaken host-key checks or run arbitrary remote commands to make a check pass.

## Architecture and scope

[AGENTS.md](AGENTS.md) governs portability, private data and verification. [src/main.rs](src/main.rs) parses CLI commands; [src/mcp.rs](src/mcp.rs) `CheckServer` exposes MCP tools. [src/config.rs](src/config.rs) loads and validates inventory. [src/collector.rs](src/collector.rs) uses `sysinfo` for local snapshots; [src/ssh.rs](src/ssh.rs) `RunnerOptions`, `collect_host_snapshot`, and `collect_fleet_snapshot` bound remote work. [src/schema.rs](src/schema.rs) defines scope and validates reports; [schema/](schema/) and [fixtures/](fixtures/) are compatibility artifacts. [src/ip.rs](src/ip.rs) collects exit IP and DB-IP geolocation. [STANDARD.md](STANDARD.md), [module.json](module.json), and [tests/](tests/) supply additional contracts and coverage.

The portable tools take on-demand snapshots. See [Argus](docs/argus.md) for the optional Windows desktop companion and its lifetime. Remote commands are fixed: `joons-check local --json` for status and `joons-check ip --json` for IP. OpenSSH uses batch mode, strict known-host checking, no forwarding, and on non-Windows attempts connection reuse. Fleet status runs up to six checks in parallel. The default 5-second host deadline and 6-second fleet budget cover remote SSH work and scheduling. A local CPU sample or disk read already in progress can run longer. The per-host remote response limit is 65,536 bytes. Results retain inventory order. A `local = true` inventory entry participates under its configured ID; an unlisted local machine is not automatically added to fleet.

## Tools and CLI

| MCP tool | Actual arguments | Meaning |
| --- | --- | --- |
| `check.list` | `{}` | Configured IDs in order; no host contact. Extra fields rejected. |
| `check.status` | optional `scope`, optional `id` | CPU, memory, fixed disks and uptime snapshot. |
| `check.ip` | optional `scope`, optional `id` | Public exit IP and DB-IP location; shares status input schema. |
| `check.argus` | optional `view` | Fixed Windows overview or history. Use a Windows gateway target and a matching desktop companion. |
| `check.argus_query` | optional `operation` and operation fields | Ten read-only Argus calls. Output can include program names and process IDs. [Parameters and privacy](docs/argus.md#detailed-reads) |

For both status and IP, `{}` or `{"scope":"local"}` means local; `{"scope":"host","id":"example"}` selects a configured ID; `{"scope":"fleet"}` selects configured entries. Host requires an ID; ID without host scope, ID with local/fleet, reserved host ID `local`, unknown fields and unknown IDs are rejected. `check.ip` has no separately advertised output schema in `mcp.rs`; do not assume status fields apply to IP.

CLI syntax, from `main::Cli`: `joons-check [--config PATH] local|list|fleet [--json]`, `joons-check [--config PATH] host <alias> [--json]`, `joons-check [--config PATH] ip [alias|fleet] [--json]`, and `joons-check [--config PATH] serve`. CLI `ip local` is also local; MCP host ID `local` is invalid. The CLI alias is an inventory ID, not an arbitrary SSH destination. Local status and local IP do not load inventory.

Illustrative client requests, not live observations: after MCP initialization, send each line one at a time as a separate JSON-RPC message, not as one JSON object.

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"check.list","arguments":{}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"check.status","arguments":{"scope":"host","id":"example"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"check.ip","arguments":{"scope":"fleet"}}}
```

Start MCP with `joons-check serve`; stdout is protocol only and diagnostics go to stderr. CLI examples for an authorized synthetic inventory are `joons-check --config /path/to/synthetic.toml list --json` and `joons-check local --json`. IP calls contact an external service and fleet calls contact configured hosts: obtain authorization before using either. Tool responses are structured output with `schema_version`, scope where applicable, elapsed time and results; inspect each result, not merely transport success.

## Configuration and upstreams

`load_config`: explicit `--config` wins and must be readable; otherwise nonblank `JOONS_CHECK_CONFIG` wins, then on Windows `%APPDATA%/joons-check/hosts.toml`, or on Unix `$XDG_CONFIG_HOME/joons-check/hosts.toml` when nonempty, else `$HOME/.config/joons-check/hosts.toml`. A missing implicit path, including an environment-selected path, yields empty inventory; an existing invalid or unreadable file fails. `check.list` and nonlocal requests load inventory; local requests do not.

Synthetic inventory, not an instruction to connect:

```toml
[[hosts]]
id = "example_local"
local = true

[[hosts]]
id = "example_remote"
ssh_alias = "example-ssh-alias"
```

Unknown keys, duplicate IDs, `local` as ID, malformed IDs and invalid SSH aliases are rejected. IDs match `^[a-z][a-z0-9_-]{0,31}$`; aliases permit ASCII letters, digits, `.`, `_`, `-`, up to 128 characters and cannot start with `-`. At most one host may be marked `local = true`. Leave it out to collect only remote entries in fleet mode. A remote entry needs an alias; a local entry may omit it. Store real inventory and SSH configuration outside the repository.

`JOONS_CHECK_HOST_TIMEOUT_MS` and `JOONS_CHECK_FLEET_BUDGET_MS` override the remote and queue budgets only for integers from 1000 to 120000; invalid values fall back. `RUST_LOG` controls stderr tracing. The remote collector must already be on the noninteractive remote PATH; authorization, verified host keys and existing SSH configuration belong to the operator.

IP uses system `curl -q -4` against `https://icanhazip.com`, with a four-second curl limit and five-second wrapper, then the first existing DB-IP Lite MMDB candidate: nonempty `JOONS_DBIP_MMDB`, executable directory, `$HOME/.local/share/joons-check`, `%APPDATA%/joons-check`, then `/usr/local/share/joons-check` (all named `dbip-city-lite.mmdb`). The first existing file is used even if unreadable; no later candidate is tried in that case. DB-IP attribution is `IP geolocation by DB-IP (CC BY 4.0)`. `CN` maps to `china`, other known country codes to `global`, absent country to `unknown`. The measured exit is not the host's physical location.

Named and fleet IP checks include local entries in the deadline calculation.
If a slow echo consumes the remaining time, check the per-host timeout
and fleet budget. Use `scope=host` with one known ID to avoid querying
other devices. The echo code never enables SSH forwarding or changes
known host settings. An SSH permission error after command dispatch is a
`REMOTE_COMMAND` failure. An HTTP 403 returned by the IP echo service
is an `IP_ECHO_HTTP` failure. Use the [failure table](README.md#ip-failure-diagnostics)
to distinguish both from an unavailable location database. Do not infer
search availability from the IP check.

When the first call times out at `RESPONSE_STARTED` and a repeat succeeds,
compare the SSH client's exit time and stdout EOF with the diagnostic
stream lifetime. A verbose OpenSSH connection master can retain stderr
until `ControlPersist` expires. Exercise both `completed_ssh_calls` tests
in `tests/cli_integration.rs` before changing the deadline. A live client
or an open response pipe must still time out. Preserve the response byte
cap, bounded diagnostic prefix and host key checks.

## Failure tree and result interpretation

* Configuration or argument error: compare requested scope and ID with `StatusInput::resolve` and `Config::validate`; MCP deliberately redacts detailed configuration errors. CLI diagnostics may contain private paths or TOML; sanitize before sharing.
* Status `partial` / `METRIC_UNAVAILABLE`: some metrics are null, not zero. `timeout` / `DEADLINE_EXCEEDED` means the collection deadline expired, not that the host is off. `BUDGET_EXHAUSTED` is a fleet scheduling/budget result.
* `HOST_KEY_REJECTED` or `ACCESS_DENIED`: seek operator review of verified host keys or authorization; never disable checks. `TRANSPORT_FAILED` includes network/SSH failures; `COLLECTOR_MISSING` is reported only for recognizable missing-command evidence. Ambiguous nonzero exits may be `COLLECTION_FAILED`.
* `INCOMPATIBLE_SCHEMA`, `INVALID_RESPONSE`, `OUTPUT_LIMIT`: compare remote collector revision, schema version, single-local-result envelope and 64 KiB limit; see `parse_and_validate_remote_response`. Do not relax validation to hide malformed output.
* IP `error` means IP collection failed; `partial` can preserve a public IP while MMDB is absent, unreadable, lacks the IP, or lookup fails. `unknown` is not proof of global or China. The MCP result keeps `error` and `state` and adds `failure_phase`, `error_code` and a measured `http_status` when applicable. The CLI JSON retains the v1 fields.
* Check successful rows independently even when other hosts fail. Results are observations at a point in time, not health or remediation decisions.

## Worked synthetic failure dialogues and repairs

These examples are constructed from source and fixtures, not live measurements. Do not connect to real hosts or publish their inventory. The status and list outputs below are the structured result objects, not a claim about every MCP client's outer JSON-RPC serialization.

### Wrong scope: repair the input

Client call:

```json
{"name":"check.status","arguments":{"id":"example_remote"}}
```

Expected MCP error fields are `code:-32602` and `message:"invalid request: 'id' requires scope 'host'"`. `StatusInput::resolve` rejects the request before inventory lookup or SSH. The concrete repair is:

```json
{"name":"check.status","arguments":{"scope":"host","id":"example_remote"}}
```

This requests one configured entry; it is not a fleet request. If the intended operation is fleet instead, use `{"scope":"fleet"}` and omit `id`. Check [tests/mcp_integration.rs](tests/mcp_integration.rs), which exercises missing host ID, ID without host scope, fleet with ID, reserved and unknown IDs, and extra fields. Regression coverage should assert both the error and absence of remote work, then verify the valid scope with a mock.

### List success is not remote success

For an isolated synthetic inventory containing IDs `example_local` and `example_remote`, client call `{"name":"check.list","arguments":{}}` yields this structured output:

```json
{"schema_version":1,"hosts":["example_local","example_remote"]}
```

The list proves only that configuration loaded. A subsequent fleet status call `{"name":"check.status","arguments":{"scope":"fleet"}}` can return the following complete synthetic structured output:

```json
{"schema_version":1,"scope":"fleet","elapsed_ms":5000,"results":[
  {"id":"example_local","elapsed_ms":205,"state":"ok","platform":"linux","revision":"261218","build_commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","observed_at":"2026-12-18T09:00:00Z","cpu_usage_percent":14.9,"cpu_sample_ms":205,"memory_total_bytes":8589934592,"memory_available_bytes":4294967296,"uptime_seconds":1023,"disks":[],"error_code":null},
  {"id":"example_remote","elapsed_ms":5000,"state":"timeout","platform":null,"revision":null,"build_commit":null,"observed_at":null,"cpu_usage_percent":null,"cpu_sample_ms":null,"memory_total_bytes":null,"memory_available_bytes":null,"uptime_seconds":null,"disks":null,"error_code":"DEADLINE_EXCEEDED"}
]}
```

Trace: `CheckServer::call_tool` loads inventory → `collect_fleet_snapshot` schedules entries → `collect_remote_host` returns a timeout row when the deadline expires. The local row remains usable; neither the timeout nor null fields prove power loss. Repair depends on evidence: have the authorized operator investigate the SSH path and remote collector; if measured legitimate latency exceeds the default, consider documented deadline overrides for both host and fleet budgets rather than changing security checks. Do not blindly increase limits or add retries.

Regression: use the mock-SSH fleet cases in [tests/cli_integration.rs](tests/cli_integration.rs) and compare with [fixtures/fleet.json](fixtures/fleet.json). Assert order, independent healthy rows, deadline/error codes, null invariants, and bounded fleet completion; exercise `BUDGET_EXHAUSTED` separately. `HOST_KEY_REJECTED` requires verified operator review, not disabling strict checking. A malformed remote envelope must stay `INVALID_RESPONSE`; see `parse_and_validate_remote_response` in [src/ssh.rs](src/ssh.rs).

### IP available, location unavailable

For `{"name":"check.ip","arguments":{}}`, suppose an isolated mock returns the documentation-only IPv4 address `192.0.2.1` and no MMDB candidate exists. The source-shaped structured result is:

```json
{"schema_version":1,"scope":"local","elapsed_ms":12,"results":[{"id":"local","elapsed_ms":12,"state":"partial","public_ip":"192.0.2.1","country_code":null,"country_name":null,"region":null,"city":null,"latitude":null,"longitude":null,"zone":"unknown","source":"dbip-city-lite","attribution":"IP geolocation by DB-IP (CC BY 4.0)","failure_phase":"GEOLOCATION","error_code":"MMDB_MISSING","error":"DB-IP Lite MMDB not installed; download dbip-city-lite MMDB (CC BY 4.0) and set JOONS_DBIP_MMDB"}]}
```

Timings are illustrative. Trace: `collect_local_ip` obtains a parseable IP, then `mmdb_candidates` finds no existing file; the IP survives but no exit zone is inferred. The practical repair is for an authorized operator to provide an already obtained, appropriate DB-IP Lite database in a supported location or set `JOONS_DBIP_MMDB`; check earlier candidate precedence if an existing file cannot be opened. No download or installation is implied by this example. Regression-check missing, unreadable, lookup-miss and successful mock cases, ensuring `partial` remains distinct from a curl `error`; test `zone_for` for `CN`, another country, and no country. Never substitute physical host location for missing exit data.

## Change, verification and rollback

### Known baseline discrepancies at `040e57d`

On Windows with Rust 1.95, `cargo test --locked` passed but `python3 tests/contracts.py` failed `Contracts.test_manifest`: [the test](tests/contracts.py) expects only `check.list` and `check.status`, whereas [the manifest](module.json) also declares `check.ip`. This is a catalog assertion, not evidence that an IP service is unreachable. Compare the running `tools/list` names with the manifest, the test's exact list and any per-tool schema assertions. For a code repair, preserve the live contract, validate the IP schema and add explicit coverage before revising expectations. Do not remove `check.ip` or skip the assertion to get a green result.

`cargo fmt --all --check` also reported a formatting difference in `collect_host_ip` in [src/ssh.rs](src/ssh.rs). Review the formatter diff separately from changes in network behavior. These failures predate the manual. Re-run both commands on the revision being assessed and report the results separately from Rust unit tests.

Before editing, record the baseline revision, target platforms, schema and fixtures, sanitized reproduction and approval boundaries. Follow [AGENTS.md](AGENTS.md): isolated branch/worktree, tests first for new behavior, keep schema and fixtures stable, and review incompatible wire changes under a new `schema_version`. Do not add workflows or publish private inventory. Review Windows and Linux behavior, fixed commands, deadlines, scope and failure isolation.

After a change, authorized maintainers run `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --release --locked`, and `python3 tests/contracts.py`. The contract script needs Python and its documented JSON Schema dependency. Use synthetic fixtures and mocked SSH for local verification; an authorized real MCP call on the deployed target is a separate AGENTS requirement. Record commands, full relevant outputs and exit codes, tested commit, platforms, timings and anything unverified. A build does not prove deployment.

For an approved update, compare revision, schemas and compatibility against baseline and retain the known-good release and operator configuration. If regression occurs, an authorized operator restores the known-good release/configuration using the normal change process and repeats the sanitized reproduction plus applicable MCP verification. Do not bypass SSH trust, erase evidence or assume rollback reverses external effects.

## GitHub-only handoff

1. In the repository, locate the failing symbol: start with `StatusInput::resolve` in [src/schema.rs](src/schema.rs), `load_config` in [src/config.rs](src/config.rs), or `parse_and_validate_remote_response` in [src/ssh.rs](src/ssh.rs); follow [src/mcp.rs](src/mcp.rs) or [src/ip.rs](src/ip.rs) for the affected tool. Preserve local, host and fleet distinctions and schema compatibility.
2. With authorization, edit on a new isolated branch or fork and open a PR. Attach the sanitized reproduction, expected and actual fields, root-cause hypothesis, affected revision, and proposed regression; omit private inventories, IP addresses, SSH details and credentials. Follow [AGENTS.md](AGENTS.md), including `[skip ci]` in commit messages and no new GitHub Actions workflows.
3. Inspect the complete PR diff and any available GitHub checks; record their actual outcomes or absence. Hand off the native checks, target-platform evidence and authorized deployed MCP verification in [Change, verification and rollback](#change-verification-and-rollback) to a maintainer with the necessary access. Browser-visible checks alone do not establish those results or deployment.
4. If an approved change must be reversed, have an authorized maintainer use a reviewed revert PR targeting that change without discarding unrelated work. Deployment rollback is a separate operator action. Repeat the relevant regression and authorized MCP verification on the restored revision and report results; never weaken SSH trust to make verification pass.


### Isolated MCP contract

Run the Developer contract checker against `check.contract.json` with
`JOONS_CONTRACT_PROBE=1` set only for that invocation. It compares the
inventory and status fixtures and a synthetic `check.ip` error against the
advertised output schemas. This test makes no public IP request and cannot
verify live connectivity. A normal `check.ip` call contacts an external
echo service. A configured `check.status` collector can update its local
last-success history when it reads target metrics.
