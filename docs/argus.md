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

## Calls

The gateway supplies `target_pc` for the chosen Windows machine. The module itself accepts only `view`. It ignores the fleet inventory and never opens an SSH connection for this tool.

| View | Source and upper bound |
| --- | --- |
| `overview` (default) | Current CPU, memory, process count, busiest GPU, sample age, uptime, recording state and available history bounds |
| `history_1h` | 12 buckets |
| `history_24h` | 24 buckets |
| `history_7d` | 28 buckets |
| `history_30d` | 30 buckets |

A successful call has `state=ok` with `data.overview` or `data.history`. The history contains CPU and GPU percentages and memory in MiB. Index `mean` and `max` by `at_epoch_s` (UTC seconds). Preserve nulls and check `gaps`, `bucket_seconds` and the overview recording bounds. A newly installed host may supply just one point. The selected window is an upper bound on the time requested.

A response with `state=unavailable` has one fixed error code. For `SESSION_REQUIRED`, start the companion on the signed-in desktop. For `ACCESS_DISABLED`, check the local setting. For `ACCESS_DENIED`, verify account, session and installation directories. For `NO_HISTORY`, check recording and available dates. `WINDOWS_ONLY` indicates a different platform. `NOT_INSTALLED`, `NOT_RUNNING`, `BUSY`, `TIMEOUT`, `INVALID_REPLY` and `UNAVAILABLE` do not imply a zero measurement. `ISOLATED_PROBE` is reserved for the offline release test.

## Data flow

The official `argus.exe --mcp` runs on the interactive desktop with fixed JSON-RPC requests. The only possible calls are `get_overview` and `get_history_series` with fixed metrics. The client discards raw data after filtering. It bounds child lifetime and output, discards stderr and excludes paths, process identifiers, command lines, hardware labels, IP addresses, device names and free-form messages.

For a non-interactive caller the companion serves a separate local outbound-only pipe per fixed view. The machine rejects remote pipe clients. The owner creates the pipes, with read access for local system and local administrators to the aggregate responses. Check verifies the sibling publisher image and requests anonymous security quality of service. The pipe carries only a size prefix and the typed result. Concurrent queries may receive `BUSY`. The companion neither forwards a client's byte stream nor writes a history cache.

For verification run the repository checks and `python3 tests/argus_contract.py target/release/joons-check` (use the executable with the .exe suffix on Windows). The isolated probe works without Argus. Verify a real overview and history query separately on each target.
