# Windows Control MCP

**English** · [简体中文](./README.zh-CN.md) · [日本語](./README.ja.md)

Version [0.10.243](./native/rust/Cargo.toml) · [Changelog](./CHANGELOG.md) · [Tool catalog](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP is a local stdio MCP server for inspecting Windows applications, capturing selected windows, resolving controls and reading application state after supported actions.

## Platform and capability boundary

- Native execution requires Windows 10 or 11. Windows virtual desktop placement uses Windows 11 APIs.
- Covered-window capture, semantic actions and compatible background messages require validation for each application, version and action.
- Arbitrary applications and foreground-equivalent interaction while a window remains minimized are not guaranteed.

## Build from source

Requires Git, a Rust 2024 toolchain with Cargo, MSVC build tools and a stdio MCP client. Run in PowerShell:

```powershell
git clone --branch v0.10.243 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
```

The final command prints the executable path. Replace the generic `C:\src` path below with that output. The server requires no HTTP service.

## MCP configuration

Codex uses `config.toml`:

```toml
[mcp_servers.windows-control-mcp]
command = 'C:\src\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
```

Claude Desktop and other `mcpServers` JSON clients use:

```json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "C:\\src\\windows-control-mcp\\native\\rust\\target\\debug\\windows-control-mcp-native.exe",
      "args": [],
      "env": { "WINDOWS_CONTROL_MCP_PROFILE": "manual" }
    }
  }
}
```

Restart the client after changing its configuration. JSON paths must escape backslashes.

## First window capture

1. Call `window.list` with `{"evidenceLevel":"standard"}` and select the target's `windowHandleHash`. Resolve it again if the application recreates the window.
2. Call `screenshot.capture` with the selected hash:

```json
{
  "windowHandleHash": "WINDOW_HASH",
  "minimizedStrategy": "report_only",
  "captureCursor": false,
  "includePixels": false,
  "evidenceLevel": "standard"
}
```

Check `ok`, `error` and frame reliability before using the capture. Window titles, screenshots and recognized text can contain private data.

## Capability routes

| Task | Route and default behavior |
| --- | --- |
| Capture a covered window | `screenshot.capture` uses WGC/D3D11, with app-dependent `PrintWindow` in a separate worker as fallback. It does not substitute the active window or a screen region. |
| Handle a minimized window | `report_only` leaves it minimized. Explicit `background_wake` attempts restoration without activation and lowering in Z order; inspect restore, capture and session observations separately. |
| Operate a native control | `target.resolve` with UIA, then `action.interact` in `auto` or `semantic`. Unsupported semantic actions do not automatically fall back to window messages or system input. |
| Send compatible background input | Explicit `executionMode="background"` uses Win32 messages for tested app/action combinations. Message acceptance does not verify application completion. |
| Operate a browser page | DOM targets use a configured loopback CDP endpoint. Check page identity and read back the expected page state. |
| Locate visual content | WinRT OCR and PNG template matching resolve targets from captured frames; capture freshness and application redraw require separate evaluation. |
| Observe changes | `observe.waitFor` checks conditions. Incremental sessions use `observe.start`, `observe.snapshot`, `observe.events` and `observe.stop`. |

A visual change alone does not verify an action; read the application's state back. Tool arguments, provider gates and failure behavior are defined in the [catalog](./native/rust/crates/wcm-core/src/catalog.rs).

## Permissions and isolation

- `WINDOWS_CONTROL_MCP_PROFILE` defaults to `manual`. `capabilities.list` with `includeHidden=true` reports additional groups and gates.
- DOM uses `WINDOWS_CONTROL_MCP_DOM_CDP_URL` for its loopback endpoint; optional `dom.find` also requires its catalog gate.
- System input requires explicit authorization for the `intrusive` route. Failures must not trigger automatic escalation or action replay.
- `window.isolation` inspects or changes virtual desktop placement. Explicit `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` enables `isolation.session` for a separate non-input desktop with limited capture and UIA operations.
- Virtual desktop placement and isolated execution are not security boundaries. Isolated system input and message fallback are unavailable. Stop observation sessions and close owned isolation sessions when finished.

## Reference

- [Tool definitions, defaults and limits](./native/rust/crates/wcm-core/src/catalog.rs)
- [Change history](./CHANGELOG.md)
