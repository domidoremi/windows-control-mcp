# Windows Control MCP

[English](./README.md) · **简体中文** · [日本語](./README.ja.md)

Windows Control MCP 是运行在你电脑上的工具。把它接到支持 MCP 的 AI 助手，就能请助手给指定窗口截图、读取文字、点击支持的按钮，再检查结果。

例如，你在浏览器里查资料，编辑器被挡住了。可以请助手“看看编辑器里有没有显示‘已保存’”。助手可以直接读取编辑器窗口，无需先切过去。

窗口最小化时，截图默认只报告状态。你可以明确要求恢复窗口。部分应用在后台会暂停绘制或忽略操作。

## 快速接入

需要 Windows 10 或 11、支持 Rust 2024 的 Cargo 与 MSVC 构建工具，以及支持 stdio 的 MCP 客户端。以下命令构建本文对应的开发分支。

```powershell
git clone --branch codex/background-control-095 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
```

选用一种配置，把 `command` 换成最后一行输出的绝对路径，然后重启客户端。JSON 中的反斜杠需要写两次。无需启动 HTTP 服务。

**Codex** · `config.toml`

```toml
[mcp_servers.windows-control-mcp]
command = 'C:\src\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
```

**Claude Desktop 等客户端** · `mcpServers`

```json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "C:\\src\\windows-control-mcp\\native\\rust\\target\\debug\\windows-control-mcp-native.exe",
      "args": []
    }
  }
}
```

`windows-control-dev install-client` 仅写入 JSON。Codex 的 TOML 需手动配置，可用 `windows-control-dev client-config-check --client codex` 只读检查。

## 第一次调用

可以直接告诉助手“列出打开的窗口。等我选好后，只给那个窗口截图。遇到最小化窗口就告诉我，保持原样。”

1. 用 `health` 检查版本和配置，用 `capabilities.list` 查看可用工具。需要读取 `data` 时传 `evidenceLevel="standard"`。`summary` 省略 `data`。
2. 调用 `window.list`，传入 `{"evidenceLevel":"standard"}`。确认目标后，复制该窗口的 `windowHandleHash`。窗口重建后须重新选择。
3. 将下方 `WINDOW_HASH` 替换成该值，把参数传给 `screenshot.capture`。此调用不请求唤醒或键鼠输入。

```json
{
  "windowHandleHash": "WINDOW_HASH",
  "minimizedStrategy": "report_only",
  "captureCursor": false,
  "includePixels": false,
  "evidenceLevel": "standard"
}
```

先检查 `structuredContent.ok`、`error` 和 `evidence`。`includePixels=false` 仍可生成本地 PNG。设为 `true` 后，可从 `data.pngBase64` 读取图片。转换为 Base64 前，PNG 文件最大为 16 MiB。请在可信桌面使用。窗口标题、截图和识别文本可能含有隐私数据。

<details>
<summary>截图失败或只得到占位图</summary>

`captureOutputCompleted=true` 表示 PNG 已保存。返回内联图片前，服务会核对文件大小，并比较写入和读回时的 SHA-256 摘要。核对失败时返回 `captureOutputDelivered=false`，不附图片。

原生和 DOM 截图指定 `includePixels=true` 时，`foregroundPreserved` 和 `cursorPreserved` 比较截图开始前和内联处理结束后的会话采样，读回失败也会采样。提供方的观测结果不同时，`providerObservation` 保留原始记录。仅当两个区间的前台与光标均保持不变且捕获路径安全时，才返回 `backgroundSafe=true`。窗口状态的末次采样仍在截图结束时完成。

PNG 保存后无法读取文件元数据时，返回 `captureStage=output_metadata`、`captureOutputCompleted=true` 和 `captureOutputDelivered=false`。回执保留可用的 WGC 驱动、生命周期、边框、光标设置和清理信息。PrintWindow 回执保留源尺寸、重采样状态和已有的 `wgcError`。

WGC 拒绝非正尺寸的捕获项或帧时，`wgcError` 包含带符号的宽和高（例如 `0x0`）。降低窗口层级后首次读回仍为最小化时，`wakeError` 记录该状态，保留已有的具体错误。

- `inline_png_size_mismatch` 表示文件为空，或无法确认大小一致。请对照 `bytes` 和 `pngBytesRead`。
- `inline_png_content_mismatch` 表示大小相同，内容无法确认一致。这项检查只核对文件，不能证明应用已刷新画面或完成操作。

被其他窗口遮挡的目标仍可通过 Win32 可见性检查。定位目标后，若采集像素前的复查失败，返回 `window_not_visible`，跳过 WGC 和 PrintWindow。

切换到 PrintWindow 前，工具会复查原窗口的线程和进程。`visualTargetIdentityPhase=before_fallback` 表示这一步无法确认目标。工具会保留 WGC 的结果，跳过 PrintWindow。操作前遇到这种情况会停止派发。操作后遇到时，已记录的派发结果保留，画面变化未知。

`worker_before_capture` 表示 PrintWindow 工作进程已启动，在绘制前失去了目标。此时 `printWindowFallbackAttempted=true`，没有取得新图像。隔离桌面的 `lastOperation` 也会记录失效阶段。

PrintWindow 的进度或最终回执身份校验失败时，`printWindowWorker.replyIdentityMismatch` 记录首个不匹配的字段，工具不交付图像。若字段为 `version`，请确认截图工作进程与调用方版本一致。运行本地测试前先重新构建调试程序。

PrintWindow 读回帧后，如果 DPI 上下文恢复失败、目标身份复查失败或无法确认工作进程的桌面清理完成，工具不会交付像素。错误回执保留已知的 `printWindowSourceDimensions` 和 `printWindowResampled`。此时 `captureFrameReadbackCompleted=true` 与 `captureOutputDelivered=false` 可同时出现。

隔离捕获指定 `includePixels=true` 时，PNG 编码失败返回 `budget_exceeded`，省略 `pngBase64`。工作进程结果、外层回执和 `lastOperation` 均保留 `captureFrameReadbackCompleted=true`、`captureOutputDelivered=false` 和 `visualChangeObserved=null`。仅清除此目标的基线。下一次成功捕获为该目标重建基线。

`worker_after_readback` 表示工作进程已读完像素，复查时无法确认还是原窗口。它会丢弃图片，只返回错误。此时 `captureFrameReadbackCompleted=true`，`captureOutputDelivered=false`。

窗口截图返回 `pngPlaceholder=true` 时，文件里只有 1×1 透明占位图，视觉验证应跳过该图。`pngDimensions` 表示文件的实际尺寸，可能与窗口边界不同。占位图写入失败时，`pngPlaceholderReason` 保留未取得画面的原因。

保存窗口截图时，工具会核对窗口句柄、线程和进程。目标失效会返回 `target_not_found`。查看 `visualTargetIdentityPhase`。`before_output` 表示写入前已停止，原文件不变。`after_capture` 表示最后复查失败。若 `captureOutputCompleted=true`，本地已有文件。工具不会返回内联图片，请跳过这次截图。

