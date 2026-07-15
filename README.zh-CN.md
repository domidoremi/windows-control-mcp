# Windows Control MCP

语言：[English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP 是面向 Windows 桌面自动化的本地 stdio MCP 服务器。它与 MCP 客户端运行在同一 Windows 用户账户下，提供有边界的桌面观测、单步闭环自动化、目标解析、UI Automation 操作、截图、可选 DOM/CDP 解析、可选 Maa 集成、受控本地执行和串行工作流能力。

项目范围限定为可信 Windows 桌面的本地自动化。它不得作为远程管理服务使用，也不得绕过 Windows 权限边界。

## 项目范围

- MCP 服务器必须通过 stdio 在本机运行。
- Windows Host 必须与 MCP 客户端运行在同一台机器上。
- 默认配置必须优先提供观测、元数据读取和低影响动作路由。
- 可选 Provider 必须只扩展能力，不得让默认运行时依赖 DOM/CDP 或 Maa。
- 机器相关的客户端配置必须在目标机器上生成。

## 架构

- `native/go` 实现默认本地 stdio MCP control-plane 入口。
- `native/go/internal/core` 实现正式工具目录、能力门控、结果模型、Provider 路由、观测会话、目标缓存、`automation.step` 和工作流运行时。
- `native/go/internal/core/maa_provider.go` 实现 Go runtime 可用的正式可选 Maa mock 与 Win32 Provider 边界。
- `packages/mcp`、`packages/core`、`packages/agent` 和 `packages/maa-provider` 仅保留为 archived private metadata-only package manifests。它们不得保留 package source directories、generated outputs、TypeScript configs、package scripts、dependencies、public entrypoints、publish metadata、`main`、`types`、`exports` 或 `bin` surfaces。
- Windows 窗口、截图、剪贴板、指针、键盘和 UIA provider 路由均在 `native/go/internal/core` 中用 Go 实现；不再需要外部 host 进程。
- `native/go/internal/devinstall`、`native/go/internal/devcheck` 和 Go command entrypoints 实现安装、回滚、客户端配置与 smoke 验证。
- MCP 客户端直接调用解析后的 Go 可执行文件，并传入 `-C <repo>\native\go run ./cmd/windows-control-mcp-native`；不再需要 CMD launcher 或客户端 working-directory 设置。
- 原生 Go smoke 覆盖必须保持默认工具顺序、metadata、annotations、`structuredContent` 一致性、响应预算 metadata、隐藏工具失败行为、Go 原生窗口读取/前台/恢复 probe、Go 原生截图 probe、Go 原生剪贴板读写 probe、Go 原生指针/键盘回退 probe、Go 原生 UIA-compatible resolve/click/scroll/value/select probe，以及 Go 进程内 Windows Host diagnostic provider visibility。

### 原生重写状态

- `native/go` 是默认本地 Go control-plane 路径，覆盖 MCP stdio 初始化、工具目录发布、结果整形、策略门控、`provider.health`、Go 原生窗口读取/前台/恢复、Go 原生截图、剪贴板读写 probe、Go 原生指针/键盘回退、Go 原生 UIA-compatible target resolution/click/scroll/value/select actions、可选 DOM/CDP provider health、可选 Maa mock provider health、Go 原生 Maa Win32 provider health/window-region/capture/click/scroll routes、`automation.step` dry-run、observe-only preview 执行、UIA low-impact action 执行、已配置 DOM target resolution/action/capture routes、Maa mock target resolution/action/capture routes、expected verification 和 screenshot verification，以及 `workflow.run` dry-run/执行计划。
- 原生 Go `automation.step` 执行接受 preview 计划、Go Win32/Provider screenshot verification、Go-native UIA click/scroll/setValue/select routes、已配置 DOM/CDP click、scroll、setValue、select 和 screenshot capture routes、`WINDOWS_CONTROL_MCP_MAA_MOCK=1` 时的 Maa mock click/scroll routes，以及 Go 原生 Maa Win32 window-region/capture/click/scroll routes。尚未移植的 Provider routes，包括 Maa OCR/template 语义 adapter 和 Maa pipeline 真实执行，必须继续返回显式原生边界失败。
- 当前本机验收证据为 `go test ./...`、`go -C native\go run ./cmd/windows-control-dev task smoke:native-go` 和 `go -C native\go run ./cmd/windows-control-dev task check:all`。
- 隐藏的窗口前台/恢复动作和隐藏的 pointer/keyboard intrusive actions 已通过 Go Win32 Provider 接入，并继续由自动化 profile 或显式 env 加确认参数门控。UIA-compatible target resolution、HWND-backed Button `action.click`、HWND-backed `action.scroll`、HWND-backed `action.setValue` 和 HWND-backed `action.select` 已通过 Go Win32 Provider 接入。DOM/CDP Provider 动作在已配置 `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` 和 `WINDOWS_CONTROL_MCP_CDP_ENDPOINT` 时接入 Go；Maa mock text/image/window-region resolution、mock click/scroll/capture 和 `maa.run` pipeline scan/dry-run/mock execution 在 `WINDOWS_CONTROL_MCP_MAA_MOCK=1` 时接入 Go；Maa Win32 window-region resolution、`PrintWindow` 后台捕获和 `PostMessageW` click/scroll 已通过 Go Win32 Provider 接入。Maa OCR/template 语义 adapter 和 Maa pipeline 真实任务执行在 Provider 完成移植和验证前，必须从 Go 返回显式原生边界失败。通用 `not-ported` catalog fallthrough 不是可接受状态。
- 窗口元数据、窗口前台/恢复、截图、指针/键盘回退、剪贴板读写、UIA-compatible target resolution、UIA Button click operations、UIA HWND scroll operations、UIA HWND value operations 和 UIA HWND selection operations 由 Go Win32 Provider 提供。运行路径不再保留非 Go host 兼容面。

## 能力边界

- 默认 `tools/list` 必须只暴露有边界的读取、观测、`automation.step`、目标预览、低影响动作路由、截图、窗口读取和剪贴板读取工具。
- `automation.step` 必须保持为唯一默认高层闭环工具。它解析一个目标，执行一个可选 preview/click/scroll/setValue/select 动作，执行可选 preview 或截图验证，并返回有边界的步骤摘要。
- `capabilities.list` 必须返回紧凑 `policyManifest`，包含当前自动化 profile、公开/可见/隐藏工具计数、响应控制和 plan identity 契约、需要审计的工具、显式 env-only 工具、profile gate 预览和当前 profile gate 状态，且不得扩大默认工具面。
- 顶层 `policyManifest.hiddenToolScope` 必须为 `profile-gateable-hidden-tools`；`hiddenToolCount` 和 `hiddenToolsPreview` 不得包含显式 env-only 工具。
- Profile gate manifest 必须设置 `profileGateToolScope=profile-gateable-hidden-tools`，并暴露被排除的显式 env-only 工具。`allHiddenTools` 只适用于 profile-gateable hidden tools。
- 隐藏工具必须在对应能力门控或自动化 profile 启用前保持不可用。
- 隐藏工具包括 Go 原生剪贴板写入、Go 原生窗口前台/恢复回退、Go 原生指针回退、Go 原生键盘回退、argv-only 命令执行、管理员请求记录、Maa pipeline、DOM 查找、可选语义动作和串行工作流。紧凑审计查询保持为显式 env-gated surface，不得仅由自动化 profile 启用。
- Windows Host 状态证据必须使用 `windowsStatus` 值 `available`、`unsupported`、`unavailable`、`permission_denied`、`host_unreachable` 和 `timeout`。工具错误码 `permission_boundary` 保持为 Windows 权限拒绝的失败码。
- 自动化 profile 包括 `desktop-auto`、`input-auto`、`system-auto` 和 `dev-auto`。
- 旧的 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 和 `WINDOWS_CONTROL_MCP_PROFILE=full-auto` 映射为 `dev-auto`。
- 自动化 profile 必须为免逐次确认的门控动作记录 `automationProfile` 和 `trustedFullAuto=true`。
- MCP 适配器不得自动启动 HTTP agent。Agent 生命周期必须使用显式 `start:agent`、`status:agent` 和 `stop:agent` 命令。

## 默认行为

- 客户端配置默认只设置 automation profile；Go stdio runtime 使用进程内 Windows provider。
- 旧 Host provider 诊断 env 处理不属于安装/客户端配置契约。
- 运行时产物目录默认使用 `%LOCALAPPDATA%\WindowsControlMcp`。
- 截图必须按最小 1000 ms 间隔节流。
- 截图必须提供 `targetId` 或 `windowHandleHash`；未指定目标的桌面截图必须被拒绝。
- 浏览器目标在可用时必须使用 DOM/CDP 内容捕获。DOM/CDP 页选择必须唯一；存在多个页面时，调用方必须传入 `pageId`、`pageUrl` 或 `pageTitle`。失效 DOM 目标必须返回 `stale_target`，不得回退到其他页面。
- 返回给客户端的窗口句柄必须脱敏或哈希化。
- 剪贴板读取默认只返回元数据。只有 `includeText=true` 时才可以返回文本，且剪贴板文本不得记录为证据。
- DOM/CDP 和 Maa Provider 是可选能力。`desktop-auto`、`input-auto`、`system-auto` 和 `dev-auto` 启用 DOM 查找和 Maa 低影响动作路由；只有允许系统执行的 profile 才暴露系统执行工具。
- 未提供 `windowHandleHash` 的 UIA 目标必须暴露 `targetScope=foreground-or-root` 和 `captureReliable=false`。可靠窗口证据必须要求显式 `windowHandleHash`。
- `target.preview includeScreenshot=true` 必须返回 `validation_failed`；截图证据必须通过 `screenshot.capture` 请求。
- Maa mock 目标和 mock 捕获必须返回 `captureReliable=false` 和 `fallbackRequired=true`。只有原生 Maa Win32 后台捕获成功时，才可以返回 `captureReliable=true`。

## 输入与输出约定

- MCP 输入通过工具参数和环境变量接收。
- 本地命令执行只接受 argv-only 输入，不得执行 shell 字符串。
- MCP 工具参数接受 `evidenceLevel`，取值为 `summary`、`standard` 或 `debug`，并接受可选 `maxOutputTokens` 作为客户端输出预算 hint。
- `summary` 是默认 MCP 响应级别，返回有边界的摘要和紧凑证据，不返回大块 `data`。
- 每个由 `applyEvidenceLevel` 生成的响应必须包含 `outputBudget`，字段包括 `evidenceLevel`、`payloadBytes`、`estimatedTokens`、`estimateMethod=utf8-json-bytes-div-4`、`dataIncluded`、`summaryBytes`、`evidenceBytes`、`dataBytes`、`errorBytes`、`warningBytes`、`warningCount`、`status`、`recommendedEvidenceLevel`、`canReduceEvidenceLevel` 和 `minimumEvidenceLevelReached`。`payloadBytes` 必须估算加入 `outputBudget` 前返回 JSON 的大小；`estimatedTokens` 必须为 `ceil(payloadBytes / 4)`。提供 `maxOutputTokens` 时，`outputBudget` 必须包含 `requestedMaxTokens`，并设置 `status=within-budget` 或 `status=over-budget`；未提供时必须设置 `status=not-requested`。超预算响应只有在可以选择更低 evidence level 时才必须设置 `canReduceEvidenceLevel=true`。超预算 `summary` 响应必须设置 `minimumEvidenceLevelReached=true`。预算 hint 不得截断或移除 evidence。调用方必须使用该元数据决定是否升级 evidence level，不得默认请求 `debug`。
- 顶层 `summary` 标量字符串，包括 name、version、limit scope、route、window state、capture method、action preflight state 和 verification status，必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。
- `summary` 返回紧凑的 `verification` 状态、`verificationCheckCount`、`verificationFailedCount`、`verificationFailedCheckNameCount`、有边界的 `verificationFailedCheckNamesPreview` 和最多 4 条 `verificationChecks`；`standard` 和 `debug` 保留完整验证细节。
- `summary.verificationChecks` 必须保留短 check name，将长 check name 转换为 `nameLength` 和 `namePreview`，保留短标量值，将长字符串截断为 `{ type, length, preview }`，按 type 和 length 摘要数组，并将对象摘要为 `{ type, keyCount, keysPreview }`，且 key preview 项必须有边界。
- `summary.verification` 状态和嵌套 provider 字段，以及 `summary.pipeline` mode 和 execution state，必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。
- `summary` 和 `summary.evidence` 中的字符串 preview 字段，包括字符串列表和对象预览内的字符串字段，必须同时限制条目数和单项长度。每个字符串 preview 项最多 80 个字符。
- `summary` 和 `summary.evidence` 中的标量 allowlist 只能复制 number、boolean 和 null 值。对象、数组和字符串值必须使用显式摘要函数或被省略。
- 嵌套 verification `artifactRef` 字段和 `summary.execution.cwd` 必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。
- `summary` 必须为 automation steps 返回紧凑 `stepSummary`，不得返回完整 `stepResults` 或 `plannedStepResults`；`standard` 和 `debug` 保留完整 step 细节。
- `summary` 必须为 `automation.step` 返回紧凑 `targetSummary` 和 `actionSummary`，不得返回完整 `resolvedTarget` 或 `actionResult`；`standard` 和 `debug` 保留完整 target 和 action 细节。
- Target、action、window 和 provider preview 对象中的字符串字段必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。
- `summary.windowsPreview` 最多包含 5 条记录，并且只能包含稳定窗口字段：`processId`、`processName`、`titleLength`、`titlePreview`、`handleHash`、`windowState`、`minimized`、`maximized` 和 `visible`；完整窗口标题必须只保留在 `standard` 和 `debug`。
- `summary` 响应必须暴露顶层 `warningCount` 和最多 4 条顶层 `warnings`；provider 数组必须暴露 `providerCount` 和最多 4 条 `providersPreview`。provider summary 必须暴露 `warningCount` 和最多 4 条 `warningsPreview`，不得返回完整 provider warning 数组。`provider.health` summary data 必须包含 provider 状态计数、有边界的 `issueProvidersPreview`、有边界的 `providerActionHintsPreview` 和有边界的 `unknownRequestedProvidersPreview`；`standard` 和 `debug` 保留完整 provider 数组、完整 provider action hints 和完整 unknown requested provider 数组。
- `summary.execution` 必须暴露 `argvCount` 和最多 4 条 `argvPreview`，不得返回完整 `argv` 数组或 stdout/stderr 文本。
- `summary.pipeline` 必须暴露 `blockedActionCount`、最多 4 条 `blockedActionsPreview` 和 `executionState`；blocked action preview 的 `path`、`type` 与 `reason` 字段必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段；不得返回完整 `blockedActions` 或嵌套 `execution` 细节。
- `summary.bounds` 只能包含 `left`、`top`、`width` 和 `height`。`summary.budget` 和 `summary.evidence.budget` 只能包含稳定预算标量字段：`maxSteps`、`maxScreenshots`、`plannedSteps`、`plannedScreenshots`、`screenshotAllowed` 和 `screenshotRequested`。
- `summary` 必须用 count 和 preview 字段摘要 `tools`、`defaultTools`、`visibleTools` 和 `hiddenTools` 等 catalog 数组；capability 数组必须返回 `capabilityCount` 和有边界的 `capabilityPreview`，不得返回完整 capability 记录。capability preview 字符串字段必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。
- `summary` 必须将自由文本自动化 `goal` 暴露为 `goalLength` 和 `goalPreview`，不得返回完整 `goal` 值。
- `summary.evidence` 必须将自由文本调用 `reason` 暴露为 `reasonLength` 和 `reasonPreview`，不得返回完整 `reason` 值。枚举型 `auditSummary.reason` 和 `recoverySummary.reason` 保持不变。
- `summary.evidence` 的运行时标量字符串，包括 automation profile、policy、environment key、impact、capture method、window state、mode、route、direction、preflight state、verification status、failed trace id 和 provider 字段，必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。运行时副作用布尔值，包括 `pointerMoved`、`pointerClicked` 和 `foregroundChanged`，必须被保留。
- 截图节流失败必须在 `summary.evidence` 中暴露 `minIntervalMs`、`elapsedMs` 和计算后的 `retryAfterMs`，使调用方无需检查完整 evidence 即可等待重试。
- `summary.error` 必须保留 `code` 和 `recoverable`；`capability`、`provider`、`message` 与 `nextAction` 必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段。`standard` 和 `debug` 保留完整错误文本。
- `summary` 和 `summary.evidence` 中的嵌套 `planSummary`、`auditSummary`、`recoverySummary`、`executionSummary` 和 `policyClassification` 对象必须使用稳定标量字段 allowlist。未知字段、嵌套对象和未批准数组不得由 `summary` 返回。
- `summary` 和 `summary.evidence` 必须保留短 identifier/reference 字符串，并且必须将长 identifier/reference 字符串转换为 `Length` 和 `Preview` 字段。该规则适用于 `sessionId`、`artifactRef`、`planId`、`previousPlanId`、`expectedPlanId`、`idempotencyKey`、`auditId`、`sourceAuditId` 和 `targetId`，包括嵌套的 `targetSummary.targetId` 和 `actionSummary.targetId`。
- `summary.evidence` 必须将所需 automation profile lists 暴露为 `requiredProfilesCount` 和有边界的 `requiredProfilesPreview`，将 required impact lists 暴露为 `requiredImpactCount` 和有边界的 `requiredImpactPreview`，并将 expected impact lists 暴露为 `expectedImpactCount` 和有边界的 `expectedImpactPreview`，不得返回完整 `requiredProfiles`、`requiredImpact` 或 `expectedImpact` 数组。
- `summary.evidence` 必须将 Maa blocked action evidence 暴露为 `blockedActionCount` 和最多 4 条 `blockedActionsPreview`。blocked action preview 的 `path`、`type` 与 `reason` 字段必须保留短值，并将长值转换为 `Length` 和 `Preview` 字段；完整 `blockedActions` 数组必须只保留在 `standard` 和 `debug`。
- `summary` 和 `summary.evidence` 必须将 side-effect lists 暴露为 `sideEffectCount` 和有边界的 `sideEffectsPreview`；完整 `sideEffects` 数组，包括嵌套的 `planSummary.sideEffects` 和 `policyClassification.sideEffects`，必须只保留在 `standard` 和 `debug`。
- `summary.evidence` 必须摘要对象形运行时证据，不得返回原始 selector 或 provider payload。`query` 和 `providerEvidence` 必须返回 `{ type, keyCount, keysPreview }`；`requested` provider lists 必须返回 count 和有边界 preview 字段；`guardBounds` 和 `bounds` 只能返回 `left`、`top`、`width` 和 `height`。
- `standard` 返回结构化 `data` 和完整 evidence。`debug` 保留完整运行时细节并附带摘要。
- `tools/list` 必须为每个可见工具暴露 input schema、稳定 `outputSchema`、MCP annotations，以及 `windows-control-mcp/*` metadata：`capability`、`provider`、`risk`、`defaultVisible` 和可选 `enableEnv`。
- MCP MCP annotations 必须将 read 和 observe 工具标记为 `readOnlyHint=true`、`destructiveHint=false` 和 `idempotentHint=true`；其他工具必须设置 `destructiveHint=true`。
- `tools/call` 必须在 text content 和 `structuredContent` 中返回有边界的 JSON `ToolResult`。`structuredContent` 必须与解析后的 text payload 一致，使客户端通过任一 MCP 响应路径读取时都不会丢失 output-budget 或 evidence-level metadata。
- `check:smoke-contract` 必须保留 `outputSchema`、annotations、`structuredContent` parity 和 `validation_failed` error-code evidence 的 stdio smoke 覆盖。
- `automation.step` 接受 `resolve`、可选 `action`、可选 `verify`、可选 `budget`、可选 `dryRun`、可选 `expectedPlanId`、可选 `idempotencyKey`、可选 `goal` 和可选 `reason`。它返回 `planId`、`planAccepted`、`idempotencyKey`、`planSummary`、`planDiff`、`auditSummary`、`recoverySummary`、`executionSummary`、`resolvedTarget`、`actionResult`、`verification`、`verificationStatus`、`verificationChecks`、`stepResults`、`plannedStepResults`、`budget`、`plannedSteps`、`plannedScreenshots`、`auditRequired` 和 `policyClassification`。
- 在同一 runtime 实例中使用相同 `idempotencyKey` 且当前 `planId` 相同时，`automation.step` 必须返回已保存的完成结果，并设置 `replay=true`。
- 使用相同 `idempotencyKey` 但当前 `planId` 不同时，`automation.step` 必须在运行内部步骤前返回 `validation_failed`。
- 当已保存完成结果包含 audit provenance 时，`automation.step` replay summary evidence 必须保留 `sourceAuditId`、`auditSummary.state` 和 `recoverySummary.action=use-replay`。
- 当冲突的已保存完成结果包含 audit provenance 时，`automation.step` idempotency changed-plan summary evidence 必须保留 `previousPlanId`、`sourceAuditId`、`auditSummary.state` 和 `recoverySummary.nextInputPath=idempotencyKey`。
- Idempotency replay 记录必须使用内部工具命名空间。`automation.step` 和 `workflow.run` 可以使用相同的外部 `idempotencyKey` 值，且不得产生跨工具 replay、plan mismatch 或缓存淘汰耦合。Replay cache 淘汰必须按工具命名空间独立执行，默认每个命名空间最多保留 100 条完成记录。
- `automation.step dryRun=true` 必须返回计划、紧凑 `planSummary`、policy classification、side effects 和预算，不得解析目标、执行动作、截图或写入审计文件。Summary evidence 必须保留当前 `planId`、`stepSummary.plannedTools` 和 `recoverySummary.nextInputValue`，使调用方无需请求 standard evidence 即可提交已接受 step plan。
- 当 `automation.step` 的 `expectedPlanId` 不匹配时，必须在解析目标或执行动作前返回 `validation_failed`，设置 `recoverySummary.action=refresh-plan`，并通过 `recoverySummary.nextInputPath=expectedPlanId` 暴露当前 `planId`。Summary evidence 必须保留当前 `planId` 和 `recoverySummary.nextInputValue`，使调用方无需请求 standard evidence 即可重新提交。
- `automation.step` dry-run、`expectedPlanId` mismatch 和 idempotency changed-plan conflict evidence 必须包含紧凑 `planDiff`。`planDiff` 状态值为 `baseline`、`matched` 和 `changed`；它必须暴露 `comparison`、`currentPlanId`、`expectedPlanId`、changed 时的 `previousPlanId`、`expectedPlanRefreshRequired`、`idempotencyBindingAffected`、有边界的 `plannedTools`、有边界的 `planInputFields` 和 `responseControlArgsExcluded`。Idempotency conflict 必须设置 `comparison=idempotencyKey`、`nextInputPath=idempotencyKey`、`nextInputFeasible=false` 和 `expectedPlanRefreshRequired=false`。`evidenceLevel` 和 `maxOutputTokens` 必须作为已排除 response-control args 报告，且不得参与 plan identity。
- `planSummary` 必须包含 `status`、`readyToRun`、`willExecute`、`blockedReason` 和 `recommendedAction`。状态值为 `ready`、`budget-blocked`、`plan-blocked` 和 `replay`；推荐动作值为 `execute`、`submit-plan`、`adjust-budget`、`refresh-plan`、`change-idempotency-key` 和 `use-replay`。
- 当存在 `verify.expected` 时，`planSummary` 必须包含 `expectedCheckCount` 和有边界的 `expectedCheckNamesPreview`。摘要不得包含 expected 值或完整 expected check name 数组。
- `auditSummary` 必须包含 `state`、`required`、`willWrite`、`written` 和 `reason`。状态值为 `not-required`、`skipped-dry-run`、`skipped-budget`、`skipped-plan-blocked`、`replay-not-written` 和 `written`。
- 审计记录写入后，`auditSummary` 必须包含 `outcome` 和 `auditId`。summary evidence 必须暴露 `auditSummary`，调用方不得需要检查 `auditPath` 才能判断审计状态。
- 当审计记录已写入时，成功的 `automation.step` 和 `workflow.run` summary evidence 必须保留 `auditSummary.auditId`、`auditSummary.outcome=success`、`recoverySummary.action=none`、`recoverySummary.nextRetryClass=none` 和 `executionSummary.state=completed`。
- 当失败审计记录已写入时，失败的 `automation.step` 和 `workflow.run` summary evidence 必须保留 `auditSummary.auditId`、`auditSummary.outcome=failure`、`recoverySummary.action`、`recoverySummary.failedStep`、`executionSummary.state=stopped`、`executionSummary.failedStep` 和 `executionSummary.errorCode`。
- Replay 响应必须设置 `auditSummary.state=replay-not-written`，不得写入新的审计记录；当已保存完成记录包含 audit id 时，必须暴露 `sourceAuditId`。
- Idempotency changed-plan 失败必须暴露 `previousPlanId`；当冲突的已保存完成记录包含 audit id 时，必须暴露 `sourceAuditId`。
- `summary.evidence` 不得返回完整 `auditPath`；当存在完整审计路径时，必须暴露 `auditPathPresent=true`。`standard` 和 `debug` 保留完整审计路径。
- `recoverySummary` 必须包含 `status`、`action`、`recoveryState`、`nextTool`、`nextEvidenceLevel`、`retryable`、`reason` 和 `nextPlanRequired`。动作值为 `none`、`submit-plan`、`use-replay`、`adjust-budget`、`wait-and-retry`、`refresh-plan`、`change-idempotency-key`、`refine-target`、`refine-verification` 和 `inspect-step-results`。Automation recovery state 必须使用稳定机器标签：`not-needed`、`ready-to-submit`、`use-replay`、`idempotency-conflict`、`inspect-step-results`、`refresh-plan-id`、`refresh-plan`、`adjust-budget`、`adjust-step-budget`、`adjust-screenshot-budget`、`wait-and-retry`、`wait-for-screenshot-throttle`、`provider-health`、`refine-target`、`refine-target-input`、`refine-action-target`、`refine-verification-input` 和 `refine-tool-input`。Workflow recovery state 必须使用稳定机器标签：`not-needed`、`ready-to-submit`、`use-replay`、`idempotency-conflict`、`inspect-step-results`、`refresh-plan-id`、`invalid-recovery-patch`、`refine-workflow-input` 和 `refresh-plan`。`automation.step` recovery summary 的推荐动作必须设置 `nextTool=automation.step`，`none` 必须设置 `nextTool=null`；`workflow.run` recovery summary 的推荐动作必须设置 `nextTool=workflow.run`，`none` 必须设置 `nextTool=null`；`inspect-step-results` 的 `nextEvidenceLevel` 必须为 `standard`，其他动作必须为 `summary`。
- `recoverySummary` 必须包含 `nextInputPath`、`nextInputValue` 和 `nextInputFeasible`。可自动填充的 hint 必须使用稳定的 `automation.step` 参数路径：`budget.maxSteps`、`budget.maxScreenshots` 和 `expectedPlanId`。当调用方必须生成或细化输入时，`idempotencyKey`、`resolve.query` 和 `verify.expected` 可以标记为 `nextInputFeasible=false`。验证失败可以暴露失败的 `verify.expected.<check>` 路径。目标细化失败必须暴露稳定且按 kind 细分的 `nextInputPaths`：DOM `resolve.query.selector`、`resolve.query.text`、`resolve.query.role`；UIA `resolve.query.name`、`resolve.query.automationId`、`resolve.query.controlType`、`resolve.query.className`；Maa text/image `resolve.query.text`、`resolve.query.templateRef`、`resolve.query.templatePath`；window-region `resolve.bounds`、`resolve.query.windowTitle`、`resolve.query.className`；并包含 `resolve.kind` 和 `action.type`。
- `recoverySummary` 必须包含 `nextRetryClass`、`retryDelayMs` 和 `retryBudgetHint`。重试分类为 `none`、`budget-adjustment`、`wait`、`plan-refresh`、`idempotency-refresh`、`input-refinement`、`provider-health` 和 `inspect`。`automation.step` 内部的截图节流失败必须使用 `action=wait-and-retry`、`nextRetryClass=wait`、计算后的 `retryDelayMs` 和 `retryBudgetHint=screenshot.throttle`。Provider 失败必须使用 `nextRetryClass=provider-health`，并且可以暴露有边界的目标/动作细化 `nextInputPaths`。
- Recovery actions 必须派生稳定的默认 `nextRetryClass`：`adjust-budget=budget-adjustment`、`wait-and-retry=wait`、`submit-plan` 和 `refresh-plan=plan-refresh`、`change-idempotency-key=idempotency-refresh`、`refine-target` 和 `refine-verification=input-refinement`、`inspect-step-results=inspect`，以及 `none` 或 `use-replay=none`。
- `provider_unavailable` 失败必须覆盖 `inspect-step-results` 的默认重试分类，设置 `nextRetryClass=provider-health`。
- `provider_unavailable` 的 `recoverySummary` 必须包含 `nextDiagnosticTool=provider.health` 和 `nextDiagnosticEvidenceLevel=summary`。当失败 provider 可以映射到 provider.health filter 时，必须包含 `nextDiagnosticInputPath=providers`、`nextDiagnosticInputFeasible=true` 和有边界的 `nextDiagnosticProvidersPreview`。当仅存在一个诊断 provider 时，必须包含标量 `nextDiagnosticInputValue`，其值为该 provider 名称；`standard` 和 `debug` 保留完整 `nextDiagnosticProviders` 数组。
- 内部步骤失败时，`recoverySummary` 必须包含 `failedStep`；expected verification 失败时，必须包含 `failedCheckNameCount` 和有边界的 `failedCheckNamesPreview`。它不得包含完整 step data、expected 值或完整 failed check name 数组。
- `executionSummary` 必须包含 `state`、`serial`、`plannedSteps`、`plannedScreenshots`、`stepsRun` 和 `stoppedAt`。状态值为 `dry-run`、`blocked`、`replay`、`completed` 和 `stopped`。
- 完成运行时，`executionSummary` 必须包含 `lastStep`；停止运行时，必须包含 `failedStep`、`failedTraceId` 和 `errorCode`。它不得替代 `stepResults`；调用方必须把它作为紧凑的第一读取执行状态。
- `stepSummary` 必须包含 `plannedCount`、`runCount`、`failedCount`、有边界的 `plannedTools`、有边界的 `runTools`、可选且有边界的 `lastTool`，以及带 `index`、有边界 `tool` 和有边界 `errorCode` 的失败步骤预览。
- `targetSummary` 必须只包含稳定目标路由和 eligibility 字段：`targetId`、`route`、`confidence`、`stalenessMs`、`actionEligible`、可选可靠性字段和有边界的 `bounds`。
- `actionSummary` 必须只包含动作结果字段：`type`、`provider`、`route`、`targetId`、可选 scroll 值、语义输入 `valueLength`、可靠性字段、`pointerMoved`、`pointerClicked`、`foregroundChanged` 等 pointer/foreground side-effect 标记和有边界的 `bounds`。
- `automation.step` 必须在运行内部步骤前拒绝不匹配的 `expectedPlanId`。
- `automation.step` 必须在解析目标前强制执行 `budget.maxSteps`。默认 `maxSteps` 为 4，允许范围为 1-4。
- `automation.step` 必须在解析目标前强制执行 `budget.maxScreenshots`。默认 `maxScreenshots` 为 1，允许范围为 0-1。
- `verify.expected` 必须计为一个计划内的内部 `automation.verify` 步骤，并像 target、action、preview 和 screenshot 步骤一样受 `budget.maxSteps` 阻断。
- `automation.step` 必须根据已有 resolve、action、preview 和 screenshot 证据评估 `verify.expected`。支持的检查项为 `route`、`actionEligible`、`minConfidence`、`maxStalenessMs`、`previewCaptureReliable`、`screenshotCaptureReliable`、`actionType`、`actionProvider`、`pointerMoved`、`pointerClicked`、`foregroundChanged` 和 `valueLength`。任一 expected check 失败时，它必须在缓存 `idempotencyKey` 前返回 `verification_failed`。
- 当解析出的目标带有 `actionEligible=false` 时，`automation.step` 必须在执行 click、scroll、setValue 或 select 前停止；它返回带有 `actionPreflight=actionEligibility` 的 `intrusive_fallback_required`。
- `policyClassification.level` 必须为 `observe-only`、`verification-capture` 或 `low-impact-action`。在 `summary` 中它必须包含 `actionType`、`auditRequired`、side-effect summary fields 和 `verificationRequired`；`standard` 和 `debug` 必须保留完整 `sideEffects`。
- 工具输出必须返回结构化成功数据或结构化失败数据。
- 截图输出必须包含 `captureReliable` 和 `fallbackRequired` 等可靠性字段。
- 截图输出必须标识请求目标和捕获方法。可能包含遮挡窗口的捕获不得返回 `captureReliable=true`。
- Provider 缺失、不支持、被阻止或超时时，Provider 输出必须记录 Provider 状态和可观测回退状态。

## 失败行为

- 未启用门控时调用隐藏工具，返回 `capability_disabled`。
- 在自动化 profile 之外调用受门控的 intrusive、exec、admin 或 workflow 工具且未确认时，返回 `intrusive_ack_required`。
- Preflight `capability_disabled` 和 `intrusive_ack_required` 失败必须在任何工具执行开始前包含紧凑 `planSummary`、`auditSummary`、`recoverySummary` 和 `executionSummary` evidence。这些 summary 必须设置 `auditSummary.state=skipped-plan-blocked`、`executionSummary.state=blocked`，并暴露启用 capability、提交确认或提供 reason 所需的下一个输入路径。禁用的 hidden-tool evidence 必须暴露 `explicitEnvOnly`、`profileGateable` 和 `profileGateProfiles`，使调用方不会对 env-only 工具尝试 profile 提权。禁用 hidden-tool 的 `recoverySummary` 必须同样暴露 `profileGateProfiles`；summary evidence 必须返回 `profileGateProfileCount` 和 `profileGateProfilesPreview`，不得返回完整数组。
- 低影响动作需要指针、键盘、前台切换或窗口恢复回退时，返回 `intrusive_fallback_required`。
- Provider 边界拒绝时，返回 `permission_boundary`。
- 可见 MCP tool 调用的 arguments 不符合已发布 `inputSchema` 时，必须在 runtime 执行前返回结构化 `validation_failed`，并用有边界 evidence 暴露 `inputPath`、`validationReason`、`expected` 和 `actual`。
- 未知 MCP tool 调用返回结构化 `validation_failed`，其中 `error.capability=unknown`、`error.recoverable=false`，并通过 `nextAction` 引导调用方使用 `capabilities.list` 或 `tools/list`。
- Provider 缺失、崩溃、超时、不支持或未配置时，返回 `provider_unavailable`。
- 未捕获的 MCP adapter 或 runtime 异常返回结构化 `internal_error`，通过 `server.onerror` 报告异常，且不得表现为非结构化协议失败。
- 最小化窗口或不可靠截图路径返回 `captureReliable=false` 和 `fallbackRequired=true`。
- `automation.step` 必须在第一个失败的内部步骤停止，并在需要审计时记录 `stoppedAt`、`stepResults`、`failedTraceId`、存在时的 `actionPreflight` 和审计证据。
- `automation.step` 停止失败必须包含 `state=stopped` 的紧凑 `executionSummary` evidence，并包含 `stepsRun`、`stoppedAt`、`failedStep`、`failedTraceId` 和 `errorCode`。
- expected verification 失败必须记录 `verificationStatus=failed`、`verificationCheckCount`、`verificationFailedCount`、`verificationFailedCheckNameCount`、有边界的 `verificationFailedCheckNamesPreview`、有边界的 `verificationChecks` 和紧凑审计证据。
- 观测会话缺失或目标缓存过期时，返回 `target_not_found` 或 `stale_target`。
- 预算或节流违规时，返回 `budget_exceeded`。
- `automation.step` 预算失败必须包含紧凑 `planSummary` evidence，让调用方无需检查完整运行时数据即可修订计划。
- 当本应需要审计时，`automation.step` 预算失败必须包含 `state=skipped-budget` 的紧凑 `auditSummary` evidence。
- `automation.step` 失败必须包含紧凑 `recoverySummary` evidence，让调用方无需检查完整运行时数据即可选择下一步自动化动作。
- 当 `plannedSteps` 超过 `budget.maxSteps` 时，`automation.step` 必须在不运行内部步骤的情况下返回 `budget_exceeded`。
- 当 `plannedScreenshots` 超过 `budget.maxScreenshots` 时，`automation.step` 必须在不运行内部步骤的情况下返回 `budget_exceeded`。

## 风险控制

- 默认执行不得移动指针、聚焦窗口、恢复最小化窗口、输入键盘内容、运行本地命令或请求提权。
- `automation.step` 必须复用已有目标、动作、截图和 Provider 门控。它不得为低影响、侵入式、exec、admin、workflow、DOM、Maa 或截图控制增加绕行路径。
- 自动化 profile 只能配置给可信本地客户端。
- `desktop-auto` 允许桌面语义动作和窗口回退自动化。`input-auto` 额外允许指针和键盘回退。`system-auto` 允许 exec、管理员请求记录、workflow 和 Maa pipeline 工具。`dev-auto` 为本地开发暴露全部隐藏工具。
- `window.focus` 和 `window.restore` 必须使用 Go Win32 in-process provider。Windows 拒绝前台激活时，`window.focus` 返回 `permission_boundary`。最小化窗口的 focus 返回 `intrusive_fallback_required`，并带 `restoreRecommended=true` 和 `restoreApplied=false`。`window.restore` 返回 `restoreRecommended`、`restoreApplied`、`foregroundChanged` 和 `boundsChanged`。
- `pointer.move` 和 `pointer.click` 必须使用 Go Win32 in-process Provider。它们保持为 intrusive input fallback。在自动化 profile 之外，`pointer.move` 必须要求 `pointerMoved` expected impact，`pointer.click` 必须要求 `pointerClicked` expected impact。两者都返回包含 `hostTransport=in-process` 的指针 side-effect evidence。
- `input.type` 和 `input.key` 必须使用 Go Win32 in-process Provider。它们保持为 intrusive input fallback。在自动化 profile 之外，两者都必须要求 `keyboardInput` expected impact，并返回包含 `hostTransport=in-process` 的键盘 side-effect evidence。
- `target.resolve kind=uia` 必须使用 Go Win32 in-process UIA-compatible resolver 并返回 `provider=windows-go`。它按有边界 selector 字段解析 HWND-backed windows 和 controls，且只有查询显式传入 `windowHandleHash` 时才返回 `captureReliable=true`。
- Exec、admin、workflow 和 Maa pipeline 调用必须在运行时目录写入审计记录。
- `workflow.run` allowlist 包含桌面恢复动作 `window.focus` 和 `window.restore`；内部步骤仍必须执行自身 capability/profile gate 和 intrusive-impact preflight。
- `workflow.run` 接受可选 `recoveryPatches`，最多 8 个 `{ path, value }` 条目。路径必须指向 `steps.<index>.arguments...`，值必须是 JSON 标量；`env.*`、`external.*`、`automationProfile` 和 provider filter 等不支持路径必须在执行任何步骤或写入审计记录前拒绝。存在 patch 时，必须在 `planSummary`、顶层 evidence 和返回 data 中暴露请求、已应用、未应用 patch 计数、`recoveryPatchState`、`recoveryPatchComplete`、拒绝 index 和有边界的 patch 路径。`recoveryPatchState` 值为 `complete`、`partial` 和 `rejected`；`partial` 表示至少一个 patch 已应用，但后续 patch 被拒绝，workflow 仍必须在执行步骤和写入审计前阻塞。Rejected 或 partial patch set 的 summary evidence 必须保留 `recoveryPatchRejectedIndex` 和 `recoverySummary.nextInputPath=recoveryPatches`，使调用方无需请求 standard evidence 即可重新生成 patch set。生成 patch 的 provenance 字段如 `sourceStepIndex`、`sourceInputPath` 和 `recoveryPatchSourceAuditId` 可将 patch 集合关联到产生它的失败审计和内部 recovery hint；适用时该 provenance 必须暴露在 evidence、data 和 audit summary 中，且不得参与 `planId`、replay 或 idempotency 绑定。
- `workflow.run dryRun=true` 必须验证 allowlist 和 profile 边界，返回 `planId`、紧凑 `planSummary`、`auditSummary`、`recoverySummary` 和 `executionSummary`，设置 `auditSummary.state=skipped-dry-run`，设置 `recoverySummary.action=submit-plan`，且不得执行步骤或写入审计记录。Summary evidence 必须保留当前 `planId`、`stepSummary.plannedTools` 和 `recoverySummary.nextInputValue`，使调用方无需请求 standard evidence 即可提交已接受计划。
- `workflow.run` allowlist 和 automation-profile preflight 失败必须在执行任何 workflow step 前返回紧凑 `planSummary`、`auditSummary`、`recoverySummary` 和 `executionSummary`。不允许的 workflow tool 必须设置 `blockedReason=workflowAllowlist`，并暴露 `recoverySummary.nextInputPath=steps.<index>.tool`；system-tool profile 不匹配必须设置 `blockedReason=automationProfile`，暴露 `recoverySummary.nextInputPath=automationProfile`，并要求 `system-auto` 或 `dev-auto`；physical-input profile 不匹配必须设置 `blockedReason=automationProfile`，暴露 `recoverySummary.nextInputPath=automationProfile`，暴露 required profiles `input-auto` 和 `dev-auto`，并返回 `recoverySummary.nextInputValue=dev-auto`。
- Workflow plan-blocked summary evidence 必须在具体 step 导致阻塞时暴露 `failedStepIndex` 和有边界的 `stepTool`。
- 当 `workflow.run` 的 `expectedPlanId` 不匹配时，必须在执行步骤前返回 `validation_failed`，设置 `auditSummary.state=skipped-plan-blocked`，设置 `recoverySummary.action=refresh-plan`，并通过 `recoverySummary.nextInputPath=expectedPlanId` 暴露当前 `planId`。Summary evidence 必须保留当前 `planId` 和 `recoverySummary.nextInputValue`，使调用方无需请求 standard evidence 即可重新提交。
- `workflow.run` dry-run、`expectedPlanId` mismatch 和 idempotency changed-plan conflict evidence 必须包含紧凑 `planDiff`，并使用与 `automation.step` 相同的 response-control 排除、plan refresh、idempotency impact、planned tool 和 plan input field 语义。
- 使用相同 `idempotencyKey` 且当前 `planId` 相同时，`workflow.run` 必须返回已保存的完成结果并设置 `replay=true`，设置 `auditSummary.state=replay-not-written`，且不得执行步骤或再次写入审计记录。Replay response 的 summary evidence 必须保留 `sourceAuditId`、`auditSummary.state` 和 `recoverySummary.action=use-replay`，使调用方无需请求 standard evidence 即可信任已保存结果。已完成 recovery-patch 执行的 replay 必须保留已保存的 patch 计数、`recoveryPatchState`、`recoveryPatchComplete`、有边界的 patch 路径和 `recoveryPatchSourceAuditId`，即使 replay 请求未再次提供 provenance。使用相同 `idempotencyKey` 但当前 `planId` 不同时，必须在执行步骤前返回 `validation_failed`，并设置 `recoverySummary.action=change-idempotency-key`；summary evidence 必须保留 `previousPlanId`、`sourceAuditId`、`auditSummary.state=skipped-plan-blocked` 和 `recoverySummary.nextInputPath=idempotencyKey`。当已保存记录或当前请求包含 recovery patch 时，冲突 evidence 必须暴露已保存的 `recoveryPatch*` 字段和当前请求的 `currentRecoveryPatch*` 字段，包括 `currentRecoveryPatchState`、`currentRecoveryPatchUnappliedCount` 和 `currentRecoveryPatchComplete`，并使用有边界的路径预览。
- `workflow.run` 在串行执行开始后必须返回紧凑的 `planSummary`、`auditSummary`、`recoverySummary` 和 `executionSummary` evidence。已开始的 workflow 失败必须写入失败审计记录，设置 `recoverySummary.action=inspect-step-results`、`recoverySummary.nextTool=workflow.run`、`recoverySummary.nextEvidenceLevel=standard`，并在 `summary` 中暴露有边界的 `stepSummary`，不得返回完整 `stepResults`。当失败的内部步骤返回自己的 `recoverySummary` 时，workflow 失败 evidence 必须在外层 `recoverySummary` 内暴露有边界的 `innerRecovery*` hints，并包含 `innerRecoveryState`；内部工具参数 input hint 还必须使用 `steps.<index>.arguments...` 暴露 workflow 作用域 patch 路径，字段为 `innerRecoveryWorkflowInputPath` 或有边界的 `innerRecoveryWorkflowInputPathsPreview`。当存在 workflow 作用域 patch 路径时，`innerRecoveryWorkflowInputFeasible` 必须反映当前结果是否可以自动填充值；标量 inner value 必须暴露为 `innerRecoveryWorkflowInputValue`。当映射路径和标量值可自动填充时，standard/debug evidence 必须暴露 `innerRecoveryWorkflowInputPatchReady=true` 和 `innerRecoveryWorkflowInputPatches`，summary evidence 必须暴露 `innerRecoveryWorkflowInputPatchReady=true` 以及有边界的 `innerRecoveryWorkflowInputPatchesPreview`。生成的 patch 条目必须包含有边界的 provenance 字段 `sourceStepIndex` 和 `sourceInputPath`；`workflow.run` recovery patch 输入校验必须继续只执行 `path` 和 `value`。`env.*`、`external.*`、`automationProfile` 和 provider filter 等外部配置输入不得映射为 workflow argument patch 路径。
- `automation.step` 在尝试 click、scroll、setValue、select、expected verification 或截图验证时必须写入紧凑审计记录。preview-only 调用必须设置 `auditRequired=false`，且不得写入审计文件。
- `automation.step` 审计记录必须包含与返回给调用方一致的 `planId`、`planAccepted`、`policyClassification`、`auditSummary`、`recoverySummary`、`executionSummary`、动作预检状态、验证状态、验证计数和失败验证检查名。
- 管理员提权必须表示为待处理请求记录；MCP 服务器不得自我提权。
- Maa pipeline 执行前必须扫描 pipeline，并阻止高风险或不支持的动作。
- 公开仓库内容不得包含本地证据、客户端配置备份、机器特定路径、密钥或项目代理指令。

## 环境要求

- Windows 10 或 Windows 11。
- Node.js `>=22 <25`。
- Corepack。
- Claude Desktop 或其他 stdio MCP 客户端。

## 安装

```powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
corepack enable
go version
go -C native\go run ./cmd/windows-control-dev task install:dev -- --apply
go -C native\go run ./cmd/windows-control-dev task check:client-config --strict
go -C native\go run ./cmd/windows-control-dev task check:codex-config
go -C native\go run ./cmd/windows-control-dev task check:agent-session
```

Go 安装器会为当前机器写入 JSON `mcpServers` 客户端入口。它会解析目标机器的 Go 可执行文件，验证 `native/go/cmd/windows-control-mcp-native/main.go` 是原生 Go stdio entrypoint，将解析后的可执行文件写入 `command`，将 `-C <nativeGoDir> run ./cmd/windows-control-mcp-native` 写入 `args`，在 dry-run 和 apply 输出中返回 `serverEntry` 与 `nativeGoDir` evidence，返回指向 `mcpServers` JSON 配置路径的 `clientTarget` evidence，默认目标是 Claude Desktop 配置路径，将自定义 `--config-path` 标记为 `custom-mcpServers-json`，并设置 `sessionReloadRequired=true`，因为已经运行中的 AI/agent 会话必须重新加载客户端配置后才能看到该 server。它会为本地客户端启用 `desktop-auto`。使用 `--profile input-auto`、`--profile system-auto` 或 `--profile dev-auto` 可安装更宽的自动化 profile。`windows-control-dev install-client` 不得写入 Codex `config.toml`；Codex 使用 `[mcp_servers.windows-control-mcp]` TOML 配置。

`check-client-config` 通过 Go `windows-control-dev client-config-check` CLI 运行，并返回机器可读的 `configStatus`、`issues`、`nextActions`、`clientTarget`、`serverEntry`、`expectedEntry` 和 `observedEntry` 字段。`clientTarget` 返回 `client`、`configFormat`、`serverName`、`defaultConfigPath`、`defaultConfigPathKind`、`configPath`、`sessionReloadRequired` 和 `currentSessionInspected=false`；它诊断配置文件目标，不声明当前运行中的 AI/agent 会话已经加载该 server。默认目标是 Claude Desktop JSON。`--client codex` 指向 `$HOME\.codex\config.toml`，返回 `client=codex` 与 `configFormat=codex-toml`，并读取 `[mcp_servers.windows-control-mcp]` 及其 `.env` 表。`check:codex-config` 会在当前机器上运行 Codex TOML 诊断。当 Go 命令、原生 Go entrypoint 形态、客户端配置、command、Go module args 或 automation profile 不符合预期本地安装状态时，`--strict`/`-Strict` 必须以非零状态退出。包含 `WINDOWS_CONTROL_MCP_PROFILE=full-auto` 或 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 的旧客户端入口会规范化为 observed `automationProfile=dev-auto` 和 `trustedFullAuto=true`。`configStatus` 值包括 `configured`、`go-command-unresolved`、`server-missing`、`server-entry-invalid`、`missing-config`、`parse-error`、`missing-entry` 和 `entry-invalid`。`go-command-unresolved` 记录 `go_command_unresolved` 并返回 `fix-go-path`。`server-missing` 记录 `server_missing` 并返回 `restore-go-entrypoint`。`server-entry-invalid` 在原生 Go `main.go` entrypoint 缺少必需 stdio server markers 时记录 `server_entry_invalid` 并返回 `restore-go-entrypoint`。`entry-invalid` 覆盖 `old_client_source_path`、`command_mismatch`、`server_path_mismatch`、`profile_invalid` 和 `profile_mismatch`。旧路径诊断暴露 `clientConfigHasOldOpenClawPath`、`activeFileOldOpenClawPathCount` 和 `activeFileOldOpenClawPathLocations`。

`check:agent-session` 返回客户端配置诊断和当前机器 runtime process evidence。未提供客户端界面证据时，它报告 `currentSession.sessionReadinessStatus`、`sessionReadinessSummary`、`clientSurfaceVerificationRequired`、`runtimeProcessStatus`、`runtimeProcessCount`、有边界的 `runtimeProcesses`、`launcherProcessCount`、有边界的 `launcherProcesses`、`processPreviewLimit`、`runtimeProcessListTruncated`、`launcherProcessListTruncated`、`duplicateRuntimeProcessRisk`、`sessionReloadRequired`、`warningCount`、`warnings` 和 `currentSessionToolListInspected=false`。Duplicate runtime process evidence 和未观测到 runtime evidence 默认作为 warnings 报告，不作为成功阻断。该脚本可以检查配置文件和系统进程，但不得声明当前运行中的 AI/agent 对话工具列表已经包含该 MCP server；客户端重启后必须从客户端界面验证活动工具命名空间。调用方提供 `--client-tool-list-json <path>` 时，脚本会检查调用方提供的工具列表证据，并通过 `client-surface-required-tools-observed`、`currentSessionToolListRequiredTools`、`currentSessionToolListMissingTools`、`currentSessionToolListNamespaceObserved` 和 `client_surface_required_tools_missing` 报告必需入口工具是否存在。

Windows 实时进程 evidence 必须使用 Go/Win32 `win32-native-process-snapshot` backend。它不得调用 PowerShell；无权访问的进程必须保留有边界的 PID、parent PID 与 executable-name evidence。

不支持复制另一台机器的 `claude_desktop_config.json`。每台目标机器都必须单独运行本地安装。

## 客户端配置

```json
{
  "command": "C:\\Path\\To\\Go\\bin\\go.exe",
  "args": ["-C", "C:\\Path\\To\\windows-control-mcp\\native\\go", "run", "./cmd/windows-control-mcp-native"],
  "env": {
    "WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"
  }
}
```

Codex 客户端使用 TOML：

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "C:\\Path\\To\\Go\\bin\\go.exe"
args = ["-C", "C:\\Path\\To\\windows-control-mcp\\native\\go", "run", "./cmd/windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "dev-auto"
```

## 配置项

- `WINDOWS_CONTROL_MCP_PROFILE=desktop-auto` 启用桌面语义自动化和窗口回退工具。
- `WINDOWS_CONTROL_MCP_PROFILE=input-auto` 额外启用指针和键盘回退工具。
- `WINDOWS_CONTROL_MCP_PROFILE=system-auto` 启用 exec、管理员请求、workflow 和 Maa pipeline 工具。
- `WINDOWS_CONTROL_MCP_PROFILE=dev-auto` 为本地开发启用全部隐藏工具。
- `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 和 `WINDOWS_CONTROL_MCP_PROFILE=full-auto` 保留为 `dev-auto` 的旧别名。
- 标准 Go stdio 客户端入口不得设置 host transport override。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR` 覆盖运行时产物目录。
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` 在 `WINDOWS_CONTROL_MCP_CDP_ENDPOINT` 可访问时启用可选 DOM/CDP Provider。
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1` 将紧凑本地审计查询作为显式 env-gated 能力启用。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1` 在没有 live Maa controller profile 时启用 mock Maa 验证。
- `evidenceLevel=summary` 是默认逐次 MCP 输出细节。使用 `evidenceLevel=debug` 获取完整排障输出。

## 验收标准

基线验收：

```powershell
go -C native\go run ./cmd/windows-control-dev task check:validation-matrix
go -C native\go run ./cmd/windows-control-dev task check:validation-self-test
go -C native\go run ./cmd/windows-control-dev task check:diff-whitespace
go -C native\go run ./cmd/windows-control-dev task check:workspace
go -C native\go run ./cmd/windows-control-dev task check:workspace-self-test
go -C native\go run ./cmd/windows-control-dev task check:script-references
go -C native\go run ./cmd/windows-control-dev task check:script-references-self-test
go -C native\go run ./cmd/windows-control-dev task check:smoke-contract
go -C native\go run ./cmd/windows-control-dev task check:smoke-contract-self-test
go -C native\go run ./cmd/windows-control-dev task check:workflow-recovery-contract
go -C native\go run ./cmd/windows-control-dev task check:workflow-recovery-contract-self-test
go -C native\go run ./cmd/windows-control-dev task check:provider-host-contract
go -C native\go run ./cmd/windows-control-dev task check:provider-host-contract-self-test
go -C native\go run ./cmd/windows-control-dev task check:readme-commands
go -C native\go run ./cmd/windows-control-dev task check:readme-commands-self-test
go -C native\go run ./cmd/windows-control-dev task check:client-config-self-test
go -C native\go run ./cmd/windows-control-dev task check:install-diagnostics-contract
go -C native\go run ./cmd/windows-control-dev task check:install-diagnostics-contract-self-test
go -C native\go run ./cmd/windows-control-dev task check:agent-readiness
go -C native\go run ./cmd/windows-control-dev task check:agent-readiness-self-test
go -C native\go run ./cmd/windows-control-dev task check:lightweight
go -C native\go run ./cmd/windows-control-dev task check:go-unit
go -C native\go run ./cmd/windows-control-dev task check:core-smoke
go -C native\go run ./cmd/windows-control-dev task check:host-provider
go -C native\go run ./cmd/windows-control-dev task check:all
go -C native\go run ./cmd/windows-control-dev task test
go -C native\go run ./cmd/windows-control-dev task smoke
go -C native\go run ./cmd/windows-control-dev task smoke:optional
go -C native\go run ./cmd/windows-control-dev task smoke:install-rollback
go -C native\go run ./cmd/windows-control-dev task check:client-config
go -C native\go run ./cmd/windows-control-dev task check:codex-config
go -C native\go run ./cmd/windows-control-dev task check:agent-session
go -C native\go run ./cmd/windows-control-dev task check:agent-session-self-test
go -C native\go run ./cmd/windows-control-dev task check:publication-self-test
```

`check:validation-matrix` 返回长期执行 tracks、summary counts、验证 phases、aggregate validation entrypoints、phase-reachable commands、package script 覆盖、package script classification、unclassified package scripts、phase script mapping、schema uniqueness diagnostics、resource-state read attempts 和矩阵 issues。它必须只引用已存在的 package scripts，必须验证 track ids 唯一、phase ids 唯一、phase scripts 唯一、且每个 phase 内 commands 唯一，必须验证每个 track acceptance command 都能通过某个 validation phase 到达，必须在报告 `readError` 前重试短暂的 resource self-state JSON 解析失败，必须在 medium/high `resource_state_missing` issues 中包含 `readAttempts`/`readError`，必须验证 phase entrypoint package scripts 会运行其声明的 matrix phase 和 resource allowance，必须验证 aggregate entrypoint package scripts 会运行其声明的 matrix mode 和 resource allowance，必须将 workspace filter 空匹配视为 phase 失败，并必须将轻量检查与 Provider 发布验证分开。`check:validation-self-test` 必须验证矩阵 describe 与 summary contract、schema duplicate detection、资源门禁、run-all 资源门禁、run-all phase/run mode conflict detection、BOM-tolerant self-state 解析、invalid self-state retry evidence、invalid medium self-state issue evidence、missing package-script detection、unreachable acceptance-command detection、phase-script mismatch detection、aggregate-script mismatch detection、expected validation script-file detection 和 no-projects 失败规范化。`check:diff-whitespace` 必须运行 `git diff --check`，使 whitespace errors 和 conflict markers 在 lightweight phase 中失败。`check:workspace` 必须验证 pinned pnpm package manager、root type=module、root Node engine、root lockfile boundary、workspace selector、root external Node dependencies 不存在、Go-native root build/test aliases、禁止 `build:ts`、禁止 TypeScript toolchain dependencies、禁止 root TypeScript config files、workspace package version consistency、archived metadata-only workspace package manifests，以及 package scripts、dependencies、source directory、test directory、dist output、package tsconfig contracts 均不存在；`check:workspace-self-test` 必须验证 package-manager、root type=module、Node engine、root external dependency、lockfile、selector、Go-native build command、archived package metadata、forbidden TypeScript toolchain/build/config/source surfaces、package-version 和 package boundary 失败路径。`check:script-references` 必须验证 package scripts 引用的本地 `scripts/*.mjs`、PowerShell script files、PowerShell-command local script files、filtered pnpm-exec local script files、pnpm -C/--dir cwd-selected local script files，以及被每个 `pnpm` 命令按 root、workspace 或 package scope 调用的 package scripts 存在，并忽略 generated dist outputs 和 test globs；`check:script-references-self-test` 必须验证 missing Node、filtered pnpm-exec Node、pnpm -C/--dir exec Node、PowerShell-command Node、chained Node、chained PowerShell、workspace package Node、PowerShell、package-script、root-scope package-script、pnpm -C package-script、outside-root 和 outside-pnpm-dir 失败路径。`check:smoke-contract` 必须验证 `native/go/internal/smoke/core.go` 保留 default 与 dev/full-auto MCP stdio client 覆盖、ToolResult output schema 检查、metadata 检查、structuredContent parity、unknown-tool validation、argument validation、hidden-tool gating、full-auto exec 覆盖和 agent lifecycle 覆盖；`check:smoke-contract-self-test` 必须验证 complete-contract、missing-source、missing-stdio-marker 和 missing-structuredContent-marker 失败路径。`check:workflow-recovery-contract` 必须验证 `workflow.run` 保留 `expectedPlanId`、`idempotencyKey`、`recoveryPatches` 和 `innerRecoveryWorkflowInputPatches` contract markers，覆盖 plan identity、replay、audit provenance 和 recovery-patch handoff。`check:provider-host-contract` 必须验证 `provider.health`、`windows-host`、DOM、Maa、`captureReliable` 和 `fallbackRequired` contract markers 保留在 runtime、unit 覆盖、MCP summary 覆盖以及 provider smoke entrypoints 中。`check:readme-commands` 必须验证本地化 README 的 `corepack pnpm` 命令集合保持同步、包含 validation-matrix aggregate entrypoints、phase entrypoints、track acceptance commands、matrix summary contract，以及 matrix resource policy、Go-native workspace boundary、workflow recovery coverage、provider coverage 和 publication metadata contracts 的 required prose markers，且只引用 package scripts 或允许的 pnpm builtin；`check:readme-commands-self-test` 必须验证 unknown-command、本地化 mismatch、missing-required-command、missing required prose marker、missing matrix aggregate-entrypoint、missing matrix phase-entrypoint、missing matrix acceptance-command、missing matrix describe tracks、missing matrix describe summary、matrix describe summary mismatch 和 missing/mismatched matrix resource policy 失败路径。`check:client-config-self-test` 必须验证 Go client-config checker 在 configured、legacy full-auto、invalid-entry、invalid-server-entry、Codex TOML 和 missing-config fixtures 上的 status 与 evidence shape。`check:lightweight` 串行运行 lightweight phase，并必须在启动更重门禁前完成 `check:validation-matrix`、`check:validation-self-test`、`check:diff-whitespace`、`check:workspace-self-test`、`check:workspace`、`check:script-references-self-test`、`check:script-references`、`check:smoke-contract-self-test`、`check:smoke-contract`、`check:workflow-recovery-contract-self-test`、`check:workflow-recovery-contract`、`check:provider-host-contract-self-test`、`check:provider-host-contract`、`check:readme-commands-self-test`、`check:readme-commands`、`check:client-config-self-test`、`check:publication-self-test`、`check:publication` 和 `check:client-config`。`check:all` 通过 `validation-matrix --run-all --allow-resource high` 串行运行全部验证 phase，且必须在 high host/provider phase 运行前具备 `risk=ok` 的资源预检证据。

验证 phase 命令必须以 `executionMode=direct-process` 运行。空命令必须失败，shell operators 必须返回 `shell_operator_not_supported`，且 runner 不得调用 `cmd.exe` 或 `sh -c`。

`check:smoke-contract` 还必须通过 MCP catalog unit coverage 验证 `internal_error` adapter failure coverage 和 `server.onerror` reporting。它必须通过 Go `windows-control-dev smoke-contract-check` CLI 运行；不得恢复已移除的 Node smoke-contract check scripts。

`check:workflow-recovery-contract` 必须验证 `workflow.run` 保留 `expectedPlanId`、`idempotencyKey`、`recoveryPatches` 和 `innerRecoveryWorkflowInputPatches` contract markers，覆盖 plan identity、replay、audit provenance 和 recovery-patch handoff。它必须通过 Go `windows-control-dev workflow-recovery-contract-check` CLI 运行；不得恢复已移除的 Node workflow-recovery check scripts。

`check:provider-host-contract` 必须验证 `provider.health`、`windows-host`、DOM、Maa、`captureReliable` 和 `fallbackRequired` contract markers 保留在 runtime、unit 覆盖、MCP summary 覆盖以及 provider smoke entrypoints 中。它必须通过 Go `windows-control-dev provider-host-contract-check` CLI 运行；不得恢复已移除的 Node provider-host check scripts。

`check:agent-readiness` 必须验证 agent integration readiness markers，覆盖 agent decision stdio simulation、`capabilities.list`、`provider.health`、`evidenceLevel`、`maxOutputTokens`、`recoverySummary`、dry-run plan gates、`expectedPlanId`、`idempotencyKey`、危险工具默认隐藏、risk annotations、summary evidence、真实 stdio-client smoke coverage、discovery recovery、provider diagnostics、accepted plan retries 和 `idempotencyKey` evidence。`check:agent-readiness-self-test` 必须验证 complete-contract、missing-file、missing response-control、missing discovery-hint、missing MCP output-budget、missing unit-recovery、missing smoke plan-marker 和 missing agent-decision smoke-marker 失败路径。它必须通过 Go `windows-control-dev agent-readiness-check` CLI 运行；不得恢复已移除的 Node agent-readiness check scripts。

`check:script-references` 必须验证 root、workspace、package、chained、PowerShell-command、filtered `pnpm exec` 和 `pnpm -C/--dir/--dir=` command surfaces 的本地 script-file references 与 package-script invocations。它必须通过 Go `windows-control-dev script-reference-check` CLI 运行；不得恢复已移除的 Node script-reference check scripts。

`check:validation-matrix --describe` 必须为每个 supporting/manual package script classification 暴露 reachable validation coverage 和 sufficient resource coverage。它还必须暴露 `expectedScriptFiles`、`packageCheckScriptFileReferences`，以及空的 `untrackedCheckScriptFileReferences`；未追踪的 check-script file references 必须以 `untracked_check_script_file` 失败。

`check:script-references` 对 cwd-selected pnpm 语法必须同时覆盖 `pnpm -C/--dir/--dir=`，并将这些命令的本地文件引用和 package scope 调用按选定目录解析。

`check:workspace` 还必须验证 Go-native workspace boundary，拒绝 `build:ts` aliases，拒绝 TypeScript toolchain dependencies，拒绝 root TypeScript config files，并确保 archived metadata-only package manifests 不含 package scripts、dependencies 和 source directory content，并拒绝 root external Node dependencies。它必须通过 Go `windows-control-dev workspace-check` CLI 运行；不得恢复已移除的 Node workspace-check scripts。

`check:validation-matrix --describe` 必须暴露可运行的资源策略：默认 low-resource allowance、串行执行、medium self-state requirement、600 秒 self-state max age、high `risk=ok` requirement，以及 danger-risk 对 non-low phases 的阻断。当 self-state evidence 早于策略限制时，medium 和 high phases 必须在运行命令前返回 `resource_state_stale`。`check:readme-commands` 必须在该 describe resource policy 缺失或不匹配时失败。

阶段入口为 `check:lightweight`、`check:go-unit`、`check:core-smoke` 和 `check:host-provider`；aggregate entrypoint 为 `check:all`。Medium 和 high resource phases 必须只在资源预检允许后运行。

`smoke:install-rollback` 必须验证 Go 安装器、回滚、Go client-config checker、已配置状态诊断、`clientTarget` metadata、`sessionReloadRequired` 诊断、`codex-toml` 目标诊断、runtime process 诊断、`sessionReadinessStatus` 诊断、`processPreviewLimit` 诊断、`runtimeProcessListTruncated` 诊断、`launcherProcessListTruncated` 诊断、`warningCount` 诊断、duplicate runtime process 诊断、`currentSessionToolListInspected=false` 边界证据、`--client-tool-list-json` client-surface 诊断、`client-surface-required-tools-observed`、`currentSessionToolListRequiredTools`、`currentSessionToolListMissingTools`、`currentSessionToolListNamespaceObserved`、go-command-unresolved 诊断、restore-go-entrypoint 诊断、缺配置诊断、missing-entry 诊断、parse-error 诊断、旧路径诊断、无效 profile 诊断、expected profile mismatch 诊断、server-missing 诊断、server-entry-invalid 诊断和 strict-mode non-zero 失败行为。`check:install-diagnostics-contract` 必须在 lightweight validation 中保留这些诊断 marker。它必须通过 Go `windows-control-dev install-diagnostics-contract-check` CLI 运行；不得恢复已移除的 Node install-diagnostics check scripts。

`check:lightweight` 必须在 README command guard 前运行 `check:workflow-recovery-contract-self-test` 和 `check:workflow-recovery-contract`，并必须在发布边界检查前运行 `check:install-diagnostics-contract-self-test` 和 `check:install-diagnostics-contract`。

`check:provider-host-contract` 必须在 high-resource Provider smoke 运行前保留 provider.health、windows-host status evidence、DOM/CDP Provider 覆盖、Maa Provider 覆盖、captureReliable/fallbackRequired 可靠性字段、最小化窗口策略和 provider smoke entrypoints 的低资源静态覆盖。

Provider 专项验收：

```powershell
go -C native\go run ./cmd/windows-control-dev task smoke:native-go
go -C native\go run ./cmd/windows-control-dev task smoke:desktop-diagnostics
go -C native\go run ./cmd/windows-control-dev task smoke:uia-action
go -C native\go run ./cmd/windows-control-dev task smoke:minimized-window
go -C native\go run ./cmd/windows-control-dev task smoke:dom-provider
go -C native\go run ./cmd/windows-control-dev task smoke:maa-provider
go -C native\go run ./cmd/windows-control-dev task smoke:maa-native-health
go -C native\go run ./cmd/windows-control-dev task smoke:maa-native-win32
```

发布验收：

```powershell
go -C native\go run ./cmd/windows-control-dev task check:publication
go -C native\go run ./cmd/windows-control-dev task check:publication-self-test
```

`check:publication` 返回机器可读的 `trackedDocs`、`trackedInternalPaths`、`ignoredPaths`、`packageManifestBoundary` 和 `issues`。它必须只返回本地化 README 文件作为被跟踪的 Markdown 文档，并必须将 `.env`、`.env.local`、`.codex/config.toml`、`.codex/agents/project-architect.toml`、`AGENTS.md`、`WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md`、`docs/evidence/client-config-backups/claude_desktop_config.example.json` 和 `docs/evidence/RECOVERY_EVIDENCE.md` 标记为已忽略且未被跟踪。Workspace root package 必须保持 `private=true`，声明已验证的 Node engine range，并声明 git repository metadata source。每个发现到的 `packages/*` archived private package manifest 都必须显式声明 `private=true`，且不得声明 package `scripts`、`dependencies`、`devDependencies`、`optionalDependencies`、`peerDependencies`、`files`、public entrypoints 或 publish metadata，包括 `main`、`types`、`exports`、`bin` 或 `publishConfig`。`check:publication` 必须通过 Go `windows-control-dev publication-check` CLI 运行；不得恢复已移除的 Node publication-check scripts。`check:publication-self-test` 必须在临时 git 仓库中验证 README-only allowlist 成功路径、意外 tracked docs 失败路径、内部路径未忽略失败路径、Codex 本地上下文未忽略失败路径、内部路径被跟踪失败路径、root package privacy 和 metadata 失败路径、package private flag 失败路径、archived package forbidden metadata failure、archived private package manifests public-entrypoint failure、archived private package manifests privacy failure 和 dynamically discovered package 失败路径。

## 贡献边界

- 贡献必须保留隐藏工具和侵入式工具的能力门控。
- runtime、host、Provider 或 installer 行为变更必须包含聚焦的验证命令。
- 贡献不得提交本地客户端配置备份、验收证据转储、机器特定路径、密钥或生成的运行时产物。
- 用户可见行为变更必须同步更新所有本地化 README。
