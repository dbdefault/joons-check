# Windows Argus integration

Use `check.argus` for current totals and recorded trends on one selected Windows host. Use `check.status` for the existing portable snapshots and fleet views. The two sources use different sampling intervals.

## Operator setup

1. Install a verified [Argus release](https://github.com/Ray-lea/Argus/releases/tag/v0.9.2) in its standard Program Files location. Keep the installed executable and Check binaries in directories protected against modification by other users.
2. Open Argus from the signed-in desktop. Keep Check and its desktop companion unprivileged. Enable [Allow AI clients](https://github.com/Ray-lea/Argus/blob/v0.9.2/docs-en/guide/settings/ai-access.md). This enables local read-only clients in that user’s desktop session. Check never changes this setting. History relies on the user’s recording and retention choices.
3. For a local interactive Check client, query directly. For a session-zero caller, build and verify the Windows package with `joons-release ci --contract check.contract.json --include-bin joons-argus-session`. Install the two verified executables together. In the same interactive session as Argus, start the companion once for the current Argus process.

```powershell
$session = (Get-Process -Id $PID).SessionId
$app = Get-Process -Name argus,argus-admin -ErrorAction SilentlyContinue |
    Where-Object { $_.SessionId -eq $session }
if ($session -gt 0 -and @($app).Count -eq 1) {
    Start-Process -FilePath (Join-Path $PWD 'joons-argus-session.exe') -ArgumentList ([string]$app.Id)
}
```

The companion checks the image and session, reads only when asked and exits when the monitored process ends. If the operator already enabled Argus administrator mode, the companion can monitor Argus's protected desktop copy. Its path must identify the current account under the official runtime directory. Each component must be free of reparse points and the file must match the installed Argus executable byte for byte. The monitor accepts neither the service nor another user's copy. All reads still use the regular installed client, without elevation. Restart the companion after reopening Argus. This setup registers no scheduled task, startup entry, driver, privileged service or network listener. Check leaves the user's Task Manager and sensor settings unchanged. To disable the integration, turn off AI access and exit Argus. Remove the companion after it exits, and restore the previous Check package if needed.

## Aggregate calls

The gateway supplies `target_pc` for the chosen Windows machine. The module itself accepts only `view`. It ignores the fleet inventory and never opens an SSH connection for this tool.

| View | Source and upper bound |
| --- | --- |
| `overview` (default) | Current CPU, memory, process count, busiest GPU, sample age, uptime, recording state and available history bounds |
| `history_1h` | 12 buckets |
| `history_24h` | 24 buckets |
| `history_7d` | 28 buckets |
| `history_30d` | 30 buckets |

A successful call has `state=ok` with `data.overview` or `data.history`. The history contains CPU and GPU percentages and memory in MiB. Index `mean` and `max` by `at_epoch_s` (UTC seconds). Preserve nulls and check `gaps`, `bucket_seconds` and the overview recording bounds. A newly installed host may supply just one point. The selected window is an upper bound on the time requested.

A response with `state=unavailable` has one fixed error code and, except for the isolated probe, a fixed human-readable `message` explaining the repair. For `SESSION_REQUIRED`, start the companion on the signed-in desktop. For `ACCESS_DISABLED`, check the local setting. For `ACCESS_DENIED`, verify account, session and installation directories. For `NO_HISTORY`, check recording and available dates. `WINDOWS_ONLY` indicates a different platform. `NOT_INSTALLED`, `NOT_RUNNING`, `BUSY`, `TIMEOUT`, `INVALID_REPLY` and `UNAVAILABLE` do not imply a zero measurement. `ISOLATED_PROBE` is reserved for the offline release test.

## Aggregate data flow

The official `argus.exe --mcp` runs on the interactive desktop with fixed JSON-RPC requests. For aggregate views, the only possible calls are `get_overview` and `get_history_series` with fixed metrics. The client discards raw data after filtering. It bounds child lifetime and output, discards stderr and excludes paths, process identifiers, command lines, hardware labels, IP addresses, device names and free-form messages.

For a non-interactive caller the companion serves a separate local outbound-only pipe per fixed view. The machine rejects remote pipe clients. The owner creates the pipes, with read access for local system and local administrators to the aggregate responses. Check verifies the sibling publisher image and requests anonymous security quality of service. The pipe carries only a size prefix and the typed result. Concurrent queries may receive `BUSY`. The companion neither forwards a client's byte stream nor writes a history cache.

For verification run the repository checks and `python3 tests/argus_contract.py target/release/joons-check` (use the executable with the .exe suffix on Windows). The isolated probe works without Argus. Verify a real overview and history query separately on each target.

## Detailed reads

Use `check.argus_query` when a summary is insufficient. Pass the selected Windows `target_pc` at the gateway. The local module takes one `operation` (default `get_overview`) and the relevant fields below. Both programs must come from the same verified package.

| Operation | Optional fields unless marked required | Result in `data` |
| --- | --- | --- |
| `get_overview` | None | `overview` includes CPU clocks, power, temperature, memory, disk activity, network rates, GPU usage, battery status and suspected leaks when supplied |
| `list_processes` | `sort_by`, `limit`, `name_contains`, `by_name` | `processes` includes rows by PID or grouped by executable |
| `get_process` | `pid` required | `process` includes resource use, flags, parent, child count, threads and handles |
| `list_history_metrics` | Time range | `metrics.metrics` contains allowed keys, units and availability |
| `get_history_series` | Time range, `keys` required (1–8 unique), `points` (1–200) | `series` includes timestamps, mean and max per key, missing keys and gaps |
| `find_history_events` | Time range, `limit` (up to 50) | `events` includes peaks, responsible programs and intervals with missing samples |
| `get_history_processes` | Time range, `limit`, `sort_by` | `history_processes` includes averages, peaks and totals |
| `get_history_moment` | `at_epoch_s` required, `limit` | `moment` includes the recorded sample, processes, system readings and span |
| `list_services` | `state`, `name_contains`, `limit`, `offset` | `services` contains counts, service names, state, start type and PID |
| `list_startup_items` | `limit`, `offset` | `startup` contains item state, trigger types, program presence and administrator requirements |

Use UTC Unix seconds as integers for `at_epoch_s`, `from_epoch_s` and `to_epoch_s`. Ranges default to the previous day and span up to 30 days. The end defaults to now. Check the available recording window first. A missing sample is unknown. Timestamps in detailed replies use RFC 3339 with a UTC offset. Events use percent for utilization, Celsius for CPU temperature, and KiB/s for disk and network activity.

Use `cpu`, `memory`, `gpu`, `network` or `disk` to rank processes. Historical rankings also accept `cpuPeak`. Service state accepts `all`, `running` or `stopped`. Request up to 100 rows unless noted. Service offset plus limit is capped at 300. Use a short program name for filters and omit unused fields.

For example, to look up the busiest programs during the last day, send these module arguments.

```json
{"operation":"get_history_processes","sort_by":"cpuPeak","limit":5}
```

To compare load and memory, use a separate query.

```json
{"operation":"get_history_series","keys":["cpu","memUsed","memTotal","gpu"],"points":24}
```

For individual devices use the numbered aliases from `list_history_metrics` over the same time range. Aliases such as `disk.0.active` and `nic.0.receive` are temporary. Device order can change with the recorded set. The desktop resolves aliases locally. It never accepts an adapter label, file path, command line, executable override or arbitrary JSON-RPC request.

### Privacy and limits

Detailed reads can disclose filtered application, service and startup names, process IDs and related activity to authorized gateway callers. Treat names as untrusted labels. Redacted or unavailable values can be null. Use the aggregate interface when names are unnecessary. File paths, window titles, device identifiers, raw provider errors and command lines are excluded from the output. The [official AI interface](https://github.com/Ray-lea/Argus/blob/v0.9.2/docs-en/guide/settings/ai-access.md) is read-only. To change a process, service, startup item or setting, use Argus on the desktop.

Detailed requests use a distinct local channel. Check verifies the companion's executable path and desktop session before sending any request. The companion checks the operating system's [client session ID](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientsessionid) on the pipe itself. It rejects clients outside session zero and checks the sibling Check image. An accessible but unrelated client image is always rejected. Clients request data write access only in addition to read access. The desktop validates a second time and constructs one official read, with a possible catalog lookup for device metrics. Request and response sizes are capped at 2 KiB and 192 KiB. The receiver checks the schema version, operation and typed reply. Keep requests sequential and retry a busy read after the current exchange ends.

### When Windows blocks cross-session image queries

The default is to reject calls if the desktop cannot open the requesting process for a limited image query. Do not elevate the companion or change system process permissions. For managed deployments, an operator may explicitly authorize the Windows account that runs Check in session zero.

1. Verify both package binaries. Install them under an administrator-controlled directory. Verify the actual service account locally. A personal desktop account may differ from the service identity.
2. In that same protected version directory, create a separate plain file named `argus-client.sid` with the canonical numeric SID of that one local or domain user. Use ASCII without a BOM and at most one final newline. Keep this machine-specific file out of source control, package receipts, diagnostic logs and copied archives. Do not authorize a group or a shared account without assessing its access.
3. Restart only the companion and verify a detailed read through the intended service. To revoke the enrollment, stop the companion, remove only the local enrollment file and restart the companion.

This opt-in replaces general system and administrator grants on the detailed pipe with a [Windows access list](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) for the pipe owner and the enrolled account. Session zero is still mandatory. If opening the client process returns Windows access denied, this configuration authenticates the account and cannot attest the client executable. Any session-zero process running under one of those identities that meets that condition can request the same restricted data. No alternate identity is accepted after an image mismatch, an invalid pin or any other verification error. An invalid enrollment file prevents the companion from starting. Never put the file in a user-writable directory.