</details>

## 按应用和窗口状态选择路径

| 场景 | 操作与边界 |
| --- | --- |
| 窗口被遮挡 | `screenshot.capture` 优先通过 WGC 与 D3D11 采集目标窗口。兼容回退 `PrintWindow` 在独立进程运行，依赖应用绘制。不会用屏幕区域或当前前台窗口代替目标。 |
| 窗口已最小化 | `report_only` 保持原状态。显式 `background_wake` 尝试不激活地恢复窗口并置于 Z 序底部。检查唤醒结果和新帧内容，不能假定仍处于最小化或画面已刷新。 |
| 原生控件 | `target.resolve` 定位控件，`action.interact` 用 `auto` 或 `semantic` 调用可用的 UIA 模式。写入后读回控件值。 |
| 语义路径不可用 | `semantic_route_unavailable` 表示未选到语义路径，`semantic_action_unsupported` 表示 UIA 不支持所选操作。两者均返回 `fallbackAttempted=false`，不会自动发送窗口消息或系统输入。 |
| 浏览器 | 配置本机回环 CDP 端点后使用 DOM 目标。确认页面身份和操作后的页面状态。 |
| 自绘应用或游戏 | 用 WinRT OCR 或 PNG 模板定位。仅对已验证的应用和动作显式选 `executionMode="background"` 发送兼容窗口消息。无法可靠执行时停止，评估应用接口或隔离桌面。 |

对 UIA 目标调用 `action.interact` 的 `click` 时，只有省略 `button` 或指定 `left` 才会调用控件的默认操作。`auto` 和 `semantic` 模式下指定 `right` 或 `middle` 会返回 `semantic_action_unsupported`，不派发，也不自动回退。

Win32 后台消息和 CDP 的 `rightClick` 默认使用 `right`，其他需要按键的鼠标操作默认使用 `left`。显式指定的 `button` 优先。提供程序派发失败时，回执也会保留计划使用的 `button`。是否已发送由 `dispatched` 单独记录。

`action.interact` 提供 `targetId` 时，去除首尾空白后必须能解析到目标。空字符串或纯空白值在 `$.targetId` 返回 `validation_failed`，即使提供了 `windowHandleHash` 或坐标也不唤醒、不截图、不派发。仅指定窗口时省略 `targetId`。

Win32 后台指针操作使用 UIA、OCR 或模板目标的中心点时，坐标单位为屏幕物理像素。省略 `coordSpace` 或指定 `coordSpace="screen"` 即可使用该中心点。指定 `coordSpace="client"` 时须提供相对于顶层窗口客户区的 `x` 和 `y`。两者都省略时，`$.coordSpace` 返回 `validation_failed`，不唤醒、不截图、不派发。

`action.interact` 的 Win32 后台滚轮在成功和失败回执中均保留已解析的 `deltaX` 和 `deltaY`，包括默认值 `(0, -120)`。目标查找失败、最小化策略拒绝和视觉预检失败也保留计划增量。计划值不代表滚轮消息已入队，发送尝试和确认次数分别见 `dispatchPrimitiveAttempts` 与 `dispatchPrimitiveAcknowledgements`。

`action.interact` 通过 UIA 滚动时只接受一个非零轴。`deltaX` 或 `deltaY` 的正负决定方向，`amount` 表示计划执行 3 个小步。提供程序失败时保留原始增量、`direction`、`amount` 和 `timeoutMs`。已确认的调用次数见 `dispatchPrimitiveAcknowledgements`。仅凭百分比变化无法确认全部步骤完成或精确滚动距离。

CDP 滚动参数解析成功后，失败回执也保留计划的 `deltaX` 和 `deltaY`。`deltaY` 为正表示向上，仅发送给 CDP 的值会反转符号。若应答丢失，`dispatched=null` 表示无法确认派发结果。重试前先读回页面位置。CDP 输入调用仅在收到 id 匹配、无错误且 `result` 为对象的应答后确认，空对象有效。缺失、null 或非对象结果均无法确认派发或清理；尚待释放的按钮会保留在 `pendingReleaseCount`。

可选的旧接口 `action.scroll` 在 UIA 提供程序失败时也保留请求的 `direction`、`amount` 和 `timeoutMs`。计划步数与已确认次数 `dispatchPrimitiveAcknowledgements` 分开记录。

`SendInput` 会影响当前会话。系统输入需要明确授权的 `intrusive` 路径。遇到 `intrusiveFallbackRequired` 时先检查失败原因，不自动升级权限或重放操作。

## 判断操作结果

例如，请助手点击“保存”。`dispatched=true` 表示点击已发出。`visualChangeObserved=true` 表示画面变了。要确认保存成功，还要读回编辑器的保存状态。

<details>
<summary>查看操作、截图和会话的详细字段</summary>

