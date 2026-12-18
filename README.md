# Windows Control MCP

**English** · [简体中文](./README.zh-CN.md) · [日本語](./README.ja.md)

Version [0.10.245](./native/rust/Cargo.toml) · [Changelog](./CHANGELOG.md) · [Tool catalog](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP is a local stdio MCP server for inspecting Windows applications, capturing selected windows, resolving controls and reading application state after supported actions.

## Capability boundary

- Native execution requires Windows 10 or 11; virtual desktop placement uses Windows 11 APIs.
- Covered-window capture, semantic actions and compatible background messages require validation for each application, version and action.
- Arbitrary applications and foreground-equivalent interaction while a window remains minimized are not guaranteed.

## Build and configure

Requires Git, a Rust 2024 toolchain with Cargo, MSVC build tools and a stdio MCP client. Run in PowerShell:

~~~powershell
git clone --branch v0.10.245 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
~~~

Use the printed executable path in the client configuration. The server does not require an HTTP service.

Codex (config.toml):

~~~toml
[mcp_servers.windows-control-mcp]
command = 'C:\path\to\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
~~~

Claude Desktop and other mcpServers clients use the same executable path in JSON:

~~~json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "C:\\path\\to\\windows-control-mcp\\native\\rust\\target\\debug\\windows-control-mcp-native.exe",
      "args": [],
      "env": { "WINDOWS_CONTROL_MCP_PROFILE": "manual" }
    }
  }
}
~~~

Restart the client after configuration changes.

## Capture and observe

1. Call window.list with {"evidenceLevel":"standard"} and keep the target windowHandleHash. Resolve it again if the application recreates the window.
2. Call screenshot.capture with the hash, usually using minimizedStrategy: "report_only" first. Check ok, error and frame reliability before using the result.

| Task | Route and default behavior |
| --- | --- |
| Covered or minimized capture | screenshot.capture uses WGC/D3D11 and an app-dependent PrintWindow worker fallback. report_only keeps a minimized window minimized; explicit background_wake reports restore, capture and session observations separately. |
| Native, browser or compatible background interaction | UIA targets use target.resolve and action.interact; unsupported semantic actions do not switch routes automatically. Browser targets use a configured loopback CDP endpoint. executionMode="background" is limited to tested app/action combinations, and message acceptance does not verify completion. |
| Visual lookup and change observation | WinRT OCR and PNG templates use captured frames. observe.waitFor checks a condition; incremental sessions use observe.start, observe.snapshot, observe.events and observe.stop. |

The active window or a screen region is never substituted for a requested target. Read application state back after an action; a visual change alone is not proof of success. Tool arguments, provider gates and failure behavior are defined in the catalog at native/rust/crates/wcm-core/src/catalog.rs. Window titles, screenshots and recognized text may contain private data.

## Runtime controls

- WINDOWS_CONTROL_MCP_PROFILE defaults to manual; capabilities.list with includeHidden=true shows additional gates.
- Set WINDOWS_CONTROL_MCP_DOM_CDP_URL for browser DOM targets. System input requires explicit authorization for the intrusive route and is never replayed after failure.
- window.isolation manages virtual desktop placement. WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1 enables limited capture and UIA work on a separate non-input desktop. This is not a security boundary; stop observation sessions and close owned isolation sessions when finished. Retry unacknowledged native cleanup with observe.stop and the same sessionId, including after expiry.
