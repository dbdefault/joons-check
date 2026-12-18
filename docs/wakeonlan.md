# Wake-on-LAN (external pure program)

JOONS Check stays read-only. Waking a LAN machine is delegated to the
external pure open-source program `@cyanheads/wakeonlan-mcp-server`
(Apache-2.0, cyanheads/wakeonlan-mcp-server), registered separately as
an MCP server named `wakeonlan` on the always-on LAN machine (JOONS-BRAIN).

## Why separate

- Check measures; it must not gain a power side effect.
- The wake server only accepts operator-configured aliases. Callers never
  pass a MAC, IP, broadcast address, or port.
- No custom wake code is maintained in JOONS.

## Setup (BRAIN)

Install: `npm install -g @cyanheads/wakeonlan-mcp-server`

Host profiles live outside this repository (they contain MAC addresses):
`C:\AI_work\wol\hosts.json`, referenced by `WOL_HOSTS_FILE`.
Registered alias: `dskt` (JOONS-DSKT desktop, TCP check port 445).

MCP registration (GitHub Copilot app, `~/.copilot/mcp-config.json`):
server `wakeonlan`, stdio, `cmd /c wakeonlan-mcp-server`,
env `WOL_HOSTS_FILE=C:\AI_work\wol\hosts.json`.

## Tools and rule

- `wol_check_host` - probe only, sends no magic packet. Always first.
- `wol_wake_host` - send magic packets by alias and wait for the check
  port. Approval gate applies (power action).
- `wol_list_hosts`, `wol_list_reference` - profiles and guidance.

Verified 2026-12-19 on BRAIN: package 0.2.1, tools/list returns the
four tools, `wol_check_host` for alias `dskt` returned
outcome open, reachable true, without sending a wake packet.
