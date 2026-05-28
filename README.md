# Windows Control MCP

Languages: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP provides a local stdio MCP server for Windows desktop automation. It runs under the same Windows user account as the MCP client and exposes bounded tools for desktop observation, target resolution, UI Automation actions, screenshot capture, optional DOM/CDP resolution, optional Maa integration, controlled local execution, and serial workflows.

The project scope is local automation on trusted Windows desktops. It must not be used as a remote administration service and must not bypass Windows permission boundaries.

## Project Scope

- The MCP server must run locally through stdio.
- The Windows host must run on the same machine as the MCP client.
- The default profile must prioritize observation, metadata, and low-impact action routing.
- Optional providers must extend capability without making the default runtime dependent on DOM/CDP or Maa.
- Machine-specific client configuration must be generated on the target machine.

## Architecture

- `packages/mcp` implements the stdio MCP adapter.
- `packages/core` implements the tool catalog, capability gates, result model, provider routing, observation sessions, target cache, and workflow runtime.
- `packages/agent` implements an explicit localhost HTTP agent lifecycle.
- `packages/maa-provider` implements the optional Maa provider boundary, mock/native health checks, target resolution, low-impact action routing, and pipeline scan.
- `host/WindowsControl.Host` implements the .NET Windows host for named-pipe transport, window metadata, screenshots, clipboard, and UIA operations.
- `scripts` implements installation, rollback, client configuration, and smoke validation commands.

## Capability Boundary

- Default `tools/list` must expose bounded read, observe, target preview, low-impact action routing, screenshot, window read, and clipboard read tools.
- Hidden tools must remain unavailable until their capability gate or trusted full-auto profile is enabled.
- Hidden tools include clipboard write, window foreground/restore fallback, pointer/keyboard fallback, argv-only command execution, admin request records, Maa pipelines, DOM lookup, optional semantic actions, and serial workflows.
- Trusted full-auto requires `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` or `WINDOWS_CONTROL_MCP_PROFILE=full-auto`.
- Trusted full-auto records `trustedFullAuto=true` for gated actions.
- The MCP adapter must not auto-start the HTTP agent. Agent lifecycle must use explicit `start:agent`, `status:agent`, and `stop:agent` commands.

## Default Behavior

- Host transport defaults to `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=named-pipe`.
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=exec-probe` remains a diagnostic fallback.
- Runtime artifacts default to `%LOCALAPPDATA%\WindowsControlMcp`.
- Screenshot capture is throttled with a minimum 1000 ms interval.
- Window handles returned to clients are redacted or hashed.
- Clipboard read may return text to the caller when requested, but clipboard text must not be logged as evidence.
- DOM/CDP and Maa providers are optional and disabled unless configured.

## Input and Output Contract

- MCP input is accepted through tool arguments and environment variables.
- Local command execution accepts argv-only input and must not execute shell strings.
- Tool output returns structured success data or structured failure data.
- Screenshot output includes reliability fields such as `captureReliable` and `fallbackRequired`.
- Provider output records provider status and observable fallback state when a provider is missing, unsupported, blocked, or timed out.

## Failure Behavior

- A hidden tool called without an enabled gate returns `capability_disabled`.
- A gated intrusive, exec, admin, or workflow tool called outside trusted full-auto without acknowledgement returns `intrusive_ack_required`.
- A low-impact action that requires pointer, keyboard, foreground, or restore fallback returns `intrusive_fallback_required`.
- A provider boundary rejection returns `permission_boundary`.
- A missing, crashed, timed-out, unsupported, or unconfigured provider returns `provider_unavailable`.
- A minimized or unreliable screenshot path returns `captureReliable=false` and `fallbackRequired=true`.
- A missing observation session or stale target cache entry returns `target_not_found` or `stale_target`.
- A budget or throttle violation returns `budget_exceeded`.

## Risk Control

- Default execution must not move the pointer, focus windows, restore minimized windows, type keyboard input, run local commands, or request elevation.
- Full-auto must be configured only for a trusted local client.
- Named-pipe host access must remain scoped to the current local user boundary.
- Admin elevation must be represented as a pending request record; the MCP server must not elevate itself.
- Maa pipeline execution must scan the pipeline before execution and block high-risk or unsupported actions.
- Public repository content must not include local evidence, client config backups, machine-specific paths, secrets, or project-agent instructions.

## Requirements

- Windows 10 or Windows 11.
- Node.js `>=22 <25`.
- Corepack.
- .NET SDK or runtime capable of `net10.0-windows`.
- Claude Desktop or another stdio MCP client.

## Installation

```powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
corepack enable
corepack pnpm install
corepack pnpm build:ts
corepack pnpm build:host
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/install-dev.ps1 -Apply
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-client-config.ps1 -Strict
```

The installer writes a client entry for the current machine. It resolves the target machine's Node path, points to the built MCP server, enables trusted full-auto for the local client, and selects the named-pipe host transport.

Copying another machine's `claude_desktop_config.json` is not supported. Each target machine requires a local install run.

## Client Configuration

```json
{
  "command": "C:\\Path\\To\\node.exe",
  "args": ["C:\\Path\\To\\windows-control-mcp\\packages\\mcp\\dist\\src\\server.js"],
  "env": {
    "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO": "1",
    "WINDOWS_CONTROL_MCP_HOST_TRANSPORT": "named-pipe"
  }
}
```

## Configuration

- `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` enables trusted full-auto.
- `WINDOWS_CONTROL_MCP_PROFILE=full-auto` enables the same trusted full-auto profile.
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=named-pipe` selects native host named-pipe transport.
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=exec-probe` selects diagnostic exec-probe transport.
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR` overrides the runtime artifact directory.
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` enables the optional DOM/CDP provider when `WINDOWS_CONTROL_MCP_CDP_ENDPOINT` is reachable.
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1` enables mock Maa validation without a live Maa controller profile.

## Acceptance Criteria

Baseline validation:

```powershell
corepack pnpm build:ts
corepack pnpm build:host
corepack pnpm test
corepack pnpm smoke
corepack pnpm smoke:host-named-pipe
corepack pnpm smoke:optional
corepack pnpm smoke:install-rollback
corepack pnpm check:client-config
```

Provider-specific validation:

```powershell
corepack pnpm smoke:host-exec-probe
corepack pnpm smoke:uia-action
corepack pnpm smoke:minimized-window
corepack pnpm smoke:dom-provider
corepack pnpm smoke:maa-provider
corepack pnpm smoke:maa-native-health
corepack pnpm smoke:maa-native-win32
```

Publication validation:

```powershell
git ls-files | Where-Object { $_ -match '(^docs/|\.md$)' }
git check-ignore -v AGENTS.md WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md docs/evidence/RECOVERY_EVIDENCE.md
```

Publication validation must return only localized README files as tracked Markdown documents and must mark internal documents as ignored.

## Contribution Boundary

- Contributions must preserve capability gates for hidden and intrusive tools.
- Contributions must include focused validation commands for changed runtime, host, provider, or installer behavior.
- Contributions must not commit local client configuration backups, acceptance evidence dumps, machine-specific paths, secrets, or generated runtime artifacts.
- User-facing behavior changes must update every localized README.