| 证据 | 可以得出的结论 |
| --- | --- |
| `route`、`captureRoute`、`captureReliable`、`degradedReason` | 实际执行和截图路径、帧可靠性及降级原因。失败时也应检查这些字段。 |
| `evidence.provider` | 浏览器截图和操作由 `dom` 处理。即使请求失败，也会保留这个值。截图回执顶层的 `provider=capture-router` 表示负责选择路径的工具。 |
| `allBlackFrame` | 占位图没有可检测的窗口帧，返回 `allBlackFrame=null`。全黑检测只检查 RGB。`print-window` 返回全黑帧时保留来源，并标记 `captureReliable=false`。非黑帧仍需核对窗口身份和内容是否刷新。 |
| `dispatched=true` | 提供方已派发操作。应用处理结果仍需检查。 |
| `targetIdentityMatched=false` | 无法确认接收消息的窗口或控件身份，返回 `backgroundSafe=false`。主窗口的最小化状态单独记录。 |
| `pendingReleaseCount` | 后台窗口消息或 CDP 操作中，尚未确认发送成功的按键或鼠标松开次数。大于零时返回 `backgroundSafe=false`。重试前先检查应用状态。 |
| `dispatchStage=before_dispatch` | 最小化策略阻止后台消息或唤醒检查失败时，派发尝试次数为零，`captureAttempted=false`。窗口可能已恢复，需查看 `minimizedWakeApplied`。 |
| `verification.reason` | 后台消息已取得基线帧，派发结果为 `null` 时，跳过比较并返回 `action_dispatch_partial_or_unconfirmed`。部分消息可能已入队，重试前先检查目标。 |
| `interactionPlan` | 隔离交互请求解析成功后，回执和 `lastOperation` 记录 `operation` 与 `timeoutMs`。滚动还记录 `direction` 和计划步数 `units`。计划不包含文本或选择器。已确认次数 `dispatchPrimitiveAcknowledgements` 和独立读回结果分别核对。 |
| `dispatchStage`、`lastDispatchPrimitive` | 隔离 UIA 回执和 `lastOperation` 保留工作进程报告的派发阶段与最后尝试的方法。`partial_or_unconfirmed` 可能已有部分操作生效，重试前应核对目标状态。 |
| `route`、`workerNativeRoute` | 隔离回执和 `lastOperation` 分别记录请求走的路径和工作进程实际报告的路径。截图、查找或操作请求入队后未收到有效回执时，工作进程路径、派发和画面变化均为 `null`，`backgroundSafe=false`。先检查目标状态，避免重复操作。 |
| `workerRequestSubmitted` | 隔离截图、查找和操作分两步排队。管理器先接收请求，再转给工作进程。`false` 表示未转交，`true` 表示已进入工作进程的发送队列。管理器未回复时返回 `null`。入队不保证操作生效。 |
| `workerReady` | `startWorker` 分别记录创建进程和加入作业对象的结果。即使两步都成功，初始化仍可能失败。此时保留已确认的次数，返回 `workerReady=false`。检查 `workerCleanup` 了解清理结果。 |
| `cleanupAttempted`、`workerProcessHandleRetained` | 隔离会话成功关闭后，顶层 `workerProcessHandleRetained=false` 表示会话已释放工作进程对象。系统句柄是否关闭没有独立验证。查询已归档的会话或再次关闭时返回 `cleanupAttempted=false`，`workerCleanup` 保留上次清理时的观测。即使之前的终止调用未获确认，归档查询和重复关闭的本次派发尝试次数仍为零，`dispatched=false`，`partialDispatchPossible=false`。 |
| `workerCleanup` | `workerExitObserved` 记录是否观察到进程退出。`workerRequestThreadReleased` 和 `workerStderrThreadReleased` 分别记录会话是否已释放请求线程和标准错误线程的句柄。两者均为真时才返回 `workerIoReleased=true`。在取得相应线程的结束结果前，`workerRequestThreadPanicked` 和 `workerStderrThreadPanicked` 为 `null`。即使两个句柄都已释放，首次发现线程异常的清理仍会失败。再次关闭时，`cleanupErrors` 保留原始失败。 |
| `workerExitObservedBeforeJobCleanup` | 显式关闭时，控制端先断开已就绪工作进程的请求通道，在清理 Job 前最多等待 250 毫秒观察退出。采样失败时该值为 `null`，`workerPreCleanupWaitFailure` 记录原因。进程清理后再检查线程释放情况。 |
| `activeJobProcesses` | `activeJobProcessesBeforeClose` 记录检查工作进程后的首次 Job 活跃数。未启动应用且观察到已就绪工作进程退出时，控制端用剩余等待时间复查非零计数。`activeJobProcessesBeforeTermination` 记录决定是否终止 Job 时的活跃数，大于零才请求终止。 |
| `workerCleanup` | `workerTerminationPreviouslyAcknowledged` 记录此前直接终止工作进程的调用是否已获应答。已获应答时跳过重复调用，仍检查实际退出。`workerTerminationAttempted` 和 `workerTerminationAcknowledged` 只记录本次关闭。直接终止与进程、Job 终止一起计入 `dispatchPrimitiveAttempts` 和 `dispatchPrimitiveAcknowledgements`。收到应答不能证明已退出。 |
| `owned-fixture-desktop-close` | 测试控制端单独记录自身的桌面句柄关闭结果。失败时最多执行一次 `cleanup_retry` 并保留首次错误。`desktopObjectDestroyed` 保持 `null`。 |
| `owned-capture-close` | `--capture-close-fixture` 测试只请求自有原生窗口的一帧基线。仅在捕获可靠且解码后的 PNG 包含红色标记时，`expectedMarkerVerified` 才为真。基线的 `visualChangeObserved` 保持 `null`。`owned-session-close` 单独记录清理结果。 |
| `wgcCleanup` | WGC 在使用 D3D 设备池前检查目标尺寸和帧预算。这一步拒绝采集时，`primitiveAttempts` 为零，`apiAcknowledged` 为 `null`。隔离工作进程读到请求流结束后释放缓存的 D3D 引用。进程退出另查 `workerExitObserved`。 |
| `firstFailedCapture` | 视觉等待测试在字段可用时保留 `wakeTargetIdentityPhase`、`zOrderLowered`、`wakeZOrderAboveShell`、`wakeZOrderBoundary`、`wakeSettledZOrder`、`wakeSettledMinimized` 和 `sessionObservationReason`。窗口已恢复或层级检查通过，均不能单独证明已捕获画面或光标未变。 |
| `workerInitializationVerified` | 首次启动时，`workerRequestCompleted=true` 表示收到了匹配的回复。初始化检查通过时本字段为 `true`，被拒绝或检查失败时为 `false`，缺少有效回复时为 `null`。`workerInitializationMismatch` 标出不匹配的字段。 |
| `uiaFailureStage`、`uiaSearchTiming` | 隔离回执和 `lastOperation` 保留查询失败阶段和耗时。`workerForegroundPreserved` 和 `workerCursorPreserved` 单独记录工作进程的前台与光标观测。查询后窗口身份校验失败时，回执移除目标。 |
| `visualChangeObserved` | `true` 表示观察到画面变化，`false` 表示未检测到变化，`null` 表示无法比较。动画也会造成变化。 |
| `observe.waitFor` | 把窗口标识填在 `windowHandleHash` 或 `query.windowHandleHash`。工具会去掉首尾空白。标识为空或两处不一致时，请求会在查询会话、截图或唤醒窗口前停止。 |
| `frame_changed` | `frame_changed` 在每次采集前后与基线目标核对顶层窗口句柄、线程和进程。无法读取或不匹配时，等待以 `target_not_found` 结束，`visualTargetIdentityPhase` 标明失效阶段，`visualChangeObservedDuringWait` 保留此前有效比较的结果。 |
| `older_wgc_composition` | `frame_changed`、指定窗口的文字和模板等待会记住本次等待中最新的有效 WGC 合成时间。旧帧不会送去识别，也不能证明目标出现或消失。更早的画面会被跳过，次数记在 `olderCompositionCount`。缺少时间或切换截图方式不会清空记录。在 `frame_changed` 中，若 WGC 帧与基线路由不同且合成时间早于已记录的最新时间，`routeMismatchCount` 和 `olderCompositionCount` 同时递增，跳过像素比较，原因记为 `capture_route_changed`。像素和尺寸始终与第一帧比较。操作后若收到比操作前更早的画面，保留派发结果，返回 `visualChangeObserved=null` 和 `verified=false`。 |
| `lastCompletedVisualObservation` | 文字或模板检查跳过旧帧或失败时，这里会显示上一次完整检查的摘要。没有完整记录时省略。摘要不含目标 ID、坐标或正文，不能用来判定等待成功。摘要保留该次检查已有的 `printWindowSourceDimensions`、`printWindowResampled` 和 `wgcCleanup`。 |
| `visualChangeObservedDuringWait` | `frame_changed` 等待期间，任一次有效比较发现变化即为 `true`，即使画面随后恢复或等待超时。有效比较均未发现变化时为 `false`，没有有效比较时为 `null`。是否按时满足条件见 `conditionVerified`。 |
| `evidence.diff` | `frame_changed` 比较同路径、同尺寸的帧。任一 RGB 通道差值达到 `channelThreshold` 就计为一个变化像素。`changedRatio` 大于零即记录变化，达到 `minChangeRatio` 才满足比例条件。尺寸变化也满足条件，此时 `resized=true`、`diff=null`。 |
| `visualTargetIdentityPhase=after_wake` | `action.interact` 在后台唤醒与消息派发之间复查顶层窗口句柄、线程和进程，即使未开启视觉验证也会检查。此时目标失效会保留唤醒记录，返回 `target_not_found`，最终窗口状态未知，跳过截图和派发。身份匹配时，若复查发现窗口再次最小化（`true`）或状态未知（`null`），`windowMinimizedAtWakeRecheck` 与最终状态分别记录，返回 `minimized_wake_failed`，跳过截图和派发。 |
| `visualTargetIdentityMatched`、`visualTargetIdentityPhase` | 开启 `verifyVisualChange` 时，基线截图前后核对顶层窗口句柄、线程和进程。两次截图都直接使用已核对的句柄。截图期间目标失效时，保留像素读回进度，丢弃的帧标记为 `captureOutputDelivered=false` 和 `captureReliable=false`。目标不匹配或无法读取时停止派发，`evidence` 保留已有截图诊断。后续截图前后也会复查。若目标失效，系统保留已记录的派发结果，`verification` 记录原因，`visualChangeObserved=null`。采样无法排除同线程句柄复用或检查后的变化。 |
| `target_minimized_during_baseline`、`windowMinimizedAtBaselineRecheck` | 开启 `verifyVisualChange` 后，若基线返回 `minimized_no_frame`、截图结束时目标已最小化，或复查时绑定窗口已最小化，工具将阻止派发 Win32 后台消息，保留 `verification` 中的基线记录，不再唤醒窗口。复查后窗口仍可能变化。 |
| `message_coordinate_out_of_range` | 后台滚动使用屏幕坐标时，非零滚动请求的 x 和 y 都须在 −32768 到 32767 之间。预检发现越界时，不唤醒、不截图、不发送消息。`visualChangeObserved=null`，`verified=false`。 |
| `message_wheel_delta_out_of_range` | Win32 后台滚轮消息要求 `deltaX` 和 `deltaY` 都在 −32768 到 32767 之间，屏幕和客户区坐标均适用。任一轴越界时返回 `validation_failed`，保留两个增量，不唤醒、不截图，两个轴均不派发。UIA 和 CDP 沿用各自的滚动规则。 |
| `windowHandleHash` | `target.resolve`、`automation.step` 的 `resolve`、`screenshot.capture` 和 `action.interact` 在比较窗口标识时忽略 ASCII 大小写和首尾空白。冲突时不唤醒、不截图、不派发。解析 DOM 目标时，外层和 `query` 内都不能传窗口标识。用 `query.pageId`、`query.pageUrl` 或 `query.pageTitle` 选择页面。 |
| `enumerationComplete`、`searchComplete` | `observe.waitFor` 等待窗口出现或消失时，即使已列出全部窗口，也可能读不到查询所需的字段。如果其他条件无法排除该候选，且未找到明确匹配，返回 `provider_unavailable`、`searchComplete=false` 和 `conditionVerified=false`。`degradedReason` 用 `window_title_unavailable`、`window_class_name_unavailable` 或 `window_process_name_unavailable` 标明首个不可读字段。 |
| `titleReadComplete`、`titleFilterComplete` | `window.list` 在标题缓冲区读满时重读一次。读取失败或标题超过 65,535 个 UTF-16 代码单元时标记 `titleReadComplete=false`。筛除无标题窗口时，跳过不可读标题会标记 `titleFilterComplete=false` 和 `observationCompleted=false`。增量观察不能据此判定窗口已关闭。 |
| `verification.observationCompleted` | `true` 表示已比较操作前后的画面。比较失败或跳过时返回 `false`。消息是否发出看 `dispatched`。 |
| `verification.changeRatioMet` | `action.interact` 的后台消息路径启用 `verifyVisualChange` 后，任一 RGB 通道差值达到 16 就计入变化。变化比例达到 `verifyMinChangeRatio` 返回 `true`，低于门槛返回 `false`。尺寸变化或帧不可比时无比例可用。达标不能验证操作结果。 |
| `verified`、`valueVerified`、`conditionVerified` | 按工具判断验证范围。例如控件值读回一致仅确认当时的值，保存成功还需单独检查。 |
| `valueChangeObserved`、`expectedValueObserved` | 可选的 `action.setValue` 在网页填写前和同步事件处理后检查同一个文本框。原值已正确时，两项分别为 `false` 和 `true`。只检查仍在当前页面、`autocomplete` 为空、`on` 或 `off` 的普通文本框和多行文本框。无法核对时两项为 `null`，`valueVerified=false`。回执不含读回的文本。 |
| `selectionChangeObserved`、`selectionVerified` | 第一项表示目标选项的选中状态是否变化。第二项表示读回时是否确认选中了它。原来就已选中时，两项可以分别为 `false` 和 `true`。UIA 用 `SelectionItemPattern.Select` 确认选中结果。`InvokePattern` 只记录变化。 |
| 网页上的 `action.select` | 指定已启用的 HTML 单选列表 `select`，传入选项的完整 `value`。选项不存在、值重复或选项已禁用时，保留原选择。页面替换了选项时，`itemSelectedAfter` 为 `null`，`selectionVerified` 为 `false`。 |
| `expansionChangeObserved`、`expansionVerified` | UIA 调用 `ExpandCollapsePattern` 时，叶节点或未知状态不派发。只有收到应答并读回预期的展开或折叠状态才通过验证。仅部分展开时记录变化。 |
| `windowState` | Win32 截图在采集前读到的状态，取值为 `minimized`、`visible` 或 `hidden`。摘要和后续失败结果均保留该值。未采样时省略。最终最小化状态见 `windowMinimizedAfter`。 |
| `minimizedWakeAttempted`、`minimizedWakeApplied`、`windowStateChanged` | 分别记录尝试唤醒、实际唤醒及前后最小化状态差异。 |
| `wakeObservationScope` | 等待画面、文字或图片时，系统会记住之前的唤醒尝试。最近一次只做了检查，记为 `latest_wake_preflight`。尝试过恢复窗口，记为 `latest_recorded_wake_attempt`。后续普通截图保留这个标记。 |
| 视觉等待中的 `background_wake` | 等待画面、文字或图片时，恢复窗口前会核对截图目标的线程和进程。任一项变化或无法读取，就跳过恢复和置底。 |
| `windowStateChangeObserved` | 等待期间确认窗口已还原，或中途确认最小化且本次采样至少一端未最小化时，记为 `true`，即使 `minimizedWakeApplied` 为 `false`。`windowStateChanged` 只比较首尾状态，两端相同时为 `false`，缺少任一端时为 `null`。 唤醒前复查确认同一目标已恢复，且该次捕获至少一端为最小化时，`windowStateChangeObserved` 为 `true`。该次采样记录 `minimizedWakeAttempted=false` 和 `minimizedWakeApplied=false`，恢复原因未知。 |
| `postWakeWindowIdentityVerified` | 在自有非输入桌面上，工作进程会在恢复前核对原目标的线程和进程。恢复和截图前都会先检查桌面，再确认会话未过期。截图回执和 `lastOperation` 记录唤醒后、截图前的目标复查。`null` 表示没有复查结果。缺少前台或光标采样时无法确认后台安全。 |
| `wakeZOrderBoundary`、`wakeSettledZOrder` | 前者记录置底后的首次位置。恢复成功后，共享桌面和自有桌面都会等待 50 毫秒，再检查一次。后者记录复查的 `atBottom`、`aboveShell` 和 `boundary`。两次都要确认窗口在最底层，或紧挨最底层的 Shell 窗口上方。窗口再次最小化或位置无法确认时，停止截图和派发。自有桌面的会话到期也会停止截图。 |
| `wakeSettledMinimized` | 记录 50 毫秒复查时窗口是否最小化，与最终采样分开。复查时无法确认目标身份则返回 `null`。只有执行了复查，回执才会包含此字段。 |
| `wakeForegroundPreserved`、`wakeCursorPreserved` | 共享桌面上，恢复后将前台窗口和物理光标位置与唤醒前比较。首次检查通过后，等待 50 毫秒再与唤醒前比较。任一次出现 `false` 或 `null` 都会阻止后续截图或消息派发。采样无法判定变化原因，也无法排除采样间的短暂变化。 |
| `wakeTargetIdentityMatched`、`wakeTargetIdentityPhase` | 读到窗口最小化后，服务会在恢复前再次核对窗口归属。此时检查失败会返回 `before_wake` 和 `minimizedWakeAttempted=false`，跳过恢复和置底。唤醒时复查窗口所属线程和进程，记录最后检查阶段。`false` 表示不匹配，`null` 表示无法读取，两者都阻止后续截图和消息派发。恢复回读时丢失目标会让 `minimizedWakeApplied` 为 `null`。若在 `after_settle` 阶段才丢失，保留已确认的恢复记录，最终窗口状态为未知。检查无法识别同一线程内的句柄复用或检查之后的变化。 |
| `captureCursorRequested`、`wgcCursorSettingAcknowledged` | `captureCursor` 仅作用于 WGC。OCR、模板匹配和画面等待会请求排除光标。设置调用成功为 `true`，失败为 `false` 并保留 `wgcCursorSettingError`，未调用为 `null`。另查最终截图路径和图中光标。 |
| `wgcFrameTiming.withinCaptureInterval` | WGC 拿到帧后，`true` 表示 Windows 在这次采集期间合成了画面。`false` 表示合成时间在区间外，`null` 表示时间无法判断。查看 `reason` 了解原因。即使 `captureReliable=true`，也不能据此确认应用已重绘（`applicationRedrawVerified=false`）。回退到 PrintWindow 时，这个时间只属于之前的 WGC 帧。 |
| `wgcCursorSettingFailureCount`、`lastWgcCursorSettingError` | `observe.waitFor` 在画面变化等待和指定窗口的 OCR、模板等待中累计设置失败次数，保留最近一次错误。未调用不计入失败，后续成功不清零。 |
| `wgcErrorCount`、`lastWgcError` | `observe.waitFor` 在 `frame_changed` 和指定窗口的 OCR、模板等待中累计 `wgcError` 为字符串的样本数，包括成功回落到 PrintWindow 的样本。后续成功仍保留累计值和最近一次错误。当前帧单独报告实际捕获路径和可靠性。 |
| `foregroundPreserved`、`cursorPreserved` | `observe.waitFor` 顶层字段比较调用前后的前台和光标。若返回 `foregroundChanged` 和 `pointerMoved`，它们使用相同端点，缺少任一端的对应采样时返回 `null`。端点相同无法排除中途变化。 |

