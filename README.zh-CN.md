# Windows Control MCP

[English](./README.md) · **简体中文** · [日本語](./README.ja.md)

版本 [0.10.245](./native/rust/Cargo.toml) · [更新记录](./CHANGELOG.md) · [工具目录](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP 是本地运行的 stdio MCP 服务，用于检查 Windows 应用、捕获指定窗口、定位控件，并在支持的操作后读回应用状态。

## 能力边界

- 原生执行需要 Windows 10 或 11；虚拟桌面归属管理使用 Windows 11 API。
- 遮挡窗口捕获、语义操作和兼容后台消息均须按应用、版本和动作验证。
- 不保证任意应用兼容，也不保证窗口仍最小化时具备前台等价交互。

## 构建与配置

需要 Git、支持 Rust 2024 的 Cargo、MSVC 构建工具和 stdio MCP 客户端。在 PowerShell 中运行：

~~~powershell
git clone --branch v0.10.245 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
~~~

将输出的可执行文件路径填入客户端配置；服务不需要 HTTP 监听。

Codex（config.toml）：

~~~toml
[mcp_servers.windows-control-mcp]
command = 'C:\path\to\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
~~~

Claude Desktop 等 mcpServers 客户端在 JSON 中使用相同的可执行文件路径：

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

修改配置后须重启客户端。

## 捕获与观察

1. 调用 window.list，传入 {"evidenceLevel":"standard"}，保留目标的 windowHandleHash；应用重建窗口后须重新定位。
2. 将标识传给 screenshot.capture，通常先使用 minimizedStrategy: "report_only"。使用结果前检查 ok、error 和帧可靠性。

| 任务 | 路径与默认行为 |
| --- | --- |
| 捕获遮挡或最小化窗口 | screenshot.capture 使用 WGC/D3D11，并按应用能力回退到独立 PrintWindow 工作进程。report_only 保持最小化；显式 background_wake 分别报告恢复、捕获和会话观测。 |
| 原生、浏览器或兼容后台交互 | UIA 目标使用 target.resolve 和 action.interact；不支持的语义动作不会自动切换路径。浏览器目标使用已配置的本机回环 CDP。executionMode="background" 仅适用于已验证的应用与动作，消息被接收不证明操作完成。 |
| 视觉定位与变化观察 | WinRT OCR 和 PNG 模板使用捕获帧。observe.waitFor 检查条件；增量会话使用 observe.start、observe.snapshot、observe.events 和 observe.stop。 |

不会以当前前台窗口或屏幕区域代替请求的目标。操作后应读回应用状态；画面变化本身不能证明成功。工具参数、提供程序开关与失败行为见目录 native/rust/crates/wcm-core/src/catalog.rs。窗口标题、截图和识别文本可能含有隐私数据。

## 运行时控制

- WINDOWS_CONTROL_MCP_PROFILE 默认 manual；capabilities.list 传入 includeHidden=true 可查看其他开关。
- 浏览器 DOM 目标使用 WINDOWS_CONTROL_MCP_DOM_CDP_URL。系统输入需要明确授权的 intrusive 路径，失败后不会重放。
- window.isolation 管理虚拟桌面归属；WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1 在独立的非输入桌面提供有限捕获与 UIA 操作。它不是安全边界；结束时须停止观察会话并关闭自有隔离会话。原生清理未确认时，使用同一 sessionId 重试 observe.stop，会话过期后仍可重试。
