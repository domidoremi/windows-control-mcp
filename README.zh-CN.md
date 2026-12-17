# Windows Control MCP

[English](./README.md) · **简体中文** · [日本語](./README.ja.md)

版本 [0.10.242](./native/rust/Cargo.toml) · [更新记录](./CHANGELOG.md) · [工具目录](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP 是本地运行的 stdio MCP 服务，用于检查 Windows 应用、捕获指定窗口、定位控件，并在支持的操作后读回应用状态。

## 平台与能力边界

- 原生执行需要 Windows 10 或 11。Windows 虚拟桌面归属管理使用 Windows 11 API。
- 遮挡窗口捕获、语义操作和兼容后台消息均须按应用、版本和动作验证。
- 不保证任意应用兼容，也不保证窗口仍最小化时具备前台等价交互。

## 从源码构建

需要 Git、支持 Rust 2024 的 Cargo、MSVC 构建工具和支持 stdio 的 MCP 客户端。在 PowerShell 中运行：

```powershell
git clone --branch v0.10.242 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
```

最后一条命令输出可执行文件路径。下方 `C:\src` 为通用示例，须替换为该输出。服务不需要 HTTP 监听。

## MCP 配置

Codex 使用 `config.toml`：

```toml
[mcp_servers.windows-control-mcp]
command = 'C:\src\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
```

Claude Desktop 和其他使用 `mcpServers` JSON 的客户端配置如下：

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

修改配置后须重启客户端。JSON 路径中的反斜杠须转义。

对于默认 Claude Desktop JSON 配置，已构建的辅助程序先预览安装；`--apply` 才写入：

```powershell
.\native\rust\target\debug\windows-control-dev.exe install-client --root . --profile manual
.\native\rust\target\debug\windows-control-dev.exe install-client --root . --profile manual --apply
```

辅助程序仅写入 JSON。Codex TOML 须手动配置；辅助程序的 `client-config-check --client codex` 命令提供只读检查。

## 首次窗口捕获

1. 调用 `health` 和 `capabilities.list`，检查运行版本、配置及可用工具。
2. 调用 `window.list`，传入 `{"evidenceLevel":"standard"}`，选择目标的 `windowHandleHash`。应用重建窗口后须重新定位。
3. 将选定标识传给 `screenshot.capture`：

```json
{
  "windowHandleHash": "WINDOW_HASH",
  "minimizedStrategy": "report_only",
  "captureCursor": false,
  "includePixels": false,
  "evidenceLevel": "standard"
}
```

使用结果前须检查 `structuredContent.ok`、`error` 和 `evidence`。`standard` 保留 `data`，`summary` 省略。`includePixels=false` 仍可生成本地 PNG；`true` 请求返回 `data.pngBase64`。

视觉判断前须检查帧可靠性与占位图状态。窗口标题、截图和识别文本可能含有隐私数据。

## 能力路由

| 任务 | 路径与默认行为 |
| --- | --- |
| 捕获被遮挡窗口 | `screenshot.capture` 使用 WGC/D3D11，兼容回退为独立工作进程中的 `PrintWindow`，依赖应用支持。不会以当前前台窗口或屏幕区域代替目标。 |
| 处理最小化窗口 | `report_only` 保持最小化。显式 `background_wake` 尝试不激活地恢复并降低 Z 序；恢复、捕获和会话观测须分别检查。 |
| 操作原生控件 | `target.resolve` 使用 UIA 定位，`action.interact` 选择 `auto` 或 `semantic`。不支持的语义动作不会自动回退到窗口消息或系统输入。 |
| 发送兼容后台输入 | 对已验证的应用与动作显式指定 `executionMode="background"`，使用 Win32 消息。消息获接收不证明应用已完成操作。 |
| 操作浏览器页面 | DOM 目标通过已配置的本机回环 CDP 端点连接。须确认页面身份并读回预期页面状态。 |
| 定位视觉内容 | WinRT OCR 和 PNG 模板匹配从捕获帧定位目标；画面新鲜度与应用重绘须另行判断。 |
| 观察变化 | `observe.waitFor` 检查条件；增量会话使用 `observe.start`、`observe.snapshot`、`observe.events` 和 `observe.stop`。 |

工具参数、提供程序开关与失败行为见[目录](./native/rust/crates/wcm-core/src/catalog.rs)。

## 结果契约

| 结果 | 范围 |
| --- | --- |
| 派发／API 确认 | 记录已提交或获确认的内容；部分派发与未知结果须保留。 |
| `visualChangeObserved` | 记录可比较帧的差异；动画也会造成像素变化。 |
| 预期结果验证 | 需要独立读回应用状态，例如保存状态或控件值。 |

仅凭画面变化，后台动作仍保持 `verified=false`。即使独立结果匹配，也须保留失败和会话变化。`printWindowWorker.workerReportedError` 在后续生命周期失败时保留工作进程的原始错误，不证明捕获交付或动作完成。前台与物理光标的端点采样不能证明连续保持不变。

后台消息准备与发送保留选定顶层窗口的 HWND、线程和进程身份。身份检查失败会阻止对应消息，并保留此前的派发结果。检查采用采样，无法排除同线程句柄复用或检查后的变化。

原生事件读取失败时，事件分页保留所请求缓存页的历史帧／窗口回执及游标边界，不声称获得新事件。当前读取观测不重新验证历史动作。详细契约见[目录](./native/rust/crates/wcm-core/src/catalog.rs)。

## 权限与隔离

- `WINDOWS_CONTROL_MCP_PROFILE` 默认 `manual`。`capabilities.list` 指定 `includeHidden=true` 可查询其他工具组和开关。
- DOM 使用 `WINDOWS_CONTROL_MCP_DOM_CDP_URL` 指定本机回环端点；可选 `dom.find` 还须启用目录规定的开关。
- 系统输入需要明确授权的 `intrusive` 路径。失败不得自动触发升级或动作重放。
- `window.isolation` 检查或更改虚拟桌面归属。显式 `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` 启用 `isolation.session`，在独立的非输入桌面提供有限捕获与 UIA 操作。
- 虚拟桌面归属和隔离执行不是安全边界。隔离系统输入与消息回退不可用。使用结束后须停止观察会话并关闭自有隔离会话。

## 参考

- [版本与工作区](./native/rust/Cargo.toml)
- [工具定义、默认值与限制](./native/rust/crates/wcm-core/src/catalog.rs)
- [开发辅助命令](./native/rust/crates/wcm-dev/src/main.rs)
- [历史更新](./CHANGELOG.md)
