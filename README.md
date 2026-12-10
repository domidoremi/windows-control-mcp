# Windows Control MCP

Languages: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP is a local stdio MCP server for Windows desktop automation written in native Rust. It runs under the same Windows user account as the MCP client and exposes 31 bounded tools for desktop observation, single-step closed-loop automation, target resolution, COM `IUIAutomation` actions, screenshot capture, optional DOM/CDP resolution, optional Maa integration, controlled local execution, and serial workflows.

The project scope is local automation on trusted Windows desktops. It must not be used as a remote administration service and must not bypass Windows permission boundaries.

## Architecture

- `native/rust/Cargo.toml` is the sole Cargo workspace boundary (Rust edition 2024).
- `crates/wcm-core` implements the 31-tool catalog, profile gating, `evidenceLevel` (`summary` / `standard` / `debug`) and `outputBudget` shaping, `RwLock`-synchronized `Runtime`, deterministic `planId` / `planDiff` / `idempotencyKey` / `recoveryPatches`, audit storage, Win32 providers (window, clipboard, pointer/keyboard input, `PrintWindow` / `BitBlt` screenshot), COM `IUIAutomation` provider (`IUIAutomation` + `InvokePattern` / `ValuePattern` / `SelectionItemPattern` / `ScrollPattern` / `TogglePattern`), loopback DOM/CDP provider, and Maa mock / Win32 background window provider.
- `crates/wcm-mcp` (`windows-control-mcp-native`) implements the JSON-RPC 2.0 stdio MCP server (`initialize`, `ping`, `tools/list`, `tools/call`, `inputSchema` validation, `outputSchema`, `structuredContent`, `annotations`).
- `crates/wcm-agent` (`windows-control-agent`) implements the optional local HTTP agent on `127.0.0.1:43127` (`/health`, `/tools`, `/call` with Bearer token auth) and `start` / `status` / `stop` / `serve` lifecycle management using native Win32 `OpenProcess` + `GetExitCodeProcess` liveness checks.
- `crates/wcm-dev` (`windows-control-dev`) implements JSON `mcpServers` client installation, uninstallation, rollback, read-only Codex TOML config inspection, `workspace-check`, `publication-check`, `client-config-check`, and `smoke-run`.
- `crates/wcm-smoke` (`windows-control-smoke`) implements end-to-end stdio MCP smoke validation (`core`, `install-rollback`).

## Capability Boundary

- Default `tools/list` exposes bounded read, observe, `automation.step`, target preview, low-impact action routing, screenshot, window read, and clipboard read tools.
- Automation profiles are `manual`, `desktop-auto`, `input-auto`, `system-auto`, and `dev-auto`. Legacy `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` and `WINDOWS_CONTROL_MCP_PROFILE=full-auto` map to `dev-auto`.
- `audit.query` requires explicit `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1` (or `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`) and is never enabled by automation profiles alone.
- `tools/list` always evaluates against the `Runtime`'s injected `RuntimeEnv` rather than mutating global process state.
- The MCP server does not auto-start `windows-control-agent`. Agent lifecycle uses explicit `start`, `status`, `stop`, and `serve` commands.

## Default Behavior

- Runtime artifacts default to `%LOCALAPPDATA%\WindowsControlMcp`.
- Screenshot capture is throttled (1000 ms minimum interval) and requires `targetId` or `windowHandleHash`.
- Window handles returned to clients are hashed (`handleHash`).
- Clipboard read defaults to metadata-only output unless `includeText=true`; clipboard text is not logged as evidence.
- `evidenceLevel=summary` is the default per-call response level with `outputBudget` metadata; use `standard` or `debug` when full payloads are needed.
- `automation.step` and `workflow.run` enforce deterministic `planId`, `dryRun`, `expectedPlanId`, `idempotencyKey` replay, and bounded per-namespace idempotency key eviction.

## Requirements

- Windows 10 or Windows 11.
- Rust toolchain with Edition 2024 support (`rustc` / `cargo`) and MSVC build tools.
- Claude Desktop, Codex, or another stdio MCP client.

## Installation

```console
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- install-client --apply --profile desktop-auto
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- client-config-check --strict
```

`windows-control-dev install-client` writes JSON `mcpServers` configs only and explicitly refuses to write `.toml` / Codex `config.toml`. Use `client-config-check --client codex` for read-only inspection of Codex TOML `[mcp_servers.windows-control-mcp]`.

## Client Configuration

JSON `mcpServers` (e.g., Claude Desktop):

```json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "cargo",
      "args": [
        "run",
        "--quiet",
        "--manifest-path",
        "C:\\Path\\To\\windows-control-mcp\\native\\rust\\Cargo.toml",
        "--bin",
        "windows-control-mcp-native"
      ],
      "env": {
        "WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"
      }
    }
  }
}
```

Codex TOML (`~/.codex/config.toml`):

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "cargo"
args = ["run", "--quiet", "--manifest-path", "C:\\Path\\To\\windows-control-mcp\\native\\rust\\Cargo.toml", "--bin", "windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "desktop-auto"
```

You can also point `command` directly to a built `windows-control-mcp-native.exe` binary with `args = []`.

## Configuration

- `WINDOWS_CONTROL_MCP_PROFILE`: `manual` (default), `desktop-auto`, `input-auto`, `system-auto`, or `dev-auto`.
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`: explicitly enables `audit.query`.
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR`: overrides the runtime artifact directory.
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` + `WINDOWS_CONTROL_MCP_CDP_ENDPOINT`: enables loopback DOM/CDP provider.
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1`: enables Maa mock provider validation.

## Acceptance Criteria

Run low-concurrency validation commands serially:

```console
cargo clippy --manifest-path native/rust/Cargo.toml --all-targets -j 2 -- -D warnings
cargo test --manifest-path native/rust/Cargo.toml -j 2 -- --test-threads=1
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
native\rust\target\debug\windows-control-dev.exe workspace-check
native\rust\target\debug\windows-control-dev.exe publication-check
native\rust\target\debug\windows-control-dev.exe smoke-run core
native\rust\target\debug\windows-control-dev.exe smoke-run install-rollback
```

## Contribution Boundary

- Preserve capability gates for hidden and intrusive tools and keep `clippy::unwrap_used`, `clippy::expect_used`, and `clippy::panic` denied in runtime code.
- Never stage or commit `AGENTS.md`, local client config backups, evidence dumps, secrets, or generated `target/` artifacts.
- Keep `README.md`, `README.zh-CN.md`, and `README.ja.md` synchronized when user-facing commands or contracts change.