单次截图返回 `dispatched=false`、`visualChangeObserved=null` 和 `verified=false`。是否尝试截图、是否唤醒窗口分别查 `captureAttempted` 和 `minimizedWakeApplied`。

</details>

### 等待预期状态

UIA 等待、画面变化等待和指定窗口的 OCR、模板等待还会分别汇总每次采样的前台和光标状态。UIA 的 `lastObservation` 保留对应单次查询的观测值。汇总与顶层端点不一致时，查看 `providerObservation`（已有提供方记录时查看 `waitObservation`）。任一次观察到变化返回 `false`，否则缺少采样返回 `null`，全部保持才返回 `true`。

用 `observe.waitFor` 等待文本、模板、UIA 控件或窗口满足条件。需要持续观察时，调用 `observe.start` 创建会话，用 `observe.snapshot` 更新快照、`observe.events` 读取增量，结束时调用 `observe.stop`。可用 `includeUiaEvents=true` 订阅指定窗口，收到信号后仍需读取状态。

`observe.events` 在 `evidence.frameReceipts` 中返回当前页的历史帧观测。顶层前台和光标采样对应本次读取。WGC 清理失败时，`summary` 在 `wgcCleanup` 中保留 `errorsCount`，`standard` 保留每项资源名和 HRESULT。嵌套的 `frameObservation`、帧事件和对应回执即使采集失败也会记录 `dispatched=false` 和 `verified=false`。显式请求的唤醒单独记录。

