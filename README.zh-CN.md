# Windows Control MCP

语言: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP 是面向 Windows 11 优先、后台无打扰控制的原生 Rust 本地 stdio MCP Server。它与 MCP 客户端运行在同一 Windows 用户会话下，提供 34 个受边界约束的工具（19 个默认可见、14 个隐藏、1 个仅环境变量显式启用的 `audit.query`），覆盖现代后台帧采集、统一后台键鼠与语义交互、WinRT OCR 与图像模板定位、增量事件观测与条件等待、虚拟桌面隔离、本地回环 DOM/CDP、可选 Maa 集成、受控本地命令执行与串行工作流编排。

本项目仅面向受信任的本地 Windows 桌面自动化，不得作为远程管理服务使用，也不得绕过 Windows 权限边界。

## 架构

- `native/rust/Cargo.toml` 是仓库唯一的 Cargo Workspace 边界（Rust Edition 2024）。
- `crates/wcm-core`：实现 34 个工具目录、Profile 门控、`evidenceLevel`（`summary` / `standard` / `debug`）与 `outputBudget` 裁剪、`RwLock` 并发安全的 `Runtime`、确定性 `planId` / `planDiff` / `idempotencyKey` / `recoveryPatches`、审计记录以及 Windows 11 后台优先原生 Provider：
  - **后台采集与 DPI**：以 `Windows.Graphics.Capture`（WGC）+ D3D11 为主、`PrintWindow(PW_RENDERFULLCONTENT)` 为回退（移除静默屏幕拷屏 `BitBlt`），统一 Per-Monitor V2 DPI 与 DWM 扩展窗口边界，并提供无打扰最小化唤醒（`SW_SHOWNOACTIVATE` + `HWND_BOTTOM`）。
  - **后台输入与语义控制**：统一 `action.interact` 契约（`executionMode`：`auto` / `background` / `semantic` / `intrusive`）、完整后台键鼠消息引擎（`bg_input`）、COM `IUIAutomation`（`InvokePattern` / `ValuePattern` / `SelectionItemPattern` / `ScrollPattern` / `TogglePattern`）以及本地回环 CDP `Input.*` 与 DOM 选择器分发。
  - **视觉定位与增量观测**：Windows 11 原生 WinRT OCR（`target.resolve(kind="text"|"ocr")`）、由粗到精 PNG 模板匹配（`target.resolve(kind="image")`）、帧差分与条件等待（`observe.waitFor`）及有界增量窗口/帧事件观测（`observe.start` / `observe.snapshot` / `observe.events`）。
  - **隔离平面与能力矩阵**：`window.isolation` 提供 `IVirtualDesktopManager` 虚拟桌面查询与迁移、8 类 UI 框架能力矩阵（`win32`、`wpf`、`winui3`、`uwp`、`electron-chromium`、`webview2`、`qt`、`directx-game`）及无侵入本机回环 CDP 自动发现。
- `crates/wcm-mcp`（`windows-control-mcp-native`）：实现 JSON-RPC 2.0 stdio MCP 服务端（`initialize`、`ping`、`tools/list`、`tools/call`、`inputSchema` 校验、`outputSchema`、`structuredContent`、`annotations`）。
- `crates/wcm-agent`（`windows-control-agent`）：实现可选本地 HTTP Agent（`127.0.0.1:43127`，`/health`、`/tools`、`/call` + Bearer 鉴权）与 `start` / `status` / `stop` / `serve` 生命周期管理，使用原生 Win32 `OpenProcess` + `GetExitCodeProcess` 检测进程存活。
- `crates/wcm-dev`（`windows-control-dev`）：实现 JSON `mcpServers` 客户端安装、卸载、回滚、只读 Codex TOML 配置检查、`workspace-check`、`publication-check`、`client-config-check` 与 `smoke-run`。
- `crates/wcm-smoke`（`windows-control-smoke`）：实现端到端 stdio MCP 冒烟验证（`core`、`install-rollback`）。

## 能力边界

- 默认 `tools/list` 暴露 19 个受限工具：健康/能力/Provider 检查、增量观测与 `observe.waitFor`、`automation.step`、`target.resolve` / `target.preview`、`action.click` / `action.scroll` / `action.interact`、`screenshot.capture`、`window.list` / `window.active` / `window.isolation` 与 `clipboard.get`。
- 侵入式动作（`executionMode="intrusive"`、`window.focus`、原始 `SendInput`）必须经过显式确认与 Profile 门控；默认路径严格保持无打扰，不抢占前台焦点。
- 支持 5 档自动化 Profile：`manual`、`desktop-auto`、`input-auto`、`system-auto`、`dev-auto`。历史变量 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 与 `WINDOWS_CONTROL_MCP_PROFILE=full-auto` 映射为 `dev-auto`。
- `audit.query` 必须通过显式环境变量 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`（或 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`）开启，不会仅因切换 Profile 自动暴露。
- `tools/list` 严格基于 `Runtime` 注入的 `RuntimeEnv` 计算可见工具，不依赖全局进程环境变量。
- MCP Server 不会自动拉起 `windows-control-agent`，Agent 生命周期须通过显式 `start` / `status` / `stop` / `serve` 命令管理。

