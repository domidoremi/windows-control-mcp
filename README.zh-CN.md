# Windows Control MCP

语言：[English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP 是面向 Windows 桌面自动化的本地 stdio MCP 服务器。它与 MCP 客户端运行在同一 Windows 用户账户下，提供有边界的桌面观测、目标解析、UI Automation 操作、截图、可选 DOM/CDP 解析、可选 Maa 集成、受控本地执行和串行工作流能力。

项目范围限定为可信 Windows 桌面的本地自动化。它不得作为远程管理服务使用，也不得绕过 Windows 权限边界。

## 项目范围

- MCP 服务器必须通过 stdio 在本机运行。
- Windows Host 必须与 MCP 客户端运行在同一台机器上。
- 默认配置必须优先提供观测、元数据读取和低影响动作路由。
- 可选 Provider 必须只扩展能力，不得让默认运行时依赖 DOM/CDP 或 Maa。
- 机器相关的客户端配置必须在目标机器上生成。

## 架构

- `packages/mcp` 实现 stdio MCP 适配器。
- `packages/core` 实现工具目录、能力门控、结果模型、Provider 路由、观测会话、目标缓存和工作流运行时。
- `packages/agent` 实现显式的 localhost HTTP agent 生命周期。
- `packages/maa-provider` 实现可选 Maa Provider 边界、mock/native 健康检查、目标解析、低影响动作路由和 pipeline 扫描。
- `host/WindowsControl.Host` 实现 .NET Windows Host，用于 named-pipe 传输、窗口元数据、截图、剪贴板和 UIA 操作。
- `scripts` 实现安装、回滚、客户端配置和 smoke 验证命令。

## 能力边界

- 默认 `tools/list` 必须只暴露有边界的读取、观测、目标预览、低影响动作路由、截图、窗口读取和剪贴板读取工具。
- 隐藏工具必须在对应能力门控或 trusted full-auto 配置启用前保持不可用。
- 隐藏工具包括剪贴板写入、窗口前台/恢复回退、指针/键盘回退、argv-only 命令执行、管理员请求记录、Maa pipeline、DOM 查找、可选语义动作和串行工作流。
- trusted full-auto 要求设置 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 或 `WINDOWS_CONTROL_MCP_PROFILE=full-auto`。
- trusted full-auto 必须为门控动作记录 `trustedFullAuto=true`。
- MCP 适配器不得自动启动 HTTP agent。Agent 生命周期必须使用显式 `start:agent`、`status:agent` 和 `stop:agent` 命令。

## 默认行为

- Host 传输默认使用 `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=named-pipe`。
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=exec-probe` 保留为诊断回退路径。
- 运行时产物目录默认使用 `%LOCALAPPDATA%\WindowsControlMcp`。
- 截图必须按最小 1000 ms 间隔节流。
- 返回给客户端的窗口句柄必须脱敏或哈希化。
- 剪贴板读取可以按请求向调用方返回文本，但剪贴板文本不得记录为证据。
- DOM/CDP 和 Maa Provider 是可选能力，未配置时默认禁用。

## 输入与输出约定

- MCP 输入通过工具参数和环境变量接收。
- 本地命令执行只接受 argv-only 输入，不得执行 shell 字符串。
- 工具输出必须返回结构化成功数据或结构化失败数据。
- 截图输出必须包含 `captureReliable` 和 `fallbackRequired` 等可靠性字段。
- Provider 缺失、不支持、被阻止或超时时，Provider 输出必须记录 Provider 状态和可观测回退状态。

## 失败行为

- 未启用门控时调用隐藏工具，返回 `capability_disabled`。
- 在 trusted full-auto 之外调用受门控的 intrusive、exec、admin 或 workflow 工具且未确认时，返回 `intrusive_ack_required`。
- 低影响动作需要指针、键盘、前台切换或窗口恢复回退时，返回 `intrusive_fallback_required`。
- Provider 边界拒绝时，返回 `permission_boundary`。
- Provider 缺失、崩溃、超时、不支持或未配置时，返回 `provider_unavailable`。
- 最小化窗口或不可靠截图路径返回 `captureReliable=false` 和 `fallbackRequired=true`。
- 观测会话缺失或目标缓存过期时，返回 `target_not_found` 或 `stale_target`。
- 预算或节流违规时，返回 `budget_exceeded`。

## 风险控制

- 默认执行不得移动指针、聚焦窗口、恢复最小化窗口、输入键盘内容、运行本地命令或请求提权。
- full-auto 只能配置给可信本地客户端。
- named-pipe Host 访问必须限制在当前本地用户边界内。
- 管理员提权必须表示为待处理请求记录；MCP 服务器不得自我提权。
- Maa pipeline 执行前必须扫描 pipeline，并阻止高风险或不支持的动作。
- 公开仓库内容不得包含本地证据、客户端配置备份、机器特定路径、密钥或项目代理指令。

## 环境要求

- Windows 10 或 Windows 11。
- Node.js `>=22 <25`。
- Corepack。
- 支持 `net10.0-windows` 的 .NET SDK 或 runtime。
- Claude Desktop 或其他 stdio MCP 客户端。

## 安装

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

安装脚本会为当前机器写入客户端入口。它会解析目标机器的 Node 路径，指向已构建的 MCP 服务器，为本地客户端启用 trusted full-auto，并选择 named-pipe Host 传输。

不支持复制另一台机器的 `claude_desktop_config.json`。每台目标机器都必须单独运行本地安装。

## 客户端配置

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

## 配置项

- `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 启用 trusted full-auto。
- `WINDOWS_CONTROL_MCP_PROFILE=full-auto` 启用同一个 trusted full-auto 配置。
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=named-pipe` 选择 native host named-pipe 传输。
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=exec-probe` 选择诊断用 exec-probe 传输。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR` 覆盖运行时产物目录。
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` 在 `WINDOWS_CONTROL_MCP_CDP_ENDPOINT` 可访问时启用可选 DOM/CDP Provider。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1` 在没有 live Maa controller profile 时启用 mock Maa 验证。

## 验收标准

基线验收：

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

Provider 专项验收：

```powershell
corepack pnpm smoke:host-exec-probe
corepack pnpm smoke:uia-action
corepack pnpm smoke:minimized-window
corepack pnpm smoke:dom-provider
corepack pnpm smoke:maa-provider
corepack pnpm smoke:maa-native-health
corepack pnpm smoke:maa-native-win32
```

发布验收：

```powershell
git ls-files | Where-Object { $_ -match '(^docs/|\.md$)' }
git check-ignore -v AGENTS.md WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md docs/evidence/RECOVERY_EVIDENCE.md
```

发布验收必须只返回本地化 README 文件作为被跟踪的 Markdown 文档，并必须将内部文档标记为已忽略。

## 贡献边界

- 贡献必须保留隐藏工具和侵入式工具的能力门控。
- runtime、host、Provider 或 installer 行为变更必须包含聚焦的验证命令。
- 贡献不得提交本地客户端配置备份、验收证据转储、机器特定路径、密钥或生成的运行时产物。
- 用户可见行为变更必须同步更新所有本地化 README。