`observe.events` 还在 `evidence.windowReceipts` 中按事件 `seq` 返回请求页的窗口和前台事件对象。范围包括前台变化、观测和不可用采样，窗口出现、观测和关闭，标题、最小化状态和边界变化，边界观测和不可用采样，以及丢弃的窗口观测。原生事件读取失败时，错误响应保留缓存中请求页的窗口回执和游标边界。`summary` 保留标量字段和嵌套对象；长字符串和数组沿用通用的预览与计数规则。

`observe.snapshot` 在同一字段中保留本次增量里的窗口事件，截图失败或后续原生事件读取失败时仍保留。无增量的缓存快照和不含窗口事件的事件页省略 `windowReceipts`。每个事件保持 `verified=false`。顶层前台和光标采样描述本次读取，不能解释为历史 `active_window_changed` 事件，也不能据此确认应用已达到预期结果。

<details>
<summary>查看等待条件、超时和资源释放规则</summary>

UIA 查找返回 `captureRoute=none`、`minimizedWakeAttempted=false`、`dispatched=false`、`visualChangeObserved=null` 和 `verified=false`。提供方有记录时，`observe.waitFor` 会返回本次查询的索引 `requestedIndex` 和耗时 `uiaSearchTiming`。

`condition="uia_toggle_state"` 必须指定 `expectedToggleState="off"`、`"on"` 或 `"indeterminate"`；其他条件拒绝该参数。窗口必须来自 `windowHandleHash`、`query.windowHandleHash` 或原生会话。每次状态读取新建 UIA automation、按查询重新定位并读取 `CurrentToggleState`，不唤醒、不截图、不发送输入。默认按间隔轮询；显式 `sessionId` 复用原生 UIA 事件唤醒和定期复查，信号本身不能满足条件。