## 默认行为

- 运行时产物默认写入 `%LOCALAPPDATA%\WindowsControlMcp`。
- 截图默认启用 1000 ms 最小间隔节流，必须提供 `targetId` 或 `windowHandleHash`，`minimizedStrategy` 默认为 `report_only`（可选 `background_wake`），并输出 `route`、`captureReliable`、`backgroundSafe`、`degradedReason` 与 `intrusiveFallbackRequired`。
- 返回给客户端的窗口句柄统一做哈希脱敏（`handleHash` 与 `windowHandleHash`），并附带 `className`、`dpi`、`dpiScale`、`uiFramework`、`frameworkCapabilities` 与 `virtualDesktop` 元数据。
- 剪贴板读取默认仅返回元数据；仅在 `includeText=true` 时返回文本，且剪贴板文本不会写入审计或证据日志。
- 单次工具调用默认使用 `evidenceLevel=summary` 并附带 `outputBudget` 元数据；需要完整数据时显式传入 `standard` 或 `debug`。
- `automation.step` 与 `workflow.run` 强制执行确定性 `planId`、`dryRun`、`expectedPlanId`、`idempotencyKey` 幂等回放及命名空间上限淘汰。

## 环境要求

- Windows 10 或 Windows 11。
- 支持 Rust Edition 2024 的工具链（`rustc` / `cargo`）与 MSVC 构建工具。
- Claude Desktop、Codex 或其他支持 stdio 的 MCP 客户端。

## 安装

```console
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- install-client --apply --profile desktop-auto
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- client-config-check --strict
```

`windows-control-dev install-client` 仅修改 JSON `mcpServers` 配置文件，明确拒绝写入 `.toml` / Codex `config.toml`。如需检查 Codex TOML 中的 `[mcp_servers.windows-control-mcp]`，请运行 `client-config-check --client codex`。

## 客户端配置

JSON `mcpServers`（例如 Claude Desktop）：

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

Codex TOML（`~/.codex/config.toml`）：

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "cargo"
args = ["run", "--quiet", "--manifest-path", "C:\\Path\\To\\windows-control-mcp\\native\\rust\\Cargo.toml", "--bin", "windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "desktop-auto"
```

也可以将 `command` 直接指向已编译的 `windows-control-mcp-native.exe`，并将 `args` 设为 `[]`。

## 配置项

- `WINDOWS_CONTROL_MCP_PROFILE`：`manual`（默认）、`desktop-auto`、`input-auto`、`system-auto` 或 `dev-auto`。
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`：显式启用 `audit.query`。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR`：覆盖运行时产物目录。
- `WINDOWS_CONTROL_MCP_DOM_CDP_URL`（或 `WINDOWS_CONTROL_MCP_CDP_URL`）：配置本地回环 DOM/CDP 端点（`http://127.0.0.1:...`）；设置 `WINDOWS_CONTROL_MCP_CDP_AUTO_DISCOVER=1` 可显式启用本机回环端口自动发现。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1`：启用 Maa Mock Provider 验证。

## 验收标准

按低并发串行方式执行以下验收命令：

```console
cargo clippy --manifest-path native/rust/Cargo.toml --all-targets -j 2 -- -D warnings
cargo test --manifest-path native/rust/Cargo.toml -j 2 -- --test-threads=1
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
native\rust\target\debug\windows-control-dev.exe workspace-check
native\rust\target\debug\windows-control-dev.exe publication-check
native\rust\target\debug\windows-control-dev.exe smoke-run core
native\rust\target\debug\windows-control-dev.exe smoke-run install-rollback
```

## 贡献边界

- 保持隐藏/高影响工具的能力门控，并在运行时代码中维持 `clippy::unwrap_used`、`clippy::expect_used`、`clippy::panic` 禁用约束。
- 严禁暂存或提交 `AGENTS.md`、本地客户端配置备份、验收证据转储、密钥或 `target/` 构建产物。
- 变更用户可见命令或契约时，须同步更新 `README.md`、`README.zh-CN.md` 与 `README.ja.md`。