`toggleState` 匹配仅建立 `conditionVerified=true`，保持 `verified=false`、`dispatched=false` 和 `visualChangeObserved=null`，不验证先前点击、不建立因果关系、不修改其即时回执。`toggleStateObservation` 保留 `method`、`readAttempted`、`readCompleted`、`rawState`、`hresult`、`error` 和 `elapsedMs`。等待全过程固定原始顶层窗口句柄、线程和进程，每次状态读取前后核对身份，保留 `uiaStateIdentityScope`、`uiaStateIdentityPhase` 和 `uiaStateIdentityMatched`。

读取失败、未知状态、缺少 `TogglePattern` 或身份变化立即终止等待，不重试、不回落。已完成的查询未找到控件时可以继续等待；有效状态与预期值不同也可继续轮询。同步 COM 可能超出总截止时间，晚到的匹配不能成功。

`uiaSearchTiming.windowLookupMs` 记录查找窗口的耗时，`elementFromHandleMs` 记录通过句柄获取 UIA 元素的耗时。未执行的步骤返回 `null`。两步共用搜索截止时间。查找窗口耗尽预算后，跳过后续的 UIA 绑定。已经开始的同步调用可能在截止时间后才返回。`traversalDeadlineOperation` 记录前后采样跨过截止时间的属性读取或树导航操作，未观察到这类操作时返回 `null`。

`uiaFailureStage` 标明根节点解析、遍历器初始化、遍历或目标读回的失败阶段。搜索达到截止时间时返回 `timeout`，不能据此确认控件存在或缺失。搜索预算不含 COM 初始化和目标读回，无法中断进行中的同步调用。

原生 UIA 订阅过期或取消时，等待返回 `observation_cancelled` 和 `conditionVerified=false`。中断前的 `lastObservation` 不能确认中断后控件仍然缺失。

`uia_present` 等待成功后，可将 `targetId` 传给 `action.interact` 的 `auto` 或 `semantic` 模式。UIA 返回无效 ID 时，等待或 `target.resolve` 报告 `uia_target_id_missing`，不缓存该目标。

单次文字识别和找图会在截图前后核对窗口句柄、线程和进程。目标改变或无法确认时，丢弃画面并返回 `target_not_found`。`visualTargetIdentityPhase` 标明哪一步检查失败。等待时每次截图都会复查。目标失效时返回 `conditionVerified=false`，即使等待的是 `text_absent` 或 `image_absent` 也不会判定内容消失。

OCR 通过 `ocrRecognitionAttempted` 标明是否调用 `RecognizeAsync`，通过 `ocrRecognitionCompleted` 标明是否完整读取识别结果，通过 `ocrResultDelivered` 标明结果是否交给匹配器。截图失败时三项均为 `false`。原生资源清理失败时，即使已读完结果也不交付。

进程会保留经过路径校验的系统 OCR 模块，直到进程退出。每次调用单独关闭位图和数据写入器。若宽或高超过 `ocrMaxImageDimension`，OCR 在像素转换前返回 `ocr_image_dimension_exceeded` 和实际尺寸 `ocrImageDimensions`，不自动缩放或裁剪。

OCR 单词框对原生浮点矩形向外取整：左、上边缘向下取整，右、下边缘向上取整，再计算宽高。行框包围各单词框。`frameBounds` 使用帧像素；`bounds` 加上捕获原点，使用屏幕像素。这些边界不验证输入操作的结果。

OCR 按匹配程度排列候选，`query.occurrence` 从 `0` 开始，默认选择第一项。同一位置的词与内容、边界相同的单词行只计一次，范围更大的整行可独立匹配。`text_absent` 检查指定序号。即使 `matchCount=1`，第二项（`occurrence=1`）也已缺失。检查全部候选均未匹配时使用 `0`。

`target.resolve` 找到文字或模板时，`data` 和 `evidence` 都返回解析与截图路由，以及 `dispatched=false`、`visualChangeObserved=null` 和 `verified=false`。若缺少目标 ID，返回 `visual_target_id_missing`，不缓存目标。

每次图片等待只解码一次 PNG。等待期间替换或删除 `templatePath` 指向的文件，后续比较仍使用原图。要换模板，请发起新的等待。模板读取或解码失败时返回 `minimizedWakeAttempted=false`、`captureAttempted=false` 和 `conditionVerified=false`。

`observe.start` 的 `ttlMs` 从首次列出窗口前开始计时。注册 UIA 或保存会话时发现已过期，会返回 `timeout` 和 `sessionStored=false`。`registrationOutcomeUnconfirmed=true` 表示没有收到注册结果。重试前请查看 `nativeUiaEvents` 中的清理记录。取消回调后，系统可能仍在移除监听器。

首次尝试挂接监听器之前注册失败时，已排队的关闭请求也会保留 `registrationState` 为 `failed`。`pendingHandlerCount` 和 `cleanupAttempts` 均为零。注册结果未确认时仍需请求清理。尝试挂接后，移除全部确认时返回 `closed`，仍有待移除的监听器时返回 `cleanup_failed`。

列出窗口失败时，`windowEnumerationAttempted=true` 表示已尝试读取窗口列表。`observe.start` 不会创建会话或订阅 UIA。`observe.snapshot` 和 `observe.events` 不会更新缓存、取走事件、唤醒窗口或截图。`captureRoute=none` 表示没有开始截图。

即使 `refresh=false`，快照和增量读取也会收取已订阅的 UIA 信号。`uia_property_changed.property` 返回 `name`、`enabled`、`offscreen`、`value` 或 `toggleState`；信号必须经过独立状态读取才能确认条件。读取失败时，`windowRefreshApplied` 表示是否已更新窗口摘要，`nativeEventBufferDrained` 表示本次是否已读取原生队列。失效会话无法续读，需重新创建。

`observe.snapshot` 的 `includeFrameDiff=true` 仅比较同一窗口、同一路径的帧。每次采集前后核对句柄、线程和进程。目标失效时该次采样失败，`visualTargetIdentityPhase` 标明阶段。首次采样、路径切换或并发写回时基线目标已变，均建立新基线，`visualChangeObserved=null`。

每次需要唤醒窗口时都要明确请求。列出窗口后，快照会再次检查会话。此时会话已停止或过期，就跳过唤醒和截图。检查通过后停止会话，已获准的采集仍可能完成。遇到 `observation_session_unavailable` 时，查看 `evidence.frameObservation` 确认已发生的采集与唤醒。

若更新的帧已写入，旧样本返回 `stale_observation` 和 `baselineUnchanged=true`。采集失败时仍返回原始错误。不同目标采样失败时会保留当前目标的基线，返回 `baselineReset=false` 并推进样本顺序时间。之后再次采样当前目标仍可检测帧变化。请单独查看 `windowRefreshApplied` 判断窗口摘要是否更新。

同一窗口哈希已有基线时，身份缺失或与当前基线不同的失败样本会被丢弃，返回 `observationStatus=stale_observation`、`discardedReason=frame_identity_does_not_match_baseline` 和 `baselineUnchanged=true`。基线哈希、路径、身份、WGC 合成时间和样本顺序时间均保持不变。预算计数仍按请求和尝试状态记录该样本。响应仍为失败，保留原始错误以及前台、光标和 `backgroundSafe` 观测，返回 `visualChangeObserved=null` 和 `verified=false`。绑定当前基线身份且未过时的失败样本仍会重置该基线。

同一窗口连续使用 WGC 时，快照和隔离截图会记住最近的有效合成时间。缺少时间的画面仍可更新像素基线。之后收到更早的画面时，系统保留基线，记录 `discardedReason=older_wgc_composition` 和 `visualChangeObserved=null`。切换截图方式或重建基线会重置时间记录。

`isolation.session` 使用已核对的窗口句柄截图。后台唤醒后和操作结束时，工作进程会重新核对句柄和窗口归属。检查失败时不返回图像，并清除该窗口的基线。

隔离截图遇到旧帧时，会保留原基线并按需返回截图。回执和 `lastOperation` 都会记录 `observationStatus=stale_observation`、`baselineUnchanged=true`、`discardedReason=older_wgc_composition` 和 `visualChangeObserved=null`。

`budgetUsage.screenshotsStarted` 统计会话记录的帧请求，包括预检失败和迟到的样本。`captureAttempts` 统计 `captureAttempted=true` 的样本，包括采集失败。一次请求中即使回退也只计一次。`captureAttemptsUnknown` 统计尝试状态缺失或未知的样本。

UIA 等待缺少有效会话或订阅时返回 `attempts=0` 和 `conditionVerified=false`。`degradedReason` 分别为 `observation_session_unavailable` 或 `native_uia_subscription_unavailable`。不会自动转为轮询。

`observe.stop` 仅在本次移除会话时返回 `releasedBuffers=true`。移除时已过期的会话会标记 `sessionExpired=true`。`nativeHandlerRemovalAcknowledged` 表示是否已确认移除 UIA 监听器。没有收到确认时，可在会话仍存在时重试。订阅已关闭且没有待移除的监听器时，重试会直接使用已有结果。

</details>

## 权限与隔离

- `WINDOWS_CONTROL_MCP_PROFILE` 默认为 `manual`，公开 19 个工具。`desktop-auto`、`input-auto`、`system-auto`、`dev-auto` 按用途开放额外工具。用 `capabilities.list` 的 `includeHidden=true` 检查门控。只启用所需权限。
- `WINDOWS_CONTROL_MCP_DOM_CDP_URL` 指向本机回环端点。`WINDOWS_CONTROL_MCP_RUNTIME_DIR` 指定运行文件目录。`WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1` 单独开启 `audit.query`。
- `window.isolation` 管理虚拟桌面归属。`WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` 单独开启 `isolation.session`，管理自有非输入桌面和进程。显式启动的工作进程支持有限的截图与 UIA 操作，不提供隔离系统输入或窗口消息回退。

## 验证与参考

从仓库根目录运行本地检查。以下命令不打包或发布。

```powershell
cargo clippy --manifest-path native/rust/Cargo.toml --workspace --all-targets --locked -j 1 -- -D warnings
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
cargo test --manifest-path native/rust/Cargo.toml --workspace --locked -j 1 -- --test-threads=1
.\native\rust\target\debug\windows-control-dev.exe workspace-check
.\native\rust\target\debug\windows-control-dev.exe publication-check
```

实测时用内容可识别的测试窗口，分别覆盖遮挡和最小化场景。核对截图身份、唤醒后新内容、预期控件状态、前台和物理光标。按应用与动作记录失败和未验证项。静态检查无法证明具体应用兼容。

原生 Toggle 状态等待夹具在每次等待返回后、执行断言前输出完整回执、前台、物理光标、最近输入时间和提供方写入计数。断言失败后仍显式停止已创建的观察会话，再等待夹具线程退出并独立检查窗口不存在。`UIA toggle wait cleanup` 单独记录订阅移除、线程回收、窗口状态及清理前后的会话采样。清理完成后重新抛出原始断言；清理失败不能覆盖原失败，也不能使验收通过。端点观测不证明连续会话安全。

`charmap` 验收套件必须显式运行，并指定已构建的服务程序。套件新建系统“字符映射表”进程，保留其进程身份，仅控制该实例。启动时仅在原有 5 秒总期限内重试只读 `BM_GETCHECK`，保留读取失败，不重放输入；默认测试不会运行该套件。

```powershell
.\native\rust\target\debug\windows-control-smoke.exe charmap --root . --server-bin .\native\rust\target\debug\windows-control-mcp-native.exe
```

`--scenario` 默认 `full`，保持完整操作顺序并在首个操作失败后停止。`capture-wake` 仅验收遮挡、最小化只报告捕获和显式唤醒，不执行交互；`semantic` 和 `background` 分别验收遮挡及所选路径的一次复选框交互。每次调用新建应用实例，记录所选场景、计划操作和实际失败。专项报告使用独立套件名称，返回 `fullSuiteAcceptancePerformed=false`；专项通过不得替代失败或未执行的完整验收。各场景均要求原有会话检查、独立结果读回和清理。

- 应用交互按 UIA automation ID `119` 定位“高级查看”复选框，语义点击要求 `TogglePattern`。显式后台点击使用独立读回的物理屏幕坐标，要求 `resolvedChildHash` 与该复选框一致。两条路径均不发送系统输入、不操作剪贴板。
- 遮挡验收创建专用非激活遮挡窗口，检查矩形包含和 Z 序邻接，再将目标截图与基线比较。路径和尺寸必须相同；内容检查排除空白基线和品红遮挡画面。`applicationRedrawVerified=false` 保持不变：内容一致不能证明应用已重新绘制。
- 最小化单独验收。`report_only` 必须保持原生窗口最小化，不尝试唤醒、不生成可靠帧。显式 `background_wake` 必须核对唤醒回执、独立观察到的恢复状态，并将目标内容与最小化前紧邻采集的基线比较。与初始基线的差异另存为 `observationOnly=true`、`causeEstablished=false`，原因未确认时不作归因。后续交互仅在恢复后执行。`interactionWhileMinimizedVerified=false` 保持不变。
- 套件保留原点击的 UIA Toggle 即时回执，包括提供方返回的 `verified=false`。最多用 3 秒独立轮询 `BM_GETCHECK` 和 `IsWindowVisible` 验证预期复选框和布局状态，再单独运行 `uia_toggle_state` 条件检查。匹配的读取仅建立 `conditionVerified=true`，不改写点击回执、不建立因果关系。派发、`visualChangeObserved`、提供程序的 `verified`/`providerVerified` 与 `expectedResultVerified` 分别记录。交互请求失败或会话观测变化后，套件仍只读核对原生结果，保留失败，不重放该次点击。
- 操作前后及原生读回期间必须采样前台窗口和物理光标。端点采样不等于连续会话安全（`strictSessionAcceptancePerformed=false`）。清理依次停止 MCP 消费者、关闭遮挡窗口、恢复应用复选框初值并确认进程退出；仅在清理成功后删除运行时输出。兼容结论限定到记录的应用版本、控件和操作，任意应用兼容仍未验证。

`win32-fixture` 要求已定位的按钮收到一次 UIA `Invoke` 调用确认，且未尝试回退。`visualChangeObserved` 记录 RGB 是否变化，`markerTransitionVerified` 记录原标记位置是否按预期变色。两次截图路径或尺寸不同时，这两个字段分别返回 `null` 和 `false`。`comparisonSkippedReason` 用 `capture_route_changed` 表示路径变化，用 `frame_dimensions_changed` 表示尺寸变化。只有标记变色、按钮处理回执和独立读回的新按钮名称都符合预期，才返回 `expectedResultVerified=true`。

每次 UIA 查找默认使用 50 毫秒。独立对照运行可用 `--uia-search-ms` 指定 50 到 5000 之间的整数。`data` 和 `evidence` 中的 `timeoutMs` 都必须与请求一致。搜索按广度优先顺序检查候选，先检查当前候选再读取下一兄弟节点。`query.index` 从零开始选择匹配项。收到结构化失败回执时，报告保留搜索详情和独立的 `.session` 检查。`win32.failure` 保留已确认的派发状态，返回 `expectedResultVerified=false`。夹具不会重放点击。

MCP 服务和隔离工作进程在请求循环返回时释放缓存的 D3D 引用，包括返回错误的路径。`mcp.shutdown` 在失败时也记录 `serverExitGraceMs` 和 `serverExitObservedBeforeTermination`。终止前查询失败时，该次退出观测为 `null`。`serverTerminationAcknowledged` 记录终止应答，确认退出须检查 `serverExitObserved`。

关闭时若未确认进程退出或 I/O 线程回收，`mcp.shutdown.recheck` 或 `fixture.shutdown.recheck` 使用保留的句柄复查一次。每个进程和对应线程共用 1 秒预算。复查不发送请求或终止信号。首次失败仍会使整轮验收失败。`runtime.cleanup` 仅在两个进程均已确认退出、对应线程已回收且未记录线程异常时清理目录。

`.session` 用 `missingEndpointFields` 列出缺失字段，用 `unconfirmedEndpointFields` 列出已返回但未得到肯定结果的字段。任一列表非空，验收均失败。只有 `evidence` 的失败回执缺少 `data` 采样，无法据此判定前台或光标发生变化。

结构化截图响应校验失败时，失败步骤保留经过筛选的 `detail.capture` 和 `detail.validationError`，并单独记录 `.session` 步骤。确认派发后若无法比较第二帧，保留 `dispatched=true`、`visualChangeObserved=null` 和 `expectedResultVerified=false`。

夹具尚未请求变更时，若捕获曾失败，`visual_wait_failure.phase` 为 `capture_before_mutation`，否则为 `wait_before_mutation`。命令发送失败、执行失败或未收到应答时为 `fixture_mutation`。

视觉等待夹具记录 `fixtureCommand.stage`、`sent` 和 `executionAcknowledged`。发送后应答超时或断开时，执行确认值为 `null`。执行未确认时，`visual_wait_failure` 记录等待和捕获观测。仅收到执行确认无法验证预期结果。隔离验收夹具从取得会话 ID 开始保护启动过程。启动失败回执省略会话 ID、窗口标题和像素。栈展开时先释放已打开的控制端桌面句柄，再尝试关闭会话，`owned-session-close` 标记 `fixtureUnwinding=true`。仅当关闭失败、会话匹配且 `cleanupPending=true` 时允许一次 `cleanup_retry`，保留首次失败。

隔离夹具的启动失败回执保留 `requestExecutionStarted` 和 `requestExpiredBeforeExecution`。内存准入失败时还记录可用物理内存 `availablePhysicalBytes`（字节）和预算 `memoryLimitMiB`（MiB）。缺失值保持 `null`。

隔离夹具按阶段输出 `owned-invoke-receipt`、`owned-invoke-title`、`owned-invoke-capture` 和 `owned-invoke-marker`。`verified` 表示提供程序的验证结果。后续捕获报告 `visualChangeObserved`。独立核对标题和像素标记时，`expectedTitleObserved` 和 `expectedMarkerResultVerified` 在各自得出结果前保持 `null`。

隔离夹具核实列表选中项后，在搜索缺失项前用 `owned-selection-preflight-frame-comparison` 比较连续两帧。这两帧及跨搜索的帧对均须逐像素一致。`beforeListPixels` 和 `afterListPixels` 记录投影到帧内的列表客户区颜色计数。选中项通过原生索引读回验证。单凭帧差无法确定原因。

滚动后，夹具仅请求重绘列表（`postScrollRedrawTarget` 为 `listWindow`）。`owned-read-only-preflight-frame-comparison` 在 `fixtureRegions.regions.listLabel` 单独记录标签区域的差异。只读检查前的两帧必须整帧一致。

夹具在每次截图、UIA 查找和点击前后检查前台窗口和光标。每个 `.session` 步骤都要求 `data`、`evidence` 和存在的 `providerObservation` 中的 `foregroundPreserved`、`cursorPreserved`、`backgroundSafe` 全为 `true`。点击前检查失败会跳过输入。点击后检查失败会让整体验收失败，并保留按钮和画面的独立验证结果。采样间隔内的短暂变化可能漏检（`strictSessionAcceptancePerformed=false`）。

`win32.failure` 用 `failureStage` 标明失败步骤。尚未请求点击时，`clickRequestAttempted` 和 `dispatched` 均为 `false`。请求开始后，只有两处回执给出相同的布尔值，才能确定 `dispatched`，其余情况为 `null`。缺少回执时不要直接重试。两帧无法比较时，`visualChangeObserved` 为 `null`。仅画面变化时，`expectedResultVerified` 仍为 `false`。

[工具定义与参数](./native/rust/crates/wcm-core/src/catalog.rs) · [详细契约与历史验收记录（截至 0.10.107）](https://github.com/domidoremi/windows-control-mcp/blob/0670d197c8539e95685b4f37c6fc73edf23889c3/README.zh-CN.md)
