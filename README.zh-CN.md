# Windows Control MCP

语言: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP 是面向 Windows 11 优先、后台优先控制的原生 Rust 本地 stdio MCP Server。它与 MCP 客户端运行在同一 Windows 用户会话下，提供 35 个受边界约束的工具（19 个默认可见、14 个可由 Profile 门控的隐藏工具、2 个仅环境变量显式启用的 `audit.query` 与 `isolation.session`），覆盖目标窗口采集、依赖应用兼容性的后台键鼠与语义交互、WinRT OCR 与图像模板定位、增量观测与条件等待、虚拟桌面成员管理、自有桌面进程生命周期及有界原生采集／语义交互、本地回环 DOM/CDP、可选 Maa 集成、受控本地命令执行与串行工作流编排。

Cargo 工作区版本：`0.10.107`。

本项目仅面向受信任的本地 Windows 桌面自动化，不得作为远程管理服务使用，也不得绕过 Windows 权限边界。

## 架构

- `native/rust/Cargo.toml` 是仓库唯一的 Cargo Workspace 边界（Rust Edition 2024）。
- `crates/wcm-core`：实现 35 个工具目录、Profile 门控、`evidenceLevel`（`summary` / `standard` / `debug`）与 `outputBudget` 裁剪、`RwLock` 并发安全的 `Runtime`、确定性 `planId` / `planDiff` / `idempotencyKey` / `recoveryPatches`、审计记录以及 Windows 11 后台优先原生 Provider：
  - **后台采集与 DPI**：以 `Windows.Graphics.Capture`（WGC）+ D3D11 为主、显式记录单请求子进程中的 `PrintWindow(PW_RENDERFULLCONTENT)` 回退（不使用屏幕拷屏 `BitBlt`），使用调用级 Per-Monitor V2 物理几何查询与 DWM 扩展窗口边界。最小化唤醒（`SW_SHOWNOACTIVATE` + `HWND_BOTTOM`）必须显式选择，并记录窗口状态及用户会话观测。
  - **后台输入与语义控制**：`action.interact` 契约（`executionMode`：`auto` / `background` / `semantic` / `intrusive`）、依赖应用支持的键鼠消息原语（`bg_input`）、COM `IUIAutomation` 模式及本地回环 CDP `Input.*` 与 DOM 选择器分发。Provider 确认不等于预期结果已验证。
  - **视觉定位与增量观测**：Windows 11 原生 WinRT OCR（`target.resolve(kind="text"|"ocr")`）、PNG 模板匹配（`target.resolve(kind="image")`）、帧差分与条件等待（`observe.waitFor`，可显式复用会话的 UIA 信号唤醒）、有界的窗口/帧差分及显式选择的原生 UIA 结构/属性事件（`observe.start` / `observe.snapshot` / `observe.events`）。
  - **桌面隔离与路由提示**：`window.isolation` 提供 `IVirtualDesktopManager` 查询/迁移及未经实测的框架路由候选。独立门控的 `isolation.session` 管理非输入 Win32 桌面、Job Object 与进程生命周期；显式启动的原生 Worker 提供有界目标采集与 UIA 语义操作，不提供隔离系统输入或消息回退。可选 CDP 发现仅探测配置或默认的本机回环端口，不是进程感知的自动附着。
- `crates/wcm-mcp`（`windows-control-mcp-native`）：实现 JSON-RPC 2.0 stdio MCP 服务端（`initialize`、`ping`、`tools/list`、`tools/call`、`inputSchema` 校验、`outputSchema`、`structuredContent`、`annotations`）。
- `crates/wcm-agent`（`windows-control-agent`）：实现可选本地 HTTP Agent（`127.0.0.1:43127`，`/health`、`/tools`、`/call` + Bearer 鉴权）与 `start` / `status` / `stop` / `serve` 生命周期管理，使用原生 Win32 `OpenProcess` + `GetExitCodeProcess` 检测进程存活。
- `crates/wcm-dev`（`windows-control-dev`）：实现 JSON `mcpServers` 客户端安装、卸载、回滚、只读 Codex TOML 配置检查、`workspace-check`、`publication-check`、`client-config-check` 与 `smoke-run`。
- `crates/wcm-smoke`（`windows-control-smoke`）：实现端到端 stdio MCP 冒烟验证（`core`、`install-rollback`）。

## 能力边界

- 图像 `query.minScore` 可选，显式值必须是 `[0.1, 1.0]` 内的数字，仅缺失时使用 `0.9`；显式 null、错误类型和越界值不得静默默认或裁剪。Runtime 图像验证在模板处理／捕获／唤醒前返回 `image_min_score_invalid`。`target.resolve`、`observe.waitFor` 和 `automation.step.resolve` 的共享视觉查询 Schema 声明相同边界；Schema 拒绝先于 Runtime，会话端点未被观测。两类失败均保留无派发／捕获／唤醒及不可用／未完成观测，图像等待不得验证存在或不存在。
- PNG 图像模板必须至少包含一个解码后 alpha ≥128 的像素。空匹配掩码在目标捕获或最小化唤醒前返回 `validation_failed`／`template_mask_empty`、`templatePngStage="mask_validation"`；保留输入来源处理记录，`captureRoute="none"`、`observationCompleted=false`。存在／不存在等待保持 `matched=false`、`conditionVerified=false`、`verified=false`，无效模板不得建立 `image_absent`。约束仅属于模板验证层，不改变共享 PNG 解码器，不授权输入，也不验证会话保持。
- PNG 模板匹配忽略 `alpha < 128` 的像素，仅使用粗候选加速精确评分。精确满分匹配立即完成；同分位置不保证特定位置顺序。返回非满分匹配或 `target_not_found` 前，必须在比较预算内处理所选区域的每个合法整像素起点；粗网格对齐、稀疏分数及前八候选不得建立内容不存在或全局最高分。图像模板观察在成功和失败时均返回 `dispatched=false`、`verified=false`、`visualChangeObserved=null`；定位不派发输入、不建立帧变化，也不验证动作结果。
- 图像搜索的 direct、coarse、refinement、exact 阶段共享固定 50,000,000 次样本像素比较预算，提前误差剪枝前已比较的像素也计数。一个单位比较一个已纳入掩码的模板像素（`alpha >= 128`）与帧像素的三个 RGB 通道。解析／等待结果的 `imageMatch` 保留 `attempted`、`completed`、`sampleComparisons`、`sampleComparisonBudget`、`budgetExceeded`、`phase`、`bestCandidateScore`、`budgetScope`。耗尽返回 `budget_exceeded`、`degradedReason="image_match_budget_exceeded"` 和未完成观测，不得缓存目标、验证 `image_absent`、派发输入或执行侵入式回退。保留的候选分数仅为已观察到的、达到阈值的精确分数，不是完成的全局结果。捕获、唤醒、状态及 false／unknown 会话证据保持不变；原有捕获降级原因单独保留为 `captureDegradedReason`。恢复路径为缩小 `query.region`、使用更有区分度的模板，或按实际需求提高 `minScore`。预算不包含捕获、PNG 解码、掩码准备，也不是整次调用耗时或进程内存上限。
- 图像 `target.resolve` 返回 `degradedReason="minimized_no_frame"` 时，必须保留捕获失败、无派发及不可用观测证据。`nextAction` 指明 `report_only` 和显式 `query.minimizedStrategy=background_wake`，说明恢复改变窗口状态且不保证新帧，并给出兼容语义 API 或另行授权的隔离路径。不得建议以降低 `minScore` 产生缺失帧；提示本身不得触发唤醒、输入或侵入式回退。
- Runtime `observe.waitFor.minChangeRatio` 必须为闭区间 `0.0001..=1.0` 内的数值，仅省略字段时使用 `0.01`。显式错误类型或越界数值在捕获、唤醒或 native session 准入前返回 `validation_failed`、`inputPath="$.minChangeRatio"` 和 `degradedReason="wait_min_change_ratio_invalid"`，包括串行工作流内部调用；保留 `route/captureRoute="none"`、不可用／未完成观察、无派发或条件验证及 `visualChangeObserved=null`。不得静默设默认值或夹紧参数，即使其他条件不使用帧比较。直接 MCP 请求保留原先更早的 Schema 拒绝及 `validationReason`，不进入该 Runtime 分支。
- 默认 `tools/list` 暴露 19 个受限工具：健康/能力/Provider 检查、增量观测与 `observe.waitFor`、`automation.step`、`target.resolve` / `target.preview`、`action.click` / `action.scroll` / `action.interact`、`screenshot.capture`、`window.list` / `window.active` / `window.isolation` 与 `clipboard.get`。
- `window.isolation` 保持现有工具数量，能力标识为 `window.isolation`、风险为 `low-impact`；显式 `move_to_desktop` 会改变窗口位置。混合查询／迁移工具的 MCP `readOnlyHint` 与 `idempotentHint` 均为 `false`。
- `target.resolve`、`observe.snapshot`、`observe.waitFor` 和 `screenshot.capture` 允许可选唤醒改变窗口状态，因此 MCP `readOnlyHint` 与 `idempotentHint` 均为 `false`。`ToolRisk` 与 `_meta` 保持不变；`destructiveHint` 继续使用既有风险映射。
- 侵入式动作（`executionMode="intrusive"`、`window.focus`、原始 `SendInput`）保持独立并受门控。后台路径不得自动激活目标或注入系统级输入。
- 被遮挡窗口必须通过 WGC 或明确报告的兼容回退采集目标窗口自身画面；屏幕区域像素不得作为被遮挡目标的证据。
- 最小化目标默认 `report_only`：不保证新帧，不隐式恢复。`background_wake` 明确尝试非激活恢复和安全底部位置，不保持最小化状态。普通桌面唤醒后的采集必须确认目标已恢复、`wakeForegroundPreserved=true`、降序 API 成功确认，以及 `wakeZOrderAtBottom=true`，或已知 `false` 且 `wakeZOrderAboveShell=true`。门控失败或未知必须阻止普通采集／消息投递，报告零次采集尝试，不得使用 `PrintWindow` 回退。自有非输入桌面采集使用下述独立检查策略，不得把未知会话样本标为保持。画面合成稳定等待最多 50 ms，不得证明帧新鲜度。
- `action.interact` 的 `auto` / `semantic` 模式要求受支持的 UIA/DOM 目标。语义操作失败必须保留 Provider 错误，不得继续投递窗口消息或系统输入。兼容消息操作要求显式 `executionMode="background"`，在独立检查前不得认定应用已接受操作。
- 框架分类属于启发式判断。`frameworkCapabilities.validationStatus="unvalidated"` 与 `bgMessageInputReliability="unvalidated"` 仅为路由提示，不是实测兼容性。`cdpAttachCandidate` 表示候选，`cdpAttachSupported=null` 不表示调试端点已存在。
- 支持 5 档自动化 Profile：`manual`、`desktop-auto`、`input-auto`、`system-auto`、`dev-auto`。历史变量 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 与 `WINDOWS_CONTROL_MCP_PROFILE=full-auto` 映射为 `dev-auto`。
- `audit.query` 必须通过显式环境变量 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`（或 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`）开启，不会仅因切换 Profile 自动暴露。
- `tools/list` 严格基于 `Runtime` 注入的 `RuntimeEnv` 计算可见工具，不依赖全局进程环境变量。
- MCP Server 不会自动拉起 `windows-control-agent`，Agent 生命周期须通过显式 `start` / `status` / `stop` / `serve` 命令管理。

## 默认行为

- 原生截图／audit 产物默认使用 `std::env::temp_dir().join("windows-control-mcp")`；`WINDOWS_CONTROL_MCP_RUNTIME_DIR` 覆盖此路径。`audit.query` 可见性门控不禁用 audit 写入尝试。
- 光标端点通过调用级 PMv2 线程上下文读取 `GetPhysicalCursorPos`，随后恢复宿主线程原上下文。会话采样不得设置宿主进程默认 DPI 感知。进入、读取或显式恢复失败返回缺失样本，不回退到未声明的坐标空间；栈展开同样尝试恢复。缺失样本不得证明光标保持或后台安全。
- 窗口外框／客户区几何及物理屏幕／客户区转换使用调用级 PMv2 查询，不依赖宿主继承的线程上下文。`geometryCoordinateSpace="physical_screen"` 与 `dpiAwareness="per_monitor_v2_scoped"` 描述查询路径，不代表目标应用的 DPI 感知。几何缺失时省略对应矩形，返回 `geometryComplete=false` / `geometryErrors`，不得伪造零边界。`window.restore` 在任一边界查询不可用时返回 `boundsChanged=null`。原生可执行文件在启动时声明进程默认值；嵌入式 Provider 路径不得改变宿主进程默认值。
- 物理客户区边界使用调用级 `GetWindowInfo.rcClient`，由窗口元数据和 Maa 点击边界校验共用。虚拟化 `GetClientRect` 的往返转换不得截掉最后一行／列物理像素。客户端不得对物理坐标输入再次应用 `dpiScale`。
- `PrintWindow` 回退的 PNG 和内存帧尺寸／原点使用完整的物理 `GetWindowRect` 外框；不得用 DWM 可见边界分配或定位整窗打印。几何查询、位图选择、打印、刷新和清理在同一调用级 PMv2 上下文内执行。空或超限外框在分配位图前返回 `provider_unavailable`、`captureStage="geometry_validation"`、`captureBounds` 和 `captureDimensionLimit=16384`；不得静默夹取或裁剪。
- 目标原生外框尺寸通过 `PhysicalToLogicalPointForPerMonitorDPI` 得出。Provider 打印到完整原生尺寸 DIB，并在尺寸不同时以最近邻采样显式归一化为物理输出像素；不得仅凭 DC 映射设置认定已归一化。已产生帧报告 `printWindowSourceDimensions` 与 `printWindowResampled`，客户端不得再次应用 `dpiScale`。原生几何查询／校验失败返回 `captureStage="native_geometry_query"` / `"native_geometry_validation"`；无效原生尺寸在 `printWindowNativeBounds` 保留，与物理 `captureBounds` 分开，并采用相同的 16384 像素上限。
- `PrintWindow` 原生阶段错误保留实际 `print-window` 路由、`captureStage`、已记录的 `dpiContextRestored` 及原始 WGC／Provider 错误。已产生帧后恢复失败仍返回错误，并报告 `printWindowFrameProduced=true`、`captureReliable=false` 和 `backgroundSafe=false`；原始采集失败保留原阶段，将额外恢复失败记录在 `dpiContextError`。外围会话端点保持不得覆盖 Provider 的不安全状态。视觉消费者保留这些字段；产生像素不验证应用处理或预期动作。
- 普通 PNG 和内存帧的 `PrintWindow` 回退必须运行在一个保留句柄的单请求原生子进程中。本地 overlapped 字节管道使用 16 KiB header 上限、64 KiB I/O 存储及选定的紧密帧预算。父进程核对管道客户端 PID、回执版本及目标／Worker 身份；子进程核对管道服务端 PID。加入 kill-on-close、单活动进程 Job 后才准入捕获。Job 分配 API 确认不独立验证成员关系。Worker 等待 2,500 ms，清理等待独立为 1,500 ms；不得将其报告为整个工具／WGC 的硬截止时间。
- 捕获 Worker 必须使用调用者记录的线程桌面名称。在不调用 `SwitchDesktop` 的条件下绑定、捕获前读回名称，再恢复并读回原桌面后关闭自有打开的句柄。绑定或清理失败／未知必须阻止帧交付。调用者自己拥有目标 HWND 线程时返回 `print_window_same_thread_target`，不创建 Worker；生产等待路径不得通过泵目标消息绕过此边界。
- `printWindowWorker` 保留请求提交、帧产出／回读、桌面绑定／恢复、取消／终止 API 确认、实际子进程退出及 I/O 完成。成功必须满足完整回执、管道 EOF、退出码 0 和父级 IPC 所有权释放。取消或终止确认本身不建立完成。待清理子进程句柄及固定堆上的 I/O 分配必须保留在单一 Worker 槽位并阻止替换；清理重试仅操作该保留子进程，不操作目标应用。`ipcHandlesReleased=true` 表示父级所有权释放；`resourceReleaseVerified=false`、`dispatched=false`、`verified=false` 固定。捕获、视觉消费者和自有 Worker 中继必须保留 false／未知生命周期值。
- `workerObservationScope="current_request"` 区分新请求与保留的清理工作。清理未完成的拒绝将本次创建／提交／产帧阶段报告为 false，仅在 `previousWorkerCleanup` 中保留旧子进程原始证据。Worker 忙碌或状态被毒化时，既有清理／保留状态保持未知；不得将旧帧报告为本次新产帧或暗示既有资源已释放。
- Worker 使用 `WaitForMultipleObjects` 等待保留的子进程和当前 overlapped I/O 事件，使用剩余有界期限，不周期休眠、不泵消息。已观察退出的子进程必须从待定 I/O 等待中移除。`workerWaitMechanism="native_event_and_process"`、`workerWaitCalls`、`workerWaitSignals` 和 `workerWaitTimeouts` 记录实际等待；信号不证明 I/O 完成或帧交付。完成查询失败且 I/O 仍待定、退出查询失败或原生等待失败时，必须停止清理观察，保留原始失败与待定资源所有权，供后续显式清理尝试处理。
- 同一字节管道在最终回执前最多接受八条进度 header；每条保留 16 KiB 上限并核对版本、Worker／目标／桌面身份。序号必须从一开始连续递增，经过时间必须非递减。进度不得分配帧存储或延长父级期限。`workerProgressScope="worker_reported_program_boundary"`、`workerProgressLimit`、`workerProgressCount`、`workerLastStage`、`workerLastStageSequence` 和 `workerLastStageElapsedMs` 仅保留最后接受的边界。Worker 在目标身份查询、物理几何、原生几何、分配、`PrintWindow`、`GdiFlush` 和帧回读前报告。毫秒从子进程准入开始，不是 API 耗时或整请求计时。程序边界不证明原生调用进入／完成、阻塞原因、产帧、新鲜度、会话安全或应用效果。没有接受进度时末次字段保持 null。进度写入失败必须停止捕获；可交付的最终错误保留 `workerProgressWriteFailure` 及原始失败。
- `workerIpcEofObserved` 单独记录管道 EOF。`workerReplyReceived` 要求已接受最终帧／无帧／错误 header，`workerReplyCompleted` 还要求全部声明字节和 EOF。仅进度、缺失或截断的最终回执不得报告完成。帧产出／回读、最终回执、子进程退出和所有权释放必须分开；完整进度或 EOF 不得交付输出或提升 `verified`。
- `virtualDesktop.onCurrentDesktop` 为 `true`、`false` 或未知时的 `null`。`queryErrors` 保留失败操作及 HRESULT，独立成功的元数据继续可用；按索引组织的 `queryErrorDetails` 在摘要证据中保留诊断。COM 管理器创建失败返回未知元数据、原操作及 HRESULT。`queryComplete=true` 仅表示查询调用未报告错误，不验证迁移或隔离执行；元数据的 `verified=false` 保持不变。
- `window.isolation(action="move_to_desktop")` 使用 `route="windows-virtual-desktop"`，通过同一 COM 管理器查询迁移前后位置。`desktopId` 是规范化的请求 ID；`virtualDesktopBefore` 与 `virtualDesktop` 保存实际元数据。`desktopChanged` 与兼容字段 `moved` 比较两个已知 ID（`true` / `false` / `null`），不据此认定变化由 API 引起。`expectedDesktopObserved` 比较最终 ID 与请求 ID，仅此独立检查可设置顶层 `verified=true`，不验证隔离执行或应用交互。
- API 确认与桌面验证必须分开：已确认迁移在读回缺失或不匹配时仍保留 `dispatched=true`，同时返回失败。API 失败保留原错误／HRESULT 与 `dispatched=null`；最终 ID 匹配可设置 `verified=true`，但不得清除该失败。初始位置已匹配时跳过迁移（`noOp=true`、`dispatched=false`、原语调用数为 0），仍须最终读回。该路由不重试迁移、不激活目标、不切换桌面、不注入系统输入。查询／迁移从实际前台和光标端点比较得出 `backgroundSafe`，失败路径同样保留最小化状态观测。
- WGC 与 OCR 使用调用级、线程绑定的 WinRT 初始化；不兼容的 apartment 返回 Provider 错误。已获取的帧池、会话、帧、OCR 位图和写入器必须在 apartment 释放前尝试 `Close`，后续失败路径同样执行清理。仅缓存原生 D3D11 设备和上下文，WinRT 设备包装器限定在单次调用内，立即上下文访问使用串行化和多线程保护。
- `wgcCleanup` 和 `ocrCleanup` 必须在局部资源守卫结束后读取，保留关闭／事件注销尝试数、API 回执、观测完整性及按资源标记的 HRESULT 错误。`apiAcknowledged=null` 表示未尝试或确认不可用；`resourceReleaseVerified=false` 固定不变。清理调用成功不得证明原生回调已全部排空或资源释放已独立验证。
- `registeredPrimitives` 统计取得资源或注册事件时登记的关闭和注销操作。`pendingPrimitives` 列出尚无结果记录的登记项。结果缺失或无法匹配时，`observationComplete=false` 并阻止交付。原生调用被拒绝时写入 `errors` 且 `apiAcknowledged=false`。首次登记前的零次尝试保留 `apiAcknowledged=null`，不单独判定为清理失败。
- WGC 清理失败或清理观测不可用必须阻止内存帧和 PNG 交付，不尝试 `PrintWindow`。回读已完成时返回 `captureFrameReadbackCompleted=true`、`captureProduced=true`、`captureOutputDelivered=false`；原始捕获／预算错误保持不变，清理诊断独立保留。普通 WGC 不可用或黑帧在没有清理失败时仍可使用显式兼容回退。OCR 识别后清理失败返回 `ocrRecognitionCompleted=true`、`ocrResultDelivered=false` 和未完成的目标观测，不得返回成功目标或确认文本不存在。视觉解析和等待必须保留两个清理域及原始窗口／会话证据。
- WGC 仅从 System32 加载 `GraphicsCapture.dll`，并将该模块一次性固定到 Server 进程生命周期，以防止已观测到的 COM 释放后回调执行已卸载代码。`wgcRuntimeLifetime="process_pinned_system_module"` 记录该策略。帧、帧池、会话、位图和事件订阅仍按调用关闭；不得用固定等待或额外常驻进程掩盖竞态。该系统模块保持加载，直到进程退出。
- WGC 必须解析系统模块的绝对路径，并在 PIN 前验证已加载模块路径。`GetDeviceRemovedReason` 的任何失败均使 D3D11 设备缓存失效。帧回读仅复制 `ContentSize`；内容超出表面时返回 `frame_content_size_exceeds_surface`，不得返回裁剪或未定义像素。现有截图路由必须记录兼容回退。
- 截图默认启用 1000 ms 最小间隔节流，必须提供 `targetId` 或 `windowHandleHash`，`minimizedStrategy` 默认为 `report_only`（可选 `background_wake`），输出 `route`、`captureReliable`、`backgroundSafe`、`degradedReason`、`intrusiveFallbackRequired`、`foregroundPreserved`、`cursorPreserved`、`windowMinimizedBefore/After`、`windowStateChanged` 与 `wokeFromMinimized`。内存帧和文件采集路径在成功与失败时均须保留全部已记录的唤醒、窗口状态及清理诊断。完整操作的初始／最终最小化端点决定 `windowStateChanged`；缺少样本返回 `null`。再次最小化或最终样本不可用不得覆盖历史 `minimizedWakeApplied` 和 `wokeFromMinimized`。`windowState` 描述采集路径状态，不是最终端点。宿主端点保持不得覆盖唤醒／Provider 的不安全状态。
- `screenshot.capture(includePixels=false)` 不打开 PNG 以准备内联输出。`includePixels=true` 时，DOM 与 Win32 路由在 Base64 准备前最多读取 16 MiB 加一个溢出哨兵字节。打开／读取失败返回 `provider_unavailable`；超限前缀返回 `budget_exceeded`，不得重放截图。错误保留已完成输出的路由、可靠性、回退、唤醒及会话证据。`pngReadFailureReason` 与 `pngReadError` 独立于原始 `degradedReason` 和 WGC 错误。
- `captureOutputCompleted=true` 记录 Provider 已完成 PNG 文件输出，包括仅元数据占位图；不证明目标帧可靠。`pngReadAttempted`、`pngReadCompleted`、`pngBytesRead`、`pngByteBudget` 与 `pngInlinePrepared` 描述本地内联准备。完成要求在预算内读取整个文件；超限的 `pngBytesRead` 是已采样前缀，不是文件总大小。`pngInlinePrepared=true` 不验证客户端交付或应用预期结果。
- 原生 WGC／PrintWindow 捕获分别保留 `captureAttempted`、`captureProduced`、`captureFrameReadbackCompleted`、`captureOutputDelivered` 与 `printWindowFallbackAttempted`。已产出／回读的 RGBA 帧返回完整 `captureFrameDimensions` 与实际 `captureFrameByteCount`，不得使用匹配模板尺寸或压缩 PNG 字节数替代。`captureOutputDelivered` 只描述本地帧交接或实际帧 PNG 输出，不证明 MCP 客户端交付、OCR／匹配成功、新鲜度、资源释放或应用预期结果。
- 默认原生内存帧与 PNG 捕获统一使用 64 MiB 四字节紧密像素平面预算，包括 OCR、图像解算与帧观察／等待的捕获消费者。WGC 在创建帧池前检查 item 尺寸，在 staging 纹理／RGBA 分配前检查实际 `ContentSize`；`PrintWindow` 在 DIB／重采样分配前检查物理输出和目标原生平面。超限返回 `budget_exceeded`，保留 `captureFrameByteBudget`、请求尺寸／字节数和 `overBudgetFrameAllocationAttempted=false`，不得通过裁剪／缩小来适配预算，不写入 PNG。WGC 类型化预算拒绝不得尝试 `PrintWindow`。原生成功与失败均保留选定预算；该字段不证明分配、新鲜度或预期结果验证。未知预算的合成帧返回 `null`；跳过／metadata-only 原生路径不得制造已检查的帧尺寸或预算。默认支持 3840×2160 及精确 4096×4096 RGBA 平面，拒绝 4096×4097 和 8K 平面。此上限不等同于总进程内存、驱动行填充或全部 GPU 分配上限；语义／应用专用路由保持独立。
- 捕获前的输入、目标、几何、唤醒失败和仅元数据路径将上述五项原生阶段标为 `false`。占位 PNG 写入成功仍返回 `captureOutputCompleted=true`，不代表目标帧产出或交付。捕获后的写入失败保留已产出／回读帧证据，并将交付标为 `false`；产出／回读无法确认时保持 `null`。原始失败阶段、预算、清理、唤醒及 false／未知会话样本必须保持不变。回退阶段不得将此前丢弃的 WGC 帧与后续保留的兼容路径结果混为一体。
- 使用 `evidenceLevel=standard` 或 `debug` 保留完整 `data.pngBase64`；摘要格式可能省略像素或仅提供预览。`maxOutputTokens` 仍是输出估算，不截断 standard 数据。证据复制内联诊断，不重复像素。共享的 16 MiB PNG 上限同时适用于自有 Worker 编码，不是 Provider 采集／CDP 解码、进程总内存或序列化 MCP 回执的上限。
- DOM 捕获返回 `captureStage`：`target_validation`、`cdp_capture`、`png_response`、`png_base64_decode`、`png_validation`、`output_directory`、`output_write` 或 `complete`。`cdpRequestWriteAttempted` 与 `cdpCaptureAcknowledged` 分开；后者记录匹配的成功 CDP 回应，不证明图像有效。`pngDataReceived` 表示 data 字符串存在；`pngBase64Decoded` 与 `capturePngByteCount` 记录解码后的压缩 PNG 字节。`pngValidationCompleted` 要求解出首幅 RGBA8 帧并检查流结束（`pngValidationScope="first_frame_rgba8_and_stream_end"`）；空、无效或不完整的 PNG 必须在文件输出前失败。后续动画帧、新鲜度及预期动作保持未验证（`verified=false`、`visualChangeObserved=null`）。
- PNG 解码分别限制解码输出缓冲与首帧归一化 RGBA 平面为 64 MiB，包括灰度／RGB 扩张。超限在分配过大平面前返回 `budget_exceeded`／`png_decoded_plane_budget_exceeded`。`pngDecodeStage="decoded_buffer_budget"` 使用 `pngDimensionsScope="canvas"`；`rgba_normalization_budget` 使用 `first_frame`。`pngDimensions`、`pngDecodedBufferByteCount`、`pngRgbaByteCount` 与 `pngRgbaByteBudget` 保留尺寸、请求分配字节数及上限。解帧前或检查尺寸运算溢出时，RGBA 字节数为 `null`；不得用画布尺寸代替实际返回的首帧尺寸。
- Image `query.region` 可选，使用局部帧像素。省略时搜索全帧；提供值时必须是 object，包含非负 `u32` 整数 `left`／`top` 及正 `u32` 整数 `width`／`height`。Null、错误类型、缺字段、负值／小数、零尺寸和超出 `u32::MAX` 的值返回 `validation_failed`，不得变成全帧搜索或截断坐标。校验位于必需目标字段及 minimized-strategy 校验之后、模板读取／解码及捕获／唤醒之前。有效区域保留与帧求交，空交集无匹配。失败保留对应 `inputPath`、`degradedReason="image_region_invalid"`、`regionValidationAttempted=true`、`regionValidated=false`、`route="none"` 及 false 的捕获／唤醒／模板／dispatch／验证字段，不得保存新目标、建立图像不存在结论或执行 `automation.step` 动作。定位返回区域修复提示，不建议降低匹配分数。
- `target.resolve(kind="image")` 对 `query.templatePath` 与 `query.templateBase64` 的压缩 PNG 数据采用 16 MiB 上限。文件 metadata 使用已打开句柄，随后最多读取预算加一个溢出哨兵字节；metadata 不得代替读取上限。Base64 使用最多预算加一字节的有界输出切片，保留精确边界与 padding 支持。Base64 优先，失败后不得转读文件路径。默认 stdio 行 4 MiB、HTTP body 2 MiB 上限保持不变，内联输入可能先被传输层拒绝；模板上限不放宽传输限制，也不限制进程总内存。
- 模板失败保留 `templatePngSource`、`templatePngStage`（`file_open`、`file_metadata`、`file_read`、`base64_size_check`、`base64_decode`、`png_validation`）及 `templatePngByteBudget`。`templatePngFileBytesReported` 是 metadata 快照；超限 `templatePngBytesRead` 是有界前缀，不是文件总大小。文件进度使用 `templatePngReadAttempted`／`templatePngReadCompleted`；Base64 使用 `templatePngEncodedByteCount`、`templatePngDecodeBufferByteCount`、`templatePngBytesDecoded` 与 `templatePngDecodeCompleted`，未知解码计数为 `null`。Base64 完成不证明 PNG 像素有效。`templatePngValidationAttempted` 区分输入拒绝与 PNG 校验；PNG 错误保留原始代码、消息和平面预算字段。输入失败发生在目标捕获前（`captureAttempted=false`、`verified=false`），返回输入修复提示，不重放捕获或回退输入路由。
- PNG 解码平面预算错误保留 `pngFrameDecoded`、`pngStreamEndValidated`，并返回 `pngRgbaNormalizationCompleted=false`、`pngOverBudgetPlaneAllocationAttempted=false`。RGBA 输入复用解码缓冲，不复制第二幅平面。上限只约束这两类独立管理的平面，不限制进程总内存、解码器内部、压缩 CDP 数据、GPU 内存或后续动画帧。DOM 捕获在 `captureStage="png_validation"` 保留原预算错误码、消息及字段，不创建目录／写文件，不重放捕获或切换输入路由。
- DOM 创建输出目录的错误不得忽略。`captureOutputDirectoryAttempted/Completed` 与 `captureOutputWriteAttempted` 描述 API 进度；只有写入完成才设置 `captureOutputCompleted=true` 和文件 `bytes`。失败保留原始代码／消息、`captureError`、分阶段的 `degradedReason`、实际 `route="dom"`、已解码尺寸与 PNG 字节数，并返回 `captureReliable=false`。写入失败不证明文件残留字节数。不得重放捕获或改用窗口／系统输入。MCP 证据保留捕获及内联阶段，不重复像素。
- 带 `Content-Length` 的 CDP HTTP 响应必须在读取声明的正文字节后完成，不等待对端关闭连接；头部与正文共用既有 16 MiB 响应预算。非法／冲突长度、正文截断及超预算声明返回 `provider_unavailable`，不得触发操作或捕获回退。仅无声明长度且无 chunked framing 的响应保留按 EOF 读取。HTTP 响应完成不建立应用结果、捕获或会话安全验证。
- Chunked CDP HTTP 正文必须在零大小 chunk 及最终 trailer 空行后完成，不等待 TCP EOF。大小行、extension、data、framing CRLF 及 trailer 共用扣除头部后的 encoded-body 剩余预算；超预算 chunk 声明在分配／读取 data 前失败。Data 字节重组后再解码 UTF-8，支持字符跨 chunk 拆分。缺少 framing CRLF、data／trailer 截断及非法 UTF-8 返回 `provider_unavailable`，保留原生读取错误和既有 HTTP GET 截止字段。Chunk／trailer 完成及 JSON 解析不得替代应用或会话安全结果。
- DOM/CDP 键盘动作（`typeText`、`pressKey`、`hotkey`）必须在请求聚焦前校验必需参数。单次按值返回的 `Runtime.evaluate` 重新匹配 selector/text/role，调用选中元素的 `focus({preventScroll:true})` 并读取 `document.activeElement`，确认后才发送 `Input.*`。`domFocusRequestAttempted` 记录求值尝试，`domFocusResultReceived` 记录成功协议结果（可含脚本异常），`domFocusCallAttempted` 记录已知 JavaScript 聚焦调用，`domTargetFocused` 记录目标聚焦采样，`domFocusChanged` 比较活动元素端点；未知观测保持 `null`。目标缺失／不可聚焦、焦点重定向及非法／未知聚焦结果必须阻止键盘原语并保留错误，不回退点击或系统输入。聚焦确认后输入失败保持部分／未确认派发，不得报告零派发。采样与后续 CDP 输入不是原子操作，不证明节点身份持续不变或编辑／快捷键结果；动作保持 `verified=false`，必须独立读回状态。
- DOM/CDP `pressKey`、`hotkey` 必须在请求聚焦前映射完整键列表。有界 Windows 键名词表提供规范 DOM `key`、物理 `code`、Windows／native 虚拟键码和左右 `location`。不支持的键名及非字符串／空数组成员在聚焦或输入前返回 `validation_failed`，不得静默丢弃非法成员。修饰位跟随请求前缀及逆序释放；四组计数保留重叠左右键或重复 token，不重新扫描前缀。已映射可打印 ASCII 与 Enter 使用携带文本的 `keyDown`，Shift 按固定 US 键位调整 key 及文本，`unmodifiedText` 保留 Shift。Ctrl／Alt／Meta 组合及非打印键保持 `rawKeyDown`，`keyUp` 不得携带文本。本路径不检测当前键盘布局、CapsLock 状态或 IME；任意 Unicode 插入使用 `typeText`。确认、键元数据及聚焦采样不验证预期编辑／快捷键结果或持续会话安全。
- Hotkey combo 解析保留每个经 trim 的 `+` 分隔片段。DOM/CDP 及 Win32 后台 `action.interact` 必须在聚焦或唤醒前通过完整键列表校验拒绝空片段。Win32 后台 `keys` 必须为非空字符串数组，不得丢弃非法成员，提供了非法 `keys` 时不得回退到 `combo`。校验返回 `validation_failed`，不尝试键盘派发、捕获或唤醒，结果字段及工具 schema 不变。
- CDP `pressKey`／`hotkey` 必须保留已确认或可能已写入的按下前缀。主序列失败时仅对该前缀执行一轮逆序清理，不得释放或按下未尝试的键；未确认的抬起仍待释放，其修饰计数必须保留给后续清理事件，包括重叠左右键或重复修饰 token。清理不得继续按下、再次聚焦或采用系统输入。`cleanupAttempted`、清理原语尝试／确认、`cleanupDispatchAcknowledged`、`pendingReleaseCount` 和 `cleanupErrors` 与原始派发／错误分开报告；`pendingReleaseCount` 统计未确认抬起，不代表已知仍按住的键。确认清理后仍保持 `inputStateVerified=false`、`verified=false`；这些既有清理字段进入成功 data／evidence 及失败 evidence，MCP schema 不变。

- CDP `click`、`rightClick`、`doubleClick`、`longPress`、`drag` 必须仅跟踪本动作已确认或可能写入的按钮按下、最后指针位置及 `clickCount`。左／右／中键按住掩码为 `1`／`2`／`4`，释放使用 `buttons=0`；明确的命令写入前失败不得创建待释放按钮或更新其位置。主序列失败时，使用保留位置、原按钮及 `clickCount` 至多尝试一次释放，不得继续拖拽／双击、请求聚焦或采用系统输入。既有清理字段与原始错误、主派发计数分开；`pendingReleaseCount=0` 仅表示没有未确认的释放，不表示独立验证了输入状态，仍保持 `inputStateVerified=false`、`verified=false`。时长、步数及默认按钮行为不变。

- 每个 CDP WebSocket 原语在地址尝试、升级握手、命令写入、通知、分片及 Ping/Pong 间共享一个单调 2500 ms 传输截止时间。底层读写使用剩余预算，既有字节、header、frame、message 上限仍生效；底层命令写入前的截止／配置失败返回 `cdpRequestWriteAttempted=false`，已尝试写入仍允许部分派发。失败调用证据保留原始错误，并添加 `cdpCallTimeoutMs`、`cdpCallElapsedMs`、`cdpCallDeadlineExceeded`；最后一项仅记录单调截止是否到达，不认定原始错误的原因。这些字段表示失败原语，不表示整个动作／清理耗时、预期应用结果或持续会话安全；后续清理使用独立有界调用，失败的指针／键盘清理在 `cleanupErrors` 内保留自身调用字段，不覆盖主调用证据。本策略不构成调度／CPU／地址解析的硬截止，也不限制整个多原语动作。
- 每个 CDP HTTP JSON GET 在地址尝试、请求写入、header 及 Content-Length／chunked／EOF body 读取间共享一个单调截止时间。底层读写使用剩余预算，解析成功也必须通过最终截止检查；普通请求为 2500 ms，发现对 `/json/version` 和 `/json/list` 分别使用调用方提供的单请求超时，不是一次全端口扫描的总截止。既有 16 MiB 响应上限、状态码及 framing 检查不变。HTTP 失败保留原始错误以及 `cdpHttpRequestWriteAttempted`、`cdpHttpTimeoutMs`、`cdpHttpElapsedMs`、`cdpHttpDeadlineExceeded`，最后一项仅观测时钟，不认定错误原因。写入标志在底层 GET 写入前为 false；true 允许部分网络交付，不表示发生了 WebSocket 命令或应用变更。这些字段描述一次失败 GET，不表示完整发现扫描、DOM 动作或已验证的应用结果；截止不会中断调度、地址解析或 CPU 工作，也不证明持续会话安全。
- `action.interact` 仅在完整 Provider 确认或消息序列完成后返回 `dispatched=true`，不表示应用已处理。Provider 错误可返回 `dispatched=null` 和 `partialDispatchPossible=true`；重试前必须读取目标状态。当前通用交互路由返回 `verified=false`。
- `action.click`、`action.scroll`、可选 `action.setValue` / `action.select` 及其 UIA/DOM/CDP/Maa Provider 必须保持相同的派发与结果区分。实际动作路由为 `uia-semantic`、`dom-script`、`cdp-input` 或 `win32-bg-message`（旧版兼容适配器另报 `adapter="maa"`）。`dispatchStage` 为 `before_dispatch`、`not_dispatched`、`partial_or_unconfirmed` 或 `acknowledged`；`dispatchPrimitiveAttempts` 统计适配器原语调用，`dispatchPrimitiveAcknowledgements` 统计确认数，两者均不验证预期结果。
- UIA `action.interact(typeText)`、`action.setValue` 和隔离 `setValue` 在一次写入前后立即从同一 ValuePattern 采样（`verificationMethod=uia_value_readback`）。每次采样都禁用 UIA 默认属性值，只有明确返回 `IsPassword=false` 才读取。`valueReadBefore` 和 `valueReadAfter` 分别报告 `observed`、`protected_control`、`protection_unknown`、`read_failed` 或 `missing_value`。空指针 BSTR 按缺失处理，已分配的空串可验证清空。回执不包含采样原文。
- `valueChangeObserved` 比较前后样本，`expectedValueObserved` 按 UTF-16 序列精确比较后样本与请求值。所需样本缺失时对应字段为 `null`。`valueVerified=true` 要求写入已确认且后样本匹配，隔离路径还要求写入后窗口身份复核通过。读回不符或不可用时，保留派发状态，不重试、不回退。`verified=false`、`visualChangeObserved=null` 保持不变，匹配不证明因果、持久化或业务成功。
- UIA `action.click`、语义 `action.interact(click)` 和隔离 `invoke` 在重新定位的 `CheckBox` 支持 `TogglePattern` 时优先使用该模式。其他控件仍优先使用 `InvokePattern`。`uia_toggle_readback` 在同一模式上读取 `toggleStateBefore` 和 `toggleStateAfter`，取值为 `off`、`on`、`indeterminate`，缺失或无效时为 `null`。`toggleChangeObserved` 需要两个有效样本。`toggleChangeVerified` 要求调用收到确认且前后状态不同，隔离路径还要求操作后窗口身份复核通过。验证仅限状态切换，`verified=false`。自有复选框首次实测仅返回 API 回执，修正路由后 `--toggle-readback-fixture` 读回 off → on → off，独立 `BM_GETCHECK` 读数为 0 → 1 → 0。
- UIA `action.scroll`、语义 `action.interact(scroll)` 和隔离 `scroll` 在滚动序列前后读取请求轴的位置（`verificationMethod=uia_scroll_percent_readback`）。`scrollPercentBefore` 和 `scrollPercentAfter` 取值 0–100，读取失败、越界或不可滚动时为 `null`。`scrollChangeObserved` 和 `expectedScrollDirectionObserved` 需要两个有效样本。`scrollDirectionVerified` 要求所有步骤收到确认且实际移动方向符合 `scrollDirection`，隔离路径还需复核窗口身份。验证范围不包括移动距离。`--scroll-readback-fixture` 中首个可见项索引为 0 → 2 → 0，到顶再向上滚动时收到确认但位置未变，`scrollDirectionVerified=false`。
- `action.interact(scroll)` 仅在两轴均省略时默认使用 `(deltaX, deltaY) = (0, -120)`。只传一个轴时另一轴为零。只传 `deltaX=0` 时不派发。UIA 根据正负方向滚动三个小步，两轴均非零时在派发前返回 `validation_failed`。Win32 后台消息和 CDP 支持双轴。
- `dom.find` 与 `target.resolve(kind="dom")` 必须在发起 `/json/list` 或 WebSocket 连接前校验 `selector`、`text`、`role` 至少一项非空。`dom.find` 与 `dom-script` 语义动作（`click`、`scroll`、`setValue`、`select`）共用相同的 `(selector, role, text)` 元素过滤逻辑；`dom-script` 目标查询全空时在 CDP 派发前返回 `validation_failed`（`dispatched=false`、`dispatchStage="before_dispatch"`）。只读 DOM 解析采样前后台／光标端点，设置 `route="dom"`、`dispatched=false`、`verified=false`、`visualChangeObserved=null`、`minimizedWakeAttempted/Applied=false`，并在 `data` 与 `evidence` 中同步记录 `domPageMatched`、`domEvaluateAttempted`、`domEvaluateResultReceived`。JavaScript `exceptionDetails` 及缺失／非对象 `Runtime.evaluate` 返回值必须返回 `provider_unavailable`（`dom_query_script_exception` 附 `providerScriptError`，或 `dom_query_response_invalid`），且 `observationCompleted=false`、`observationStatus="unavailable"`；`/json/list` 未匹配页面返回 `target_not_found`（`dom_page_not_found`、`observationCompleted=false`、`observationStatus="unavailable"`）；仅页面内求值完成且返回 `null` 时才返回 `target_not_found`、`observationCompleted=true`、`observationStatus="not_found"`。
- 修改 API 调用前失败、首次 `PostMessageW` 被拒绝或 DOM 明确返回修改前失败时，输出 `dispatched=false` / `partialDispatchPossible=false`。UIA 修改调用失败、展开后查找失败或 CDP 命令写入尝试后的失败必须保留 `dispatched=null`、部分执行证据和原始错误。`cdpRequestWriteAttempted=false` 表示 CDP 命令尚未写入；JavaScript 异常保留在 `providerScriptError`。`PostMessageW` 成功仅确认进入队列。这些旧版/语义 Provider 记录最小化状态变化和会话端点观测，但不请求唤醒（`minimizedWakeAttempted=false`）。
- 显式后台消息引擎同样保留原动作的原语尝试／确认数及错误路径会话观测。首条消息被拒绝返回 `dispatched=false`；后续消息失败保留 `dispatched=null` 和原始错误。`win32Message` / `win32Error` 标识队列拒绝；权限拒绝、无效目标和其他 Provider 错误使用不同代码。空／广播目标在派发前被阻止。
- Win32 后台 `action.interact` 的屏幕和顶层客户区输入均为物理像素；DOM/CDP 保持应用专用坐标。后台／原生 Maa 消息同样编码物理像素（`messageCoordinateUnits="physical_pixels"`）：指针使用实际接收窗口客户区，滚轮使用物理屏幕坐标。`clientPoint`、`fromClient` 和 `toClient` 描述发送端编码的物理坐标，不是独立观察到的接收方原生坐标。原始与清理投递使用调用级 PMv2 发送线程上下文；Win32 将受支持的鼠标消息转换为接收方 DPI 单位。Provider 不得预先将这些值缩放为接收方原生逻辑单位。
- 消息作用域报告 `messageDpiAwareness`、`dpiContextRestored` 和 `messageSequenceCompleted`。进入失败返回 `provider_unavailable` / `message_dpi_context_unavailable`、`dpiContextRestored=null`，且无原始或清理投递。完整序列之后恢复失败返回错误，仍保留 `messageSequenceCompleted=true`、`dispatched=true`、确认计数、`backgroundSafe=false` 和 `verified=false`。序列失败保留原始错误与清理证据；额外的恢复失败记录在 `dpiContextError`。上下文恢复不得丢弃或重试已确认的操作。
- 请求的视觉比较在 Provider 错误后停止。保留的基准帧返回 `verification.status="not_performed"`；派发已确认时使用 `reason="provider_failed_after_dispatch"`，其他派发失败保留 `reason="action_dispatch_failed"`。两种路径均不得伪造后续帧、视觉变化或已验证结果。
- 编码消息坐标必须落在有符号 16 位范围（`-32768..32767`）。越界返回 `validation_failed` / `message_coordinate_out_of_range`，保留原始 `messagePoint`、`messageCoordSpace`、`messageCoordinateUnits` 和 `messageCoordinateRange`，已派发原语数为 0；不得截断或夹取坐标。拖拽两端必须在起点接收窗口的物理坐标系内、DOWN 前验证。非零屏幕滚轮越界在唤醒/采帧前拒绝；客户区/子窗口转换可在显式唤醒后失败，必须保留状态变化。零增量滚轮不编码消息。
- 原动作和清理投递均采样接收窗口最初的线程／进程（`targetIdentityScope="thread_process"`）。身份缺失或变化阻止实际投递，返回 `targetIdentityMatched=false`、`targetIdentityCheckPhase`（`prepare`、`dispatch` 或 `cleanup`）和 `failedPrimitivePostAttempted=false`；实际尝试后队列拒绝返回 `true`。原语尝试数包含被身份检查阻止的调用。采样与 PostMessage 不是原子操作，不证明 HWND 代际。原生 Maa 共享消息序列与释放机制，保留原顶层接收窗口及两消息点击。
- 消息序列失败时，对已确认按下但未确认松开的输入，按逆序至多追加一次目标窗口释放尝试。清理检查原目标线程／进程，不使用系统输入、不激活目标。`cleanupPrimitiveAttempts` / `cleanupPrimitiveAcknowledgements` 与原动作计数分开；未执行清理时 `cleanupDispatchAcknowledged=null`。`pendingReleaseCount` 统计仍未确认的释放，不表示测得的应用键／按钮状态。清理错误保留在 `cleanupErrors`；清理成功不得清除原错误，也不得设置 `inputStateVerified=true` / `verified=true`。线程／进程身份不证明 HWND 代际。
- 拖拽坐标始终使用起点接收窗口的客户区，即使终点位于另一子控件之上。失败时使用最后确认的鼠标位置释放。普通 `WM_KEYDOWN` / `WM_KEYUP` 的 context 位为 0，包括 Ctrl+Alt 组合；兼容性和应用接受状态仍须按应用验证。
- 零滚轮增量是成功的无操作：`noOp=true`、`noOpReason="zero_scroll_delta"`、`dispatched=false`，原动作原语调用数为 0。它不唤醒最小化目标，也不采集验证帧；请求视觉检查时返回 `verification.status="not_performed"` / `reason="action_not_dispatched"`。
- 显式 Win32 后台路由必须保留 `x`、`y`、`toX`、`toY`、`deltaX`、`deltaY`、`durationMs`、`steps` 和 `verifyDelayMs` 的整值 JSON 数字，包括滚轮增量 `0.0`。仅缺省的可选参数使用默认值。小数、null、错误类型或越界设置在唤醒／派发／采集前返回 `validation_failed`；坐标和时长 Schema 范围保持不变。有符号 16 位消息坐标检查与 Provider 时序限制独立保持。参数保留不证明应用已接受操作。
- MCP 对 `action.interact` 的 Schema 拒绝保留 `inputPath`、零原语尝试／确认、`dispatched=false`、`captureAttempted=false`、`captureProduced=false`、`visualChangeObserved=null` 和 `verified=false`。Runtime 后台输入拒绝保留同样的未投递／未采集阶段，不伪造无法观测的目标状态。
- `verifyVisualChange=true` 仅对成功的显式后台消息操作执行帧观测。`verifyDelayMs`（20–1000，默认 80）和 `verifyMinChangeRatio`（0.0001–1，默认 0.001）控制前后帧比较。`visualChangeObserved` 和 `verification.method="frame-diff-observation"` 不得使 `verified=true`；动画或尺寸变化可以独立于请求动作发生。采集错误与回退路由保留在 `verification` 中。
- 操作前后必须取得同一路由的两帧可靠画面才可比较。切换路由时，即使 `captureReliable=true` 也返回 `verification.status=unavailable`、`verification.reason=capture_route_changed` 和 `verification.observationCompleted=false`。同路由存在不可靠帧时原因是 `capture_unreliable`。两种情况都保留 `beforeCapture`、`afterCapture` 和派发结果，`visualChangeObserved`、`resized`、`changedPixels`、`changedRatio` 均为 `null`，`verified=false`。
- `foregroundPreserved` 和 `cursorPreserved` 为端点比较（`true` / `false` / 无法采样时的 `null`）。截图和交互仅在允许的后台路由且两项比较均为 `true` 时返回 `backgroundSafe=true`。观测变化记录为 `sessionObservationReason`；端点变化本身不证明由用户还是 Provider 导致。
- `action.interact` 的 Provider 采样区间与外层路由端点比较不同时，`providerObservation` 必须保留原始会话与窗口状态采样。外层端点保持不得抹去内部已观测到的变化。
- `action.interact(verifyVisualChange=true)` 的 `verification.beforeCapture`、`verification.afterCapture` 和 `verification.error.evidence` 中，每个已记录样本都必须确认 `backgroundSafe=true`。任一样本缺少该标志或未确认安全，动作顶层均返回 `backgroundSafe=false`。未执行的截图不增加限制。外层前台和光标端点、原始样本、派发及预期结果验证分别保留。
- `action.interact` 根据动作首尾的最小化状态计算 `windowStateChanged`，缺少任一端点时返回 `null`。已记录的唤醒结果保留在 `minimizedWakeApplied` 和 `wokeFromMinimized`，即使窗口再次最小化也保留。未请求唤醒时，观察到窗口恢复可同时返回 `wokeFromMinimized=true` 和 `minimizedWakeApplied=false`。
- 旧工具 `action.click`、`action.scroll`、`action.setValue` 和 `action.select` 在成功及失败时均报告包装器完整调用区间的会话／最小化端点；不同的 Provider 区间保留在 `providerObservation`。已知 `backgroundSafe=false` 不得被外围保持端点提升，原始派发、清理及错误证据保持不变。状态变化不建立变化原因或验证请求动作。
- Win32 后台指针命中最多下降 16 级子窗口。深度 16 的叶窗口仍可使用；若还有更深子窗口，必须在任何消息原语前返回 `provider_unavailable` 和 `degradedReason="child_hit_test_depth_exceeded"`。失败经 action-evidence 复制及全部证据级别保留 `childHitTestDepth`、`childHitTestDepthLimit`、`childHitTestTruncated=true`、零原语尝试／确认、`dispatched=false`、`verified=false` 和未回退状态。坐标转换失败不得重试为祖先命中。UIA／CDP 路由及应用兼容性边界保持不变。
- `target.resolve(kind="text"|"ocr"|"image")`、`automation.step.resolve.query` 以及 `observe.waitFor` 的原生 text/image 条件或 `frame_changed` 查询接受可选 `query.minimizedStrategy`，仅允许 `report_only` 或 `background_wake`，缺省为 `report_only`。先校验必需目标字段，再在采集前解析策略；image 路径须在模板读取／解码前解析。非法值返回 `validation_failed`，零采集尝试且不读取／解码模板。UIA/DOM 路径不得因该查询选项唤醒窗口。`observe.snapshot` 与默认预算采集保持 `report_only`。
- 原生 UIA 的 `query.index` 为匹配项的零基索引，仅缺省时使用默认值 0。`1` 与 `1.0` 必须选择相同索引，显式值必须是可由宿主 `usize` 表示的非负整数。非法值在 COM 初始化／窗口查找前返回 `validation_failed`，保留 `inputPath="$.query.index"`、`requestedIndexType`、`uiaInitializationAttempted=false`、`uiaSearchAttempted=false`、`targetResolved=false`、已访问节点 0 及未采集／投递／验证证据。standard 保留原始 `requestedIndex`，summary 保留类型并按既有规则将数组转换为 `requestedIndexCount`。规范化后的 `requestedIndex` 在成功及初始化／查找失败中保持，`target.resolve(kind="uia")` 将成功值同步到 data／evidence。共享 query Schema 保持开放，其他路由不新增索引语义，遍历上限保持不变；保留索引不验证应用结果。
- `target.resolve.timeoutMs` 与 `automation.step.resolve.timeoutMs` 使用整数 Schema，范围为 50–5000 ms，仅缺省时使用默认值 800 ms。`50.0` 等整值 JSON 必须保留请求预算。显式非法值在解析器查找、模板读取／解码、采集、唤醒或目标存储前返回 `validation_failed`，保留 `inputPath`、`route="none"`、`resolverAttempted=false`、`targetResolved=false`、`targetStored=false` 及未采集／投递／验证阶段。直接 `target.resolve` 的成功／失败 evidence 和成功 data 保留规范化 `timeoutMs` 与 `timeoutScope`：`uia_search` 表示 UIA 遍历预算，其他路由显式标记 `not_applied`，其既有 Provider 预算保持不变。不得将该设置表述为端到端截止时间或同步 COM／原生调用的取消能力。
- `target.resolve` 与 `automation.step.resolve` 统一对齐 `kind`（`uia`／`dom`／`text`／`ocr`／`image`／`point`／`window-region`）、顶层 `windowHandleHash`、`sessionId`、`bounds` 与 `guardBounds` 的目录 Schema 及派发前校验。`ValidatedBounds` 要求封闭 `{ left, top, width, height }` 对象、有限数值及有限 `left + width`／`top + height` 终点（`window-region` 要求正 `width` 与 `height`；`point` 与 `guardBounds` 允许零或正 `width` 与 `height`），并规范化整值 JSON 浮点。未知顶层字段、非字符串或不受支持的 `kind`、顶层与 `query.windowHandleHash` 冲突、非法 `bounds` 或 `guardBounds` 以及越出 `guardBounds` 的 `bounds` 均在解析器查找、采集、唤醒或目标写入前返回 `validation_failed`，附带 `inputPath`、`degradedReason`、`route="none"`、`resolverAttempted=false`、`targetResolved=false`、`targetStored=false`、`captureAttempted=false`、`dispatched=false` 与 `verified=false`。已解析的 `point` 与 `window-region` 目标记录 `resolverAttempted=true`、`targetResolved=true`、`targetStored=true`、`guardBoundsChecked`、`withinGuardBounds` 及 `dispatched=false`、`verified=false`；零宽高 `point` 目标保留精确点坐标供点位消费方读取。
- Provider 选择器与派发前参数校验阻断静默类型回退、前台误扫与文件读取穿透：`UiaQuery` 在 COM 初始化及 `GetForegroundWindow` 根回退前拒绝非字符串的 `windowHandleHash`、`name`、`automationId`、`controlType`、`className`、`runtimeIdHash` 及显式空白 `windowHandleHash`（`uiaInitializationAttempted=false`、`uiaSearchAttempted=false`）；`dom.find` 与 `target.resolve(kind="dom")` 在本机回环 HTTP `/json/list` 或 WebSocket 连接前拒绝 `dom.find` 未知字段及非字符串 `selector`、`text`、`role`、`pageId`、`pageUrl`、`pageTitle`（`domPageMatched=false`、`domEvaluateAttempted=false`）；WinRT OCR 在窗口采集或唤醒前校验 `windowHandleHash`、`text`、`name`、`language`、`matchMode`（仅允许 `contains` 或 `exact`）、`caseSensitive` 及可表示为 `usize` 的整值 `occurrence`（`captureAttempted=false`、`minimizedWakeAttempted=false`、`ocrRecognitionCompleted=false`、`ocrResultDelivered=false`）；图像模板解码对非字符串或空白 `templateBase64` 立即在 `$.query.templateBase64` 失败，绝不穿透读取 `templatePath`（`templatePngReadAttempted=false`、`captureAttempted=false`）；`action.interact` 在 `intrusive_action_preflight`、唤醒或派发前前置校验顶层字段、`action` 枚举、`windowHandleHash`、`verifyVisualChange`、`verifyDelayMs`、`verifyMinChangeRatio` 及 `executionMode="intrusive"` 动作参数契约；`observe.waitFor` 拒绝未知字段、不受支持的 `condition`、非对象 `query`、非法或冲突 `windowHandleHash`、`eventFallbackMs < intervalMs` 及非法窗口选择器，并附带 `inputPath`、`captureAttempted=false`、`dispatched=false`、`matched=false`、`conditionVerified=false` 与 `verified=false`。
- 原生 UIA 搜索在 root 解析及 walker 初始化完成后保留可选 `uiaSearchTiming`：`budgetMs`、`rootResolutionMs`、`walkerInitializationMs`、`traversalMs`、`elapsedMs`、`budgetExpiredBeforeTraversal`。其 `scope` 不含 COM 初始化与目标读回；早期初始化／root 失败不得伪造已完成阶段耗时。耗时为完整毫秒数，阶段求和不得作为精确截止时间判断；`budgetExpiredBeforeTraversal` 比较实际遍历入口时刻。Runtime data／evidence、summary／standard 格式及 smoke 详情保留已知零耗时和预算耗尽状态。计时不证明此前失败原因、应用结果或硬取消。窗口哈希查找必须匹配哈希及可见性，不读取未使用的标题、几何、进程或虚拟桌面元数据；显式 window-info／list 消费者保持这些读取。
- `observe.waitFor.timeoutMs`、`intervalMs`、`eventFallbackMs` 与 `channelThreshold` 使用整数 Schema，范围与默认值保持不变。`100.0` 等数值为整数的 JSON 必须保留原值，仅缺省字段使用默认值。非整数值、null、错误类型或越界设置在等待／采集前返回 `validation_failed`，不得截断、夹取或改用默认值。原生 `eventFallbackMs` 仍要求不小于 `intervalMs`；`minChangeRatio` 保持小数比例。
- `observe.waitFor(condition="frame_changed")` 使用 `frameWaitObservationScope="capture_samples"` 保留捕获序列证据。`windowMinimizedBefore` 是首个捕获的初始采样，`windowMinimizedAfter` 是末次捕获的最终采样；`windowStateChanged` 表示两端净变化，端点缺失时为 `null`。`windowStateChangeObserved` 记录捕获内部或相邻捕获端点间的任何已采样变化，首尾状态相同时仍可为 `true`；缺失采样不得伪造 `false`。唤醒尝试／已应用标志与 `wokeFromMinimized` 保留已记录历史。唤醒诊断使用 `wakeObservationScope="latest_recorded_wake_attempt"`；后续失败唤醒必须替换较早成功诊断。前台／光标采样保守合并：已知 `false` 优先，其余未知样本保持 `null`；后续保持样本或外层端点不得提升 `backgroundSafe=false`，不一致的累计采样保留在 `providerObservation`。`beforeCapture` 保留原始基线，`afterCapture` 保留原始末次捕获及失败代码／消息；末次捕获阶段／原生诊断与此前的 `lastObservation` 独立保留。只有基线的超时返回 `observationCompleted=false`、`visualChangeObserved=null`；已完成比较分别报告像素／几何变化与 `conditionVerified`。所有帧等待返回 `dispatched=false`、`verified=false`。这些是采样观测，不验证持续会话安全、新帧或应用预期结果。UIA／窗口等待及捕获／输入路由保持不变。
- `frame_changed` 只比较与首帧采集路由相同的样本。其他路由的样本记录 `comparisonSkippedReason=capture_route_changed`、`observationCompleted=false`，`visualChangeObserved`、`resized` 和 `diff` 为 `null`。等待沿用原始基线和截止时间，后续匹配、失败及超时均保留累计跳过次数 `routeMismatchCount`。唤醒、前台和光标观测包含被跳过的样本。
- 原生 text/image `observe.waitFor` 查询使用固定的非空窗口哈希时，返回 `visualWaitObservationScope="fixed_window_provider_samples"`。窗口状态端点、已观察变化、唤醒历史和前台／光标样本复用帧等待的保守累计规则，但范围是完整 Provider 读取。`firstVisualObservation`／`latestVisualObservation` 保留原始首末 Provider payload，失败时包含原始错误代码／消息；原始字段缺失保持缺失，Provider 读取不得暗示已发生捕获。顶层捕获诊断描述末次读取；终端 Provider 失败保留原始阶段／错误及此前已处理的 `lastObservation`。最新真实唤醒诊断替换旧诊断。后续安全样本或外层端点不得提升累计的 `backgroundSafe=false`；已知 `false` 优先，其余未知会话样本保持未知。这些等待返回 `dispatched=false`、`verified=false`、`visualChangeObserved=null`；只有已完成的匹配观察才能设置 `conditionVerified=true`。UIA／窗口等待及捕获／输入路由保持不变。采样累计不证明持续会话安全、新帧或任意应用兼容性。
- `observe.start.ttlMs` 使用整数 Schema，范围为 1000–1800000 ms，仅缺省时使用默认值 300000 ms。`1000.0` 等整值 JSON 必须保留请求寿命。小数、错误类型及越界值在窗口枚举、原生订阅和会话存储前返回 `validation_failed`；拒绝保留 `inputPath`、`sessionStored=false`、`windowEnumerationAttempted=false`、`nativeUiaSubscriptionAttempted=false` 及未采集／投递／验证阶段。
- `observe.start.windowHandleHash`、`hints.windowHandleHash` 和 `observe.snapshot.windowHandleHash` 一旦提供就必须是去除首尾空白后非空的字符串。仅省略显式目标时允许使用提示目标。无效值在枚举窗口、订阅、读取原生事件或采集帧之前返回 `validation_failed` 和 `inputPath`，会话游标及帧基线保持不变。
- `window.list.limit` 使用整数 Schema，范围为 1–200，仅缺省时使用默认值 50。`1.0` 等整值 JSON 保留请求枚举预算；显式非法值在枚举前返回 `validation_failed`，保留 `inputPath="$.limit"`、`route="none"`、`windowEnumerationAttempted=false`、`observationCompleted=false`、未采集／投递／验证阶段及 `visualChangeObserved=null`。成功结果将原生 `route`、`truncated`、`observationCompleted`、`enumerationScope` 同步到 data 与 evidence，summary 响应保留这些标量。枚举完成不验证应用结果，必须保留 `dispatched=false`、`verified=false`；失败或截断不得证明窗口不存在。
- `observe.events.cursor` 和 `limit` 使用整数 Schema：cursor 下限／默认值为 0，limit 范围 1–100、默认值 25。`1.0` 等整值 JSON 必须保留请求位置与页大小，仅缺省字段使用默认值。负数／无法表示的 cursor、小数、错误类型及越界 limit 在会话查找、窗口刷新或原生事件消费前返回 `validation_failed`。
- `observe.events` 仅在本页包含帧事件时返回 `evidence.frameReceipts`，以原始 `seq` 为键。摘要模式保留各帧已有的采集路由、错误、基线或变化状态、唤醒及会话观测。外层前台和光标观测仅描述本次读取。读取事件不派发操作，也不验证预期结果。
- 分页拒绝保留 `inputPath`、`windowRefreshApplied=false`、`nativeEventBufferDrained=false`、采集 attempt／production false 和 `verified=false`。无符号整数 cursor 不经过浮点转换；整值浮点必须可由原生序列索引表示。有效 cursor 仍按保留缓冲区裁剪，未来位置返回位于当前末尾的空页。缓存事件分页不消费事件，也不验证应用结果。
- OCR、图像匹配、UIA 搜索和 `observe.waitFor` 保留捕获路由、可靠性、回退错误、窗口状态及会话观测。OCR/image 外围保守合并内外 foreground/cursor 样本：已知 `false` 优先，其余 `null` 保持未知；外层 `true` 不得提升内层未知／变化样本或 Provider 不安全状态。内容不存在必须依据 `observationCompleted=true` 且 `observationStatus="not_found"`；窗口缺失、采集／唤醒／识别失败、属性读取失败或搜索截断不得证明内容不存在。等待条件满足时返回 `conditionVerified=true` 和 `verified=false`，仅证明观察到该条件，不验证原因或此前动作。超时保留 `lastObservation`。同步原生 Provider 调用在返回后检查截止时间，`timeoutMs` 不能强制取消该调用。
- `observe.snapshot(includeFrameDiff=true)` 必须提供窗口哈希或会话提示。捕获和哈希计算在 Runtime 状态写锁之外执行。首帧或切换目标必须重新建立基线；捕获失败必须清除基线并记录 `frame_capture_failed`。请求的帧采集失败返回错误，并保留已刷新的窗口元数据、`frameObservation` 和 `deltaEvents`；缓存读取不重试截图。所有帧尝试（含失败）计入 `screenshotsStarted`。基线和帧变化始终保持 `verified=false`；尺寸变化返回 `diff=null`，不得伪造像素差分统计。
- `observe.snapshot.minimizedStrategy` 每次调用默认 `report_only`。显式 `background_wake` 要求 `includeFrameDiff=true`，仅允许为本次采集尝试非激活恢复。恢复会改变窗口状态，不能保证画面新鲜度。`frameObservation` 记录实际唤醒、窗口状态和会话观测。缓存读取不会唤醒目标。
- `observe.snapshot` 和 `observe.events` 在会话查找或刷新写入失败时返回 `degradedReason=observation_session_unavailable`。采样前失败明确记录未尝试采集帧或唤醒。采样后写入失败时，`frameObservation` 保留采集和唤醒记录，并标记 `observationStatus=session_unavailable`、`visualChangeObserved=null`。
- `observe.snapshot` 在 `evidence.frameObservation` 保留帧报告，覆盖 `summary`、后续会话过期及原生 UIA 事件读取失败。外层错误保留自身的路由和诊断。已有帧报告时，快照仅在该报告确认 `backgroundSafe=true` 且外层前台及光标端点保持时才可报告安全。快照返回 `dispatched=false` 和 `verified=false`。
- `observe.snapshot` 在同一目标的 `captureRoute` 改变时重建基线，即使哈希相同也返回 `baselineReset=true`、`baselineResetReason=capture_route_changed`、`previousCaptureRoute` 和 `visualChangeObserved=null`。下一帧沿用新路由时恢复比较。路由切换测试使用合成样本，真实应用截图尚未验证。
- 窗口摘要返回 `windowSummaryComplete`，范围仅限可见且有标题的顶层窗口。枚举失败保留此前摘要和事件；截断摘要不得证明 `window_closed`，此前摘要不完整时的新条目标记为 `window_observed`，不得标记为 `window_opened`。这些事件表示枚举范围内成员变化，不证明窗口实际创建或销毁。未知前台窗口采样标记为不可用/新观察，不得标记为已确认的 `active_window_changed`；后续帧捕获不得刷新此前窗口采样的时间戳。
- 窗口摘要保留每个窗口的几何可用性和错误。`window_bounds_changed` 要求两个已知矩形；缺失和恢复使用 `window_bounds_unavailable` / `window_bounds_observed`，保持 `verified=false`。成员枚举完整不代表几何完整，几何缺失／恢复不得报告为窗口移动。
- `observe.start(includeUiaEvents=true)` 必须通过 `windowHandleHash` 或 `hints.windowHandleHash` 指定目标；直接参数优先。订阅仅覆盖该目标的 UIA 子树，不回退到桌面根、不唤醒窗口、不使用系统输入。默认 `includeUiaEvents=false` 不创建事件线程。注册失败返回原始错误、实际 `route="uia-native-events"` 和会话／最小化状态观测，不静默回退。
- 原生 UIA 注册使用按需创建、进程共享的单个 MTA 线程；全部 Add/Remove 在该线程执行。最多保留 64 个注册目标和 64 条待处理命令，启动及命令确认期限为 2 秒，不能强制中止 COM 调用。启动失败在进程内缓存；健康查询不得另起线程重试。线程在最后一个订阅关闭后仍保留至进程退出；`provider.health` 返回注册／清理状态、`inFlightCommand` 和已停止的线程状态，`heavyProvidersAutoStarted=false` 与已启动的驻留线程状态分开报告。
- 原生订阅 TTL 从工作线程初始化及注册前开始计算，确认不得续期。取消检查返回 `eventStage`：`before_registration`、`before_structure_handler`、`after_structure_handler`、`after_registration` 或 `registration_reply`。已过期／取消的确认必须返回失败，不得报告订阅成功。失败先释放最终 lease，再采样清理诊断，保留原始错误和注册／移除计数。清理调度失败必须可观察；调度成功不证明 handler 已移除。不重放注册、不唤醒窗口、不回退输入路由。
- `nativeUiaEvents.cancellationReason` 记录首次观察到的取消触发：`session_ttl_expired`、`subscription_cancelled`、`explicit_close`、`lease_released`、`registration_failed`、`registration_queue_failed`、`registration_outcome_unconfirmed`、`registration_reply_abandoned`、`worker_stopped` 或 `handler_cleanup`；未取消时为 `null`。后续过期、失败或清理不得覆盖它。`ttlExpired` 与 `ttlRemainingMs` 独立记录快照时的期限状态。这些字段不得将会话端点变化归因于 Provider 或用户，不验证预期结果，也不证明 handler 已移除。
- 原生回调仅写入最多 256 条信号的缓冲区，不读取 UIA 树、发送者属性、属性值或 runtime ID。事件为 `uia_structure_changed` / `uia_property_changed`，属性范围为 Name、IsEnabled、IsOffscreen、ValueValue；`eventSource="uia-native"`、时间戳为本机收到回调的时间、`verified=false`。`nativeEventsComplete=false` 和 `propertyValuesCaptured=false` 保持不变；事件到达不证明状态改变，未收到事件也不证明没有变化或内容不存在。溢出计入 `eventsDropped`。
- `observe.snapshot` / `observe.events` 即使 `refresh=false` 也合并原生缓冲，返回统一事件序号、`nativeEventRoute` 和前台／光标端点观测，不新增 UIA 树扫描、截图或 OCR。仅合并信号不得更新此前窗口采样的 `lastRefreshedAt`。
- `observe.waitFor(window_present/window_absent)` 指定窗口哈希时使用 `route="win32-window-query"`：先筛选句柄，再读取元数据，并保留其他选择条件。`count` 统计哈希筛选后的候选窗口，不是全部窗口；未指定哈希时保留 `win32-window-list`。两条路由均限定可见顶层窗口；枚举失败或截断不得证明不存在。
- `observe.waitFor(sessionId=...)` 显式复用存活的 `observe.start(includeUiaEvents=true)` 订阅，仅支持 `uia_present` / `uia_absent`。查询使用会话的目标窗口；目标不一致、条件不支持、会话缺失或没有原生订阅时返回错误，不回退。不提供 `sessionId` 保留间隔轮询。信号只唤醒独立的 UIA 条件读取，事件到达不得直接满足条件。
- 原生 UIA 信号等待将信号合并至前次读取结束后至少 `intervalMs`（默认 200 ms，范围 50–2000）；即使没有信号，也按 `eventFallbackMs` 定期复查（默认 2000 ms，范围 50–10000，必须不小于 `intervalMs`）。`intervalMs` 不作为 UIA 扫描预算：每次扫描固定使用 `min(timeoutMs, 800)` ms，提供者最低预算为 50 ms；不完整扫描直接返回失败，不据此判定内容不存在。每次同步读取后检查整体期限，迟到的匹配不得满足条件。等待不新增订阅、不唤醒窗口、不消费会话事件队列（`nativeEventsConsumed=false`）；接收游标与 Runtime 分页序号独立。stop、TTL 或驱逐以 `observation_cancelled` 取消等待；缓冲失败保留原错误，同步 UIA 调用仍不能强制取消。
- 并发 stop 必须调用同一 Runtime 或 HTTP Agent 实例。stdio 服务串行处理调用，同一连接排队的 stop 不会中断正在执行的等待；TTL 取消不依赖请求派发。MCP 错误 Schema 包含 `observation_cancelled` 和 `timeout`。
- 等待结果返回 `waitRoute`、`nativeEventWakeups`、`periodicRechecks`、`lastWakeReason`、原生注册状态、最小化状态和前台／光标端点。`uia-native-events-with-periodic-recheck` 与 `interval-polling` 分开报告；后续状态样本不得覆盖原生失败快照，变化保留在 `nativeUiaEventsAfterWait`。较窄的 Provider 区间保留在 `providerObservation`，不同的原生等待区间保留在 `waitObservation`。信号唤醒和条件匹配均不验证此前动作或其原因。
- `observe.stop` 先取消回调，再等待两个 handler 分别移除；成功确认后才删除 Runtime 缓冲。失败保留存活 session，支持显式重试 stop；TTL、驱逐和最终 lease 释放同样取消迟到回调并安排清理。`callbacksCancelled=true` 不证明 handler 已释放；`cleanupAttempts` / `cleanupAcknowledgements`、`pendingHandlerCount`、有界诊断和 `cleanupPendingTargets` 必须保留。移除失败的注册仍占容量；没有存活 session 的待清理注册或失败的线程启动须重启进程恢复，不调用进程级 `RemoveAllEventHandlers`。
- Runtime 存储失败返回 `sessionStored=false`，不得报告 session 创建成功；已创建的原生订阅在状态写锁外清理，并保留清理结果。容量驱逐必须保留新创建的 session，即使它的 TTL 比既有 session 短。
- 并发调用中晚到的旧观测不得覆盖更新的帧基线或窗口摘要，必须记录 `frame_observation_discarded` / `window_observation_discarded`；`windowRefreshApplied=false` 表示未应用该次窗口刷新。被丢弃的帧尝试仍计入捕获预算。
- 返回给客户端的窗口句柄统一做哈希脱敏（`handleHash` 与 `windowHandleHash`），并附带 `className`、`dpi`、`dpiScale`、`uiFramework`、`frameworkCapabilities` 与 `virtualDesktop` 元数据。
- 剪贴板读取默认仅返回元数据；仅在 `includeText=true` 时返回文本，且剪贴板文本不会写入审计或证据日志。
- 单次工具调用默认使用 `evidenceLevel=summary` 并附带 `outputBudget` 元数据；需要完整数据时显式传入 `standard` 或 `debug`。
- `screenshot.capture` 在节流和唤醒前拒绝空白选择器。若同时提供 `targetId` 与 `windowHandleHash`，目标必须存在且绑定相同的原生窗口。目标缺失返回 `target_not_found`，DOM 目标、缺少绑定或哈希不一致返回 `validation_failed` 和 `screenshot_target_window_conflict`。两种失败均保留 `captureAttempted=false`、`minimizedWakeAttempted=false`。
- `automation.step` 仅转发与动作兼容且已规范化的参数。`preview` 不接受动作参数，`click` 只接受 `timeoutMs`，`scroll` 接受 `direction`、`amount` 和 `timeoutMs`，`setValue`／`select` 接受 `value` 和 `timeoutMs`。`workflow.run` 的步骤和恢复补丁结构错误返回带索引的 `inputPath` 及 `stepsRun=0`。
- `automation.step` 和 `workflow.run` 在执行前检查 `expectedPlanId`。`dryRun` 不占用幂等键。显式 `idempotencyKey` 不得为空白。每个 Runtime 去掉键两端的空白，按工具分别在首步前登记。同一计划并发复用该键返回 `observation_cancelled` 和 `degradedReason="idempotency_in_progress"`。执行中或缓存中的键若对应另一计划（包括改变计划的恢复补丁），返回 `validation_failed`。
- `evidence.stepsRun` 统计本次实际调用，包含失败的调用。回放保留历史 `data.stepsRun`，本次报告 `evidence.stepsRun=0`、`dispatched=false`、`visualChangeObserved=null` 和 `verified=false`。每个工具在内存中最多缓存 100 个成功结果。失败会释放幂等键，已产生的效果不会回滚。重试前必须检查前序回执。缓存淘汰或新建 Runtime 后可以再次执行。
- `automation.step` 每次实际 resolve 后在 `evidence.resolveResult` 保留完整结果，每次实际 action 后在 `evidence.actionResult` 保留完整结果。各阶段的 route、wake、cleanup、前台／光标和安全字段必须分开保留，不得扁平化覆盖。resolve 失败返回 `actionAttempted=false`、`dispatched=false`，但可保留已应用的唤醒。阶段成功或 API 确认不得设置全流程 `verified=true`。`summary` 沿用既有对象／长字符串递归精简；数组字段生成 `<field>Count` 和适用的字符串预览。`standard`／`debug` 保留原始结果。回放不新增观测。
- `automation.step` 后续预览或截图失败时，重试前必须检查 `actionResult.evidence.dispatched`。成功的只读预览返回 `dispatched=false`。已确认派发或派发状态未知时，必须先检查目标状态。
- `workflow.run` 在索引对象 `evidence.stepReceipts.<index>` 保留每个已调用步骤的 `index`、`tool` 和 `result`。结果仅排除顶层 `data`；原始错误、trace ID、派发、唤醒、清理和会话证据保持步骤作用域，`summary` 也保留该结构。`evidence.stepsRun` 计入失败调用；失败后不得执行后续步骤。工作流固定 `verified=false`，不覆盖各步骤的验证状态。失败工作流不得声称全流程 `dispatched=false`；重试和恢复补丁必须先检查前序派发回执。成功 `data.steps` 与幂等缓存的数据保持不变。回放只返回已存成功数据，不新增调用或回执。

## 自有桌面生命周期与原生 Worker

- `ttlMs`、`memoryLimitMiB`、`units` 与 `timeoutMs` 使用整数 Schema。TTL／内存应用于 `create`，范围见下文；`units` 应用于 `interact`（1–20，默认 3），`timeoutMs` 应用于 `find`／`interact`（0–2000 ms，默认 1000）。仅缺省字段使用默认值。`1000.0`、`128.0`、`1.0`、`0.0` 等整值 JSON 保留原值；小数、null、错误类型或越界值不得截断、夹取或替换为默认值。拒绝保留 `inputPath` 与未提交／采集／唤醒／投递证据。MCP Schema 拒绝报告 `route="none"`；原生参数预检保留计划中的 owned-desktop 路由标签，不执行该路由。这些设置不定义采集或端到端截止时间，也不取消同步原生调用。
- `isolation.session` 风险为 `exec`，必须设置 `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1`，任何自动化 Profile 均不得自动开启。动作包括 `create`、`launch`、`inspect`、`close`、`startWorker`、`capture`、`find`、`interact`。不带 `sessionId` 的 `inspect` 只返回注册表状态，不启动管理线程。`launch` 与 `startWorker` 均复用 exec 前置检查，要求 `acknowledgeIntrusive=true` 和非空 `reason`；采集与语义操作不得隐式启动 Worker。
- `isolation.session` 拒绝未知顶层字段以及非字符串或不受支持的 `action`、`operation`、`direction`（不再静默回退为 `"inspect"`、`"invoke"` 或 `"down"`）。在管理线程提交或 `launch`／`startWorker` 侵入式预检前完成 `$.action`、`$.sessionId`、`$.executable`、`$.arguments`、`$.arguments[i]`、`$.cwd`、`$.windowHandleHash`、`$.minimizedStrategy`、`$.includePixels`、`$.selectors`、`$.selectors.<key>`、`$.executionMode`、`$.operation`、`$.text`、`$.direction`、`$.acknowledgeIntrusive` 与 `$.reason` 校验，非法参数返回带 `inputPath` 及 `requestSubmitted=false`、`captureAttempted=false`、`minimizedWakeAttempted=false`、`dispatched=false`、`verified=false` 的 `validation_failed`。
- `create` 默认 `ttlMs=60000`（1000–600000）、`memoryLimitMiB=512`（128–1024）。最多保留两个存活／待清理会话、每个 Job 十六个活动进程、每个会话八次启动及八份已关闭回执。准入要求可用物理内存不低于预算加 2 GiB。单个按需管理线程串行执行原生操作，队列容量为四条命令，完成等待最多十秒。
- 桌面创建使用短生命周期辅助线程，不在调用方线程执行。管理线程与调用方不得改变自己的线程桌面，任何路由均不得调用 `SwitchDesktop` 或系统输入。应用启动仅接受绝对本地 `.exe`、最多 64 个字符串参数及可选绝对本地 `cwd`，不自动使用 Shell 或 PATH 查找。`STARTUPINFO.lpDesktop` 请求自有桌面；进程以挂起状态创建，恢复前独立读取 Job 成员、创建句柄的 PID／创建时间及可执行文件身份。`processAdmissionScope="retained-process-identity-and-owned-job"` 不验证主线程桌面（`processDesktopVerified=null`）。应用启动不得继承父进程句柄；自有 Job 不允许 breakaway，使用 kill-on-close。
- `startWorker` 每个会话最多准入一个 Worker 进程，加入同一自有 Job 并计入进程／内存限制。`WINDOWS_CONTROL_MCP_ISOLATED_WORKER_BIN` 接受绝对本地 `.exe`；默认使用当前原生 MCP 可执行文件，Agent 宿主默认使用同目录原生 MCP 可执行文件，不使用 PATH 查找。Worker 在自动化之前等待父进程初始化数据包；只有新建的 Worker 线程调用 `SetThreadDesktop`，随后独立确认非输入桌面、进程身份、Job 成员及服务版本。
- 私有长度前缀 stdio IPC 不创建网络监听器，请求上限 32 KiB、回复上限 24 MiB、I/O 队列容量一条。每次完成等待最多五秒或剩余 TTL，等待期间每 25 ms 采样关闭／TTL。stderr 保留字节计数、最多 4096 个原始预览字节和读取失败。超时、取消或传输失败保留未知应用投递及 `null` 原语计数，停止 Worker，不重放请求。启动失败保留创建句柄与清理证据，关闭会话前阻止再次启动。
- `route="win32-owned-desktop"` 分别报告 `requestSubmitted`、原语尝试／确认、`processCreationSucceeded`、`processResumeAcknowledged` 与 `processAdmissionVerified`。启动不等待 GUI 窗口，返回 `expectedDesktopObserved=null`。`inspect` 使用保留的桌面句柄调用 `EnumDesktopWindows`，读取每个窗口的进程／线程身份并独立确认自有 Job 成员。`expectedDesktopObserved=true` 的范围为 `enumerated-owned-windows`；没有观测到窗口时保持未知，不返回已确认的不属于。窗口哈希带有 `windowHandleScope="owned-desktop-session-only"`，不得导入普通桌面工具。
- `capture`、`find`、`interact` 要求同一会话 inspect 返回的十六位窗口哈希。父进程检查自有桌面与 Job，Worker 在原生操作前后检查 PID、线程 ID、进程创建时间与 Job 成员。后置身份检查失败保留已完成投递和唤醒证据、移除 PNG 像素、将已有捕获标记为不可靠，并使最终窗口状态保持未知。`route="win32-owned-desktop-worker"`、`workerRequestSubmitted`、`workerRequestCompleted`、`workerNativeRoute`、可选 `captureRoute` 和完整 `workerResult` 区分代理完成与原生工作。默认 `report_only` 可返回 `workerRequestCompleted=true` 且 `captureAttempted=false`；请求完成不证明已尝试原生 WGC／PrintWindow 或产出捕获。应用结果保持 `verified=false`；原语已投递或帧变化不验证预期应用结果。
- `capture` 复用目标窗口 WGC＋D3D11 与显式 `PrintWindow` 回退，接受默认 `minimizedStrategy=report_only` 或显式 `background_wake`。默认策略不得改变最小化状态。每幅四字节紧密像素平面上限 64 MiB，PNG 编码上限 16 MiB。默认 `includePixels=false`；开启时返回 `workerResult.pngBase64`，摘要证据不重复图片。宽、高与 RGBA 字节共同生成 `frameHash`；首帧 `visualChangeObserved=null`。Worker 生命周期内最多保留十六个目标／进程／线程身份的上一帧哈希。哈希变化仅表示观测到帧变化，不证明新鲜度或预期结果。
- Worker `capture` 切换路由时只重建对应目标的基线。回执与 `lastOperation` 保留 `baselineReset=true`、`baselineResetReason=capture_route_changed`、`previousCaptureRoute`、`captureRoute` 和 `visualChangeObserved=null`。下一帧沿用新路由时恢复比较。
- 显式 Worker 唤醒请求非激活的 `SW_SHOWNOACTIVATE` 和 `SetWindowPos(HWND_BOTTOM)`。截图要求观测到窗口已恢复、降序 API 确认（`zOrderLowered`），以及 `wakeZOrderAtBottom=true`，或同时满足 `wakeZOrderAtBottom=false` 与 `wakeZOrderAboveShell=true`。`GetWindow(GW_HWNDLAST)` 配合 `WINDOWINFO` 保留非置顶顶层窗口的绝对底部采样。第二条路径另要求最末句柄等于实际 `GetShellWindow()` 句柄、目标的下一窗口为该 Shell、Shell 的上一窗口为目标；不得按类名推断位置、忽略任意窗口或移动 Shell。`wakeZOrderBoundary` 返回 `absolute_bottom`、`immediate_shell_predecessor` 或 `unconfirmed`；`wakeZOrderObservationScope=non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot` 标明端点拓扑，不证明连续 Z 序稳定。绝对采样未知时不得通过第二条路径。降序失败、位置未确认或 `wakeForegroundPreserved=false` 必须返回 `minimized_wake_failed` 并阻止截图，即使恢复已经应用。普通目标截图和后台消息另外要求前台明确保持。
- 最小化 Worker 采集选择 `wakeCapturePolicy="owned_non_input_desktop"`。唤醒前与帧采集前，Worker 必须独立读取线程桌面名称、持有的自有桌面句柄名称及 `UOI_IO=false`；两项名称都必须等于预期自有桌面名称。仅此已检查路由允许 `wakeForegroundPreserved=null` 准入，不得替换为 `true`。`ownedWakeDesktopChecks` 保留 `beforeWake`、`beforeCapture`、`afterOperation` 样本、`checkPassed`、查询错误和原始失败诊断；未执行阶段为 `null`。查询失败、名称不符或输入桌面读回必须阻止路由。`wakeCaptureAdmitted` 记录帧采集前的历史准入事实，不是帧交付、安全或预期结果验证；评估前为 `null`，较晚失败后保留已记录的 `true`。操作后桌面检查失败必须移除 PNG 像素，设置 `captureReliable=false`、`captureOutputDelivered=false`、`backgroundSafe=false`，保留已产出／回读／唤醒／状态证据及原采集错误，仅重置该目标帧基线。原先成功的结果必须返回桌面失败。Worker 前台／光标未知样本仍为 `null`，保留 `user_session_observation_unavailable` 和 `backgroundSafe=false`，父级样本不得覆盖。
- Worker 唤醒／截图前检查租约，合成等待受 50 ms 和剩余 TTL 上限约束，唤醒后在截图前复验身份。成功与失败保留 `minimizedWakeAttempted/Applied`、`wokeFromMinimized`、`zOrderLowered`、两项 Z 序采样及其边界／范围、`wakeForegroundPreserved`、可选 `wakeError` 及最终 `windowMinimizedBefore/After`／`windowStateChanged`；缺少样本返回 `null`。capture 的输入投递计数保持零，唤醒字段独立报告窗口状态操作。不自动重新最小化、激活、切换桌面或重放。已完成 Worker 回执必须在父级证据和 `lastOperation` 保留唤醒／状态／捕获观测及自有桌面策略检查，包括失败。较晚的租约、降序、PNG、桌面和窗口身份失败必须保留已经应用的恢复。
- Worker 将帧预算传入原生捕获。WGC 在创建帧池前检查 item 尺寸，在 staging 纹理／RGBA 分配前检查实际 `ContentSize`；`PrintWindow` 在 DIB／重采样分配前分别检查物理输出和目标原生尺寸。WGC 的类型化预算拒绝必须返回 `budget_exceeded`，不得尝试 `PrintWindow`。失败保留 `captureStage`、`captureFrameDimensions`、`captureFrameByteCount`、`captureFrameByteBudget`、`overBudgetFrameAllocationAttempted=false` 和会话／窗口观测；WGC 预算拒绝返回 `printWindowFallbackAttempted=false`。Worker 捕获成功报告实际 RGBA 字节数和预算。紧密像素平面上限不等同于总进程内存、驱动行填充或全部 GPU 分配上限。
- 增量观察必须在完整成功、可靠捕获、所请求 PNG 编码完成、后置窗口身份确认后才提交目标哈希。捕获失败仅清除对应目标／进程／线程基线（`baselineReset`），返回 `observationCompleted=false`、`observationStatus="unavailable"`、`visualChangeObserved=null`。恢复时返回 `baseline_established`，不执行比较；后续捕获返回 `change_observed` 或 `no_change_observed`。PNG 失败保留原生捕获证据及 `pngEncodingCompleted=false`，不得推进基线。其他目标及有效身份的语义操作失败保持原有基线；前置／后置身份检查失效时，即使是语义操作，也清除对应基线。`preDispatchWindowIdentityVerified` 与 `postDispatchWindowIdentityVerified` 保留实际检查。这些观察不验证预期应用结果。
- 采集的后置窗口身份检查失败必须撤回 `pngBase64`，设置 `captureOutputDelivered=false`、`captureReliable=false`、`backgroundSafe=false`，保留已完成的产出、回读和 PNG 编码、已应用唤醒及原 Provider 错误。父级回执和 `lastOperation` 必须保留撤回后的交付状态；语义身份失败不得新增捕获字段。
- 父级回执和 `lastOperation` 必须保留捕获／语义操作已返回的 `preDispatchWindowIdentityVerified`、`postDispatchWindowIdentityVerified` 和次级 `postDispatchWindowIdentityFailure`。原 Provider 错误保持优先级；缺失的检查保持缺失或未知，不得标记完成或成功。
- 已进入自有捕获适配器，但因租约、唤醒／身份复验或桌面检查在原生采集函数调用前拒绝时，尝试、产出、回读、交付和 PrintWindow 回退尝试必须为 false，并经父级回执和 `lastOperation` 保留；已应用唤醒／状态变化及原错误保持不变。原生采集函数已调用但子阶段未报告或为 null 时，必须保留该不确定状态。
- `evidenceLevel=standard` 或 `debug` 时，成功原生载荷位于 `data.workerResult`，失败载荷位于 `evidence.workerResult`。完整 PNG 数据要求其中一种响应级别；默认摘要级别保留精简诊断。
- 自有 Worker 在执行器前拒绝捕获时，必须依据内部未执行阶段返回五项捕获零尝试标记、`captureRoute="none"` 和 `captureReliable=false`，并经父级回执与 `lastOperation` 保留，包括缺失目标身份的拒绝。已报告的前置身份失败及原错误保持不变；未执行的前后置检查、唤醒和窗口样本不得伪造。目标未提供时不得重置任何目标基线，也不得制造 `baselineReset`、帧哈希或观察状态。有效失败回包仍为 `reply_received` 和 `workerRequestCompleted=true`，不等同于未提交或帧产出。已进入执行器但缺少／为 null 的子阶段保持未知；语义拒绝不得新增捕获字段。
- 父级 data/evidence 与 `lastOperation` 必须保留原生捕获阶段、尺寸、字节数／预算、WGC 清理、DPI／回退诊断及已应用的唤醒／状态变化，包括失败。`lastOperation` 不保存像素或完整 `workerResult`。匹配且有效的采集回包必须返回 `workerCaptureObservationStage="reply_received"` 和 `workerRequestCompleted=true`，包括携带原生错误的回包。回包验证不证明已产生帧、应用已处理、安全性或预期结果；非采集操作不得新增采集阶段。Worker 传输失败返回 `workerCaptureObservationStage`：`not_submitted` 表示明确未入队的新请求，原生阶段为零；`reply_unavailable` 表示已入队但没有可用回执；提交明确未知时返回 `request_submission_unknown`。后两种状态将缺少的原生捕获／交付、尺寸／预算及唤醒／状态样本保留为 `null`，不得覆盖已知的部分证据。Worker 退出／I/O 清理与原生 WinRT／GDI 清理分别记录，不证明原生取消或预期结果验证。父级会话样本不得替代 Worker 原生样本；`verified=false` 保持不变。
- 入队、回执等待和 manager 执行准入共用一个十秒截止时间。准入时已过期的请求必须在进入原生处理前返回 `timeout`、`requestSubmitted=true`、`requestCompleted=true`、`requestExecutionStarted=false`、`requestExpiredBeforeExecution=true`、零投递计数、`partialDispatchPossible=false` 和 `degradedReason="isolation_request_expired_before_execution"`。捕获返回 Worker 提交／完成 `false`、`workerCaptureObservationStage="not_submitted"`、零原生捕获／唤醒阶段及 `captureReliable=false`，不得制造帧尺寸、窗口状态采样或清理证据。拒绝回执必须在发送回复前保留，包括回复丢失，在已有存活／关闭会话的 `lastOperation` 及不带 `sessionId` 的 `inspect` 中按 `requestId` 索引的最多八份 `expiredRequestReceipts` 可检查；该上限独立于会话／关闭回执容量。已准入处理返回 `requestExecutionStarted=true`，不证明原生投递或预期应用效果；截止时间不得取消已经准入的调用。
- 已入队的 manager 请求没有可用 manager 回执时，保留 `requestSubmitted=true`、`requestCompleted=false`、`requestExecutionStarted=null`、`requestExpiredBeforeExecution=null`、`backgroundSafe=false`，即使父级前台／光标端点保持。捕获另返回 `workerRequestSubmitted=null`、`workerRequestCompleted=false`、`workerCaptureObservationStage="request_submission_unknown"`、`captureReliable=false`；缺少的原生阶段、尺寸／预算及唤醒／状态样本保持 `null`，保留已通过类型验证的最小化策略。完成标志描述可用回执，不表示原生调用是否执行。结果不得推断已执行队列过期拒绝、Worker／原生清理、重放请求或宣称取消。
- `find` 与 `interact` 强制使用自有会话的窗口作用域，仅接受有界字符串选择器 `name`、`automationId`、`controlType`、`className`、`runtimeIdHash`。语义操作包括 `invoke`、`setValue`、`scroll`、`select`，要求 `executionMode=semantic`，`timeoutMs` 为 0–2000。隔离消息／系统输入、DOM/CDP、OCR、条件等待与事件观察尚未实现。
- 隔离 `setValue` 要求显式 `text`，接受 `""` 作为清空请求；`select` 要求非空文本。两种文本操作继续拒绝缺失／null、NUL 字符及超过 16,384 UTF-8 字节的输入。UIA 设置值必须为包括空字符串在内的输入分配非空指针 BSTR；分配失败在投递前返回，不执行回退。API 确认保持 `verified=false`，不证明控件的最终值。
- UIA 容器 `select` 必须将请求值与完整后代 Name 进行区分大小写、保留空白的精确比较（`selectionMatchMode="container-exact-name"`、`selectionSearchScope="descendants"`）。即使容器自身同名，也不得匹配容器；遍历预算仍计入根节点。一般 UIA `find` 保留子树范围及 `name` 的 ASCII 大小写不敏感子串匹配。可直接选择的目标使用 `selectionMatchMode="direct-target"` 和 `selectionSearchScope="element"`，选择重新解析的元素本身；该模式不将文本作为子项查找。隔离调用在 `workerResult` 保留这些字段；精确查找和 `SelectionItemPattern` 失败也保留这些字段。查找失败保留遍历诊断与此前展开确认，不选择前缀相似项，不重试、不回退。匹配模式与搜索范围不验证最终选择结果。
- UIA `action.select` 和隔离 `select` 在 `Select` 前后立即读取同一项的 `CurrentIsSelected`。`itemSelectedBefore`、`itemSelectedAfter` 在读取失败时返回 `null`。`selectionChangeObserved` 需要前后两个样本。`selectionVerified` 要求收到确认且 `itemSelectedAfter=true`，隔离路径还要求操作后窗口身份复核通过。验证范围仅限该项，直接选择时以目标项为准，不验证传入文本。查找失败没有选择样本。重复选择已选项可以验证成功且无变化。不会自动重试或回退。
- 非输入桌面测试 `--value-readback-fixture` 和 `--selection-readback-fixture` 仅执行语义操作，通过 Edit 和 ListBox 独立读回。首次列表测试在零派发的查找失败步骤观察到光标端点不同。增加观测后的复测中，四步的前台和光标端点均一致。首次差异原因未明。Worker 无法观测用户会话，保留 `backgroundSafe=false`。
- 窗口枚举失败或截断仍保留资源元数据，返回 `windowDiscoveryComplete=false`、`windowEnumerationSucceeded` 和索引化的 `windowReadErrorDetails`。没有原生错误的 `FALSE` 仍表示不完整，不证明不存在。标题读取失败／进程线程身份变化保留诊断。已释放的桌面句柄不得变成空句柄并枚举调用方桌面。
- 进程准入不证明持续存活或应用成功。启动／快照保留 `processAlive`／`alive`，独立观测终止后通过保留的进程句柄读取 `processExitCode`／`exitCode`。较晚的观测错误保留已完成的准入及资源元数据，不自动重放或重新封存已准入的进程。
- 前台、物理光标及调用方桌面的端点观测保留未知／失败状态，`continuousSessionSafetyVerified=false`。Worker 原生观测通过 `workerResult`、`workerBackgroundSafe` 和 `workerSessionObservationReason` 与父进程采样分开保留。顶层 `backgroundSafe` 同时要求原生安全以及父进程／调用方端点保持；父进程明确保持不得覆盖原生 `false`。因此 Worker 观测未知时，父进程 `foregroundPreserved`、`cursorPreserved` 可以为 `true`，而 `backgroundSafe=false`。Windows 上 `isolatedInteractionImplemented=true`、`isolatedCaptureImplemented=true` 表示有界 Worker 能力，不表示 Worker 已就绪或应用验收通过。`securityBoundary=false`：同用户执行平面不是文件、网络、凭据或权限沙箱。代理启动的进程，以及不遵循普通 `CreateProcess` Job 继承契约的应用，不纳入准入或控制承诺。
- TTL、显式关闭及 Runtime 释放只清理自有 Job 和保留的创建句柄，不重新按 PID 打开进程终止。关闭在释放句柄前独立观测 Job 活动进程为零、保留进程已终止。`desktopHandleClosed` 不证明桌面对象销毁（`desktopObjectDestroyed=null`）。失败封存并保留会话、`cleanupPending`、原始／索引诊断及 `cleanupReport`；进程准入失败会关闭整个自有会话，包括此前准入的进程。待清理会话继续占容量。
- 关闭先执行自有进程／Job 终止，再等待可能由这些进程持有的 worker 退出／I/O。进程阶段失败后仍执行独立 worker 清理；任一阶段失败均保留桌面及对应诊断。清理后的 `workerReady`／`workerProcessAlive` 必须重新读回，不复用关闭前样本。现有截止时间、失败优先级及 `verified=false` 不变。
- 正常 Worker 关闭先关闭私有输入，最多等待 250 ms 正常退出；异常关闭不保留正常退出等待期。进程终止、I/O 线程释放和 stderr 线程释放分别观测。即使后续读回进程已退出，仍保留终止 API 的失败。
- Worker 清理失败必须同时保留部分 `workerCleanup` 与 `workerCleanupFailure`，不得阻断独立的自有 Job／进程清理。Job 活动进程为零且保留进程已终止可设置 `processCleanupVerified=true`，但会话仍返回 `closed=false`、`cleanupPending=true`。桌面句柄必须保留，直到显式重试关闭确认 Worker 清理成功；成功重试仍保留首次诊断。
- 完成超时可能发生在状态变更之后；返回已知 `sessionId`、`requestCompleted=false` 和未知的投递计数，重试前必须检查 `lastOperation`。启动不得自动重放。进程内 WGC 捕获未实现原生硬取消，TTL／释放清理可能等待同步调用结束。独立 `PrintWindow` 进程等待不取消目标线程绘制。自有 Worker／捕获子进程终止及已观察的退出／I/O 释放不得作为原生 API 取消或 WinRT／GDI 资源释放验证。关闭回执有容量上限，不跨 Runtime 保留。
- 创建／身份读回结束后、调用 `ResumeThread` 前必须再次采样 TTL 和 Runtime 关闭状态。状态变化返回 `observation_cancelled`，保留已完成的创建／Job 确认并阻止恢复；清理记录 `ttl_expired_during_admission` 或 `runtime_stopping_during_admission`。该检查不强制取消此前的原生调用。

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
- `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1`：显式开启 `isolation.session`；`WINDOWS_CONTROL_MCP_ISOLATED_WORKER_BIN` 可选指定绝对原生 Worker 可执行文件。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR`：覆盖运行时产物目录。
- `WINDOWS_CONTROL_MCP_PRINT_WINDOW_WORKER_BIN`：可选的绝对原生捕获 Worker 可执行文件路径。默认使用当前原生宿主或邻近的 `windows-control-mcp-native.exe`；Worker 缺失或版本不匹配时明确失败，不回退到进程内同步调用。
- `WINDOWS_CONTROL_MCP_DOM_CDP_URL`（或 `WINDOWS_CONTROL_MCP_CDP_URL`）：配置本地回环 DOM/CDP 端点（`http://127.0.0.1:...`）；设置 `WINDOWS_CONTROL_MCP_CDP_AUTO_DISCOVER=1` 可显式启用本机回环端口自动发现。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1`：启用 Maa Mock Provider 验证。

## 验收标准

0.10.90 在 2026-12-14（Asia/Tokyo）的验证结果

- Runtime 在派发前拒绝未知顶层字段，返回 `inputPath` 和工具对应的未执行证据。工作区 Clippy 与 debug 构建通过。`wcm-mcp` 39 项、`wcm-agent` 8 项、`wcm-dev` 4 项通过。
- `wcm-core` 串行批次通过 467 项、失败 21 项、过滤 28 项。沙盒内记录到 `CreateDesktopW` 拒绝访问。沙盒外单独验证的 14 项自有桌面测试通过。唤醒夹具分别读回 `absolute_bottom` 和 `unconfirmed`，前台与光标端点一致，桌面关闭成功。
- 按文件名排除测试未匹配 Rust 模块，误跑的 5 项 PrintWindow 窗口测试失败，包含 Worker 身份不匹配。一次夹具观测到前台和光标端点均变化，原因未确定。WGC 清理测试记录 0 次尝试（预期 1 次），隔离采集与语义探测也未通过。完整工作区、真实应用新帧与输入效果尚未验证。

0.10.89 在 2026-12-14（Asia/Tokyo）的本轮记录：

- 闭环 UIA、DOM、WinRT OCR 与图像模板解析的选择器类型校验及连接前／捕获前安全边界：`UiaQuery::from_object` 在 COM 初始化与 `GetForegroundWindow` 前台根回退之前拒绝非字符串 `windowHandleHash`、`name`、`automationId`、`controlType`、`className`、`runtimeIdHash` 及显式空白 `windowHandleHash`（`inputPath="$.query.<field>"`、`degradedReason="uia_query_selector_invalid"`、`uiaInitializationAttempted=false`、`uiaSearchAttempted=false`），同时兼容已存 `refind_or_stale` 目标的空字符串缺省语义；`dom.find` 拒绝未知顶层字段，且 `dom.find` 与 `target.resolve(kind="dom")` 在发起 `/json/list` 或 WebSocket 连接前拒绝非字符串 `selector`、`text`、`role`、`pageId`、`pageUrl`、`pageTitle`（`domPageMatched=false`、`domEvaluateAttempted=false`、`domEvaluateResultReceived=false`）；`ocr_find_in_window` 在采集或窗口唤醒前严格校验 `windowHandleHash`、`text`、`name`、`language`、`matchMode`（`contains`／`exact`）、`caseSensitive` 与整值 `usize` `occurrence`（`route="winrt-ocr"`、`captureRoute="none"`、`captureAttempted=false`、`minimizedWakeAttempted=false`、`ocrRecognitionCompleted=false`、`ocrResultDelivered=false`）；`decode_template_from_query_with_png_budget` 对非字符串或空白 `templateBase64` 立即返回 `$.query.templateBase64` 错误且绝不穿透读取 `templatePath`（`route="image-template"`、`captureRoute="none"`、`templatePngReadAttempted=false`、`captureAttempted=false`）。
- 收紧 `target.resolve`、`action.interact` 与 `observe.waitFor` 的派发前校验契约：`target.resolve` 在顶层 `windowHandleHash` 与非字符串或空白 `query.windowHandleHash` 并存时精确返回 `$.query.windowHandleHash`（`target_resolve_window_handle_hash_invalid`）；`action.interact` 在 `intrusive_action_preflight`、唤醒或派发前拒绝未知顶层字段、非法 `action` 枚举、非法 `windowHandleHash`／视觉校验参数以及不支持或参数非法的 `executionMode="intrusive"` 动作（仅允许 `click`／`typeText`／`pressKey`），同时在参数合法但未确认授权时保持 `intrusive_ack_required`；`observe.waitFor` 拒绝未知顶层字段、不受支持的 `condition`、非对象 `query`、非法或冲突 `windowHandleHash` 及非法 `sessionId`／`eventFallbackMs`／`frame_changed`／`window_present`／`window_absent` 参数，统一返回精确 `inputPath`、`degradedReason`、`captureAttempted=false`、`dispatched=false`、`matched=false`、`conditionVerified=false` 与 `verified=false`。
- `0.10.89` 首轮锁定离线工作区全目标 Clippy 在空闲 4.13 GiB 时耗时 17.61 秒退出 0；最终锁定离线工作区全目标 Clippy 在空闲 5.40 GiB 时耗时 16.44 秒退出 0，最终锁定 debug 工作区构建在空闲 4.45 GiB 时耗时 26.75 秒退出 0，确认四个原生可执行文件和五个 `0.10.89` 包 ID，`native/rust/Cargo.lock` 仅更新这五个工作区版本。空闲 3.49–4.45 GiB 下串行分批单元测试与聚焦测试全部通过：`providers::uia::imp::tests::` 14/14、`providers::ocr::imp::cleanup_tests::` 4/4、`providers::ocr::tests::` 纯检查 2/2、`providers::vision::tests::` 39/39、`providers::dom::tests::` 75/75、`runtime::target_tools::tests::` 32/32、`runtime::core_tools::tests::` 52/52、`runtime::orchestration_tools::tests::` 10/10、`runtime::desktop_tools::tests::` 13/13、`runtime::isolation_tools::tests::` 2/2、`plan::tests::` 6/6、`catalog::tests::` 5/5、`audit::tests::` 2/2、`exec::tests::` 1/1、`runtime::tests::` 3/3、`providers::isolated_desktop::tests::` 3/3、`providers::isolated_desktop::control::` 5/5、`providers::action_evidence::` 10/10、`providers::capture_budget::` 2/2、`providers::dpi::` 8/8、`providers::isolation::` 10/10、`providers::maa::` 6/6、`providers::print_window_worker::` 23/23、`providers::screenshot::evidence_tests::` 4/4、`providers::bg_input::capture_evidence::` 3/3、`providers::bg_input::tests::` 纯单测 10/10、`providers::uia_events::tests::` 10/10、`providers::wgc::tests::` 2/2、`providers::winrt::tests::` 6/6、`providers::window::tests::` 纯单测 7/7、`wcm-mcp` 39/39、`wcm-dev` 4/4、`wcm-agent` 8/8；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 共享桌面会话下的 `providers::bg_input::tests::live_*`、原生 WinRT OCR 窗口夹具测试、原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）以及 `core`／`win32-fixture` smoke 在 `0.10.89` 上尚未执行。本地回环 `MockCdp` 及注入式 UIA／剪贴板／窗口枚举／端口发现夹具不验证真实 Chromium／WebView2 或桌面应用渲染、输入接受度或连续会话安全。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.88 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 闭环 `target.resolve` 与 `automation.step.resolve` 的几何边界、守卫矩形包含性与多入口 Schema／运行时一致性：`automation.step.resolve.kind` 补齐 `"ocr"`，`target.resolve` 补齐顶层 `"windowHandleHash"`；`ValidatedBounds` 统一强制封闭 `{ left, top, width, height }` 矩形、有限坐标和、`window-region` 正宽高、`point`／`guardBounds` 非负宽高、整值 JSON 浮点规范化及 `bounds` 在 `guardBounds` 内的包含性；未知字段、非法或非字符串 `kind`、冲突 `windowHandleHash` 及非法几何参数在 `wcm-core` 与 `wcm-mcp` stdio `$.resolve.*` 路径下统一返回带 `inputPath`、`degradedReason`、`resolverAttempted=false`、`targetResolved=false`、`targetStored=false`、`captureAttempted=false`、`dispatched=false`、`verified=false` 的 `validation_failed`；已解析 `point`／`window-region` 显式记录 `guardBoundsChecked` 与 `withinGuardBounds`，且零宽高 `(0, 0)` `point` 目标在点位动作中保留精确坐标。
- 消除 `isolation.session` 非字符串静默回退（`action` 回退 `"inspect"`、`operation` 回退 `"invoke"`、`direction` 回退 `"down"`），为全部参数错误补齐字段级 `inputPath` 与提交前非执行证据（`requestSubmitted=false`、`captureAttempted=false`、`minimizedWakeAttempted=false`、`dispatched=false`、`verified=false`），并在 `launch`／`startWorker` 侵入式预检前先完成结构校验、同时保留合法参数缺授权时返回 `intrusive_ack_required` 的行为。
- `0.10.88` 首轮离线 Clippy 在空闲 6.67 GiB 时耗时 21.41 秒退出 0；最终锁定离线工作区全目标 Clippy 耗时 30.31 秒退出 0，最终锁定 debug 工作区构建耗时 37.81 秒退出 0，确认四个原生可执行文件和五个 `0.10.88` 包 ID，`native/rust/Cargo.lock` 仅更新这五个工作区版本。空闲 6.35–6.67 GiB 下串行分批单元测试与聚焦测试全部通过：`plan::tests::` 6/6、`catalog::tests::` 5/5、`audit::tests::` 2/2、`exec::tests::` 1/1、`runtime::tests::` 3/3、`runtime::desktop_tools::tests::` 13/13、`runtime::core_tools::tests::` 52/52、`runtime::target_tools::tests::` 31/31、`runtime::orchestration_tools::tests::` 10/10、`runtime::isolation_tools::tests::` 2/2、`providers::isolated_desktop::tests::` 3/3、`providers::isolated_desktop::control::` 5/5、`providers::action_evidence::` 10/10、`providers::capture_budget::` 2/2、`providers::dpi::` 8/8、`providers::isolation::` 10/10、`providers::maa::` 6/6、`providers::print_window_worker::` 23/23、`providers::dom::` 75/75、`providers::screenshot::evidence_tests::` 4/4、`providers::bg_input::capture_evidence::` 3/3、`providers::bg_input::tests::` 纯单测 10/10、`providers::uia_events::tests::` 10/10、`providers::wgc::tests::` 2/2、`providers::winrt::tests::` 6/6、`providers::ocr::tests::` 纯检查 2/2、`providers::window::tests::` 纯检查 6/6、`wcm-mcp` 39/39、`wcm-dev` 4/4、`wcm-agent` 8/8；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 共享桌面会话下的 `providers::bg_input::tests::live_*` 运行期间观测到并发物理光标移动及沙盒 WGC `0x80070005` 回退 `print-window`，严格会话保持断言按设计拒绝提升为通过。本地回环 `MockCdp` 及注入式 UIA／剪贴板／窗口枚举／端口发现夹具不验证真实 Chromium／WebView2 或桌面应用渲染、输入接受度或连续会话安全。原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）与 `core` smoke 在 `0.10.88` 上尚未执行。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.87 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 消除 `target.preview` 与 `automation.step.verify` 的静默空操作与未实现验证表面：`target.preview` 显式报告只读非捕获证据（`previewOnly=true`、`captureAttempted=false`、`captureProduced=false`、`dispatched=false`、`verified=false`），并拒绝 `includeScreenshot=true` 或非布尔 `includeScreenshot`（返回 `validation_failed`，不再静默忽略截图请求）；`automation.step.verify` 收紧为封闭 schema（`preview`、`screenshot`、`minimizedStrategy` 与保留字段 `expected`），移除不存在的 `"automation.verify"` 幽灵计划项，在 `target.resolve` 前拒绝非空 `verify.expected` 断言，并按计划真实执行动作后 `target.preview` 与 `screenshot.capture` 观察阶段、记录阶段作用域的 `previewResult`／`screenshotResult` 回执、在失败时保留前置阶段观测且保持 `verified=false`。
- 闭环剩余运行时派发前校验缺口：`Runtime::run_tool` 拒绝非对象且非 null 的 `raw_args`（返回 `inputPath="$"`，不再静默退化为 `{}`）；`Runtime::intrusive_action_preflight` 在 `*-auto` 配置下同样前置校验 `acknowledgeIntrusive`、`reason` 与 `expectedImpact[i]` 的类型；补齐 `admin.request`（`ValidatedAdminArgs`）、`maa.run`（`ValidatedMaaArgs`，在预检前校验 `pipeline` 节点对象与动作字符串、`dryRun`、`execute` 及原生 `windowHandleHash`）、`workflow.run`（`dryRun` 下校验 `reason` 与 `acknowledgeIntrusive` 类型）、`window.list`（`includeUntitled`）、`clipboard.set`、`window.focus`、`window.restore`、`input.type`、`input.key`、`capabilities.list`（`includeHidden`）、`provider.health`（`providers[i]`）以及 `observe.start`／`observe.snapshot`／`observe.events`／`observe.stop` 的派发前校验与 `wcm-mcp` stdio 层一致的非执行拒绝证据。
- `0.10.87` 首轮离线工作区全目标 Clippy 在空闲 6.67 GiB 时耗时 21.54 秒退出 0，锁定 debug 工作区构建在空闲 6.67 GiB 时耗时 22.55 秒退出 0；最终锁定离线 Clippy 在空闲 7.62 GiB 时耗时 11.19 秒退出 0，最终锁定 debug 构建在空闲 7.31 GiB 时耗时 7.79 秒退出 0，确认四个原生可执行文件和五个 `0.10.87` 包 ID，`Cargo.lock` 仅更新这五个工作区版本。空闲 6.67–7.31 GiB 下串行聚焦测试全部通过：`plan::tests::` 6/6、`catalog::tests::` 5/5、`audit::tests::` 2/2、`exec::tests::` 1/1、`providers::maa::tests::` 5/5、`runtime::tests::` 3/3、`runtime::desktop_tools::tests::` 13/13、`runtime::orchestration_tools::tests::` 10/10、`runtime::target_tools::tests::` 30/30、`runtime::core_tools::tests::` 聚焦检查 9/9、`providers::dom::tests::` 75/75、`providers::action_evidence::tests::` 10/10、`providers::print_window_worker::tests::` 23/23、`tests::window_isolation_returns_capability_matrix_and_validates_move` 1/1、`tests::screenshot_requires_an_explicit_target` 1/1、`tests::phase3_maa_plan_workflow_idempotency_audit_and_dom_boundaries` 1/1、`wcm-mcp` 39/39、`wcm-dev` 4/4；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 本地回环 `MockCdp` 及注入式 UIA／剪贴板／窗口枚举／端口发现夹具不验证真实 Chromium／WebView2 或桌面应用渲染、输入接受度或连续会话安全。原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）、完整工作区分批测试与 `core` smoke 在 `0.10.87` 上尚未执行。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.86 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 将剩余数值型工具目录 schema 与运行时解析统一收紧为精确整数边界：覆盖 `window.isolation`（`cdpPorts.items` `1..=65535`、`timeoutMs` `50..=2000`）、`clipboard.get.maxChars`（`0..=200000`）、`pointer.move`／`pointer.click`（`x`、`y` `i32::MIN..=i32::MAX`）、`exec.run.timeoutMs`（`100..=60000`）与 `audit.query`（`limit` `1..=50`、`maxScan` `1..=1000`），并修复 `workflow.run.recoveryPatches.items` 目录定义缺失 `properties` 的缺陷（现明确要求整数 `stepIndex` `0..=19` 并允许对象 `arguments`），使合法恢复补丁可通过 MCP stdio 边界执行且保留 `0.0`、`9222.0` 等整值 JSON 数字。
- 收紧多工具派发前校验与非执行证据：`screenshot.capture` 在 1 秒节流检查前完成 `includePixels`、`captureCursor`、`minimizedStrategy`、`reason`、`windowHandleHash` 与 `targetId` 校验并在前置失败时保留 `captureAttempted=false`、`minimizedWakeAttempted=false`，在 DOM 截图路由显式记录 `minimizedStrategyScope="not_applied_dom_route"`；`window.isolation` 拒绝非法 `cdpPorts`／`timeoutMs` 以及 `inspect` 下显式传入的空白或非字符串 `windowHandleHash`（不再静默回退默认端口或 `GetForegroundWindow`）；`clipboard.get`、`pointer.move`、`pointer.click`、`exec.run`（在侵入式预检与子进程派生前校验 `$.argv[i]`、`$.cwd`、`$.timeoutMs`）、`audit.query`（`auditScanAttempted=false`）、`automation.step` 与 `workflow.run`（校验 `dryRun`、`expectedPlanId`、`idempotencyKey`、`recoveryPatchSourceAuditId`、`recoveryPatches` 并剥离响应裁剪键以稳定 `planId`）均补齐 `wcm-core` 与 `wcm-mcp` stdio 层一致的派发前拒绝证据。
- `0.10.86` 首轮离线工作区全目标 Clippy 在空闲 6.67 GiB 时耗时 23.99 秒退出 0，锁定 debug 工作区构建在空闲 6.67 GiB 时耗时 30.92 秒退出 0；最终锁定离线 Clippy 在空闲 6.99 GiB 时耗时 0.72 秒退出 0，最终锁定 debug 构建耗时 2.01 秒退出 0，确认四个原生可执行文件和五个 `0.10.86` 包 ID，`Cargo.lock` 仅更新这五个工作区版本。空闲 6.99–7.31 GiB 下串行聚焦测试全部通过：`plan::tests::` 5/5、`catalog::tests::` 5/5、`audit::tests::` 2/2、`exec::tests::` 1/1、`runtime::desktop_tools::tests::` 12/12、`runtime::core_tools::tests::window_isolation_discover_cdp` 1/1、`runtime::orchestration_tools::tests::` 9/9、`runtime::target_tools::tests::` 29/29、`providers::dom::tests::` 75/75、`providers::action_evidence::tests::` 10/10、`providers::print_window_worker::tests::` 23/23、`tests::window_isolation_returns_capability_matrix_and_validates_move` 1/1、`tests::screenshot_requires_an_explicit_target` 1/1、`tests::phase3_maa_plan_workflow_idempotency_audit_and_dom_boundaries` 1/1、`wcm-mcp` 38/38、`wcm-dev` 4/4；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 本地回环 `MockCdp` 及注入式 UIA／剪贴板／端口发现夹具不验证真实 Chromium／WebView2 或桌面应用渲染、输入接受度或连续会话安全。原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）、完整工作区分批测试与 `core` smoke 在 `0.10.86` 上尚未执行。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.85 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 统一语义动作工具族（`action.click.timeoutMs`、`action.scroll.amount`、`action.scroll.timeoutMs`、`action.setValue.timeoutMs`、`action.select.timeoutMs`）及 `automation.step`（`action.amount`、`action.timeoutMs`、`budget.maxSteps`、`budget.maxScreenshots`）的整数目录 schema 与运行时校验：保留 `50.0`、`3.0` 等整值 JSON 数字的精确预算而不再静默回退默认值，小数、越界或非数值参数必须在目标查找、Provider 派发、`target.resolve` 执行或幂等缓存写入前返回 `validation_failed`、`inputPath`、`route="none"`、`dispatched=false`、`dispatchStage="before_dispatch"`、`partialDispatchPossible=false` 与 `verified=false`。
- 收紧 `Runtime::run_tool` 与 `automation.step`（`build_automation_plan_checked`）对 `action.click`、`action.scroll`、`action.setValue`、`action.select` 的前置契约：缺失或纯空白 `targetId`、缺失或不受支持的 `direction`（`up`／`down`／`left`／`right`）、缺失或非字符串 `value`、非对象 `action`／`verify`／`budget` 以及非法 `resolve.timeoutMs`／`action.*`／`budget.*` 必须在 `target.resolve` 触发最小化窗口唤醒或帧捕获前返回带明确 `inputPath` 的 `validation_failed`；对 `automation.step` 计划输入中的整值 JSON 数字完成规范化，使 `5` 与 `5.0` 生成一致的 `planId`；同步补齐 `wcm-mcp` stdio 层对 `action.click`、`action.scroll`、`action.setValue`、`action.select` 参数拒绝时的派发前非执行证据字段。
- 最终离线工作区全目标 Clippy 在空闲 6.99 GiB 时耗时 12.63 秒退出 0；锁定 debug 工作区构建在空闲 6.67 GiB 时耗时 25.72 秒退出 0，确认四个原生可执行文件和五个 `0.10.85` 包 ID，`Cargo.lock` 仅更新这五个工作区版本。空闲 6.67–6.99 GiB 下串行聚焦测试全部通过：`plan::tests::` 4/4、`catalog::tests::` 5/5、`runtime::target_tools::tests::` 29/29、`runtime::orchestration_tools::tests::` 8/8、`providers::dom::tests::` 75/75、`providers::action_evidence::tests::` 10/10、`providers::print_window_worker::tests::` 23/23、`tests::phase3_maa_plan_workflow_idempotency_audit_and_dom_boundaries` 1/1、`wcm-mcp` 37/37、`wcm-dev` 4/4；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 本地回环 `MockCdp` 与注入式 UIA 夹具不验证真实 Chromium／WebView2 或桌面应用渲染、输入接受度或连续会话安全。原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）、完整工作区分批测试与 `core` smoke 在 `0.10.85` 上尚未执行。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.84 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 统一 `action.interact.timeoutMs` 的目录 schema 与运行时校验为 `50..=5000` 整数预算（默认 `800`），保留 `50.0` 等整值 JSON 数字，并在进入任何目标路由、唤醒、截图或派发前拒绝小数、越界或非数值参数，返回 `validation_failed`、`inputPath="$.timeoutMs"`、`dispatched=false` 与 `dispatchStage="before_dispatch"`。收紧 UIA 语义 `scroll` 的整值 `deltaX`／`deltaY` 解析，消除向上 `120.0` 静默反转为向下 `-120` 的缺陷，显式非法增量在调用 UIA 前失败，零增量（`deltaX=0`、`deltaY=0`）必须返回无派发 `noOp=true`、`noOpReason="zero_scroll_delta"`、`dispatched=false`、`verified=false` 而不得向右误滚；Win32 后台模式的 `button`、`coordSpace`、`minimizedStrategy`、`verifyVisualChange` 与 `verifyMinChangeRatio` 同样在唤醒或基线捕获前完成校验。
- 通过 `DomInputPlan` 在建立任何 CDP WebSocket 连接前完成 `dom_input_dispatch`（`cdp-input`）前置参数校验：半边或非法 `x`／`y` 坐标、缺失或非法 `drag` `toX`／`toY`、非法 `button`、越界或非整数 `steps`／`durationMs` 以及非法 `deltaX`／`deltaY` 必须返回 `validation_failed`、`inputPath`、`dispatched=false`、`dispatchStage="before_dispatch"`、`domFocusRequestAttempted=false` 与 `cleanupAttempted=false`。恢复 `drag` `steps` 完整 `1..=200` 范围（移除原 `100` 步截断），将零增量 CDP `scroll` 统一为无派发 `zero_scroll_delta` 无操作，并将派发前校验失败提示与可能部分执行的 CDP 提示分离。
- 最终离线工作区全目标 Clippy 在空闲 6.35 GiB 时耗时 21.47 秒退出 0；锁定 debug 工作区构建在空闲 6.04 GiB 时耗时 31.50 秒退出 0，确认四个原生可执行文件和五个 `0.10.84` 包 ID，`Cargo.lock` 仅更新这五个工作区版本。空闲 4.45–6.04 GiB 下串行聚焦测试全部通过：`providers::dom::tests::` 75/75、`runtime::target_tools::tests::` 28/28、`providers::action_evidence::tests::` 10/10、`runtime::orchestration_tools::tests::` 7/7、`providers::print_window_worker::tests::` 23/23、`tests::phase3_maa_plan_workflow_idempotency_audit_and_dom_boundaries` 1/1、`wcm-mcp` 36/36、`wcm-dev` 4/4；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 本地回环 `MockCdp` 与注入式 UIA 夹具不验证真实 Chromium／WebView2 或桌面应用渲染、输入接受度或连续会话安全。原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）、完整工作区分批测试与 `core` smoke 在 `0.10.84` 上尚未执行。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.83 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 统一 `dom.find`、`dom-script`（`action.click`、`action.scroll`、`action.setValue`、`action.select`）与 CDP 键盘聚焦的目标重匹配逻辑，消除仅 `text`、仅 `role` 或 `(selector, role, text)` 组合目标退化为裸 `document.querySelector(sel)` 导致的假 `stale_target` 或首元素误匹配；`dom-script` 空查询目标在建立 CDP 连接前返回 `validation_failed` 与 `dispatchStage="before_dispatch"`。
- 收紧 `dom.find`／`target.resolve(kind="dom")`：在 HTTP `/json/list` 前校验查询字段，在成功与失败路径同步采样前后台／光标会话端点并向 `data` 与 `evidence` 传递只读非派发证据，将 `Runtime.evaluate` 的 `exceptionDetails`（`provider_unavailable`／`dom_query_script_exception` + `providerScriptError`）、缺失或非对象返回值（`dom_query_response_invalid`）以及 `/json/list` 页面未命中（`dom_page_not_found`、`observationCompleted=false`、`observationStatus="unavailable"`）与页面内完成的 `null` 未命中（`observationCompleted=true`、`observationStatus="not_found"`）严格区分。
- 最终离线工作区全目标 Clippy 在空闲 6.35 GiB 时耗时 9.92 秒退出 0；锁定 debug 工作区构建在空闲 6.04 GiB 时耗时 28.17 秒退出 0，确认四个原生可执行文件和五个 `0.10.83` 包 ID，`Cargo.lock` 仅更新这五个工作区版本。空闲 6.67 GiB 下串行聚焦测试全部通过：`providers::dom::tests::` 74/74、`runtime::orchestration_tools::tests::` 7/7、`runtime::target_tools::tests::` 26/26、`tests::phase3_maa_plan_workflow_idempotency_audit_and_dom_boundaries` 1/1、`providers::print_window_worker::tests::` 23/23、`wcm-dev` 4/4；debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。
- 本地回环 `MockCdp` 夹具不验证真实 Chromium／WebView2 渲染或连续会话安全。原生 `PrintWindow` 窗口测试（其前序 `0.10.82` 提权审批审查因 `content-blocked` 失败，请求 ID `20261213181102898734279nst5bIWJviWBe`，未重试、未绕过）、完整工作区分批测试与 `core` smoke 在 `0.10.83` 上尚未执行。改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.82 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 在已有捕获字节管道中加入有界、Worker 自报的程序边界。每条进度使用相同请求身份核对、八条数量上限和单 header 字节上限；仅保留最后接受的序号／阶段／准入后经过时间。进度不分配像素存储、不重置期限，不建立最终回执、原生完成、阻塞原因或应用效果。进度写入失败必须停止捕获；最终错误可交付时，通过该错误及自有 Worker 捕获中继保留报告的失败。
- 修正仅 EOF 时的完成标记。保留的 0.10.81 子进程 `55252` 提前退出回执同时具有 `workerReplyReceived=false` 与 `workerReplyCompleted=true`，产帧未知，自然退出 0、释放 IPC，并保留缺失回执错误。当前单独记录 `workerIpcEofObserved`；缺失最终 header 或声明帧不完整必须保持回执未完成、不交付输出。原始失败及 false／未知捕获／生命周期证据继续保留。
- 最终离线工作区／全目标 Clippy 在空闲 6.01 GiB 时耗时 18.64 秒退出 0；锁定 debug 工作区构建在空闲 9.84 GiB 时耗时 25.83 秒退出 0，确认四个原生可执行文件和五个 `0.10.82` 包 ID，`Cargo.lock` 仅变更这五个工作区版本。聚焦 Worker 测试 23/23 通过（空闲 6.95 GiB，总耗时 58.15 秒，测试运行 7.81 秒）：合成超时子进程记录 `reply_then_stall`（2,521 ms，PID `48452`，4 次等待／3 次信号／1 次超时，`workerReplyReceived=true`、`workerReplyCompleted=false`、`workerIpcEofObserved=false`、`frameProduced=true`、退出码 1）、`no_reply`（2,522 ms，PID `14008`，3／2／1，无回执与进度、退出码 1）及 `progress_then_stall`（2,511 ms，PID `32656`，4／3／1，`workerProgressCount=1`、`workerLastStage="native_geometry_query"`、`workerReplyReceived=false`、`workerReplyCompleted=false`、`workerIpcEofObserved=false`、退出码 1）。提前退出子进程 `exit_without_reply`（`20032`）、`progress_then_exit`（`31300`）和 `progress_then_short_header`（`44988`）均使用 3 次信号等待／0 次超时、自然退出 0，并保留 `workerIpcEofObserved=true`、`workerReplyReceived=false`、`workerReplyCompleted=false` 与 `print_window_worker_reply_invalid`；截断帧和可交付进度写入失败用例同样保持 `captureOutputDelivered=false`、`resourceReleaseVerified=false` 与 `verified=false`。这些传输夹具未执行原生窗口捕获或会话验收。
- 实际 debug `workspace-check` 与 `publication-check` 均返回 `ok=true`、`issueCount=0`。聚焦 `PrintWindow` 原生窗口测试首次因外部内存负载在空闲 2.98 GiB 时于启动前停止；随后的提权审批审查未执行即失败（`agent_router_api_error`，`code="content-blocked"`，请求 ID `20261213181102898734279nst5bIWJviWBe`，HTTP 400），未作绕过或等价重试。因此 `0.10.82` 的原生 `PrintWindow` 窗口测试（含暂停消息线程目标的最后阶段实测观测）、完整工作区分批测试与 `core` smoke 尚未执行；改动保留在本地工作区待用户指导，未打包、未发布、未替换已安装服务，2026-12-11 的远端推送拒绝保持有效且未重试。

0.10.81 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 捕获 Worker 的 2 ms 休眠轮询已替换为有界原生事件／进程等待。当前 I/O 事件与保留的子进程句柄在等待期间保持所有权；已观察退出的进程从后续 I/O 等待中移除。信号、等待次数与超时独立于 I/O 完成。未确认的完成查询、退出查询或等待失败停止清理观察并保留待定资源。本轮未运行 CPU 或吞吐基准。
- 14 项聚焦 Worker 测试通过。两项真实合成传输子进程超时分别为 2,517 ms（`reply_then_stall`，四次等待／三个信号／一次超时）与 2,513 ms（`no_reply`，三次等待／两个信号／一次超时）；清理确认取消／终止，观察退出码 1、释放 I/O，未交付帧。新增的提前退出子进程记录三次信号等待、自然退出 0，保留缺失回执错误、未知产帧及完成清理。这些传输夹具未执行原生捕获或应用／会话验收。
- 新增自有窗口夹具，在生产 full-content 捕获前暂停目标消息线程。2,514 ms 后返回 `provider_unavailable`／`print_window_worker_timeout`，目标仍暂停，记录三次等待／两个信号／一次超时、未交付帧及未知产帧／回读。子进程 `51492` 取消／终止确认、退出码 1 及 I/O／IPC 释放均已观察；目标单独释放并销毁。前台 `21433612`、光标 `(1279,720)` 端点保持。两次 `WM_PRINT` 计数均零，因此保持 `nativePrintCallBlockingVerified=false`：当前记录不能定位被阻塞的原生阶段，也不验证新帧或预期应用效果。
- 八项聚焦 `PrintWindow` 测试通过。其余六次实际内存／PNG 捕获保持标记／几何检查，均记录三次信号等待、零超时，前台 `21433612` 和光标 `(1279,720)` 前后相同。这些样本不证明连续会话保持，也不证明修复 0.10.80 光标差异。
- 初次编译拒绝原生 `WAIT_TIMEOUT` 导入与既有期限常量冲突，已用别名修正。临时 wrapper 参数变量修正最初遗漏 splatting，一次 Clippy／build 仅显示 Cargo 帮助；产物检查阻止继续，两个记录已明确作废为未执行，后续 helper 要求编译 profile 完成证据。最终实际 offline workspace／all-targets Clippy 在 58.71 秒后退出 0（空闲 6.12 GiB）；locked debug build 在 37.04 秒后退出 0（8.26 GiB），确认四个可执行产物／五个 `0.10.81` package ID。锁文件仅改变五个版本。
- 完整串行、no-fail-fast 工作区测试在 128.71 秒后退出 0（9.69 GiB）：552 项单元测试全部通过（agent 8、core 484、dev 4、MCP 36、smoke 20），另含 owned-worker IPC 和六项实际 stdio 生命周期。IPC 调用者保持前台 `21433612`、光标 `(675,918)`；14 项阶段样本端点／输入 tick 均保持，五组原始帧 RGB／alpha 差异零，受控标题／标记／值／选择／滚动方向检查通过。Worker 原生会话安全、Provider 验证和帧新鲜度仍未验证；最终捕获子进程 `60080` 记录三次信号等待、成功退出和 IPC 释放，`resourceReleaseVerified=false`。
- 实际 debug workspace／publication 检查分别在 0.83／0.25 秒后退出 0，问题数零。实际 debug core smoke 在 1.72 秒后以 16/16 通过（9.42 GiB），实际版本 `0.10.81`；PID `20328` 自然退出 0、I/O 释放、无终止调用且独立查询不存在。Runtime 环境前后未设置，恢复已验证。独立样本 `2026-12-13T18:09:27.3286122+09:00` 确认 22 个已记录 PID 均不存在、Rust 构建／项目 target 进程零、空闲 8.62 GiB。仅删除已检查的 helper 和空 smoke runtime；保留 `.codex/tmp/validation-0.10.81.log`、历史日志、既有验收文件和构建缓存。
- 既有光标及 0.10.78 帧差异仍未归因。暂停目标的结果仅验证捕获子进程有界失败／清理，不验证精确的 PrintWindow 阻塞位置、任意应用兼容性、最小化实时渲染或连续会话安全。未打包、发布、替换已安装服务或远端同步；2026-12-11 自动审批推送拒绝仍有效，未重试。

0.10.80 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 普通 `PrintWindow` 回退已改为保留句柄的单请求原生子进程和本地 overlapped IPC。Job 分配及双方 PID 核对完成后才准入；帧交付要求版本／目标／桌面证据匹配、完整回执／EOF、子进程成功退出及父级 IPC 所有权释放。2,500 ms Worker 等待和独立的 1,500 ms 清理等待不是整个工具／WGC 的硬期限。未完成清理的子进程与 I/O 存储继续保留并阻止替换，不终止目标应用。
- 修复清理待定拒绝的回执：`workerObservationScope="current_request"` 明确本次未创建、未提交、未产帧，旧子进程证据只保留在 `previousWorkerCleanup`。Busy／poisoned 状态保持既有清理／保留未知。13 项聚焦 Worker 测试通过；两项真实传输子进程超时夹具分别耗时 2,509／2,514 ms，保留取消／终止确认、实际退出及 I/O 完成，已回包但退出停滞的帧未交付。这些夹具未执行原生捕获，`resourceReleaseVerified=false`，应用／会话结果未验证。
- 七项聚焦 `PrintWindow` 测试通过，覆盖六次真实内存／PNG 捕获、物理外框、混合 DPI、标记像素及生命周期证据。嵌套的 `fixtureSessionObservation` 不能作为严格会话验收通过：两次捕获分别记录 `(1280,719) → (1279,719)`、`(1280,720) → (1280,719)`，前台 `104402658` 不变。其余四次记录端点保持，原因仍未归因。
- 首次 owned-worker 在原物理光标断言处退出 101：`(1280,720) → (1280,719)`，前台 `104402658` 不变。Capture-only preflight 已记录 `cursorPreserved=false`；随后只读拒绝自身记录端点保持及零派发。五组相邻原始帧的 RGB／alpha 差异均零。原失败保留在唯一日志中，后续通过样本不证明修复。
- 新增测试专用 `owned-session-stage`，只读采样滚动、准备／捕获、几何、拒绝及清理阶段，并在逐帧比较中保留 `printWindowWorker`。纯帧／会话投影检查通过，变化和缺失样本不提升为归因。最终 IPC 的 14 项阶段样本均保持 `(1137,779)`、前台 `21433612` 和输入 tick `386692796`；capture-only preflight 的 Worker `35776`／`62488` 记录退出／I/O 完成及 IPC 释放。受控预期标题／标记／UIA 状态检查通过，Provider 验证、Worker 原生会话安全、帧新鲜度及因果归属仍未验证。
- 最终 locked workspace／all-targets Clippy 在 13.85 秒后退出 0（空闲 9.31 GiB）。完整串行、no-fail-fast 工作区测试在 177.4 秒后退出 0（7.75 GiB）：550 项单元测试全部通过（agent 8、core 482、dev 4、MCP 36、smoke 20），另含 owned-worker IPC 和六项实际 stdio 生命周期。当前生产源码的 debug build 已在 10.6 秒后退出 0，确认四个可执行产物和五个 `0.10.80` package ID；之后只改变测试诊断。实际 debug workspace／publication 检查均 `ok=true`、`issueCount=0`，catalog 35/35、跟踪内部路径为空。
- 实际 debug core smoke 在 3.34 秒后以 16/16 通过（8.54 GiB），服务器实际版本 `0.10.80`。PID `20964` 自然退出 0、I/O 释放、无终止调用，独立查询确认不存在。Runtime 环境前后未设置，恢复已验证。最终独立样本 `2026-12-13T17:33:07.9858461+09:00` 确认 23 个已记录捕获／夹具／smoke PID 均不存在、项目 target 进程零、空闲 8.57 GiB。仅删除已检查的普通验证脚本和空 smoke runtime；保留唯一 `.codex/tmp/validation-0.10.80.log`、历史日志、既有验收文件及构建缓存。
- 0.10.78 两项帧差异（346／7,723 RGB 像素）及此前 0.10.80 光标差异仍未归因。未建立任意应用兼容性、连续会话保持、非输入桌面的新鲜 WGC 渲染或保持最小化时的前台等价交互。未打包、发布、替换已安装服务或远端同步；2026-12-11 自动审批推送拒绝仍有效，未重试。

0.10.79 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 修正 0.10.78 只读预检引入的测试回执缺陷：预检遮蔽了原始滚动后帧，虽然较早的语义帧断言通过，最终 IPC 回执却记录 `semanticFrameChangeObserved=false`。只读基线、几何及像素现使用独立变量，最终语义 metadata 必须保留原始 `true` 观察。完整帧预检／拒绝相等断言不变；这不是生产输入修复。
- 添加仅测试使用的父窗口 `WM_PAINT`／`WM_PRINT`／`WM_PRINTCLIENT` 进入／返回计数和显式所属线程 GDI-flush 计数。仅在两张原始 IPC 帧均已捕获后，通过九次有界标量所属线程请求读取，并校验 PID／线程身份。六次 `GetUpdateRect(..., bErase=false)` 快照记录失效区是否非空。这些顺序、非原子观察不等于 `PrintWindow` API 调用数，也不验证帧稳定性／新鲜度。
- 协作夹具的基线准备必须在所属线程确认子窗口重绘和 `GdiFlush`。重绘或 flush 失败返回零并使准备断言失败；稳定帧或拒绝操作捕获后必须不重绘，不改变生产截图路由或替换原始帧。确认只覆盖显式调用线程批次，不刷新任意目标线程，也不证明历史像素变化原因。
- 初始 observer Clippy 因 `GetUpdateRect` 要求 `HWND` 及 match-arm unsafe 转型缺少括号而退出 101。修正后 workspace／all-targets Clippy 在 1.32 秒后退出 0。尚未添加显式 flush 和回执修正的仅观察 IPC 基线在 7.90 秒后退出 0，五组原始帧相等、显式 flush 尝试零，并到达最终清理；其最终语义字段复现了回执缺陷。父窗口 print／print-client 计数零，该基线不能把 0.10.78 失败归因于这些回调。
- 回执修正及显式所属线程 flush 后，locked workspace／all-targets Clippy 在 1.53 秒后退出 0，聚焦 IPC 在 15.85 秒后退出 0，启动空闲 10.67／10.70 GiB、全局 Rust 构建／项目 target 进程均零。stable、recovery、missing-selection、只读预检及只读拒绝五组帧均为 RGB／alpha 变化零、`rawPixelsChanged=false`。父窗口 paint 进入／返回为 `7/7,11/11,19/19,22/22,23/23`，显式 flush 尝试／确认为 `2/2,3/3,4/4,5/5,5/5`；print／print-client 计数及六个失效区快照均为零／false。
- 聚焦最终回执保留 `semanticFrameChangeObserved=true`、独立验证的预期标记／标题、选择／滚动／值状态及只读值不变。前台端点为 `104402658`、物理光标端点 `(1168,733)`，Worker-ready／退出／I/O 释放断言通过。路由仍为 `print-window`，保留原始 WGC 非正尺寸原因；派发与 Provider `verified=false` 分离，系统输入／桌面切换／严格会话／真实应用验收均为 false。
- 0.10.78 的恢复帧 346 RGB 像素差异及只读拒绝后 7,723 RGB 像素差异（集中于 ListBox 窗口）仍未归因。仅观察及后续显式 flush 的通过不能证明其原因或修复，未放宽原始断言。通用同步 `PrintWindow` 截止时间覆盖、真实应用兼容、帧新鲜度及连续会话安全仍未验证。
- 完整串行 workspace 测试在 169.99 秒后退出 0，启动空闲 10.70 GiB、两类进程零。537 个单元测试全部通过：agent 8、core 469、dev 4、MCP 36、smoke 20；owned-worker IPC 和六项实际 stdio 生命周期验收通过。最终 IPC 语义帧字段为 `true`，只读预检／拒绝 RGB 差异零，Worker 退出／I/O 释放断言实际执行。本次通过不修复两项历史帧差异。
- 最终 locked workspace／all-targets Clippy 在 21.65 秒后退出 0（10.71 GiB），串行 debug build 在 4.11 秒后退出 0（10.52 GiB），两阶段启动进程均零。四个实际可执行产物存在，五个工作区 artifact package ID 均为 `0.10.79`，生成锁文件仅改变五个包版本。Artifact 核查 wrapper 最初按带名称 ID 过滤，实际 Cargo path-package ID 使用 `#version`；修正过滤后原始构建记录通过核查，未重跑构建。
- 实际 debug `workspace-check`／`publication-check` 在 1.19／0.36 秒后退出 0（10.72／10.70 GiB、两类进程零），均 `ok=true`／`issueCount=0`，catalog 35/35、跟踪内部路径为空。实际 debug core smoke 16/16 通过，3.37 秒后退出 0（10.69 GiB、两类进程零），实际服务器版本 `0.10.79`；PID `65024` 自然退出 0、I/O 释放、无终止调用，独立查询确认不存在。
- Runtime 环境前后未设置，`RuntimeEnvironmentRestored=true`；仅删除已检查含隐藏项为空、非链接的 `.codex/tmp/smoke-core-0.10.79-runtime` 目录，未使用递归或 `Force`。保留单一的 494,808-byte `.codex/tmp/validation-0.10.79.log`、历史 `.codex/tmp/validation-0.10.78.log`、两份预存验收文件及构建缓存。最终 `2026-12-13T15:12:37.6999836+09:00` 样本为空闲 10.70 GiB、Rust 构建／项目 target 进程零、smoke PID 不存在。未打包、发布、替换已安装服务或远端同步；2026-12-11 自动审批推送拒绝仍有效，未重试。

0.10.78 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 在既有捕获完成夹具中新增两项真实窗口 `frame_changed` 转换验收。观察器仅为帧等待保留一份额外 RGBA 比较基线，独立统计真实捕获中的精确 RGB／alpha 变化，不调用生产差分实现。第二次捕获完成后触发所有者线程绘制或销毁，不替换帧。既有图像／文本断言与原始帧元数据分别处理；生产路由、Schema、工具目录及依赖保持不变。
- 聚焦模块 7/7 通过，23.16 秒后退出 0，启动时空闲 10.85 GiB、全局 Rust 构建／项目 target 进程均零。帧成功回执包含三次捕获／两次比较：第二帧 RGB／alpha 变化均零，第三帧在 112,128 个像素中有 1,889 个 RGB 变化、alpha 变化零。独立统计与 `data.diff.changedPixels`、`sampledPixels` 及比率 `0.01684681792237443` 一致。
- 帧成功返回 `visualChangeObserved=true`／`conditionVerified=true`，保持 `dispatched=false`／`verified=false`。原始 `beforeCapture`、`afterCapture` 分别与观察器首末样本一致；累计字段保留首次非激活唤醒及最小化 `true→false` 端点。`frameWaitObservationScope=capture_samples` 不扩展为图像／文本 Provider 范围。
- 帧窗口丢失回执保留原始首帧及首次唤醒。两次无变化捕获后由所有者线程销毁窗口，第三次捕获返回原始 `target_not_found` 代码／消息。此前 `lastObservation` 保持 `no_change_observed`／`visualChangeObserved=false`，终端视觉变化、缺失的末次最小化端点及净变化均为 null；`windowStateChangeObserved=true` 保持，条件与动作均未验证。
- 六份聚焦转换回执的前台 `104402658`、物理光标 `(1168,733)` 和 input tick `349116343` 在操作前、后及清理后均相同。所有者线程均已 join，清理后原 HWND 不存在；窗口／类清理与五个 WGC 清理原语获得 API 确认，`resourceReleaseVerified=false`。唤醒位置为 `immediate_shell_predecessor`，不是绝对底部。严格持续会话安全、任意应用兼容性、持续最小化渲染与输入派发仍未验证；新增测试没有建立此前生产失败或生产修复。
- 首次 workspace／all-targets Clippy 在 20.01 秒后退出 101（空闲 10.81 GiB、两类进程零），新增比较器触发两项 `chunks_exact_to_as_chunks`，因此未启动完整测试阶段。定长遍历已改为 `as_chunks::<4>()`，未禁用告警。该修正后的 locked workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 11.58 秒后退出 0（10.91 GiB、两类进程零）。
- 完整串行工作区测试在 169.22 秒后退出 101（10.82 GiB、两类进程零）。537 项单元测试全部通过：agent 8、core 469、dev 4、MCP 36、smoke 20，包含全部七项视觉等待测试；实际 stdio 生命周期入口通过六项用例。Owned-worker 集成在只读拒绝后的不变帧断言失败：7,723 个 RGB 变化、alpha 变化零，全部位于另一列表窗口；只读值和选择／滚动端点 `[2,2]` 不变。原始拒绝保留零派发原语和验证 false，本次没有建立列表像素变化的原因。
- 新增只读拒绝前的仅捕获预检，保留所有既有严格断言并检查两组相邻帧的全像素相等。修改后的 workspace／all-targets Clippy 在 1.25 秒后退出 0（10.80 GiB、两类进程零）。修改后的 owned-worker target 在 6.16 秒后退出 101（10.75 GiB、两类进程零），尚未到达新预检：更早的恢复夹具断言在两次 PrintWindow 捕获间记录 346 个 RGB 变化、alpha 变化零、450×275 尺寸不变；两次均保留 `GraphicsCaptureItem reported non-positive dimensions` 和派发 false。新预检已编译但尚未执行；失败均未归因，生产输入／捕获逻辑及严格断言未改变，自有桌面整体验收未完成。
- 独立串行 debug 构建在 4.29 秒后退出 0（10.96 GiB、两类进程零），四个实际可执行产物存在，五个工作区 artifact package ID 均为 `0.10.78`；生成锁文件仅改变五个包版本。实际 debug `workspace-check`／`publication-check` 在 1.54／0.34 秒后退出 0（10.92／10.90 GiB、两类进程零），均 `ok=true`／`issueCount=0`，catalog 35/35、跟踪内部路径为空。
- 实际 debug core smoke 16/16 步骤通过，4.75 秒后退出 0（10.88 GiB、两类进程零），服务器版本 `0.10.78`。PID `25432` 自然退出 0、I/O 释放、无终止调用；独立查询确认不存在、项目 target 进程零。Runtime 环境前后均未设置，`RuntimeEnvironmentRestored=true`。仅删除已检查含隐藏项为空的 `.codex/tmp/smoke-core-0.10.78-runtime` 目录，未使用递归或 `Force`；保留单一的 825,774-byte `.codex/tmp/validation-0.10.78.log` 以跟踪两项未归因失败，原有两份验收文件、四个可执行文件及缓存保留。最终 `2026-12-13T14:28:11.4224781+09:00` 样本为空闲 10.90 GiB、Rust 构建／项目 target 进程均零、smoke PID 不存在。仓库和 smoke 检查不替代失败的 owned-worker 验收。未打包、发布、替换已安装服务或远端同步；2026-12-11 自动审批推送拒绝仍有效，未重试。

0.10.77 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 新增四项真实窗口视觉等待转换验收及一项受控观察器生命周期测试。`cfg(test)` 观察器仅在真实捕获和元数据完成后读取不可变结果，限定单线程／单目标，抑制递归通知并在展开时清理。专属非激活窗口线程处理消息，两秒内确认绘制／销毁，清理等待上限三秒；在第二次成功捕获后改变夹具，不替换帧，不改变生产捕获／输入路由、Schema、目录或依赖。
- 首次 30 秒资源门控期间可用内存从 5.33 降至 3.53 GiB，全局 Rust 构建进程两个、项目 target 进程零，未启动测试或创建验收日志，未终止无关进程。后续首次聚焦运行在 9.20 GiB、两类进程零时启动，58.74 秒后退出 101，1/5 通过。四项窗口测试失败均因新夹具把原始捕获元数据的 `route` 误读为 `captureRoute`，现已修正该断言。原始 Runtime 回执及清理在断言前完成；没有建立旧生产基线或发现新的生产缺陷。
- 原始图像／文本存在回执在两次未匹配读取后绘制内容，第三次读取命中。独立检查的标记像素依次为 `288,288,576`；图像 score 为 `1.0`，原生 OCR 返回 `H ELLO`，去除空白后匹配 `HELLO`。两者 `matched=true`／`conditionVerified=true`，保留首次唤醒及最小化 `true→false` 端点，保持 `dispatched=false`／`verified=false`／`visualChangeObserved=null`。
- 原始图像／文本不存在回执的前两次完整读取仍找到内容，随后所有者线程销毁窗口。第三次 Provider 读取保留原始 `target_not_found` 代码／消息，没有捕获，不建立内容不存在。末次原始失败与此前处理过的 `lastObservation` 分开；首次最小化端点仍为 true，缺失的末端点及净变化为 null，`windowStateChangeObserved=true` 和首次唤醒历史保持。两项条件及动作验证均为 false。
- 四份原始回执独立记录操作前、后及清理后的前台 `104402658`、物理光标 `(1168,733)`、input tick `349116343` 相同。所有者线程均已 join，清理后原 HWND 不存在；窗口销毁／类注销 API 确认成功，不声称通用资源释放已验证。WGC 使用 384×292／448,512 RGBA bytes、五次清理 API 确认，成功 OCR 读取保留两次确认。唤醒位置为 `immediate_shell_predecessor`，不是绝对底部。严格持续会话安全、任意应用兼容性、持续最小化渲染及输入派发未验证。
- 补充 CDP 诊断前的 workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 21.79 秒后退出 0（10.15 GiB、两类启动进程零）。
- 首次完整串行工作区测试在 137.85 秒后退出 101（10.27 GiB、两类启动进程零）：core 466/467、共 534/535 项单元测试通过，包含全部五项新增视觉测试；实际 stdio lifecycle 入口通过六个用例。既有 CDP 失败键按下清理测试只记录两次请求，预期为三次。现补充结构化 Provider 错误及请求类型诊断，未改变派发逻辑。仅增诊断的聚焦检查在 11.90 秒后 1/1 通过（10.89 GiB、两类进程零）：press-key／hotkey 保留原始关闭响应错误及一／两次释放确认，`pendingReleaseCount=0`、派发 unknown、输入／动作验证 false。后续通过不归因首次少收请求，也不验证真实浏览器输入。

- 最终 workspace／all-targets Clippy 在 9.08 秒后退出 0（11.00 GiB、两类启动进程零）。最终完整串行工作区测试在 106.93 秒后退出 0（10.89 GiB、两类进程零）：agent 8、core 467、dev 4、MCP 36、smoke 20，共 535 项单元测试全通过。Owned-worker 集成完成，实际 stdio 入口明确通过六项生命周期验收。最终四份真实窗口转换回执保持相同的三次读取命中／两次捕获后的终端失败、首次唤醒、独立端点观测及清理后原 HWND 不存在。此前 CDP 失败继续保留，未归因。
- 串行 debug 工作区构建在 4.13 秒后退出 0（10.98 GiB、两类进程零）。四个实际可执行产物存在，五个工作区 artifact package ID 均为 `0.10.77`；生成的锁文件仅改变五个包版本。未构建发布包或替换已安装服务。
- 实际 debug `workspace-check`／`publication-check` 在 2.65／0.35 秒后退出 0（11.02／11.01 GiB、两类进程零），均 `ok=true`／`issueCount=0`、catalog 35/35、跟踪内部路径为空。实际 core smoke 在 3.37 秒后退出 0（10.97 GiB、两类进程零），16/16 步骤通过，服务器版本 `0.10.77`。PID `21924` 自然退出 0、I/O 释放、无终止调用；独立查询确认不存在、项目 target 进程零。Runtime 环境前后均未设置，`RuntimeEnvironmentRestored=true`。这些检查不扩展应用兼容性或输入验证承诺；未执行远端同步或发布。
- 完成回执记录与独立核对后，仅删除已检查为非链接的 1,359,532-byte `.codex/tmp/validation-0.10.77.log` 和包含隐藏项检查为空的 `.codex/tmp/smoke-core-0.10.77-runtime` 目录，未使用递归或 `Force`。独立查询确认两条原路径及 PID `21924` 不存在、项目 target 进程零；两份原有验收文件和四个 debug 可执行文件保留。2026-12-11 的自动审批推送拒绝继续有效，未重试。

0.10.76 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 原生 text/image 等待在存在性判断前累计固定窗口的 Provider 样本，保留首次唤醒／状态样本及保守的前台／光标历史。首末原始 Provider payload 和失败代码／消息与累计字段独立。UIA／窗口等待、原生捕获／输入路由、Schema、工具数量及依赖保持不变；帧等待复用共同累计逻辑，其范围保持不变。
- 首次有界资源门控结束时空闲 5.83 GiB、全局 Rust 构建进程两个、项目 target 进程零，未启动验收。后续只读检查为空闲 7.07 GiB、同样两个构建进程。没有终止无关进程。旧基线仅在恢复到 7.46 GiB、两类进程零后启动。
- 实际 0.10.75 旧基线在 33.26 秒后退出 101，0/1 通过。自有非激活夹具完成 12 次图像读取及七次 OCR 读取。独立最小化状态为 `true→false`，两份结果却报告 `false→false`、唤醒 attempted/applied 均为 false；OCR 超时还缺少 `dispatched`。断言前已销毁夹具。
- 修复后的聚焦检查在 63.06 秒后退出 101（9.73 GiB、两类进程零），5/6 通过。原生夹具通过，图像／OCR 各读取 15 次，保留首次唤醒／已应用标志、`true→false` 净变化及已观察变化；四项受控累计回归通过。新增范围回归因直接索引错误结果中不存在的 `data` 而失败；现要求 evidence 存在，仅在 data 存在时检查。没有因这项测试代码修正重放原生请求。
- 聚焦原生采集使用 WGC/D3D11、384×292、448,512 RGBA bytes；独立检查全部 576 个预期标记像素。图像读取以 score 1.0 找到标记；OCR 完成并交付识别，未找到未绘制的 sentinel。两项等待均返回 `timeout`、`matched=false`、`conditionVerified=false`、`verified=false`、`dispatched=false`、`visualChangeObserved=null`。首末原始结果保留各自唤醒采样，唤醒边界保持 `immediate_shell_predecessor`。WGC／OCR 清理报告五／两次 API 确认，`resourceReleaseVerified=false`。
- 前、后及清理后的独立前台 `104402658`、物理光标 `(1168,733)`、input tick `349116343` 均相等；`IsWindow` 确认夹具不存在。这些端点观测不证明持续安全、新帧、操作已派发或真实应用兼容性。严格会话及真实应用验收未执行。
- 首次 all-targets Clippy 在 10.65 秒后退出 101（8.21 GiB、两类进程零）：新增 smoke 向量保存借用的结构化回复，超出回复所有者寿命（`E0597`）。现向量持有克隆的回复值；保留原始编译失败记录。
- 最终 workspace/all-targets Clippy 在 29.62 秒后退出 0（8.65 GiB、两类进程零），零告警。完整串行工作区测试在 204.97 秒后退出 0（8.62 GiB、两类进程零）：agent 8、core 462、dev 4、MCP 36、smoke 20，530 项单元测试全通过。修正后的范围回归通过，owned-worker IPC 完成，实际 stdio lifecycle 入口明确通过六个用例；零测试摘要不作为这些用例的证据。
- 完整运行的视觉夹具完成 14 次图像读取及 13 次 OCR 读取，均保留首次唤醒／已应用标志和独立观察到的 `true→false` 状态变化，均返回 `timeout`、`conditionVerified=false`、`verified=false`、`dispatched=false`。前台、光标、input tick 与清理后窗口不存在的结果与聚焦回执一致。未改动的 owned-worker stable／recovery／missing-selection／read-only 帧比较报告 hash 相同、RGB／alpha 变化零；PrintWindow 回退、不可用的 Worker 前台采样、`backgroundSafe=false`、Provider verification false 保持可见。本次通过不归因或修复此前原生失败。
- 串行 debug 构建在 8.92 秒后退出 0（7.68 GiB、两类进程零），四个实际可执行文件存在、五个 Cargo package ID 均为 `0.10.76`；锁文件仅改变这五个工作区包版本。当前 debug `workspace-check`／`publication-check` 在 1.19／0.51 秒后退出 0（7.63／7.38 GiB、两类进程零），均 `ok=true`／`issueCount=0`、catalog 35/35、跟踪内部路径为空。
- 实际 core smoke 在 4.48 秒后退出 0（8.04 GiB、两类进程零），16/16 步骤通过，服务器版本 `0.10.76`。新增视觉步骤验证缺失窗口 OCR 和非法模板图像失败：各保留一次 Provider 尝试、零捕获／派发、条件／动作验证 false、首末原始失败相同且包含原始代码／消息；未出现帧等待范围或伪造的此前观察。PID `48940` 自然退出 0、I/O 释放、未执行终止；独立查询确认不存在、项目 target 进程零。原 Runtime 环境未设置，恢复后仍未设置，`RuntimeEnvironmentRestored=true`。
- 完成原始回执记录及独立核对后，仅删除已检查为非链接的 619,165-byte `.codex/tmp/validation-0.10.76.log` 和包含隐藏项检查为空的 `.codex/tmp/smoke-core-0.10.76-runtime` 目录，未使用递归／`Force`。独立查询确认两条原始路径不存在、PID `48940` 不存在、项目 target 进程零；两份原有验收文件及四个 debug 可执行文件保持。没有打包、发布、替换已安装服务或远端同步；既有自动审批推送拒绝继续有效，未重试。

0.10.75 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 帧变化等待累计已采样的唤醒、窗口状态和保守会话证据，不保留无限增长的帧历史。首／末最小化端点、两端净变化与任何已观测采样变化分开；原始基线／末次捕获与最新失败独立保留。只有基线的超时不表示完成比较。捕获／输入路由、数值 Schema、工具数和依赖未变；工具说明与三语言契约补齐新的证据范围。
- 新夹具首次基线在 8.27 秒后退出 101（可用 10.41 GiB、两类启动进程零）：三项断言错误使用 JSON Map 的显示格式，没有执行测试。修正夹具后，实际 0.10.74 基线在 18.48 秒后退出 101（10.54 GiB、两类进程零），0/3 通过。自有最小化窗口取得 WGC 帧并完成 26 次比较，无已观测像素变化，最终超时。原始 `beforeCapture` 记录已应用唤醒，独立最小化为 `true→false`，顶层却被末帧覆盖为无唤醒及 `false→false`。
- 修复后的聚焦回归 49.20 秒内 6/6 通过（10.32 GiB、两类进程零）。较早 Clippy／完整工作区检查在 32.16／216.84 秒后通过（10.28／8.99 GiB、两类进程零），含 523 项单元测试；随后差异复核发现帧等待入口默认字段误放在相似的 `observe.snapshot` 包装器。新增实际入口回归在 12.41 秒后退出 101（10.40 GiB、两类进程零），0/1 通过：缺少窗口选择器时未返回 `dispatched=false`。代码已归位到 `observe.waitFor`，较早通过记录不作为最终版本检查。
- 两次聚焦检查就绪门控在 10.55／9.97 GiB 时观察到一个相关原生进程，未启动测试。后续最终 Clippy 门控在 30 秒有界就绪等待后停止，期间可用 5.71–6.35 GiB、两个相关原生进程，未启动 Clippy。未终止无关进程，未放宽 6 GiB／零原生进程启动门槛。
- 最终工作区／全部目标 Clippy（`-j 1 -- -D warnings`）在 15.62 秒后退出 0（9.78 GiB、两类启动进程零）。完整串行工作区测试（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）在 125.57 秒后退出 0（10.09 GiB、两类进程零）：core 456/456、agent 8/8、dev 4/4、MCP 36/36、smoke 20/20，共 524 项。Owned-worker 验收完成，实际 MCP stdio 生命周期六项通过。
- 最终自有窗口帧等待完成 34 次比较，返回 `timeout`、`visualChangeObserved=false`、`conditionVerified=false`、`verified=false`、`dispatched=false`。`wgc-d3d11` 捕获路由保留原始基线唤醒=true／末次唤醒=false，累计唤醒及两种状态变化字段保持 true，首／末最小化为 `true→false`。另一个 50 ms 基线等待记录零次比较、`lastObservation.observationStatus="baseline_captured"`、`observationCompleted=false`、`visualChangeObserved=null`，没有 `afterCapture`；独立最小化同样为 `true→false`。
- 基线与最终自有窗口回执在操作前、后及清理后保持前台 `104402658`、物理光标 `(1168,733)`、input tick `349116343`；独立查询确认夹具 HWND 不存在。最终 WGC 元数据保留 384×292／448,512 RGBA bytes、五次清理 API 确认及 `resourceReleaseVerified=false`。唤醒读回为 `immediate_shell_predecessor`，不是绝对 Z 序底部。持续会话安全、新帧和真实应用验收仍未验证。
- 串行 debug 构建 7.54 秒后退出 0（7.95 GiB、两类进程零），四个实际可执行文件存在、五个 Cargo package ID 为 `0.10.75`。锁文件仅改变五个工作区包版本。实际 `workspace-check`／`publication-check` 在 3.33／0.74 秒后退出 0（8.02／7.99 GiB、两类进程零），均 `ok=true`／`issueCount=0`、catalog 35/35、跟踪内部路径为空。
- 实际 core smoke 在 3.95 秒内 15/15 步骤通过、原生命令退出 0（8.50 GiB、两类进程零），服务器版本 `0.10.75`。新增步骤验证 Runtime 选择器早期拒绝与缺失目标捕获失败；两者保持未派发／未完成／未验证证据，后者在原始 `afterCapture` 保留一致的失败代码／消息，不伪造基线。外层脚本误读取规范化 `ServerInfo.version` 而非 `serverVersion`，因此退出 1；首次后续复核脚本也因 PowerShell 布尔字面量缺少 `$` 而失败。修正后复用原始成功回执核对，没有重放请求。PID `18188` 自然退出 0、I/O 释放、无终止调用；独立查询确认不存在、项目 target 进程零。原脚本 `RuntimeEnvironmentRestored=true`、前后均缺省的恢复回执保持。
- 未改动的 owned-worker 稳定、恢复、缺失选择及只读 PNG 帧对保持同一 hash，RGB／alpha 变化零。PrintWindow 回退、未知 Worker 前台样本、`backgroundSafe=false`、Provider `verified=false` 仍明确保留。本轮通过不归因历史帧失败，不建立任意应用兼容性、持续最小化渲染或完整隔离输入。未推送、打包、发布或替换已安装服务。
- 回执事实完成记录及独立核对后，仅删除已检查为非链接的 829,895-byte `.codex/tmp/validation-0.10.75.log` 和包含隐藏项检查为空的 `.codex/tmp/smoke-core-0.10.75-runtime` 目录，未使用递归／`Force`。独立查询确认两条原始路径均不存在、项目 target 进程零；两份原有验收文件、可复用 Rust debug 缓存和四个实际可执行文件均保留。

0.10.74 在 2026-12-13（Asia/Tokyo）的本轮记录：

- Runtime `observe.waitFor` 在使用查询、捕获、唤醒或 native session 准入前拒绝显式非法 `minChangeRatio`。省略时仍使用 `0.01`，合法小数／整数保留闭区间 `0.0001..=1.0`。数值 Schema、捕获／输入路由、工具数量和依赖未变，仅参数说明指明既有约束。直接 MCP 请求原先已存在更早的 Schema 校验；本修复覆盖 Runtime 与嵌套串行工作流调用。
- 较早的就绪检查记录可用 8.77 GiB、一个构建进程／零项目 target 进程；未启动重任务或终止进程。随后旧实现的首次基线在 5.76 秒后退出 101（9.43 GiB、两类进程零），因为新夹具对 JSON 值调用 `contains_key`，没有执行测试。修正该夹具调用后，实际 0.10.73 基线在 27.66 秒后退出 101（8.60 GiB、两类进程零），0/2 通过。夹具编译失败与产品回归分开保留。
- 修复前的真实自有窗口回执中，`null`、`0.0`、`1.0001` 均进入 WGC 捕获及显式唤醒，产生帧、将最小化从 `true→false` 改变后返回 `timeout`，`conditionVerified=false`、`verified=false`。非法阈值被设为默认值或夹紧，而非拒绝。失败不撤销已记录的恢复，也不建立新帧或验证动作。
- 最终 workspace／all-targets Clippy（`-j 1 -- -D warnings`）37.97 秒后退出 0（9.06 GiB、两类启动进程零）。完整串行 workspace 测试（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）207.03 秒后退出 0（9.25 GiB、两类进程零）：core 449/449、agent 8/8、dev 4/4、MCP 36/36、smoke 20/20，共 517 项。Owned-worker 完成，实际 MCP stdio 生命周期报告六项通过。
- 最终自有窗口非法阈值回执对三种值均返回 `validation_failed`、准确输入路径和 Runtime 降级原因，保留 `route/captureRoute="none"`、无捕获／唤醒／派发、不可用／未完成观察、无上一观察或返回目标、`conditionVerified=false`、`verified=false`、`visualChangeObserved=null`。独立最小化观测保持 `true→true`。基线及最终回执的操作前、操作后、清理后均保持前台 `104402658`、物理光标 `(1168,733)` 和 input tick `349116343`；独立查询确认夹具 HWND 不存在。这些端点不验证持续会话保持或真实应用兼容性。
- 串行 debug 构建 7.13 秒后退出 0（8.63 GiB、两类进程零），四个实际可执行文件存在、五个 Cargo package ID 为 `0.10.74`。锁文件仅改变五个工作区包版本。实际 `workspace-check`／`publication-check` 在 1.27／0.67 秒后退出 0（8.73／9.24 GiB、两类进程零），均 `ok=true`／`issueCount=0`、catalog 35/35、跟踪内部路径为空。
- 额外的实际 debug 服务器 stdio 验收在版本 `0.10.74` 收到五项有序回执。直接非法输入保留 Schema `validationReason="type"`，不带 Runtime 降级标记；非法嵌套工作流保留 `wait_min_change_ratio_invalid` 及原始无捕获／唤醒／派发、Provider 未验证证据。合法阈值两端 `0.0001` 与整数 `1` 通过参数验证，并对合成缺失窗口返回 `target_not_found`。验收验证预期拒绝／信封结果，不验证应用输入或像素。PID `34384` 在 2.44 秒后自然退出 0（9.95 GiB、两类进程零），I/O 读取完成、进程句柄释放；独立查询确认不存在、项目 target 进程零，无终止调用。
- 实际 core smoke 2.72 秒内通过 14/14 steps（8.66 GiB、两类进程零），服务器版本 `0.10.74`。PID `2004` 自然退出 0、无终止调用，I/O 释放；独立查询确认不存在、项目 target 进程零，任务 shell 的 runtime 环境已恢复。
- 未改动的 owned-worker 稳定、恢复、缺失选择及只读 PNG 帧对保持相同 hash，RGB／alpha 变化为零。Worker 退出及 I/O 释放已观测；捕获仍走 PrintWindow 回退、Provider `verified=false`。本次通过不归因历史帧失败，也不验证持续会话安全、帧新鲜度或真实应用验收。未推送、打包、发布或替换已安装服务。
- 回执记录及独立核对完成后，仅删除 `.codex/tmp/validation-0.10.74.log`、在 `.codex/tmp/smoke-core-0.10.74-runtime` 内由本轮单个工作流生成的 217-byte `audit.jsonl`，以及经隐藏项检查为空、非链接的该目录。独立路径检查确认全部不存在；原有 CDP 验收脚本、describe 回执、Rust debug 缓存和四个可执行文件均保留。

0.10.73 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 图像解析仅针对 `minimized_no_frame` 选择缺帧恢复提示，指明不变的 `report_only` 默认策略、显式非激活唤醒、窗口状态变化、不保证新帧及兼容语义／另行授权的隔离路径。调整阈值不能产生缺失帧。本轮仅改变图像解析提示和回归断言；捕获／输入路由、等待提示、Schema、工具数量和依赖未变。
- 旧 0.10.72 原生基线在 24.15 秒后退出 101（可用 9.05 GiB、构建／项目 target 进程零），0/1 通过：缺帧提示仍建议 “lower minScore if needed”，未指明显式唤醒策略。该 report-only 回执保留 `provider_unavailable`、`minimized_no_frame`、`route/captureRoute="none"`、无捕获／派发／唤醒及最小化 `true→true`。同一夹具后续显式请求的唤醒仍先将最小化改为 `false`，再返回未完成预算错误；最终提示断言失败不撤销该状态变化。
- 最终 workspace／all-targets Clippy（`-j 1 -- -D warnings`）35.78 秒后退出 0（8.73 GiB、两类启动进程零）。完整串行 workspace 测试（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）206.08 秒后退出 0（8.11 GiB、两类进程零）：core 446/446、agent 8/8、dev 4/4、MCP 36/36、smoke 20/20。Owned-worker 完成，实际 MCP stdio 生命周期报告六项通过。
- 最终真实自有窗口 report-only 回执保留原 `provider_unavailable`／`minimized_no_frame`、不可用／未完成观测、`dispatched=false`、`verified=false`、`visualChangeObserved=null`、无 `imageMatch` 或返回目标及不变的最小化。新提示指明显式唤醒参数、状态变化及不保证新帧。后续显式唤醒保留 `true→false`、`wgc-d3d11`、50,000,000 次比较和 `budget_exceeded`，不派发输入或验证不存在。
- 图像夹具记录到清理后保持前台 `104402658`、物理光标 `(1168,733)`、input tick `349116343`；独立查询确认 HWND 不存在。WGC 保留 384×292／448,512 RGBA bytes 和五次清理 API 确认，`resourceReleaseVerified=false`。帧新鲜度、持续会话安全和真实应用验收仍未验证。
- 未改动的 owned-worker 稳定、恢复、缺失选择、只读 PNG 帧对保持相同 hash，RGB／alpha 变化为零。Worker 退出和 I/O 释放已观测；PrintWindow 回退保留原 WGC 错误、未知 Worker 会话端点、`backgroundSafe=false`、Provider `verified=false`。本夹具通过不归因或修复历史验收失败。
- 串行 debug 构建 6.31 秒后退出 0（8.25 GiB、两类进程零），四个实际可执行文件存在、五个 Cargo package ID 为 `0.10.73`。实际 `workspace-check`／`publication-check` 在 0.74／0.72 秒后退出 0（8.98／8.27 GiB、两类进程零），均 `ok=true`／`issueCount=0`、catalog 35/35、跟踪内部路径为空。锁文件仅改变五个工作区包版本。
- 首次 core-smoke 前置门控在可用 8.87 GiB、一个构建进程／零项目 target 进程时阻止启动，未创建 runtime 目录／子进程，也未终止进程。该构建结束后，实际 core smoke 7.17 秒内通过 14/14 steps（7.55 GiB、两类进程零），服务器版本 `0.10.73`。PID `60692` 自然退出 0，无终止调用、I/O 释放；独立查询确认不存在、项目 target 进程零。显式 null-string 恢复保持任务 shell 环境；原门控拒绝及先前 0.10.72 false 环境恢复回执均未改写。未打包、发布或替换已安装服务。
- 回执完成记录及独立核对后，仅删除 `.codex/tmp/validation-0.10.73.log` 和包含隐藏项检查为空、非链接的 `.codex/tmp/smoke-core-0.10.73-runtime` 目录。独立路径检查确认两项不存在；原有 CDP 验收脚本、describe 回执、Rust debug 缓存及四个可执行文件均保留。

0.10.72 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 模板匹配的全部搜索阶段共享 50,000,000 次样本像素比较预算。边界回归覆盖零预算、误差剪枝、阶段转换、恰好用完预算、掩码、区域及精确满分提前完成。耗尽保留未完成观测和达到阈值的精确候选分数，不得存储目标或建立图像不存在。解析和命中等待保留 `imageMatch`、`dispatched=false`、`verified=false`、`visualChangeObserved=null`，与 `conditionVerified` 分开。
- 均匀近似匹配 witness 使用 512×256 帧和 24×24 模板。旧匹配器完成用时 5,151 ms；精确扫描比较下界 65,627,712 为解析推导，不是旧实现的实测计数。有界 focused 运行在实际 50,000,000 次比较处停止，用时 1,338 ms、phase `exact`、候选分数 `0.996078431372549`。这些是单夹具测量，不是通用延迟或性能保证。
- 非激活自有窗口 WGC 夹具独立核对 256×160 区域的全部 40,960 个像素。128×128 近似模板的精确搜索比较下界为解析值 69,746,688。解析、存在等待、不存在等待及显式唤醒均在实际 50,000,000 次比较处返回 `budget_exceeded`，不返回目标或验证不存在。默认 `report_only` 保持最小化，不启动捕获或匹配；显式唤醒保留最小化 `true→false`、已应用唤醒及未完成搜索。
- 区域缩至 128×128 后，非满分匹配以 36,864 次比较完成。`minScore` 提高至 1.0 后，不存在观测以 4,098 次比较完成，等待 `conditionVerified=true`、Provider `verified=false`。此前 50 ms 夹具 deadline 在 53 ms 后失败，保留已完成／not-found 的最后观测；夹具等待现使用 3,000 ms，未改变产品 deadline 检查或断言。
- Owned-worker 验收有不同阶段的失败：最初缺失选择稳定断言保留未变的选择／滚动读回，但未记录原帧对比较；后续 invoke 后稳定帧在 `[235,118,59,12]` 内改变 424 个 RGB 像素；再后完整工作区测试在恢复阶段失败，`[34,155,138,14]` 内改变 1,089 个 RGB 像素。后两次原 PNG 比较与生产 `visualChangeObserved=true` 一致，不是差分误报。尚未建立这些失败的共同原因。
- 可合作自有夹具现对 `WM_PAINT`／`WM_PRINTCLIENT` 绘制完整客户区背景和 marker，使用系统色 class brush，并裁剪子窗口区域。五次基线捕获前使用同步 `RedrawWindow` 包含子窗口；稳定帧或拒绝操作后的捕获前不插入重绘。原 PNG 比较和无变化断言保持不变。未改变产品阈值、系统动画／主题、物理输入或桌面切换。中间回执宏触及 recursion limit 的编译失败已通过宏外扩展 JSON 对象修复，未提高递归上限。
- 最终 workspace／all-targets Clippy（`-j 1 -- -D warnings`）1.68 秒后退出 0（可用 11.47 GiB、构建／项目 target 进程零）。完整串行 workspace 测试（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）86.81 秒后退出 0（11.41 GiB、两类启动进程零）：core 446/446、agent 8/8、dev 4/4、MCP 36/36、smoke 20/20。Owned-worker target 完成，实际 MCP stdio 生命周期报告六项通过。此前完整运行 66.15 秒后退出 101，失败事实保留如上。
- 最终 owned-worker 稳定、恢复、缺失选择和只读帧对的原 PNG hash 均相同，RGB／alpha 变化像素均为零。缺失选择保持 `(2,0)→(2,0)` 和零派发。语义期望值／选择／滚动及 marker 检查独立于派发与帧变化通过；Worker 退出和 I/O 释放已观测。PrintWindow 回退保留 WGC 非正尺寸错误、父端前台／光标保持、未知 Worker 端点、`backgroundSafe=false`、Provider `verified=false`，不建立持续会话或真实应用验收。
- 最终图像回执保留 `wgc-d3d11`、384×292／448,512 RGBA bytes、未回退 PrintWindow 和五次清理 API 确认。记录端点到清理后保持前台 `104402658`、物理光标 `(1168,733)`、input tick `349116343`；独立查询确认夹具 HWND 不存在。`resourceReleaseVerified=false`；帧新鲜度、持续会话安全和真实应用验收仍未验证。这些观测不建立任意应用兼容性或仍最小化时的实时渲染。
- 串行 debug 构建 5.64 秒后退出 0（11.16 GiB、两类启动进程零）。首次产物核对使用了错误 MCP 文件名；检查确认实际声明的 `windows-control-mcp-native.exe`、四个 debug 可执行文件和五个 `0.10.72` Cargo package ID。实际 debug `workspace-check`／`publication-check` 在 1.36／0.38 秒后退出 0（10.31／10.41 GiB、两类进程零），均 `ok=true`／`issueCount=0`，catalog 35/35、跟踪内部路径为空。锁文件仅改变五个工作区包版本，依赖未变。
- 实际 debug core smoke 3.84 秒后通过 14/14 steps（10.31 GiB、两类启动进程零），初始化服务器版本 `0.10.72`。Child PID `30460` 未经终止自然退出 0、I/O 释放；独立查询确认进程不存在、项目 target 进程零。任务 shell 的环境恢复比较返回 false：隔离探针复现缺失值转空串，并确认显式 null-string 删除恢复缺失。新 shell 未继承 runtime override；未改写原 false 回执。未打包、发布或替换已安装服务。
- 保留上述事实后，已检查为非链接的 1,133,195-byte 本轮日志和空 smoke runtime 目录以非递归／无 force 方式删除。独立查询确认两条原路径不存在，两份原有验收文件、可复用 debug 缓存和四个可执行文件保留。

0.10.71 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 既有自有窗口遮挡矩阵在建立夹具、目标捕获前后、后台点击前后以及独立点击后帧取得后，检查物理外框／客户区矩形、所有权、直接 Z 序邻居、存在性、可见性、最小化和非 topmost 状态。不得仅凭初始摆放及目标颜色像素认定夹具仍被遮挡。这些是端点快照，`continuousOcclusionVerified=false`，真实应用验收未执行。
- 夹具清理在 Worker join／文件删除前后保留前台、物理光标及最后输入端点，包括断言展开路径。成功矩阵在清理后独立读取两个自有 HWND，并比较清理会话端点。API 确认和自有窗口不存在不得提升为通用 WGC／资源释放验证，保持 `resourceReleaseVerified=false`。
- 缺失的几何／邻居采样保留 null 关系、具名查询诊断及实际可用的原始 HRESULT，不在捕获／动作收据记录前 panic。点击后内存帧在断言前保留原始 Provider 结果和独立会话端点。已删除的自有 HWND 提供未完成查询对照。
- 本轮修改原生验收覆盖，不修改生产捕获／输入路由、MCP Schema 或依赖。既有派发、视觉变化、独立夹具预期、最小化唤醒／状态变化及 Provider 失败仍分别记录。
- 初次聚焦矩阵在 60.48 秒后退出 0，1/1 通过（可用 9.85 GiB、构建／项目 target 进程零），目标帧为 382×291／444,648 RGBA 字节，绿色中心 `[20,200,20]`。该检查先于最终 null 查询诊断和独立采样的点击后内存帧；下述完整套件覆盖追加实现。
- 最终 workspace/all-targets Clippy（`-j 1 -- -D warnings`）在 25.41 秒后退出 0（9.82 GiB、两类进程零）。完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）在 161.50 秒后退出 0（9.51 GiB、启动时两类进程零）：core 436/436、agent 8/8、dev 4/4、MCP 36/36、smoke 20/20。独立 owned-worker target 完成，实际 MCP stdio 生命周期入口报告六项通过；零测试入口不建立这些检查。
- 最终矩阵在捕获／点击前后及原始点击后内存帧取得后，保持客户区覆盖／直接自有邻居断言。`wgc-d3d11` PNG 为 304×232／282,112 RGBA 字节，绿色中心 `[20,200,20]`；独立点击计数／蓝色像素断言通过。输入路由为 `win32-bg-message`，验证捕获为 `wgc-d3d11`，分别记录；派发／视觉变化为 true，Provider `verified=false`。前台 `104402658`、物理光标 `(1168,733)` 和输入 tick `349116343` 在记录端点保持至清理后。
- 清理后独立查询确认两个自有 HWND 均不存在。已删除窗口对照返回 `queryComplete=false`、null 矩形／关系、四项具名几何不可用观测及三项原始 `GetWindow` 错误，HRESULT 为 `0x80070578`。存活快照查询完整；连续遮挡／会话、真实应用和帧新鲜度仍未验证。未修改的 UIA／Worker 检查通过不归因或修复历史失败；owned-worker 回退保持 WGC 非正尺寸原错误、`providerVerified=false`、Worker 会话采样不可用和 `backgroundSafe=false`。
- 最小化 `report_only` 保持 `true→true`、`route="none"` 及 1×1 元数据占位图，不产生帧。显式唤醒保持 `true→false`、`wgc-d3d11`、预期绿色目标及观测到的 `immediate_shell_predecessor` 边界。后续 PNG 输出失败保持错误 183、已产生但未交付的帧、`captureReliable=false` 及唤醒／状态变化；不可读 PNG 保留错误 3。未将失败捕获改为成功或静默回退。
- 串行 debug build 在 6.40 秒后退出 0（8.26 GiB、两类进程零），四个实际可执行产物存在，五个 Cargo package ID 均以 `#0.10.71` 结束。实际原生 `core` smoke 在 5.02 秒后退出 0（8.69 GiB、两类进程零），14/14 步骤通过，服务器版本 0.10.71。三项阈值 Schema 拒绝收据保持精确输入路径、无捕获／唤醒／派发、false verification 及缺失／null 会话端点。子进程 PID `42612` 自然退出 0、未执行终止、I/O 已释放；独立查询确认不存在，项目 target 进程零。
- Debug `workspace-check`／`publication-check` 在 0.82／0.43 秒后退出 0（8.31／8.46 GiB、启动时两类进程零），均为 `ok=true`／`issueCount=0`、catalog 35/35、tracked internal paths 为空。锁文件仅修改五个 workspace 包版本。未打包、发布或替换已安装服务。
- 独立清理检查确认九个原始夹具 PNG 路径均不存在。八个保留删除确认；`bg-live` 的 not-found／`removeAcknowledged=false` 收据保持。已检查无链接的日志为 357,582 字节，原生 smoke runtime 目录为空；两个既有验收文件、debug 缓存及四个可执行产物仍存在。
- 相关收据写入上述记录后，仅删除本轮日志和空 runtime 目录，未使用递归／Force。独立查询确认两个原始路径不存在，并确认两个既有验收文件、可复用 debug 缓存及四个可执行产物保留。

0.10.70 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 图像阈值验证拒绝显式 null、错误类型和 `[0.1,1.0]` 外的值，不再替换／裁剪，仅缺失时采用 0.9。Runtime 在模板处理／窗口捕获／唤醒前拒绝并保持已采样的会话证据。三处共享视觉查询 Schema 声明相同可选数字边界；Schema 失败返回未执行／未完成观测证据，不采样会话端点。区域验证通过共享图像查询错误构造器保持既有诊断。匹配分数、捕获／输入路由及依赖不变；更新五个 workspace 包版本。
- 旧生产实现基线在 40.82 秒后退出 101（7.56 GiB、构建／项目 target 进程零），0/5 通过：core 0/3、MCP 0/2。首个 null 阈值进入 base64 解码，返回 `template_png_input_failed`／`base64_decode`，没有阈值输入路径；阈值 Schema 缺失，首个 MCP Schema／serve 断言失败。对应循环后续非法值变体未执行；未建立基线真实窗口唤醒或错误不存在结果。
- 修复后聚焦检查在 97.77 秒后退出 0（8.59 GiB、两类进程零），core 5/5、MCP 2/2。覆盖缺失默认、数字边界、十一类 Runtime 非法输入、共享 Schema 边界及 `Server.serve` 内存流的拒绝证据；其他过滤后零测试入口不建立完整套件或外部 stdio 验收。
- 聚焦自有窗口夹具使用不透明 PNG、字符串阈值 `"0.9"` 和显式 `background_wake`。定位和两项图像等待返回 `validation_failed`／`image_min_score_invalid`、`route="none"`、`captureRoute="none"`，无模板处理／捕获／唤醒／派发，观测不可用／未完成。三次调用后均保持最小化，清理后独立确认窗口不存在；前台 `104402658`、光标 `(1168,733)` 和输入 tick `349116343` 保持至清理后。严格会话／真实应用／新鲜度标志仍为 false，该拒绝夹具不建立最小化渲染或输入动作验收。
- Workspace/all-targets Clippy（`-j 1 -- -D warnings`）在 26.35 秒后退出 0（8.45 GiB、两类进程零），此前有界资源等待 32.1 秒；未抑制告警，未终止无关进程。
- 完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）在 84.31 秒后退出 0（8.81 GiB、启动时两类进程零）：core 436/436、agent 8/8、dev 4/4、MCP 36/36、smoke 20/20。独立 owned-worker target 完成，stdio 客户端生命周期入口报告六项通过；零测试入口不建立这些检查。
- 完整套件的原生阈值／空掩码拒绝夹具在所有调用后保持最小化，无捕获／唤醒／派发，清理后独立确认窗口不存在。图像夹具独立比较 576 个已知像素，返回分数 1／bounds `(122,155,24,24)`，验证存在条件；不存在等待返回超时，最后观测为 found。成功定位 verification 仍缺失，wait 保持 `verified=false`，WGC 清理保持 `resourceReleaseVerified=false`。原生 UIA 目标 `f64860062f9efc10` 的属性／读回／处理器／event-source 及严格端点检查通过；这些夹具端点均保持前台 `104402658`、光标 `(1168,733)` 和 tick `349116343`。UIA 代码和测试未修改，历史 0.10.68 失败仍未归因；不建立真实应用或新帧验收。
- 既有 owned-worker IPC 保留 ready／desktop／exit／I/O 确认、无系统输入，以及 WGC 非正尺寸错误和明确的 `print-window` 回退／495,000 字节帧。设值／选择／滚动保留 1/1、1/1、2/2 确认、观察到变化和独立检查的夹具预期结果；`providerVerified=false`、Worker 会话采样不可用和 `backgroundSafe=false` 保持，父进程观测不建立 Worker 会话安全。
- 串行 debug build 在 6.68 秒后退出 0（8.02 GiB、两类进程零），四个实际产物存在，package ID 均以 `#0.10.70` 结束。Debug `workspace-check`／`publication-check` 在 1.07／0.39 秒后退出 0，`ok=true`／`issueCount=0`、catalog 35/35、tracked internal paths 为空。未打包、替换已安装服务或发布。
- 实际原生 `core` smoke 在 3.83 秒后退出 0（8.72 GiB、启动时两类进程零），14/14 步骤通过，服务器版本 0.10.70。新增三项 stdio 检查验证 `target.resolve`、`observe.waitFor` 和 `automation.step` 的 Schema 拒绝；原始回复保持 `validation_failed`、精确输入路径、无捕获／唤醒／派发、不可用／未完成观测及 `verified=false`。Wait 匹配／条件 verification 为 false，缺失／null 会话端点保持未观测。子进程 PID `35500` 自然退出 0，未执行终止，I/O 已释放；独立查询确认不存在、项目 target 进程零。未重建旧私有 stdio harness，历史失败记录保持。
- 清理检查确认五个原始实测 PNG 路径均不存在。`bg-live` 的 not-found／`removeAcknowledged=false` 收据保持，另四个文件保留删除确认。关键收据写入上述记录后，已检查无链接的 388,320 字节日志和空原生 smoke runtime 目录以非递归、非 Force 方式删除；独立查询确认两个原始路径不存在。两个既有验收文件、debug 缓存及四个可执行产物保留。

0.10.69 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 模板输入验证在窗口查找／捕获／唤醒前拒绝空 alpha 掩码，返回 `validation_failed`、`template_mask_empty`、`templatePngStage="mask_validation"`、阈值 128 与有效像素数零，并保留已完成的来源处理。`target.resolve` 和两项图像等待保留不可用／未完成观测，不制造不存在、输入成功或 verification。共享 PNG 解码、匹配分数、捕获／输入路由、Schema 和依赖不变；锁文件更新五个 workspace 包版本。
- 旧生产实现基线在 22.87 秒后退出 101（10.85 GiB、构建／项目 target 进程零），1/4 通过。RGBA alpha 0 和展开后的灰度 alpha 0/127 被接受，首个 Runtime 断言收到 `target_not_found`，不是 `validation_failed`。首个 RGBA 循环失败使后续 alpha-127 变体未执行；基线未建立真实窗口误判或唤醒。通用 PNG 透明度与 alpha-128 纳入检查通过。
- 修复后聚焦检查在 88.97 秒后 5/5 通过（10.66 GiB、两类进程零）。自有最小化窗口在定位、存在等待和不存在等待后均保持最小化；三个调用返回输入校验失败、`captureRoute="none"`，无捕获／唤醒／派发，也无已验证观测。前台 `104402658`、光标 `(1168,733)` 和输入 tick `349116343` 保持至清理后，独立查询确认窗口不存在。严格会话／真实应用／新鲜度标志保持 false。该命令还执行了既有独立 owned-worker target；整体退出 0 不建立真实应用或后台安全验收。
- 首次 Clippy 因本轮常量尺寸的 `chunks_exact` 用法在 8.15 秒后退出 101（10.04 GiB、两类进程零）；实现改为 `as_chunks::<4>()`，未抑制告警。修复后的 workspace/all-targets Clippy（`-j 1 -- -D warnings`）在 23.60 秒后退出 0（11.18 GiB、两类进程零）。
- 完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）在 143.93 秒后退出 0（10.16 GiB、启动时两类进程零）：core 431/431、agent 8/8、dev 4/4、MCP 34/34、smoke 20/20，覆盖最终实现。独立 owned-worker target 完成，实际 stdio 生命周期入口报告六项通过；零测试入口不建立这些检查。
- 既有原生 UIA 严格会话测试本次通过：目标 `0ab3c0a79e99af1e` 在清理前及清理后均保持前台 `104402658`、光标 `(1168,733)` 和输入 tick `349116343`，`targetWasForegroundBeforeCleanup=false`。属性回执、独立预期名称读回、处理器移除及最后 event-source 断言通过。UIA 生产代码和测试未修改，0.10.68 的失败仍未归因，不得标记为已修复。
- 完整套件原生图像匹配再次独立检查 576 个已知像素，返回分数 1／bounds `(122,155,24,24)`；不存在等待超时，最后观测保持 found。图像和空掩码夹具均保持相同前台／光标／输入 tick 端点；后者所有调用后仍最小化，清理后独立确认窗口不存在。成功匹配的定位 verification 仍缺失，两项 wait 保持 `verified=false`，WGC 清理保持 `resourceReleaseVerified=false`；两种夹具均不建立真实应用或帧新鲜度验收。
- 既有 owned-worker IPC 保留 ready／desktop／exit／I/O 确认、无系统输入、原 WGC 非正尺寸错误及 `print-window` 回退／495,000 字节帧。语义设值／选择／滚动保留 1/1、1/1、2/2 派发确认、观察到变化与独立检查的预期结果；`providerVerified=false`、Worker 会话采样不可用及 `backgroundSafe=false` 保持。父进程前台／光标观测不建立 Worker 会话安全或任意应用兼容性。
- 串行 debug workspace build 在 5.56 秒后退出 0（8.15 GiB、两类进程零）；四个实际可执行产物存在，Cargo package ID 均以 `#0.10.69` 结束。Debug `workspace-check`／`publication-check` 在 1.12／0.39 秒后退出 0，均 `ok=true`／`issueCount=0`，catalog 35/35、tracked internal paths 为空。未构建发布包或替换已安装服务。未重建旧私有 stdio harness，0.10.68 两次失败记录保持；六项生命周期通过不覆盖它们。
- 独立清理检查确认项目 target 进程零、live-fixture 五个原文件路径均不存在。`bg-live` 的 not-found／`removeAcknowledged=false` 收据保持，其他四个文件保留删除确认。本轮创建且已检查无链接的 356,676 字节日志在上述关键收据记录后删除，未使用递归／Force；另一次查询确认不存在。两个既有验收文件、debug 缓存和四个可执行产物保留。

0.10.68 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 模板匹配保留粗候选精修的满分快速路径；非满分或未命中必须逐个整像素起点完成精确掩码搜索。既有归一化绝对误差阈值裁剪部分评分，精确分数 1 允许提前结束。修复离网格漏检、稀疏评分拒绝合法全样本分数及八个粗评分并列候选导致的低分错选。Alpha 掩码、捕获／输入路由、工具 Schema 和依赖保持不变；锁文件仅更新五个 workspace 包版本。
- 首条 runner 因不支持的 `Tee-Object` 参数组合失败，未建立测试结果。修正后的旧生产实现基线在 25.24 秒后退出 101（9.69 GiB、构建／项目 target 进程零），2/5 通过。离网格首个尺寸及 decoy channel 8 失败，后续变体未执行；后者返回 `(196,0)`，未选择满分 `(224,0)`。修复后聚焦模板检查 6/6 通过，耗时 53.98 秒（10.53 GiB、两类进程零），覆盖两种尺寸／decoy 值、完整分数接受、区域排除及 alpha 掩码。
- 首次原生图像夹具在 1.35 秒后退出 101（10.21 GiB、两类进程零），0/1 通过。三个 Runtime 调用已分别返回图像定位成功、`image_present` 成功及保留 found 最后观测的 `image_absent` 超时，但新断言错误地要求既有 `left/top/width/height` bounds 契约包含 `right/bottom`。夹具修正还将缺失的定位 verification 保持为未知，而非制造 `verified=false`；生产搜索未改变。
- 修正后的原生图像验收 1/1 通过，耗时 18.92 秒（10.79 GiB、两类进程零）。自有非激活窗口产生 WGC 帧 384×292／448,512 RGBA 字节，576 个黑白标记像素与已知绘制值独立逐项比较。Runtime `target.resolve(kind=image)` 返回分数 1、物理 bounds `(122,155,24,24)`；`image_present` 验证观察条件，`image_absent` 超时并保持 `lastObservation.observationStatus="found"` 与 `matched=false`。未派发输入动作；窗口 guard 结束后独立读回不存在。
- 两次原生执行均保留原始会话收据。首次完整夹具区间前台 `104402658` 保持，光标 `(1280,734)→(1279,733)`、输入 tick `348201390→348202296`。修正后的完整区间前台及光标 `(1279,733)` 端点保持，tick `348637468→348638953`，内部 absence wait 仍保留 `cursorPreserved=false`、`backgroundSafe=false` 与 `user_session_changed_during_operation`。外围保持不得覆盖内部变化或建立原因。定位 verification 保持缺失，两项 wait 均为 `verified=false`；WGC 清理保留五次 API 确认与 `resourceReleaseVerified=false`。严格会话／真实应用／新鲜度标志仍为 false，历史会话失败未归因或修复。
- 竞争构建多次阻止启动；当时可用 7.36–10.00 GiB、项目 target 进程零，未启动依赖的重阶段，未终止其他进程。后续只读检查发现构建进程零、9.51 GiB，修正后的原生阶段再次执行自身门控。之后各阶段采用有界资源等待，保持 ≥6 GiB／构建进程零／项目 target 进程零的门控。
- Workspace/all-targets Clippy（`-j 1 -- -D warnings`）在 30.11 秒后退出 0（10.04 GiB、两类进程零）。完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1 --nocapture`）在 138.44 秒后退出 101，启动内存／进程数相同：core 425/426、agent 8/8、dev 4/4、MCP 34/34、smoke 20/20。独立 owned-worker target 成功，实际 stdio 生命周期入口明确报告六项通过；零测试目标不建立这些检查。
- 完整套件唯一失败为既有 `uia_events_live_tests.rs:859` 原生 UIA 严格会话断言，不是图像匹配失败。目标 `a221d1da502f5869` 的前台全程为 `104402658`；光标 `(1280,733)→(1280,734)` 在夹具清理前已经变化，清理后保持，tick `348992781→348993375→348993375`，`targetWasForegroundBeforeCleanup=false`。记录了属性回执、独立预期名称读回和处理器移除，最后的全部 event-source 断言未执行。失败仍未归因，未重跑、放宽或标记修复。
- 完整套件的图像夹具再次独立检查 576 像素，返回相同满分／bounds；不存在等待返回超时，并保留 found 观测。前台端点保持，光标 `(1279,733)→(1280,734)`、tick `348988843→348989437`，absence 结果保持不安全观测。Owned-worker IPC 保留 ready／desktop／title／marker／exit／I/O 证据、`providerVerified=false`、Worker 会话采样不可用、无系统输入，以及原 WGC 非正尺寸错误和明确的 `print-window` 回退。这些合成结果不建立真实应用、严格会话或新帧等价交互。
- 独立串行 debug workspace build 在 5.51 秒后退出 0（9.17 GiB、两类进程零，此前有界资源等待 81.4 秒）。四个实际 executable 产物存在，Cargo package ID 均以 `#0.10.68` 结束。未构建发布包，未替换已安装服务。
- 两次私有 native stdio harness 均保留失败，各为 0/4：新夹具错误地要求未知目标路由返回原语计数。显式 debug 仍未提供这些字段；源码复核确认既有 Provider 调用前的路由完成器不提供它们。第二个 Native 子进程 PID `13888` 自然退出 0、I/O 完成，六输入／五回复，实际 `serverInfo.version=0.10.68`，独立查询确认 PID 不存在。四份已保存 debug 回复的既有契约字段复核通过（`target_not_found`、`route=none`、`before_dispatch`、派发／verification／fallback false），缺失计数仍为缺失／null。原 harness 失败未改为通过，未启动第三个 MCP 进程或重放请求。未执行独立应用／光标坐标验收。
- Debug `workspace-check`／`publication-check` 分别在 1.69／1.97 秒后退出 0，均 `ok=true`、`issueCount=0`；catalog 35/35，tracked internal paths 为空。这些只读检查不覆盖完整套件 UIA 失败，也不建立发布结果。
- 清理独立确认 live-fixture 回执中的五个原路径不存在。`bg-live` guard 仍保留 not-found、`removeAcknowledged=false` 与 `filePresentAfter=false`，未将失败改写为删除确认。两个已检查的空私有运行目录、临时 stdio helper 及 419,964 字节 canonical 日志在上述关键收据记录后精确删除，未使用递归／Force；独立读回确认四项均不存在。两个既有验收文件、Rust debug 缓存和四个 executable 产物保留。

0.10.67 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 后台子窗口命中在 16 级上限确认叶窗口，遇到更深接收端则在派发前拒绝，不再选择中间祖先；坐标转换失败直接返回。三个新增深度诊断经共享 action-evidence 复制保留，捕获路由、侵入式门控、依赖和 MCP Schema 保持不变。
- 首轮原生回归在 22.34 秒后退出 101（9.54 GiB、构建／项目 target 进程零），0/2 通过；叶窗口对照失败来自新夹具在恢复不感知 DPI 的宿主后准备预期几何，不是生产路由。17 级案例独立收到三条已确认的点击消息，但接收端为错误祖先。
- 仅修正夹具几何准备后，未修改的 0.10.66 实现 1/2 通过，9.94 秒后退出 101（9.26 GiB、两类进程零）；16 级叶窗口对照通过，更深案例仍返回确认派发，并将三条消息交给预期叶窗口之外的接收端，`verified=false`。首项点击断言停止了其后案例。
- 修复后的聚焦原生回归 2/2 通过，44.84 秒后退出 0（8.72 GiB、两类进程零）；四组 16 级叶窗口点击各有三条消息到达预期接收端。24 个更深案例覆盖六种指针动作、两种坐标空间和两种宿主 DPI 上下文，均返回深度错误、零派发／接收消息、`verified=false` 且未回退。共享 evidence-copy／summary／standard／debug 断言通过；这些隐藏窗口测试未执行 Runtime MCP 路由或严格会话／真实应用验收。
- 销毁两个自有 root 后，16／17 级夹具的全部 HWND 均经原生读回确认不存在；这不验证无关资源或生产隔离。既有后台 preflight 分别记录夹具布置及每项拒绝调用，执行一项后再断言，原始完整夹具严格会话断言保持。
- 首次 Clippy／test 启动在两个命令执行前被门控阻止：8.02 GiB、构建进程五个、项目 target 进程零；后续采样为 3.36 GiB／构建进程四个，有界资源检查随后读到 9.35 GiB、两类进程零，没有终止无关进程。
- Workspace／all-targets Clippy 在 28.05 秒后退出 0（9.04 GiB、两类进程零）；完整串行 workspace tests 在 146.77 秒后退出 0（9.83 GiB、两类进程零）：core 421/421、agent 8/8、dev 4/4、MCP 34/34、smoke 20/20，独立 owned-worker target 也成功完成。本次通过不归因或修复此前光标／会话失败，原记录保持。
- 完整套件的 preflight 布置及独立非法 click／drag 调用均保持前台 `104402658`、光标 `(1280,733)` 和输入 tick `345824234`；两项拒绝保留 `validation_failed`、零原语尝试／确认、dispatch／验证 false 及 Provider 端点保持 true。采样区分布置与每项调用，不建立连续安全或解释此前变化。

| 完整套件原生捕获案例 | 实际捕获路由 | 最小化 before → after | 原始 PNG 观测 |
| --- | --- | --- | --- |
| 遮挡目标 | `wgc-d3d11` | `false` → `false` | 304×232、282,112 RGBA 字节、中心 RGB `[20,200,20]` |
| 最小化 `report_only` | `none` | `true` → `true` | 1×1 黑色占位图，`captureProduced=false`、`captureReliable=false` |
| 显式后台唤醒 | `wgc-d3d11` | `true` → `false` | 304×232 及预期绿色中心，保留唤醒／状态变化 |
| 唤醒后输出失败 | `wgc-d3d11` | `true` → `false` | 已产出帧、`captureReliable=false`、原始目录错误 183，无可读取 PNG |

- 四个 matrix 独立区间均保持上述前台／光标／输入 tick 端点，矩阵独立检查三次预期点击。原摘要错误地将验证截图路由标为输入路由；仅测试修正并增加实际路由断言后，core／all-targets Clippy 在 7.49 秒后退出 0（9.68 GiB），受影响原生矩阵 1/1 通过、17.53 秒后退出 0（9.95 GiB），两者开始时进程计数均零；输入 `win32-bg-message` 与验证截图 `wgc-d3d11` 分列。完整套件早于该仅测试修正，生产代码及其他已验证路径未改变。
- 自有控件探针消费实际 Runtime `action.click → uia-semantic`，确认一项原语，保留 `dispatched=true`、`verified=false`、Worker 会话样本 null 及 `backgroundSafe=false`；独立标题／marker 检查及视觉变化通过，前／后 marker 像素各 12,599。父级前台／光标端点保持；关闭记录 Job 活跃进程零及桌面句柄已关闭，桌面对象销毁仍未知。
- 自有显式唤醒保留最小化 `true→false`、`absolute_bottom`；原始 WGC 尺寸非正值错误后，解码 450×275 PrintWindow 帧、绿色像素 12,420。被拒绝的唤醒也保留 `true→false`、原始 `provider_unavailable`、未确认边界、`route=none`、无 PNG 及 `baselineReset=true`。两份独立父级端点均保持前台 `104402658`、光标 `(1280,733)`、tick `345875109`，Worker 前台／光标仍为 null、Worker／整体后台安全 false。最终 IPC ready／desktop／title／marker／exit／I/O 检查通过；Provider 验证及严格会话／真实应用／新帧标志仍 false。
- 串行 debug workspace build 在 4.73 秒后退出 0（10.56 GiB、两类进程零），四个实际可执行产物匹配 Cargo 版本 `0.10.67`。私有 native stdio 四项旧工具未知目标案例通过，验证 `serverInfo.version=0.10.67`、六条输入得到五份回复，1.89 秒后退出 0（10.87 GiB、两类进程零）；保留原始 `target_not_found`、`route=none`、派发前阶段、dispatch／验证／fallback false 及目标状态样本 null。Provider 端点保持 true，未采样独立坐标或进行应用验收。
- 实际 debug `workspace-check`／`publication-check` 在 0.95／0.41 秒后退出 0，均为 `ok=true`、`issueCount=0`，工具 35/35、已跟踪内部路径为空；前／后采样为 10.91／10.92 GiB、两类进程零。独立核对九个精确原生夹具 PNG 路径均已不存在，提前删除的后台 PNG 保留 not-found 清理错误、`removeAcknowledged=false` 及 `filePresentAfter=false`；没有打包、发布、创建 tag 或替换已安装 MCP。

0.10.66 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 旧交互完成路径即使已有 Provider 观测，也附加包装器完整调用区间的会话／最小化端点；不同的内层区间保留在 `providerObservation`，共享会话附加保留已知 `backgroundSafe=false`。四个旧工具均保持成功或失败结果中的实际路由、原始派发／清理证据及错误；没有改变捕获路由、侵入式门控、依赖或 MCP Schema。
- 受控 core 0.10.65 基线在提取辅助函数后保留原始完成行为：1/6 通过，14.30 秒后退出 101，开始时为 8.33 GiB、构建／项目 target 进程均零；使用固定快照，没有执行应用捕获或输入。
- 基线观察到外层前台／光标变化仍在 data 与 evidence 报告保持，外层最小化 `true→false` 仍报告未变化，失败的部分派发仍报告光标保持／后台安全；已知 Provider `backgroundSafe=false` 被提升为 true。已变化 Provider 的循环在首项断言停止，因此基线未执行未知样本分支。稳定 Provider／路由器失败对照通过。
- 修复后受控回归 6/6 通过，47.61 秒后退出 0，开始时为 8.77 GiB、两类进程均零；覆盖完整区间端点／状态变化、保留已变化及未知的 Provider 区间、已知不安全、原始部分派发／错误／清理及稳定／无 Provider 对照。这些聚焦测试没有执行应用交互或严格会话验收。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 31.42 秒后退出 0，开始时为 7.60 GiB、构建／项目 target 进程均零。
- 完整串行 workspace tests 在 130.33 秒后退出 101，开始时为 8.94 GiB、两类进程均零；Core 414/419，五项原生失败及独立 owned-worker target 失败如下。六项新回归（含 summary／standard／debug 保留断言）均通过；Agent 8/8、dev 4/4、MCP 34/34、smoke 20/20 通过，没有降低原生断言或重放替换失败。

| 完整测试中失败的原生检查 | 物理光标 before → after | 最近输入 tick |
| --- | --- | --- |
| 后台输入 preflight | `(1280,720)` → `(1279,719)` | 该失败点未记录 |
| 遮挡／最小化 matrix 点击 | `(1280,720)` → `(1280,719)` | 该失败点未记录 |
| Owned native-control probe，尚未改用 Runtime | `(1279,720)` → `(1280,720)` | 未记录 |
| Native UIA provider | `(1279,720)` → `(1279,719)` | `343311906→343312218→343312218` |
| Native wait | `(1279,719)` → `(1280,719)` | `343312218→343314781→343314796` |
| Owned-worker 最终断言 | `(1279,719)` → `(1280,720)` | 最终收据未记录 |

- 六项失败的前台端点均保持 `104402658`。首项失败位于非法客户端点 `(40000,50)`，原语尝试／确认均零、dispatch=false，后续输入／截图案例未执行。Matrix 遮挡布置的独立光标为 `(1279,719)→(1280,720)`，tick 为 `343267609→343267671`；随后目标 WGC 采集的前台／光标端点 `(1280,720)` 保持，但 tick 为 `343267671→343268250`。同次原始 PNG 解码为 304×232、282,112 RGBA 字节及中心 RGB `[20,200,20]`，无唤醒／状态变化。其后消息点击确认三次、已 dispatch 且观察到视觉变化、`verified=false`，保留较窄 Provider 样本保持与外层光标变化；断言之后的接收状态／最小化案例未执行。
- Native UIA 已观察属性事件／预期名称读取并移除 handler，但表中端点之间的清理前光标为 `(1280,720)`。Native wait 已观察匹配唤醒／周期重查／无关唤醒各一次、stop／TTL 取消及 handler 移除，清理前光标为 `(1279,720)`；两者最终端点断言失败，不能记为会话验收通过。
- Owned-worker 最终 IPC 收据记录 ready、自有桌面身份、预期标题／marker、红／绿 marker 像素各 12,599、Worker exit 及 I/O release；交互已 dispatch 且观察到视觉变化，Provider 验证仍为 false、Worker 会话样本不可用。收据之后最终光标断言失败，无 system input／desktop switch；收据不能使该 target 通过。
- 自有显式唤醒改变最小化 `true→false`、确认 `absolute_bottom`；WGC 尺寸非正值后交付／解码校验 450×275 PrintWindow PNG，绿色像素 12,420。被拒绝的唤醒也改变 `true→false`，保留原始 `provider_unavailable`／未确认边界错误及 `baselineReset=true`，没有捕获或 PNG（`route=none`）。两份独立收据均保持前台 `104402658`、光标 `(1279,719)` 及 tick `343318484`，但 Worker 样本不可用、`backgroundSafe=false`，新帧／严格会话／真实应用标志 false。
- 串行 debug workspace build 在 4.90 秒后退出 0，开始时为 8.43 GiB、两类进程均零；四个实际可执行产物存在且 Cargo package ID 均以 `#0.10.66` 结尾，没有打包、发布、创建 tag 或替换已安装 MCP。
- 既有 owned native-control probe 改为消费实际 Runtime `action.click → uia-semantic`，不再直接调用 Invoke；原始标题／像素及严格父会话断言保持。该仅测试变更之后，core／all-targets Clippy 在 3.70 秒后退出 0（9.12 GiB、两类进程均零）；受影响的单项测试在 7.95 秒后退出 101（9.02 GiB、两类进程均零）。
- 追加 Runtime 执行确认一项原语、`dispatched=true`、`verified=false`，data／evidence 保留会话／最小化字段；Worker 前台／光标样本 null、`backgroundSafe=false`。独立标题／marker 检查及视觉变化通过，前／后 marker 像素各 12,599；两次采集均在 WGC 尺寸非正值后使用 PrintWindow。父前台保持 `104402658`，光标 `(1280,719)→(1279,720)`，最终断言失败。清理记录 closed、Job 活动进程零及桌面句柄已关闭，桌面对象销毁仍未知；production-proxy／严格会话／真实应用标志 false，光标变化原因仍未确定。
- 实际 0.10.66 debug native stdio 的四项旧工具未知目标案例通过，开始时为 6.96 GiB、两类进程均零；初始化、四次调用及 initialized 通知产生五份回复，验证 `serverInfo.version=0.10.66`，2.13 秒后退出 0。每项均保持 `target_not_found`、`route=none`、`dispatchStage=before_dispatch`、dispatch／验证／fallback false，Provider 前台／光标保持 true；缺失目标的最小化／状态样本保持 null。这验证传输与拒绝行为，没有建立独立坐标或真实应用／严格会话验收。

- 实际 debug `workspace-check` 与 `publication-check` 串行执行，分别在 0.79 和 0.33 秒后退出 0，两份已解析报告均为 `ok=true`、`issueCount=0`；workspace catalog 包含全部 35 个预期工具，publication 检查未发现已跟踪内部路径。检查前／后采样均为 8.69 GiB、构建／项目 target 进程零，没有终止无关进程。这些是仓库检查，不是发布或应用／严格会话验收。

0.10.65 在 2026-12-13（Asia/Tokyo）的本轮记录：

- Image-region 解析改为可失败结果及受检查的 `u32` 转换，不再将非法值当省略或截断 `u64` 字段；仅省略区域保留不限定搜索。区域错误先于模板解码／捕获，并通过目标定位、存在／不存在等待及闭环自动步骤保留输入修复证据。匹配、有效区域求交、原生捕获路由、侵入式门控和原生会话断言不变；锁文件仅更新五个 workspace 版本，无依赖或 tool-schema 变更。
- 有效 core 0.10.64 基线为 1/4，14.71 秒后退出 101，开始时可用内存 7.74 GiB、项目／构建进程均为零。受控 8×8 RGBA 帧与 2×2 模板确认错误位置匹配，没有执行应用捕获或输入。

| 基线案例 | 0.10.64 观测 | 0.10.65 结果 |
| --- | --- | --- |
| 九种非法区域结构／字段 | 继续进入 `base64_decode` 并返回模板输入错误，没有拒绝区域 | 九种均在对应区域输入路径拒绝，未解码模板 |
| `left` 或 `top` = `4294967296` | 解析为 `(0,0,2,2)`，在 `(0,0)` 以 score 1.0 匹配 | 明确拒绝字段超范围 |
| 零 width 或 height | 解析为无区域，在 `(4,3)` 以 score 1.0 匹配 | 明确拒绝非正尺寸 |
| 省略／有效区域对照 | 在指定有效区域正确匹配 | 行为保留 |

- 修复后区域回归 9/9 通过，24.98 秒后退出 0，开始时为 10.49 GiB、两类进程均为零；覆盖九种非法案例、四个字段在 `u32::MAX+1`／`u64::MAX`、两种零尺寸、省略、有效匹配／不匹配区域、精确 `u32` 边界及与帧裁剪求交。必需目标／minimized-strategy 校验保留优先级，有效区域的模板失败保留原始解码错误。
- 实际 in-process Runtime 调用在 `target.resolve`、图像存在／不存在两种条件及 `automation.step` 保留区域失败。定位没有保存新目标并返回区域修复提示；wait 保留一次失败的 provider 尝试、`matched=false`、`conditionVerified=false` 及 `verified=false`；自动步骤保留 `failedStep=target.resolve`、`actionAttempted=false` 及无 action result。各路径保留 `route=none`、无模板／捕获／唤醒尝试及 false dispatch／验证。这些是校验路径检查，不是应用交互或严格前台／光标验收。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 18.53 秒后退出 0，开始时为 9.14 GiB、项目／构建进程均为零。
- 完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1`）在 101.98 秒后退出 101，开始时为 10.22 GiB、两类进程均为零。Core 411/413，两项失败及独立 owned-worker target 失败如下。Agent 8/8、dev 4/4、MCP 34/34、smoke 20/20 通过，原生 stdio 明确通过六项生命周期案例；全部新区域回归通过。已捕获的预期 unwind／poison panic 不计为额外失败，未降低原生断言或重放替换失败。

| 失败的原生测试 | 前台端点 | 物理光标 before → after | 最近输入 tick |
| --- | --- | --- | --- |
| 后台鼠标／键盘／WGC 截图，`bg_input.rs:2365` | `104402658` 保持 | `(1280,719)` → `(1279,719)` | `340971750` → `340972390` |
| 遮挡／最小化 matrix 点击，`bg_input.rs:1918` | `104402658` 保持 | `(1279,719)` → `(1279,720)` | 该失败点未记录 |
| Owned-worker 最终断言，`owned_worker.rs:2124` | `104402658` 保持 | `(1279,720)` → `(1280,720)` | 最终收据未记录 |

- 首项采集调用已返回，随后独立会话断言失败，后续 capture-result／会话断言未执行。Matrix 的首次遮挡采集通过有界端点检查：前台 `104402658`、光标 `(1279,719)` 及 tick `340972531` 保持；同次 PNG 解码为 304×232、282,112 RGBA 字节及中心 RGB `[20,200,20]`，可靠 WGC 回读／交付完成，无唤醒或状态变化。其后 `win32-bg-message` 点击报告三次尝试／队列确认、`dispatched=true`、`visualChangeObserved=true`、`verified=false` 及光标保持 false，随后独立会话断言失败；后续接收状态／最小化案例未执行。视觉变化观测不建立预期输入结果。
- 自有 native-control 的有界检查通过，前台 `104402658`、光标 `(1280,720)` 保持，预期标题／marker 已验证且观察到视觉变化；invoke 使用 `uia-semantic`、已 dispatch、`verified=false`。两次采集均在 WGC 尺寸非正值后使用 PrintWindow，production isolated-proxy／严格会话／真实应用标志仍为 false。清理记录 closed、Job 活动进程零及 desktop handle 已关闭，desktop object 是否销毁仍未知。
- Native UIA provider 案例通过，各端点光标 `(1280,720)`，tick 为 `341013218→341013875→341013875`，已观察属性事件／预期名称读取并移除 handler。Native wait 最终端点断言也通过，但 `(1280,720)` 两端点之间的清理前光标为 `(1279,720)`，tick 为 `341013875→341016468→341016468`；观察到匹配唤醒／周期重查／无关唤醒各一次、stop／TTL 取消及 handler 移除。这些端点通过不证明持续安全，也不修复此前失败。
- 自有显式唤醒改变最小化 `true→false`、确认 `absolute_bottom`；WGC 尺寸非正值后，PrintWindow PNG 捕获／解码交付完成，450×275、12,420 个绿色像素。Provider-parent 报告端点保持，但独立光标为 `(1279,720)→(1279,719)`，tick 为 `341022406→341022546`，前台 `104402658` 保持。故意被拒绝的唤醒也改变最小化 `true→false`，保留原始 `provider_unavailable`／wake 错误及未确认 Z-order 边界，没有采集（`route=none`、无 PNG、采集阶段 false、`baselineReset=true`）；独立光标保持 `(1279,719)`，tick 为 `341022671→341022687`。两份收据均保留 Worker 原生会话样本未知、`backgroundSafe=false` 及新帧／严格会话／真实应用标志 false。
- 最终 owned-worker IPC 收据已生成，记录 ready、自有桌面身份、预期标题／marker、Worker exit 及 I/O release；交互已 dispatch 且观察到视觉变化，但 Provider 验证仍为 false、Worker 会话观测不可用，无 system input／desktop switch。随后独立最终光标断言失败，因此不能将该 target 记为生命周期／会话验收通过。光标变化原因仍未确定。
- 串行 debug workspace build 在 6.23 秒后退出 0，开始时为 8.81 GiB、项目／构建进程均为零；四个实际可执行产物均存在且 Cargo package ID 以 `#0.10.65` 结尾，没有打包、发布、创建 tag 或替换已安装 MCP。
- 额外 native-region stdio 的首次门控记录可用内存 5.93 GiB、项目／构建进程均为零，阻止启动；没有创建原生进程或临时 runtime 目录，没有终止进程。
- 证据复核后，同一门控以 7.12 GiB 可用内存及两类进程均零通过；实际 debug native stdio 入口为初始化及三个 tool call 返回四份 JSON 回复，验证 `serverInfo.version=0.10.65`，1.94 秒后退出 0。三项区域拒绝案例均通过：`target.resolve` 保留 left 输入路径，图像不存在 wait 保留区域 object 路径及 matched／condition verification false，`automation.step` 保留 width 路径、action attempted false 及无 action result。各路径保留 `validation_failed`、`route=none`、region／capture／template／wake／dispatch／verification 字段 false，Provider 前台／光标保持 true。这些是已观察到的传输回复及已验证的预期输入拒绝，不是应用效果；独立坐标、持续安全和真实应用／严格会话验收未建立。

- 补充 debug dev 检查的首次资源门控记录 8.86 GiB 可用内存、一个构建进程及零项目 target 进程，阻止原生工具启动。稍后的只读采样确认构建进程已为零，没有终止任何进程；后续门控以 8.34 GiB 及两类进程均零通过。
- 实际 debug `workspace-check` 与 `publication-check` 串行执行，分别在 2.33 和 0.77 秒后退出 0；两份已解析报告均为 `ok=true`、`issueCount=0`，workspace catalog 包含全部 35 个预期工具，publication 检查未发现已跟踪内部路径。检查后采样记录 7.79 GiB 可用内存、构建／项目 target 进程均零。Publication 检查没有发布或打包，仓库检查不建立应用交互或严格会话验收。

0.10.64 在 2026-12-13（Asia/Tokyo）的本轮记录：

- Chunked HTTP 直接从既有 deadline-aware reader 读取有界 framing 和 data，不再等待对端关闭，也不在重组前对 encoded chunks 使用 lossy UTF-8 转换。Extension／trailer 保留兼容路径，但必须读取最终 trailer 空行。Content-Length／EOF framing、共享请求截止、原始错误及 MCP schema 不变，无新增依赖。
- 有效的 core 0.10.63 基线在四项新网络案例全部失败，17.36 秒后退出 101，开始时可用内存 8.34 GiB、项目／构建进程均为零。有限自有 peer 独立观察到 GET，确认配置字节全部写入且无 peer 错误；keep-alive peer 仅在客户端返回并发送 release 后关闭。

| Chunked 夹具 | Encoded reply 字节 | 0.10.63 结果 | 0.10.64 结果 |
| --- | --- | --- | --- |
| ASCII、peer 保持打开 | 116 | 509 ms 后原生 timeout 10060 | 2 ms 后预期 JSON |
| UTF-8 单字节 chunks | 592 | 2 ms 后 trailing-CRLF 格式错误 | 2 ms 后预期 Unicode JSON |
| UTF-8、keep-alive 及 trailer | 613 | 511 ms 后原生 timeout 10060 | 2 ms 后预期 Unicode JSON |
| 缺少最终 trailer 空行 | — | 错误返回 `{"ok":true}` | 正文截断失败、未到截止 |

- 修复后 `--lib http_` 回归 18/18 通过，39.66 秒后退出 0，开始时为 8.43 GiB、两类进程均为零。七项新案例全部通过，包括精确 encoded-body 预算／少一字节拒绝、超预算声明在 data 读取前拒绝（Cursor position 4），以及保留 data 截断读取失败（position 5）。完整网络回复保留 `configuredReplyFullySent=true`、GET 已观察到及无 peer 错误，两项 keep-alive 案例均记录 client release 已发送／观察到。写入观测本身不证明客户端完整接收；返回 JSON 另行与夹具预期值比较。
- 既有迟到 HTTP 截止案例在 512–515 ms 失败，保留原生 timeout 10060、写入已尝试及已到截止。及时 header／Content-Length／chunked／EOF 对照在 107/105/105/105 ms 通过。零预算案例无连接或 GET 写入，Runtime HTTP-500 案例保留原始错误及 HTTP 专用字段，不添加 WebSocket dispatch 字段。这些 HTTP 夹具不执行应用交互、浏览器 HWND 捕获、原生唤醒或严格前台／光标验收。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 17.04 秒后退出 0，开始时为 8.76 GiB、项目／构建进程均为零。
- 完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1`）在 127.61 秒后退出 101，开始时为 8.74 GiB、两类进程均为零。Core 400/404，四项实际失败如下；已捕获的预期 unwind／poison panic 不计为额外失败。Agent 8/8、dev 4/4、MCP 34/34、smoke 20/20 通过。Owned-worker target 完成并产生最终收据，原生 stdio 明确通过六项生命周期案例；未降低断言，未重放原生案例替换失败。

| 失败的原生测试 | 前台端点 | 物理光标样本 | 最近输入 tick |
| --- | --- | --- | --- |
| 后台鼠标／键盘／WGC 测试，`bg_input.rs:1918` | `35526510` 保持 | `(263,594)` → `(262,594)` | 该失败点未记录 |
| 遮挡／最小化 matrix，`bg_input.rs:2683` | `35526510` 保持 | `(270,589)` → `(521,709)` | `339431593` → `339432062` |
| 自有 native-control probe，`control_tests.rs:289` | `104402658` 保持 | `(1279,720)` → `(1279,719)` | 未记录 |
| Native UIA wait，`uia_events_live_tests.rs:687` | `104402658` 保持 | `(1279,720)` → `(1279,719)` → `(1280,719)` | `339476046` → `339479687` → `339479687` |

- 首项失败发生在 client point `(40000,50)` 超出消息有符号 16-bit 坐标被拒绝后：保留 `validation_failed`、`before_dispatch`、原语尝试／确认零、无唤醒／回退及 `dispatched=false`。Provider 自身采样报告前台／光标保持和 `backgroundSafe=true`，独立外围会话断言仍失败，后续采集断言未执行。Matrix 在首次遮挡采集后失败，后续点击／最小化案例未执行。同次 PNG 解码为 304×232、282,112 RGBA 字节、中心 RGB `[20,200,20]`，预期目标中心及报告尺寸一致；WGC 回读／交付完成，无唤醒或状态变化，但原生及独立光标保持均为 false，新帧／严格会话／真实应用验收仍为 false。
- Native UIA provider 案例通过：前台 `104402658`、光标 `(1279,720)` 和输入 tick `339476046` 在两个清理端点均保持，观察到属性事件、独立读取预期名称并移除 handler。Native wait 观察到匹配唤醒／周期重查／无关唤醒各一次、stop／TTL 取消及 handler 移除，随后会话断言失败。该通过不修复此前会话失败，也不证明持续安全。
- Native-control 观察到夹具预期标题、视觉变化及 `expectedMarkerResultVerified=true`；`InvokePattern.Invoke` 返回 `uia-semantic`、已 dispatch／确认、`verified=false`。两次采集均在 WGC item 尺寸非正值后使用可靠 `print-window`，`productionIsolatedProxyExercised=false`，严格会话／真实应用验收仍为 false。清理报告 `closed=true`、Job 活动进程零及 desktop handle 已关闭，desktop object 是否销毁未知。
- 自有显式唤醒观察到最小化 `true→false` 及 `wakeZOrderBoundary=absolute_bottom`；WGC 尺寸非正值后，PrintWindow 回读／交付及同回复 PNG 解码完成，尺寸 450×275、12,420 个绿色像素。故意被拒绝的唤醒也改变最小化 `true→false`，保留原始 `provider_unavailable`／wake 错误及未确认 Z-order 边界，没有采集（`route=none`、全部采集阶段 false、无 PNG、`baselineReset=true`）。两份独立样本均保持前台 `104402658`、光标 `(1280,720)` 和 tick `339482468`；Worker 原生会话样本仍未知，`backgroundSafe=false`。两项唤醒均不建立新帧、严格会话或真实应用验收。
- 最终 `owned-worker-ipc-acceptance` 收据独立记录 ready、自有桌面身份、预期标题／marker、Worker exit 及 I/O release；前台 `104402658`、光标 `(1280,720)` 保持。交互已 dispatch 且观察到视觉变化，但 `providerVerified=false`、`workerSessionObservation=user_session_observation_unavailable`，无 system input／desktop switch，严格会话／真实应用标志仍为 false；采集使用 PrintWindow，不作为 WGC 验收通过。失败案例中的光标变化原因仍未确定。
- 初始 debug-build 资源门控记录可用 5.75 GiB、两个既有构建进程、项目 target 进程零，阻止构建启动，没有启动或终止进程。
- 证据复核后，构建门控以 9.20 GiB 可用内存及两类进程均零通过；串行 debug workspace build 在 4.98 秒后退出 0，四个实际可执行产物均存在且 Cargo package ID 以 `#0.10.64` 结尾。锁文件仅更新五个 workspace 版本，没有打包、发布、创建 tag 或替换已安装 MCP。
- 文档更新后，已核验的 debug dev 可执行文件串行运行只读 `workspace-check` 和 `publication-check`，两项均退出 0、`ok=true`、`issueCount=0`。最后 `2026-12-13T04:25:04.7315983+09:00` 的进程采样记录可用内存 8.11 GiB、项目 target／构建进程均为零，没有终止进程；这些检查不替代失败的原生会话验收。

0.10.63 在 2026-12-13（Asia/Tokyo）的本轮记录：

- HTTP JSON 发现现在复用既有 `CdpDeadline`／`CdpStream`，不再为每次底层读写保留固定超时；解析成功后的最终检查也会拒绝缓冲读取／JSON 解析后耗尽预算的结果。原始 HTTP 错误、响应上限不变，HTTP GET 尝试／计时字段与 WebSocket 命令／清理证据分离。删除已失去生产引用的 timeout connector wrapper，既有关闭端口测试直接使用 deadline connector；没有依赖或 MCP schema 变化。
- 首次基线资源门控记录可用内存 5.53 GiB、项目／构建进程均为零，没有启动测试，也没有终止进程；资源回升后，实际基线以 6.93 GiB、两类计数均为零开始。
- Core 0.10.62 的四个迟到调用均超过 500 ms 预算成功返回预期 `{"ok":true}`。有限的自有 peer 独立观察到 `GET /json/list HTTP/1.1`，确认写入全部六个分段且无 peer 错误；四种模式的及时对照分别在 106/103/105/104 ms 通过。有效基线为 1/5，在 22.69 秒后退出 101；四项失败确认共享截止时间缺失，不是无效夹具或应用交互失败。

- Core 0.10.63 的七项新增窄回归全部通过，在 50.28 秒后退出 0，开始时可用内存 6.75 GiB、项目／构建进程均为零。四个迟到调用均失败，保留原生超时错误 10060、`cdpHttpRequestWriteAttempted=true`、`cdpHttpDeadlineExceeded=true`；各 peer 独立观察到 GET，未完成回复并保留错误 10053。实际调用及 peer 发送样本如下：

| 迟到 HTTP 模式 | 配置预算 | 0.10.62 成功调用 | 0.10.63 失败调用 | 0.10.63 peer 已发分段 |
| --- | --- | --- | --- | --- |
| 分段 header | 500 ms | 804 ms | 515 ms | 4 |
| Content-Length body | 500 ms | 804 ms | 514 ms | 5 |
| Chunked body | 500 ms | 804 ms | 516 ms | 5 |
| EOF body | 500 ms | 805 ms | 501 ms | 5 |

- 修正后的及时对照四种模式分别在 112/106/105/104 ms 通过；零预算案例没有 GET 写入尝试，非阻塞 listener 独立观察到没有已接受连接。有限 HTTP-500 夹具在 `dom.find` Runtime evidence 保留原始错误，记录 HTTP 写入已尝试、超时 2500 ms、耗时 1 ms、截止未到达，WebSocket 命令尝试／调用字段仍缺省；无需失败 mapper 或 schema 变化。
- 本窄回归验证 HTTP 交付尝试计数、JSON 解析和配置的共享预算。已发送分段不证明全部已接收，已观察到 GET 不等于应用交互或独立验证了预期应用结果；这些夹具没有执行浏览器 HWND／采集、真实遮挡／最小化验收或独立前台／光标采样。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 55.06 秒后退出 0；首次门控记录 6.87 GiB 及一个既有构建进程，未启动 Clippy，实际运行开始时为 8.00 GiB、项目／构建进程均为零。
- 完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1`）在 147.33 秒后退出 101，开始时为 7.80 GiB、项目／构建进程均为零。Core 392/397，五项实际失败如下；其他测试中被捕获的预期 unwind／poison panic 不计为额外失败。Agent 8/8、dev 4/4、MCP 34/34、smoke 20/20 通过，原生 stdio 明确报告六项生命周期案例通过；owned-worker integration 在最终收据前失败。HTTP 回归没有失败，未降低条件，也未重放实测替换结果。
- 五项失败的 core 测试所记录的前台端点均保持 `104402658`。光标样本为物理像素，UIA 中间样本为夹具清理前；native-control 收据没有记录最近输入 tick。

| 失败的真实测试 | 物理光标样本 | 最近输入 tick 样本 |
| --- | --- | --- |
| `bg_input::live_background_window_receives_mouse_keyboard_and_wgc_without_stealing_focus` | `(1279,719)` → `(1279,720)` | `337525750` → `337526515` |
| `bg_input::live_windows11_occluded_and_minimized_acceptance_matrix` | `(1280,720)` → `(1279,720)` | `337526671` → `337526734` |
| `isolated_desktop::owned_desktop_native_capture_and_semantic_probe` | `(1054,737)` → `(1280,720)` | 未记录 |
| `uia_events::native_uia_provider_signals_are_observed_but_do_not_verify_the_expected_result` | `(1279,719)` → `(1280,720)` → `(1280,720)` | `337569125` → `337569406` → `337569421` |
| `uia_events::native_wait_rechecks_expected_state_preserves_events_and_cancels_with_its_session` | `(1280,720)` → `(1279,720)` → `(1279,720)` | `337569421` → `337571468` → `337571468` |

- 首项后台输入测试在 `bg_input.rs:2365` 的截图前后快照相等断言失败，后续采集／会话断言未执行，本次不是首次点击失败。遮挡 matrix 在 `bg_input.rs:2683` 的首次采集后失败，后续点击／最小化案例未执行。同次原始 PNG 解码为 304×232、282,112 RGBA 字节，中心 RGB `[20,200,20]`，报告尺寸及预期绿色中心一致。原生证据保留可靠 WGC、回读／交付完成、无唤醒／状态变化、前台保持和光标未保持；新帧／严格会话／真实应用验收仍为 false。
- UIA provider 夹具已观察到属性事件、独立读取预期名称并移除 handler，随后会话断言失败。Native wait 观察到一次匹配唤醒、一次周期重查、一次无关唤醒，以及 stop／TTL 取消和 handler 移除，但会话断言失败；这些观测不证明持续会话安全。
- Native-control probe 返回 `invoke.route=uia-semantic`、`dispatched=true`、`verified=false`，此前断言确认受控夹具的预期标题、视觉变化及 `expectedMarkerResultVerified=true`。两次原生采集均在 WGC 报告 item 尺寸非正值后使用可靠 `print-window`；自有桌面已验证，但 `productionIsolatedProxyExercised=false`、`realApplicationAcceptancePerformed=false`、`strictSessionAcceptancePerformed=false`，光标断言在 `control_tests.rs:289` 失败。其清理独立报告 `closed=true`、Job 活动进程零、`desktopHandleClosed=true`，`desktopObjectDestroyed=null`；此有界夹具不是生产隔离代理验收。
- 自有显式唤醒收据返回 `resultOk=true`，最小化状态 `true→false`，观察到 `wakeZOrderBoundary=absolute_bottom`；WGC 报告尺寸非正值后，`print-window` 回读／交付完成，同次 PNG 解码为 450×275、12,420 个绿色标记像素。独立前台保持 `104402658`，光标为 `(1280,719)→(1279,719)`，tick 为 `337575578→337575718`。父级光标保持为 false，Worker 原生前台／光标样本仍未知，`backgroundSafe=false`；光标断言在 `owned_worker.rs:1508` 失败，后续故意拒绝唤醒案例及最终 `owned-worker-ipc-acceptance` ready／desktop／exit／I/O 收据未执行／产生，新帧／严格会话／真实应用验收仍为 false。
- 测试后 `2026-12-13T03:51:28.1997652+09:00` 的进程采样记录可用内存 8.37 GiB、项目 target／构建进程均为零，没有终止进程；这不能替代缺失的 owned-worker 生命周期收据。光标变化原因仍未确定，本轮不修复此前已记录的实测失败。
- Debug workspace build（`-j 1`）在 4.91 秒后退出 0，开始时为 7.34 GiB、项目／构建进程均为零；四个实际可执行产物的 Cargo 包标识均以 `#0.10.63` 结尾。没有打包、发布、创建 tag 或替换已安装 MCP。
- 文档更新后使用已核验的 0.10.63 debug dev 可执行文件串行运行只读 `workspace-check` 和 `publication-check`，两项均退出 0、`ok=true`、`issueCount=0`。

0.10.62 在 2026-12-13（Asia/Tokyo）的本轮记录：

- CDP WebSocket 调用现在共享一个单调传输截止时间，不再为每次读取重置固定 socket 超时。底层部分读写、地址尝试、升级握手、通知、分片及 Ping/Pong 消耗同一个 2500 ms 预算；握手写入及底层命令写入前的截止／配置失败不设置命令写入标记。原始错误、主派发计数与清理分离，失败的指针／键盘清理保留自身调用的计时字段。
- 首个新回环夹具未将接受的 socket 切回阻塞模式，四项测试因 peer 读取错误 10035 及后续连接重置失败；本次无效夹具运行仍保留，不用作产品截止时间缺陷的证据。修正夹具明确设置阻塞模式后，core 0.10.61 的三个迟到调用均在 3505 ms 成功返回匹配结果，及时通知／分片／Pong 对照在 105 ms 通过。修正后基线为 1/4、退出 101，独立确认了共享截止时间缺失。
- Core 0.10.62 的六项新增截止时间／证据回归通过。及时对照在 108 ms 完成，观察到五次 Pong 及预期结果 `2`；已到截止的写入案例没有底层命令写入尝试，peer 读取到无字节 EOF。四个旧语义动作及 DOM 采集在 Runtime evidence 保留失败调用指标；既有失败装配已复制 payload，无需新增 mapper／schema。窄回归的迟到调用记录如下：

| 受控调用 | 调用耗时 | `cdpRequestWriteAttempted` | Peer 观察到命令 | Peer 发送匹配结果 | `cdpCallDeadlineExceeded` |
| --- | --- | --- | --- | --- | --- |
| 通知序列 | 2513 ms | `true` | `true` | `false` | `true` |
| 分片及 Ping/Pong | 2510 ms | `true` | `true` | `false` | `true` |
| 分段升级握手 | 2501 ms | `false` | `false` | `false` | `true` |

- 三个迟到调用均返回 `provider_unavailable`，保留原生超时错误 10060；关闭后的 peer 错误 10053 也保留。Peer `partsSent` 分别为 4/3/4，分片 peer 观察到三次 Pong。已发送分段不证明全部被接收，已观察到命令不证明预期应用结果；新字段衡量失败原语，不表示整动作耗时或清理完成。本验收仅使用有限的自有回环夹具，不是 Chrome、browser HWND／采集或真实应用遮挡／最小化验收。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）在 20.94 秒内退出 0。串行 debug workspace build 在 7.74 秒内退出 0，四个实际可执行产物的 Cargo 包标识均以 `#0.10.62` 结尾。此前一次测试启动门控发现四个构建进程并阻止启动，当时没有运行测试；实际完整测试开始时可用内存为 11.10 GiB、既有项目／构建进程均为零，debug 构建门控为 8.62 GiB、两类计数均为零。
- 完整串行 workspace tests（`--no-fail-fast -j 1 -- --test-threads=1`）在 123.41 秒后退出 101：core 385/390，五项真实会话保持断言失败；agent 8/8、dev 4/4、MCP 34/34、smoke 20/20 通过，原生 stdio 明确通过六项生命周期案例。Owned-worker integration 也在最终验收收据前失败。失败保持为失败，未降低条件，也未重放实测替换结果。
- `bg_input::live_background_window_receives_mouse_keyboard_and_wgc_without_stealing_focus` 在首次点击的 `backgroundSafe=false` 处失败：`route=win32-bg-message`、`dispatched=true`、主确认数 3/3、`foregroundPreserved=true`、`cursorPreserved=false`、`verified=false`，无唤醒／状态变化；该收据没有精确光标坐标。`ocr::winrt_ocr_initializes_and_recognizes_blank_and_drawn_window_text` 已返回 `ok=true`、`route=winrt-ocr` 和可靠 WGC 采集，前台保持而光标未保持，随后会话断言失败、后续 bounds 断言未执行；这不是 OCR 初始化失败。
- 下表独立 `GetPhysicalCursorPos` PMv2 样本使用物理像素。两项 UIA 测试已观察到原生事件、独立名称读取、原生 wait 唤醒／重查／取消及 handler 移除，但会话断言失败；三点序列的中间样本为清理前采样，不是推断出的连续轨迹。

| 失败的真实测试 | 前台前 → 后 | 物理光标样本 | 最近输入 tick 样本 |
| --- | --- | --- | --- |
| `bg_input::live_windows11_occluded_and_minimized_acceptance_matrix` | `104402658` → `104402658` | `(1542,984)` → `(465,1307)` | `335427265` → `335427796` |
| `uia_events::native_uia_provider_signals_are_observed_but_do_not_verify_the_expected_result` | `49284572` → `150933804` | `(294,706)` → `(655,784)` → `(736,797)` | `335467343` → `335467687` → `335467687` |
| `uia_events::native_wait_rechecks_expected_state_preserves_events_and_cancels_with_its_session` | `150933804` → `104402658` | `(746,799)` → `(1278,721)` → `(1275,722)` | `335467703` → `335470328` → `335470343` |

- 遮挡 matrix 在首次截图后失败，后续点击／最小化案例未执行。同次原始 PNG 解码为 304×232、282,112 RGBA 字节，中心 RGB `[20,200,20]`，报告尺寸一致且符合预期绿色中心。原生证据保留 `route=wgc-d3d11`、`captureReliable=true`、回读／交付完成、无唤醒／状态变化、前台保持和光标未保持。这些是目标标记／帧观测，不是新帧或严格会话验收：`frameFreshnessVerified=false`、`strictSessionAcceptancePerformed=false`、`realApplicationAcceptancePerformed=false`。
- 自有显式唤醒收据返回 `resultOk=true`，最小化状态 `true→false`，观察到 `wakeZOrderBoundary=absolute_bottom`；WGC 报告 item 尺寸非正值，明确回退 `print-window`，原始 PNG 回读／交付完成并解码为 450×275、12,420 个绿色标记像素。父级端点的前台／光标字段均为 true，更宽的独立夹具区间却记录前台 `104402658` 不变、光标 `(1280,720)→(1279,719)`、输入 tick `335474890→335474984`。Worker 原生会话样本仍未知，`backgroundSafe=false`；父级样本不得替代它们或证明持续安全。
- 故意被拒绝的自有唤醒也将最小化状态改为 `true→false`，但保留 `wakeZOrderBoundary=unconfirmed`、`wakeZOrderAtBottom=false`、`wakeZOrderAboveShell=false` 及原始 `provider_unavailable`／唤醒错误。未尝试采集：`route=none`，采集／回读／交付标志均为 false，无 PNG，`baselineReset=true`。独立前台保持 `104402658`，光标为 `(1280,720)→(1279,719)`，tick 为 `335475046→335475062`；其严格光标断言在 `owned_worker.rs:1667` 失败。最终 `owned-worker-ipc-acceptance` ready／desktop／exit／I/O 收据未产生，不得报告通过；两份自有收据均保留新帧／严格会话／真实应用验收 false。
- 失败后 `2026-12-13T03:17:13.3557646+09:00` 的进程采样记录可用内存 9.34 GiB、项目 target 进程零、失败集成父 PID 24372 的项目自有子进程零、构建进程零；没有终止任何进程。未发现残留不能替代缺失的生命周期／I/O 收据。光标／前台变化原因未确定，本轮不修复或覆盖 0.10.61 已记录的实测失败。
- 文档更新后使用已核验的 0.10.62 debug dev 可执行文件串行运行只读 `workspace-check` 和 `publication-check`，两项均退出 0、`ok=true`、`issueCount=0`；没有打包、发布、创建 tag 或替换已安装 MCP。

0.10.61 在 2026-12-13（Asia/Tokyo）的本轮记录：

- CDP 指针失败现在保留一个可能待释放的按钮，并执行一次有界释放尝试。右／中键拖拽掩码修正为 `2`／`4`；释放保留最后已确认或可能写入的位置及原 `clickCount`。清理保留原始错误、主派发计数，不继续输入、不重新聚焦、不采用系统输入。
- 新增七项指针回归在 0.10.60 上 0/7（退出 101），修复后 7/7 通过。Workspace／all-targets Clippy（`-j 1 -- -D warnings`）及 debug workspace build 退出 0；四个实际可执行产物的 Cargo 包标识均以 `#0.10.61` 结尾。完整测试、debug 构建、浏览器验收开始时可用内存分别为 8.34、7.15、7.32 GiB，各门控均无既有项目／构建进程。
- 完整串行 workspace tests 退出 101：core 380/384，四项真实光标保持断言失败；owned-worker IPC target 也在最终光标断言失败。Agent 8/8、dev 4/4、MCP 34/34、smoke 20/20 通过，原生 stdio 明确通过六项生命周期案例。失败保持为失败，未降低测试条件，也未重放替换结果。以下失败端点前台均保持 `5378014`：

| 失败测试 | 物理光标前 → 后 |
| --- | --- |
| `bg_input::live_windows11_occluded_and_minimized_acceptance_matrix` | `(659,943)` → `(660,938)` |
| `isolated_desktop::owned_desktop_native_capture_and_semantic_probe` | `(705,1036)` → `(443,981)` |
| `uia_events::native_uia_provider_signals_are_observed_but_do_not_verify_the_expected_result` | `(886,1041)` → `(885,1042)` |
| `uia_events::native_wait_rechecks_expected_state_preserves_events_and_cancels_with_its_session` | `(885,1043)` → `(501,1153)` |
| `owned-worker` IPC target | `(833,1094)` → `(831,1086)` |

- UIA 夹具清理前采样 `(886,1042)`，input tick 为 `332871578` → `332872531` → `332872531`；wait 清理前采样 `(507,1149)`，tick 为 `332872546` → `332875125` → `332875140`。原生事件、独立预期名称读取、取消及 handler 移除已观察到，但会话断言失败。Owned-desktop 标题／标记预期结果，以及 owned-worker ready、桌面身份、预期标题／标记、退出、I/O 释放已观察到，Provider 验证仍为 false。Owned-worker 采集使用 PrintWindow，WGC 错误为 `GraphicsCaptureItem reported non-positive dimensions`，不记为 WGC 能力通过。分离采样不能确定光标移动来源，也不证明以前会话失败已修复。
- 一次 headless Chrome `158.0.8127.109` 基线使用实际 MCP 0.10.60。左键按下、右键拖拽移动、中键抬起及清理确认丢失后，Provider-after 按钮集合分别为 `[0]`、`[2]`、`[]`、`[0]`。清理字段缺失，全部请求序列／掩码比较失败，右键拖拽 DOM 掩码比较失败；主尝试／确认为 2/1、3/2、3/2、2/1，最后一项剩余一个未消费故障。仅案例一、二、四在独立读回后执行直接夹具清理，未改写 Provider-after 状态。诊断完成／script 退出 0 不代表功能验收。前台 `104402658` 保持，但四项动作光标比较失败；整体光标 `(1291,826)` → `(1635,688)`、tick `332401156` → `332405515` 改变。
- 实际 MCP 0.10.61 在新的自有 headless Chrome profile 中通过全部四项指针释放功能验收。独立按钮集合清空，预期释放状态、请求序列、请求／DOM 掩码、清理位置、故障注入、原始失败及清理证据均匹配。主尝试／确认仍为 2/1、3/2、3/2、2/1；清理尝试／确认为 1/1、1/1、1/1、1/0，pending 数为 0/0/0/1，未执行直接夹具清理。全部原结果仍为 `provider_unavailable`，原错误为 `CDP WS read header failed: failed to fill whole buffer`，并保留 `dispatched=null`、`partialDispatchPossible=true`、`inputStateVerified=false`、`verified=false`。最后一项页面已观察到释放，但清理确认丢失；Provider 保留清理错误及 `pendingReleaseCount=1`。
- 严格会话验收仍失败；修复后 script 退出 1，`RunCompleted=true`、功能验收 true、严格／整体验收 false。前台 `104402658` 全程保持；整体光标端点同为 `(1279,719)`，但 input tick `333217156` → `333221218` 改变，持续会话安全仍为 false。独立动作采样与原生光标保持证据存在差异：

| 指针案例 | 独立光标前 → 后 | Input tick 前 → 后 | 原生 `cursorPreserved` |
| --- | --- | --- | --- |
| 左键按下确认丢失 | `(1279,720)` → `(1279,719)` | `333219953` → `333220078` | `false` |
| 右键拖拽移动确认丢失 | `(1279,719)` → `(1279,719)` | `333220296` → `333220390` | `false` |
| 中键抬起确认丢失 | `(1279,719)` → `(1279,719)` | `333220390` → `333220390` | `true` |
| 左键清理确认丢失 | `(1279,719)` → `(1279,719)` | `333220640` → `333220734` | `false` |

- 两个自有 Chrome scratch tree 均经检查、删除及独立不存在确认。MCP／Chrome 自然退出 0，MCP I/O 已释放，proxy worker 完成且无错误，profile／MCP 进程数为零。保留可复用 helper、describe 产物及 Rust 缓存；未改动无关进程或已安装 MCP。Browser HWND／采集、真实应用遮挡／最小化行为、唤醒后新帧质量及持续会话安全仍未验证。释放功能验收不证明任意应用或仍最小化窗口具备前台等价交互。

0.10.60 在 2026-12-13（Asia/Tokyo）的本轮记录：

- CDP `pressKey`／`hotkey` 失败后，仅对已确认或可能写入的按下前缀执行一轮逆序清理。命令写入前失败不纳入当前键，未确认抬起保留修饰计数供后续清理使用。原始错误及派发计数不变；清理不继续按下、不重新聚焦、不采用系统输入。
- 可用内存低至 0.04 GiB 时，资源门控未启动新的重任务；恢复到 6.58 GiB 后，全部 20 项 CDP 键盘窄回归通过，包含新增三项受控失败测试及一项 Runtime 证据测试。Workspace／all-targets Clippy（`-j 1 -- -D warnings`）、完整串行 workspace tests 及 debug workspace build 均退出 0。库结果为 agent 8/8、core 377/377、dev 4/4、MCP 34/34、smoke 20/20；四个实际可执行产物的 Cargo 包标识均以 `#0.10.60` 结尾。锁文件仅变更五个工作区包版本，无依赖变更。
- 受控 Chrome `158.0.8127.109` 基线使用实际 MCP 0.10.59。Control down、Shift down、Shift up 及 cleanup 确认丢失后，独立读回的按下集合依次为 `[ControlLeft]`、`[ControlLeft,ShiftLeft]`、`[ControlLeft]`、`[ControlLeft,ShiftLeft]`；没有 cleanup 字段，四项释放预期及请求序列比较均失败。含聚焦的主尝试／确认数为 2/1、3/2、6/5、3/2；最后一项因无清理请求而保留一个未消费故障。所有动作及整体端点的前台 `5378014`、光标 `(1284,714)`、input tick `329828812` 均保持。`RunCompleted=true`／脚本退出 0 只表示诊断完成，不表示功能验收通过。
- 释放 helper 的首次浏览器尝试在目标解析阶段失败，尚未请求动作。前台 `104402658` 保持，光标 `(1280,720)` → `(1280,719)`、tick `329602843` → `329605171` 变化，保留脚本退出 1 与严格验收 false。Helper 现显式丢弃异步 `VoidTaskResult` 输出以保持单对象 CDP 结果，parser 错误为零；纠正后的合成代理检查完成三个请求、丢弃一个确认，包含 1024-byte 帧。这些 helper 检查不替代浏览器验收。
- 实际 MCP 0.10.60 的四项释放功能验收均通过：独立按下集合清空，预期状态、请求序列、故障注入、原始失败及 cleanup 证据均匹配。清理尝试／确认依次为 1/1、2/2、2/2、2/1，pending 数为 0/0/0/1。最后一项页面已观察到抬起，但清理确认丢失；Provider 仍保留 `pendingReleaseCount=1`、清理错误、`dispatched=null`、`partialDispatchPossible=true`、`inputStateVerified=false`、`verified=false`，未将原始 `provider_unavailable` 改为成功。
- 修复后浏览器运行的严格会话验收失败，前台 `104402658` 始终保持。第二项独立光标 `(1279,719)` → `(1280,720)`、tick `330202953` → `330203640` 变化，原生第二至第四项均报告光标未保持。第三、第四项独立光标端点反而均为 `(1280,719)`，tick 分别为 `330203687` → `330203937`、`330203937` → `330204234`；整体光标端点均为 `(1279,720)`，tick 为 `330200671` → `330205390`。脚本退出 1，保留 `RunCompleted=true`、功能验收 true、严格／整体验收 false、持续会话安全 false。不同采样不确定移动来源，未为取得严格通过而重放案例。
- 既有 owned-worker IPC target 完成，观察到 Worker ready、桌面身份、退出及 I/O 释放；其 WGC 错误为 `GraphicsCaptureItem reported non-positive dimensions`，使用 PrintWindow 回退，不作为 WGC 能力通过。原生 stdio 生命周期验收明确六项通过。三个自有 Chrome 临时树均经检查、删除并独立确认不存在；MCP／Chrome 退出 0、代理 Worker 完成且错误为空，最终 profile／项目 target 进程数均为零。保留 reusable helper、describe 产物及 Rust 缓存；未终止无关进程，未修改已安装 MCP。浏览器 HWND／捕获、真实应用遮挡／最小化行为及持续会话安全仍未验证。

0.10.59 在 2026-12-13（Asia/Tokyo）的本轮记录：

- 修复前基线使用实际 MCP 0.10.58 与 Chrome `158.0.8127.109`。前导、重复分隔、末尾及仅空白的 combo 片段均被静默移除；每个非法请求都聚焦 target 并按 Ctrl+A 选择 `[0,15]`，确认五次、派发 true、Provider 验证 false。Target／decoy 文本不变，但四项预期拒绝、状态不变及无键盘输入比较均失败。诊断完成／脚本退出 0 不等于功能验收。
- 四项基线动作前台 `54005850` 均保持，光标仅两项保持：第一项 `(1238,250)` → `(1187,237)`、tick `324158906` → `324158937`；第四项 `(1121,196)` → `(1121,195)`、tick `324159140` → `324159156`。整体光标 `(1378,606)` → `(1121,195)`、tick `324157062` → `324159218` 变化，严格会话验收 false。移动来源及会话持续安全未验证，未执行窗口状态／捕获验收。
- 共享解析器现保留空片段供调用方校验；Win32 后台数组解析在唤醒前拒绝非字符串／空成员及非法 `keys`，不再丢弃成员或改用 `combo`。三项新回归覆盖保留片段、DOM 聚焦前拒绝及 Win32 唤醒／捕获前拒绝，包含合法空白及合法 keys 优先级。未改变结果／schema 字段、键映射或按键释放行为。新增非法数组检查使用无真实窗口的受控 Runtime 输入，尚未执行真实窗口非法数组专项验收。
- 基线 MCP PID `35868`、Chrome PID `50908` 自然退出 0，MCP I/O 已释放，未尝试终止。独立检查确认 12 个记录 PID、profile 及项目 target 进程均不存在。Scratch 树为 107 目录、207 文件／5,502,576 字节，无链接或只读项；初次清理在 `Get-Item` 失败，未执行删除，随后从原始报告恢复精确路径、重新检查树并删除，确认不存在。既有忽略 helper 增加 `MalformedCombosOnly`，区分预期拒绝与 Provider 成功。
- 窄回归通过 19/19：CDP 键盘 16 项、共享 combo 两项、Win32 Runtime 一项。Workspace/all-targets Clippy（`-j 1 -- -D warnings`）、完整串行 workspace tests 及 debug workspace build 均退出 0。库测试为 agent 8/8、core 373/373、dev 4/4、MCP 34/34、smoke 20/20；owned-worker IPC target 完成，其最终记录确认 worker 退出及 I/O 释放；真实 stdio 入口明确报告六项生命周期案例通过。四个实际 Cargo 二进制产物均属 0.10.59，当前 debug 两项只读检查均 `issueCount=0`。锁文件仅更新五个 workspace 版本，无依赖变化。本次通过不证明此前未归因的原生会话失败已修复。
- 可用内存 3.22 GiB 时未启动重检查，随后只读检查为 3.05 GiB。独立确认 Cargo PID `34436` 属其他项目测试，未触及该进程。Clippy、完整测试及 debug build 分别在 4.37、5.10、5.25 GiB 开始，各阶段启动前本项目 target 及活动编译进程均为零；未终止无关进程。
- 修复后 Chrome `158.0.8127.109` 使用新的自有 profile 与实际 MCP 0.10.59。四种非法 combo 均在聚焦前返回 `validation_failed`，派发尝试／确认零、`dispatched=false`、目标聚焦状态 null、`verified=false`。独立读取确认 decoy 仍聚焦，四个字段文本及目标选区 `[15,15]` 不变，无聚焦或键盘／输入事件；预期拒绝、状态保持、无输入及未尝试派发分别通过 4/4。Provider 成功保持 false，属于正确拒绝。
- 四项动作及整体端点均保持前台 `5378014`、光标 `(1456,1002)` 及输入 tick `326255562`；功能验收与严格端点验收通过，脚本退出 0。会话持续安全仍未验证，未执行真实窗口状态／捕获或 Win32 非法数组专项验收。
- 修复后 MCP PID `37252`、Chrome PID `33640` 自然退出 0，MCP I/O 已释放，未尝试终止；独立检查确认 15 个记录 PID、profile 与项目 target 进程均不存在。新 scratch 树含根目录共 121 目录、232 文件／7,603,480 字节，无链接、只读或越界项；删除检查过的精确路径后，另行确认基线与修复后两个 scratch 路径均不存在，并保留 42,089 字节 helper、35,253 字节 describe 文件及 Rust 缓存。
- 核对三个 README 的保留事实后，仅非递归删除精确的 `.codex/tmp/validation-0.10.59.log`（350,092 字节），并确认不存在；helper、describe 文件及 Rust 缓存保持。本轮无打包、发布或已安装服务更新／终止；既有自动审批推送拒绝仍有效，未等价重试或同步远端。

0.10.58 在 2026-12-12（Asia/Tokyo）的本轮记录：

- 修复前受控 Chrome 基线使用实际 MCP 0.10.57 和 Chrome `158.0.8127.109`。`pressKey("a")`、textarea Enter、Shift+A 均确认派发，但文本与选区不变，独立预期状态比较失败；Shift+A 的键元数据比较也失败。Ctrl+A 保持文本并选择 `[0,15]`，独立预期状态及元数据比较通过。确认次数为 3／3／5／5，目标聚焦及 `dispatched` 均 true，Provider 保持 `verified=false`。诊断 `RunCompleted=true`、脚本退出 0 不等于功能验收（`FunctionalAcceptancePerformed=false`、验收标志 `null`）。
- 四项基线动作端点均保持前台／光标，原生安全 true；完整启动到清理区间前台 `4132872` 保持，但光标 `(1569,1014)` → `(1514,1026)`、input tick `321639625` → `321642953`，严格会话验收 false。这些样本不确定移动来源，不证明会话持续安全，不覆盖窗口状态／捕获验收。
- 实现增加已映射 ASCII／Enter 的文本 keyDown 及固定 US Shift key／文本处理，保留非打印键／Ctrl／Alt／Meta 的 raw 事件与无文本释放。四组修饰计数替代二次复杂度逆序前缀扫描，保留请求顺序及重叠／重复修饰 token。三项新窄回归及扩展前缀用例覆盖这些改动，15 项 DOM 键盘回归串行全部通过。Provider 验证、聚焦／输入非原子边界不变。不宣称当前布局、CapsLock／IME 或任意 Unicode 按键能力。
- Workspace/all-targets Clippy（`-j 1 -- -D warnings`）及 debug workspace build 退出 0。四个实际 Cargo 二进制产物均属于 0.10.58，当前 debug workspace／publication 检查均 `issueCount=0`。完整串行 workspace tests 退出 101：agent 8/8、core 367/370、dev 4/4、MCP 34/34、smoke 20/20。Core 三项原生会话断言失败，独立 owned-worker target 也失败。实际 stdio 入口明确报告六项生命周期案例通过，不以零测试记录或重放替代。Lockfile 仅更新五个 workspace 版本，无依赖变更。
- OCR 在 `ocr.rs:1004` 原始 `backgroundSafe=true` 断言失败，保留 `ok=true`、`route="winrt-ocr"`、一个查询匹配（观察文本为 `H ELLO`）、捕获可靠及前台保持，但光标／安全 false，原因为 `user_session_changed_during_operation`。原生 OCR／WGC 清理确认 2／5 个原语，`resourceReleaseVerified=false`；后续目标 bounds 断言未执行。
- UIA 在 `uia_events_live_tests.rs:859` 失败：光标 `(0,0)` → 清理前 `(0,0)` → `(1,0)`，input tick `322296593` → `322296937` → `322297000`。属性事件、独立预期 Name 读回及 handler 移除已执行，后续全部 event-source 断言未执行。Wait 在 line 687 失败：光标 `(3,1)` → `(0,654)` → `(0,619)`，tick `322297000` → `322299796` → `322299812`；预期状态复查、原生／周期／无关唤醒 1／1／1、stop／TTL 取消及 handler 移除已执行。两套 fixture 的前台 `4132872` 保持。这些失败不确定移动来源。
- Owned-worker 在显式唤醒的光标断言 `owned_worker.rs:1508` 失败。保留的记录显示 WGC 非正尺寸后明确回退 `print-window`，生成／回读／受渡及可靠性 true，帧为 450×275／495,000 字节。同一 54,532 字节 PNG 独立解码观察到 12,420 个绿色像素，不验证新鲜度。最小化状态 true → false，Z 序底部已观察，父级前台保持，但光标 `(259,1162)` → `(123,904)`、tick `322304203` → `322304312` 变化；原生 Worker 会话样本不可用、安全 false、Provider 验证 false。本次捕获未派发输入，后续只读 IPC 及显式关闭／I/O 释放验收未到达，不解决历史 ListBox 帧差异。
- 原生后台输入及遮挡／最小化矩阵回归独立通过，未放宽断言或重放原生案例获取通过；这些结果不修复历史失败、不证明任意应用支持，也不验证仍最小化时的新帧。
- 基线 MCP PID `10920`、Chrome PID `29100` 自然退出 0，MCP I/O 已释放、未尝试终止；独立检查确认 12 个记录 PID、profile 及项目 target 进程均不存在。精确 scratch 树已检查并删除、确认不存在：115 目录、230 文件／6,387,226 字节，无链接或只读项。既有忽略 helper 增加 `EditingKeysOnly`，既有 35,253 字节 describe 文件及编译缓存保留。未删除其他 profile 或终止无关进程。
- 资源检查在可用 2.21 GiB 且有其他 rustc 进程时延后重任务。窄回归开始时为 6.93 GiB、Clippy 为 6.86 GiB、完整测试为 4.83 GiB，均无既有项目／构建进程。一次 5.23 GiB 构建预检发现两个构建进程，未启动构建；后续 6.42 GiB、进程零的预检准入串行执行，未终止无关进程。
- 修复后 Chrome `158.0.8127.109` 使用全新任务自有 profile 和实际 MCP 0.10.58。四项独立预期状态及键元数据检查全部通过：`a` 产生 `target baselinea`、选区 `[16,16]`；Enter 产生恰好一个 textarea 换行、`[23,23]`；Shift+A 产生 `target baselineA`、`[16,16]`；Ctrl+A 保持文本并选择 `[0,15]`。Decoy 及其他字段保持，三次文本变化和 Ctrl+A 选区变化已观察。确认次数 3／3／5／5、目标聚焦及派发 true，Provider 验证仍 false。未重放此前 Home 或五项目标聚焦案例，不使用个人 profile，不宣称无扩展／hermetic。
- 修复后每项动作在原生及独立端点均保持前台 `4132872`、光标 `(1445,1150)`、input tick `323024265`，原生安全 true。完整运行前台保持，但光标 `(1442,1159)` → `(1445,1150)`、tick `323022578` → `323024265` 变化。脚本退出 1，保留 `RunCompleted=true`、功能验收 true、严格会话验收 false、总体验收 false。移动来源和键盘／会话持续安全仍未验证；未执行浏览器窗口状态／捕获验收，未重放案例获取严格通过。
- 修复后 MCP PID `56844`、Chrome PID `23464` 自然退出 0，MCP I/O 已释放、未尝试终止。独立检查确认 17 个记录 PID（16 个 Chrome 进程）、profile 及项目 target 进程均不存在。精确 scratch 树已检查并删除、确认不存在：136 目录、279 文件／7,433,802 字节，无链接或只读项。Helper、describe 文件及编译缓存保留。未打包、发布、创建 tag 或修改／终止已安装服务；此前自动审批推送拒绝继续有效，未等价重试或同步远端。
- 最终独立检查发现 profile／项目 target 进程零、两个 scratch 路径均不存在，未替换原始失败的会话端点。核对三个 README 保留的事实后，仅删除精确 `.codex/tmp/validation-0.10.58.log`（258,274 字节）并确认不存在，未递归删除，helper、describe 文件及编译缓存保留。

0.10.57 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- DOM 键盘派发现在于聚焦前映射完整的有界 Windows 键名词表，提供规范 key／物理 code／Windows 与 native 虚拟键码／location，并在修改前拒绝不支持的键名或非法数组成员。修饰位跟随实际按下前缀与逆序释放，保留重叠左右修饰键。四项新回归覆盖元数据、修饰序列、别名／边界和完整列表拒绝；12 项 DOM 键盘回归全部通过。此前 0.10.56 的 Home／Ctrl+A 预期状态失败继续保留，以下受控浏览器结果只验证两项受影响快捷键。
- Workspace/all-targets Clippy（`-j 1 -- -D warnings`）及 debug workspace build 均退出 0。四个已检查 Cargo 二进制产物均属于 0.10.57；lockfile 仅更新五个 workspace 版本，无依赖变更。当前 debug 两项静态检查均 `issueCount=0`。完整串行 workspace tests 退出 101：agent 8/8、core 365/367、dev 4/4、MCP 34/34、smoke 20/20。实际 `mcp-stdio` 入口明确报告六项生命周期案例通过，已核对 `harness=false` 配置及 `acceptance()` 入口；其他零测试记录不用于证明这六项。
- Core OCR 在 `ocr.rs:1004` 原始 `backgroundSafe=true` 断言失败。同次结果为 `ok=true`、`route="winrt-ocr"`、捕获可靠、前台保持，但 `cursorPreserved=false`／`backgroundSafe=false`，原因为 `user_session_changed_during_operation`。`HELLO` 匹配及路由断言已通过，后续目标 bounds 断言未执行。原生 UIA wait 在 `uia_events_live_tests.rs:687` 失败：前台 `4132872` 保持，光标 `(1225,920)` → `(1239,939)`，input tick `318249593` → `318251343`。独立预期状态读取、原生／周期唤醒、stop／TTL 取消及 handler 移除已执行。两项失败均不确定光标移动来源。
- Owned-worker IPC 已到达 `owned_worker.rs:2124` 最终端点断言，随后因光标 `(1239,939)` → `(1105,864)` 失败，前台 `4132872` 不变。预期标题和 marker 已独立观察，交互已派发，Worker 退出／I/O 释放已确认；Provider 验证及严格会话／真实应用验收标志保持 false。同次只读比较两张 `print-window` 帧均解码为 450×275／495,000 RGBA 字节，hash 相同、变化／alpha 像素均零、raw frame 无变化。after-capture 父级光标不保持，原生 Worker 会话仍不可用、安全 false。本轮相等不解决历史 ListBox 帧差异的原因，也不验证新鲜度。
- 原生后台输入及遮挡／最小化矩阵回归在本轮通过；它们与此前失败的会话样本分开记录，不证明历史失败已修复、任意应用兼容或仍最小化时的实时渲染。未放宽任何原生断言，未重放原生案例获取通过。
- 显式 debug core smoke 原生退出 0，原始报告 11/11、`serverVersion="0.10.57"`。外层检查错误读取 `detail.version`，实际字段为 `detail.serverVersion`；仅重新核对原报告，未重放。MCP PID `31628` 自然退出 0、I/O 已释放、未尝试终止；独立检查确认该 PID 不存在。
- 资源检查曾延后重任务。聚焦回归开始时可用 3.68 GiB，Clippy 为 3.80 GiB。首次完整测试预检为 2.82 GiB、项目／构建进程零，因此未启动测试。后续只读检查发现 5.60 GiB，随后的完整测试预检准入串行执行。完整测试后 1.58 GiB、项目／构建进程零，构建延后至下一次资源预检通过。后续无关 Cargo／rustc 进程延后浏览器验收，未终止它们。最终浏览器预检以 3.69 GiB、项目／构建进程零准入执行。
- 可复用 helper 现为忽略的 `.codex/tmp/cdp-keyboard-acceptance.ps1`，移动前后 SHA256 相同、语法错误零，预期版本及 debug 端口已参数化。`-KeyBaselinesOnly -VerifyKeyResults` 只检查 Home／Ctrl+A，分别记录 Provider 成功、选区变化、预期状态和键元数据；端点验收同时要求原生及独立前台／光标保持。仅诊断完成不等于功能验收。
- 受控 headless Chrome `158.0.8127.109` 使用全新任务自有 profile，不使用个人 profile，不宣称无扩展或 hermetic。实际 MCP 0.10.57 两项受影响的预期状态及键元数据检查通过，未重放此前五项文本／聚焦案例。Home 将 target 选区 `[15,15]` 变为 `[0,0]`，`key/code="Home"`、`keyCode=36`。Ctrl+A 变为 `[0,15]`，`ControlLeft/17`、`KeyA/65`，最终 Control 释放的 Ctrl 位 false。Target 和 decoy 值均不变。两项均保留 `route="cdp-input"`、目标聚焦 true、确认 3／5、`dispatched=true` 和 Provider `verified=false`；独立预期状态验证、观察到选区变化均 true，原生／独立动作端点前台及光标保持、原生安全均 true。
- 完整浏览器运行仍未通过严格会话验收：整体前台 `4132872` → `54005850`、光标 `(1672,258)` → `(1038,626)`、input tick `320062078` → `320075218`；两项动作内采样均保持前台 `4132872`、光标 `(1675,280)`、tick `320070453`。脚本退出 1，保留 `RunCompleted=true`、功能验收 true、严格验收 false、总体验收 false。不同采样不确定整体变化来源，也不证明键盘／会话持续安全。未执行窗口状态／捕获验收，未重放案例获取通过。
- 浏览器报告确认 MCP PID `59848`、Chrome PID `13968` 自然退出 0，MCP I/O 已释放、未尝试终止，11 个跟踪 Chrome 进程均不存在。独立 PID／profile／项目 target 核对均发现剩余进程零。任务 scratch 树已检查：116 目录、231 文件／7,302,330 字节，无链接或只读项；已删除精确范围路径并确认不存在。可复用 helper 与既有 35,253 字节 describe 文件已保留，编译缓存未删除，未删除其他 profile 或终止无关进程。
- 核对三个 README 保留的验收事实后，仅删除精确 `.codex/tmp/validation-0.10.57.log`（234,226 字节）并确认不存在，未递归删除。Helper、describe 文件及编译缓存保留。未打包、发布、创建 tag 或修改／终止已安装服务。此前自动审批推送拒绝继续有效，未等价重试或同步远端。

0.10.56 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- DOM `typeText`、`pressKey`、`hotkey` 现在在键盘派发前重新匹配并聚焦选中元素，分别保留聚焦请求／结果／调用／目标／端点证据。目标缺失、不可聚焦或焦点重定向必须阻止键盘原语，不回退点击或系统输入。修复前回归因 `Input.insertText` 先于目标聚焦而失败；修复后八项新键盘聚焦回归全部通过。聚焦采样与后续输入仍非原子，Provider `verified=false`／`visualChangeObserved=null` 不证明预期编辑或快捷键结果。
- Workspace/all-targets Clippy（`-j 1 -- -D warnings`）及 debug workspace build 均退出 0；四个已检查二进制产物均属于 0.10.56。两项静态检查均 `issueCount=0`。显式 debug core smoke 11/11 通过；MCP PID `33188` 自然退出 0、I/O 已释放、未尝试终止。直接执行 Cargo 实际产出的 stdio 生命周期产物退出 0，明确通过六案例；workspace 输出中的零测试记录未用于证明这六项。
- 完整串行 workspace tests 退出 101：agent 8/8、core 358/363、dev 4/4、MCP 34/34、smoke 20/20。Core lib 与 owned-worker IPC 为两个失败 targets。五个 core 断言在物理光标端点失败：后台输入 `(1530,795)` → `(1551,799)`、遮挡捕获 `(1646,824)` → `(1618,998)`、自有桌面 `(1807,857)` → `(1571,1015)`、UIA provider `(1627,443)` → `(1434,231)`、UIA wait `(1434,230)` → `(1855,671)`。前台均保持 `660684`；遮挡捕获 input tick 从 `312915593` 变为 `312915843`。这些观测不将移动归因于用户或 Provider；未放宽断言或重放原生案例获取通过。
- 遮挡 WGC PNG 独立解码为 304×232／282,112 RGBA 字节，中心 `(20,200,20)`；严格会话断言在后续目标像素／最小化矩阵断言前失败。自有桌面已观察 invoke、预期标题、视觉变化及预期 marker，cleanup 已关闭且 active Job processes 零。UIA／wait 在光标断言失败前已到达独立预期 Name 读取、事件处理、取消及 handler 移除。Owned-worker 在 `owned_worker.rs:1508` 显式唤醒 `cursorPreserved=true` 失败：`print-window` 产出可靠的 450×275／495,000 字节 RGBA 帧，minimized true → false，前台保持而光标不保持。本次未到达只读 IPC；0.10.55 的历史 ListBox 帧差异仍未解决。
- 受控 headless Chrome `158.0.8127.109` 使用新的任务自有 profile，不使用个人 profile，不宣称无扩展或 hermetic。修复前 MCP 0.10.55 将 ` #goal 中文` 插入活动 decoy，选中 target 不变。0.10.56 五项独立预期状态检查通过：selector 输入只更新 target，text／role 输入只更新 textarea，不可聚焦／焦点重定向／目标删除均无键盘输入。两项文本成功确认聚焦及输入且保留 `verified=false`；拒绝保留 false／null 派发及聚焦证据。重定向端点活动元素相同但观察到两个 focus 事件，`domFocusChanged=false` 不代表没有瞬时变化。独立前台保持 5/5、光标保持仅 1/5，严格会话验收失败。
- 后续独立键结果基线没有重放上述五项。Home 与 Ctrl+A 事件到达选中 target，但均报告 `code=""`／`keyCode=0`；selection 保持 `[15,15]`，未达到 `[0,0]` 和 `[0,15]`。Home 确认三个请求，Ctrl+A 五个，目标聚焦已确认而 Provider 验证 false。该样本前台 `2754490`、光标 `(798,763)` 保持；动作内 input ticks 相同，整体 tick 从 `315141656` 变为 `315143281`，不证明键盘／会话持续安全。脚本退出 0／`RunCompleted=true` 仅表示基线观察完成，不表示快捷键功能通过，也不覆盖此前严格失败。
- 保留不同 helper 失败：首次 setup 套接字失败发生于 MCP 启动前；后续默认 `gb2312` stdin 产生不匹配响应，动作结果未知。独立 initialize／ping 对照分别得到 invalid-UTF-8 错误和显式 UTF-8 的有效响应。五案例运行在 Home 已确认后，读回变量碰撞只读 `$HOME`；其结果状态未保存，Ctrl+A 未执行。Helper 已改用任务变量、显式 UTF-8，并保留最后完成／进行中的响应。未修改 Windows 网络设置，不追溯将这些失败标记为零派发。
- 五个浏览器 scratch 树已检查，按精确范围路径删除并独立确认不存在。浏览器验收中的任务自有 Chrome／MCP 均自然退出 0，未尝试终止；最终独立检查项目 target 进程零、记录的原生 PNG 均不存在。可复用 helper 以相同 SHA256 移至忽略的 `.codex/tmp/cdp-keyboard-acceptance-0.10.56.ps1`；保留既有 35,253 字节 describe 文件及 Rust 缓存。未打包、发布或修改／终止已安装服务。此前自动审批推送拒绝继续有效，未等价重试或同步远端。
- 核对三个 README 中保留的验收事实后，仅按精确路径删除 `.codex/tmp/validation-0.10.56.log`（265,525 字节）并确认不存在，未递归删除；其他诊断及可复用 helper 保留。

0.10.55 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 只读拒绝诊断新增原始前后采集阶段、alpha／首像素差异，以及 ListBox／只读控件的物理区域统计。既有 PMv2 几何查询在原有捕获相邻位置读取同一自有夹具。投影要求可用且不变的几何、匹配解码尺寸和 `print-window` 路由；未知／变化／越界情况保留失败原因和 null 计数。生产采集／派发／验证行为及原两项帧断言不变；未新增捕获、sleep、输入或操作重放。
- Cargo 实际产出的 0.10.55 owned-worker 二进制通过 `--read-only-region-fixture` 13 项：无变化／区域内／区域外／仅 alpha、负坐标、控件几何变化／缺失／空／越界、outer 缺失／尺寸不符／移动、不支持路由及帧尺寸变化。受控小 RGBA 检查不执行原生捕获或严格会话／应用验收。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）exit 0。完整串行 workspace 测试 exit 101：agent 8/8、core 355/355、dev 4/4、MCP 34/34、smoke 20/20、stdio lifecycle 6/6；后续 targets／doc-tests 已执行。唯一失败 target 为 owned-worker IPC，在 `owned_worker.rs:1913` 的原只读零变化断言失败；未放宽断言或重跑原生 case 以获取通过。
- 同次 IPC 两张 `print-window` 帧为 450×275／495,000 RGBA 字节，7,723 个 RGB／原始像素变化，bounds `[237,130,165,99]`，平均通道差 `7.440401346801347`，alpha 变化零。两次物理 outer 均 `[150,150,450,275]`，与解码尺寸一致。投影 ListBox 窗口 `[235,129,175,103]` 内变化 7,723、外部零；其客户区 `[236,130,151,100]` 内 7,605、外 118。只读窗口／客户区 `[30,194,180,35]` 内变化零。首像素 `(237,130)` 的 RGBA 从 `(161,161,161,255)` 变为 `(61,108,144,255)`。这将本次变化定位于观测到的 ListBox 窗口，而不是只读 Edit；不建立触发原因，也不归因于拒绝、此前交互或捕获。
- 只读值和 ListBox `[2,2]` 保持。拒绝保留 `intrusive_fallback_required`、`before_dispatch`、尝试／确认零、`dispatched=false`、窗口状态未变及父级／原生 identity true。两次采集的尝试／产出／回读／交付／可靠性 true，父级前台／光标保持 true，Worker 样本未知，Worker／父级安全和 Provider 验证 false。哈希／原始像素一致性通过后，原帧不变断言失败。Direct selection、最终语义汇总、显式 close 和最终 IPC 验收未执行。区域像素一致或父级端点不证明新鲜度、连续安全或历史失败已修复。
- 原生遮挡／最小化矩阵通过：同次 WGC PNG 为 304×232、282,112 RGBA 字节、中心 `(20,200,20)`；显式唤醒恢复状态、报告紧邻 Shell 前驱边界，后续预期状态断言已到达。最小化 `report_only` 不尝试／产出／回读／交付目标帧，1×1 占位图不是目标。故意输出失败保留 os183、已唤醒／状态变化及产出／回读，交付／可靠性 false，原 PNG 不可用。原生 UIA／wait 到达独立预期名称读回、事件、stop／TTL 取消及 handler 移除。原生矩阵／UIA／wait 端点均保持前台 `660684`、物理光标 `(1471,1439)`、input tick `306820437`，不证明连续保持。
- 自有显式唤醒保留三个通过的非输入桌面检查、恢复／状态变化、绝对底部准入及父级／原生 identity true。WGC 拒绝非正尺寸；显式 PrintWindow PNG 为 450×275、495,000 RGBA 字节、54,532 PNG 字节、12,420 绿色像素，产出／回读／交付／可靠性 true，`visualChangeObserved=false`。原生 Worker／wake 前台未知，安全／Provider 验证 false，新鲜度未验证。故意位置拒绝保留 `provider_unavailable`、已恢复／状态变化、未准入及五项 false 捕获标志，PNG／marker 不可用。两回执保持相同前台／光标／tick 端点。
- 空闲内存 2.08 GiB 时没有启动 debug workspace build；后续只读检查确认恢复，构建在 6.51 GiB、项目／构建进程零时启动，exit 0，四个 0.10.55 二进制实际产物已核对，未终止无关进程。两项静态检查 `issueCount=0`。显式 debug core smoke 实版 0.10.55、11/11 通过；MCP PID `660` 自然退出 0、I/O 释放、未尝试终止。独立检查确认该 PID 不存在、项目 target 进程零、五个原生临时路径不存在。矩阵四次删除确认，早期 background 夹具的缺失文件删除未确认。保留既有 35,253 字节 describe 文件和 Rust 缓存。未打包、发布或修改／终止已安装服务；既有自动审批推送拒绝保持有效，未重试或同步远端。
- 核对本记录后，仅按精确路径删除 `.codex/tmp/validation-0.10.55.log`（279,683 字节）并确认不存在，未递归删除。原始 IPC PNG 未在运行后保留，同次帧统计不能重建渲染触发原因。

0.10.54 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- CDP HTTP 改为有界头部读取，并在非 chunked 响应的 `Content-Length` 正文字节读完后完成，不等待连接关闭。头部／正文共用既有 16 MiB 预算；非法／冲突长度、截断和超预算声明保持 `provider_unavailable`。EOF／chunked 兼容、动作／捕获路由及验证标志不变。锁文件仅更新五个 workspace 包版本，无新增依赖。
- 保持连接及 Unicode 正文回归在修复前 exit 101，原 HTTP read 错误为 10060；服务线程已释放并 join。修复后四项 HTTP 回归及一项端点发现回归通过，覆盖非法／冲突／截断／预算及 EOF／chunked 兼容。Workspace／all-targets Clippy（`-j 1 -- -D warnings`）和 debug workspace build 均 exit 0；四个 Cargo 二进制产物均为 0.10.54。两个阶段前空闲内存为 7.81／6.80 GiB，项目／构建进程零。此前资源检查发现三个构建进程时没有启动 Clippy；这些进程结束后才启动验证，未终止用户进程。
- 受控 headless Chrome `158.0.8127.109` 使用新建任务自有 profile，不使用个人 profile。独立 HTTP 检查收到 200 及全部声明的 2,841 正文字节，此时对端未关闭；JSON 含五个页面。按任务自有页面的精确 ID，MCP 0.10.54 以 `route="dom"` 定位成功，INPUT bounds 为 `(8,112,368,46)`。观察到机器安装的扩展／Web app 文件，但未读取；不宣称 profile 无扩展或完全 hermetic。
- 同次 MCP 捕获为 `route="dom"`／`method="cdp-page-capture"`，确认、PNG 校验和输出完成，可靠性／安全为 true。原 PNG 为 762×484、11,443 字节；独立 Bitmap 解码尺寸／字节数匹配，中心 RGB `(20,200,20)`，原图检查确认夹具标题和 `baseline 中文` 输入框。Provider `verified=false`、`visualChangeObserved=null`，新鲜度未验证。前台 `660684`、物理光标 `(1471,1439)`、input tick `306820437` 在启动、定位／捕获端点和清理后保持。这些样本不证明连续安全；此 Chrome 验收未执行键盘、系统输入、桌面切换或 WGC 窗口验收。
- 完整串行 workspace 测试 exit 101：agent 8/8、core 355/355、dev 4/4、MCP 34/34、smoke 20/20、stdio lifecycle 6/6；后续 targets／doc-tests 已执行。唯一失败 target 为 owned-worker IPC，在 `owned_worker.rs:1662` 的只读拒绝原始帧不变断言失败。两次路由均为 `print-window`，尺寸 450×275、RGBA 495,000 字节；5,177 像素变化，bounds `[237,135,165,94]`，平均通道差 `5.610820202020202`。只读值及 ListBox `[2,2]` 保持，拒绝保留 `intrusive_fallback_required`、`before_dispatch`、尝试／确认零、`dispatched=false`。身份及父级端点保持，Worker／父级安全和 Provider 验证仍 false。哈希／原始字节变化一致性通过，随后不变断言失败。Direct selection、最终语义汇总、显式 close 及最终 IPC 验收未执行。原图未保留，同次差异统计不能建立原因；未放宽断言或重跑以获取通过。
- 本次原生遮挡／最小化矩阵通过。WGC PNG 解码为 304×232、282,112 RGBA 字节、中心 `(20,200,20)`；`background_wake` 恢复目标、记录状态变化及紧邻 Shell 前驱边界，后续点击到达预期计数 3。前台／光标／input tick 端点保持。最小化 `report_only` 返回 route `none`，目标帧尝试／产出／回读／交付均 false，1×1 占位图不是目标帧。故意输出失败保留原 os183、已唤醒／状态变化及产出／回读 true，交付／可靠性 false，原 PNG 缺失。原生 UIA／wait 初始／清理前／清理后端点保持，事件／预期名称读回、stop／TTL 取消及 handler 移除完成。这些通过不修复历史失败，也不证明保持最小化时的新帧。
- 自有显式唤醒保留三个通过的非输入桌面检查、已恢复状态、绝对底部读回及历史准入，父级／原生 pre/post identity true。WGC 非正尺寸触发显式 `PrintWindow` 回退；同次 PNG 为 450×275、495,000 RGBA 字节、54,532 PNG 字节及 12,420 绿色像素。产出／回读／交付／可靠性 true，`no_change_observed`／`visualChangeObserved=false`；原生 Worker／wake 前台未知，Worker／父级安全和 Provider 验证 false，新鲜度未验证。故意 Z 序拒绝保留 `provider_unavailable`、已恢复／状态变化、未准入及五项 false 捕获标志，PNG／marker 不可用。两个回执独立保留前台 `660684`、光标 `(1471,1439)`、input tick `306820437`。
- 两项静态检查均 `issueCount=0`。显式 debug core smoke 实版 0.10.54、11/11 通过；MCP PID `43748` 自然退出 0、I/O 已释放、未尝试终止。独立检查确认该 PID 不存在、项目 target 进程零、五个原生 PNG 路径及三个浏览器 scratch 树均不存在。成功 Chrome／MCP 验收自然退出 0，11 个跟踪浏览器进程均不存在。此前诊断保留 MCP／输入前的页面列表包装错误，以及旧 0.10.53 在键盘执行前的 HTTP 超时；旧 MCP 自然退出，任务自有 Chrome 在已确认 close 后五秒未结束，需终止任务进程树，之后 14 个跟踪进程均不存在。
- 浏览器 scratch 清理前已检查隐藏项并确认无 reparse point，再按精确路径递归删除；三树文件总量分别为 5,351,041、8,191,140、8,301,830 字节，独立确认树及已验证浏览器 PNG 不存在。保留既有 35,253 字节 describe 文件及 Rust 缓存。未打包、发布或修改／终止已安装服务。此前自动审批推送拒绝继续有效，未等价重试或同步远端。
- 核对本记录后，仅按精确路径删除 `.codex/tmp/validation-0.10.54.log`（221,913 字节）并确认不存在；日志清理未递归删除。

0.10.53 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 原生 Worker 完成处理覆盖缺失目标身份的拒绝。执行器前捕获拒绝在原生／父级／`lastOperation` 保留尝试、产出、回读、交付和 PrintWindow 回退尝试五项 false、`captureRoute="none"` 与 `captureReliable=false`。两个目标历史和原错误保持；不伪造基线重置、身份检查、帧哈希、观察或窗口／唤醒样本。语义拒绝不新增捕获字段。有效失败回包仍为 `reply_received` 和 Worker 请求完成，不代表帧产出。
- 修复前回归因可选 `captureAttempted` 缺失而不是 false 退出 101，没有缺失字段索引 panic。修复后四项聚焦纯回归通过；Cargo 明确返回的 0.10.53 owned-worker 二进制中，回执夹具 5/5、同次 PNG 夹具 8/8 通过。新增缺失目标回执保留未执行阶段 null 和捕获 false。纯夹具没有原生捕获、严格会话或真实应用验收；已进入原生函数的缺失／null 子阶段保持未知。
- Workspace/all-targets Clippy（`-j 1 -- -D warnings`）通过。完整 workspace 测试使用 `--no-fail-fast -j 1 -- --test-threads=1 --nocapture`，实际退出 101：agent 8/8、core 350/352、dev 4/4、MCP 34/34、smoke 20/20、stdio lifecycle target 6/6。两项 core 原生失败和独立 owned-worker IPC 失败保持；后续 target／doc-tests 已执行，没有重跑失败用例或放宽断言。
- 受控遮挡目标的同次 WGC PNG 解码为 304×232、282,112 RGBA 字节和中心 RGB `(20,200,20)`，可靠性和端点安全为 true；前台 `29823040`、光标 `(1484,617)`、输入 tick `305102281` 保持。最小化 `report_only` 保留 route `none`、零捕获尝试和无目标帧交付。`background_wake` 恢复窗口、改变状态并报告紧邻 Shell 前驱边界，同次 PNG 保留绿色标记。可靠性仍为 true，但光标 `(1484,617) → (1278,515)`、ticks `305102281 → 305103578` 变化，前台保持，`backgroundSafe=false`。矩阵在 `bg_input.rs:2880` 失败，后续唤醒后点击／新状态断言未执行。帧新鲜度及持续安全未验证；该区间变化没有归因于 Provider。
- 原生 UIA 通过：前台 `29823040`、光标 `(1699,585)`、input tick `305117484` 在初始／清理前／清理后保持，属性事件、预期名称独立读回和 handler 移除完成。原生 wait 在 `uia_events_live_tests.rs:687` 失败：前台保持，光标 `(1699,585) → 清理前 (1663,737) → (1663,737)`、ticks `305117484 → 305122531 → 305122531`。预期状态读回、stop／TTL 取消和 handler 移除完成；其他样本最终端点相等不建立持续会话安全。
- Owned-worker 显式唤醒保留三项通过的非输入桌面检查、恢复状态、绝对底部读回和历史准入，父级／原生前后身份检查 true。WGC item 非正尺寸后显式使用 `PrintWindow` 回退；同次 PNG 解码为 450×275、495,000 RGBA 字节、54,532 PNG 字节和 12,420 绿色像素，产出／回读／交付／可靠性 true、`no_change_observed`、`visualChangeObserved=false`。原生 Worker／唤醒前台未知，Worker／父级安全和 Provider 验证 false，帧新鲜度未验证。
- 故意 Z 序拒绝保留原 `provider_unavailable`、已应用恢复／状态变化、未准入及原生／父级／`lastOperation` 五项捕获 false。PNG／标记不可用，身份检查独立 true；两份唤醒回执均保留前台 `29823040`、光标 `(1673,754)`、input tick `305124437`。后续 UIA Unicode 写入／清空、选择到索引 2、直接选择到 3、向下滚动位置 0 到 2，分别独立验证受控预期状态，与确认及帧变化分开。缺失选择保持索引 2，只读拒绝零投递、保持值和解码帧不变；滚动保留 `cursorPreserved=false`。显式 close、Worker 退出及 I/O 释放均完成，最终 IPC 在 `owned_worker.rs:1873` 因区间光标 `(1676,753) → (1667,755)` 失败，前台保持。没有投递系统输入或切换桌面；真实应用和严格会话验收仍为 false。
- 最终 debug workspace build 退出 0，开始前可用内存 4.82 GiB、项目／构建进程零。四个 Cargo 二进制产物均为 0.10.53，已核对三个所需验收二进制。两项只读静态检查 `issueCount=0`，显式 debug core smoke 11/11、实际版本 0.10.53；MCP PID `38396` 自然退出 0、I/O 释放、没有终止尝试。独立确认 PID 不存在、项目 target 进程零。这些通过不修复完整测试失败。
- 四个原生临时 PNG 路径独立检查均不存在；矩阵三次删除已确认，前一个后台夹具因文件已缺失未确认删除。夹具窗口销毁和 worker join 完成。既有 35,253 字节 describe 文件和 Rust caches 保留。没有打包、发布、更新或终止已安装服务；此前自动推送拒绝仍有效，没有等价重试或远端同步。
- 核对本记录后，仅按确切路径删除本轮 `.codex/tmp/validation-0.10.53.log`（291,965 字节），并确认不存在；没有递归删除。

0.10.52 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 自有 Worker 对已给定目标的捕获在进入执行器前拒绝时，复用零尝试标记，父级／原生／`lastOperation` 保留五项 false、原错误及已报告的前置身份失败。有效失败回包仍为 `reply_received` 和 Worker 请求完成；未执行的检查／窗口样本不伪造，其他目标基线保持不变。已进入原生函数的缺失／null 子阶段保持未知；语义拒绝不新增捕获字段。
- 修复前单项回归因 `captureAttempted` 缺失而退出 101，使用可选字段比较，没有缺失字段索引 panic。修复后三项聚焦纯回归通过，覆盖前置身份／租约拒绝、目标基线恢复、逐层保留及已调用原生函数的未知子阶段。Cargo 明确返回的当前版本 owned-worker 二进制中，回执夹具 4/4、同次 PNG 夹具 8/8 通过；新增案例分开保留父级／原生前置 false 与五项零尝试，父级记录补齐 `printWindowFallbackAttempted`，未进行原生采集或验收范围提升。
- Workspace／all-targets Clippy（`-j 1 -- -D warnings`）通过。完整 workspace 采用 `--no-fail-fast -j 1 -- --test-threads=1 --nocapture`，退出 101：agent 8/8、core 346/351、dev 4/4、MCP 34/34、smoke 20/20，stdio 生命周期目标 6/6；后续目标及 doc-tests 均已执行。五项 core 原生失败和 owned-worker IPC 失败保留，没有重跑失败用例或放宽断言。
- 后台消息回归在 `bg_input.rs:1918` 失败：越界 `(40000,50)`、零投递，Provider 短区间报告前台／光标保持及 `backgroundSafe=true`，但整个检查区间前台 `70848898` 保持、光标 `(1680,859) → (1697,876)`。遮挡矩阵在 line 2668 失败；同次目标 WGC PNG 解码为 304×232、282,112 RGBA 字节，中心 RGB `(20,200,20)`。前台 `70848898` 保持、光标 `(1697,876) → (1674,843)`、input ticks `301953328 → 301953718`，捕获可靠性 true、会话安全 false；这些区间变化不确定是否由 Provider 造成。
- 自有桌面原生控制在 `control_tests.rs:289` 因光标 `(1551,1110) → (1563,1066)` 失败，前台 `74778170` 保持。受控预期 Title、帧变化与标记已独立验证，invoke 仍为 `verified=false`；显式 close、进程清理和桌面句柄关闭已完成，桌面对象销毁仍未知。OCR 在 `ocr.rs:1004` 的会话安全断言失败：识别／交付完成、matchCount=1、前台保持、光标不保持，原始光标端点未提供，后续 bounds 断言未执行。
- 原生 UIA 本轮通过：前台 `74191138`、光标 `(676,259)` 和 input tick `301970718` 在初始／清理前／清理后保持，属性事件、预期 Name 独立读回和 handlers 移除完成；这不验证连续安全。原生 wait 在 `uia_events_live_tests.rs:687` 失败：前台 `74191138` 保持、光标 `(676,259) → 清理前 (1664,269) → (1666,268)`、input ticks `301970718 → 301974078 → 301974093`；预期状态读回、stop／TTL 取消及 handlers 移除已完成。
- owned-worker 显式唤醒已记录三阶段非输入桌面检查、恢复／状态变化、绝对底部读回和历史准入，父级／原生前后置身份字段为 true。WGC item 非正尺寸后显式 `PrintWindow` 回退；同次 PNG 为 450×275、495,000 RGBA 字节、54,532 PNG 字节和 12,420 绿色像素，产出／回读／交付／可靠性 true、`no_change_observed`、`visualChangeObserved=false`。原生 Worker／唤醒前台仍未知，Worker／父级安全 false、Provider `verified=false`、新鲜度未验证。IPC 在 `owned_worker.rs:1223` 因父级光标不保持失败；独立回执保留前台 `74191138`、光标 `(941,300) → (932,273)`、input ticks `301977296 → 301977453`。后续刻意 Z 序拒绝、语义／只读阶段和最终显式 close 断言未执行。
- debug workspace 构建退出 0，构建前可用内存 9.58 GiB、项目／构建进程零。包装脚本最初误假定三个二进制；现有 Cargo 产物实际为四个，已只读核对三个所需当前版本验收二进制，没有重新构建。两项只读静态检查 `issueCount=0`，显式 debug core smoke 11/11、实际版本 0.10.52；MCP PID `40272` 自然退出 0、I/O 释放，独立确认 PID 不存在、项目 target 进程零。这些通过不修复完整测试失败。
- 原生矩阵临时 PNG 删除已确认，独立检查也不存在；夹具窗口销毁和 worker join 记录完成。既有 35,253 字节 describe 文件和 Rust caches 保留。进程不存在不能替代未执行的最终 IPC close 断言。没有打包、发布、更新或终止已安装服务；此前自动推送拒绝仍有效，没有等价重试或远端同步。
- 核对本记录后，仅按确切路径删除本轮 `.codex/tmp/validation-0.10.52.log`（261,173 字节），并确认不存在；没有递归删除。

0.10.51 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 补齐捕获／语义操作的前后置身份检查与次级身份失败在父级回执、`lastOperation` 和分开的父级／原生捕获诊断中的保留。已进入捕获适配器但在原生函数调用前拒绝时，复用未尝试捕获标记；原错误、已应用唤醒和状态变化保持不变，已调用原生函数的未知／缺失子阶段不改写为 false。
- 第一项修复前回归首次因直接索引缺失字段触发测试自身 panic，已改为可选字段比较。随后两项正确红灯分别证明次级身份失败缺失，以及零尝试回读标记缺失。修复后四项聚焦纯回归通过，覆盖捕获／语义逐层传播、原错误优先级、唤醒／租约拒绝及未知／缺失子阶段。当前版本回执夹具 3/3、同次 PNG 夹具 8/8 通过；没有执行原生捕获或提升验收范围。
- workspace／all-targets Clippy（`-j 1 -- -D warnings`）通过。完整 workspace 采用 `--no-fail-fast -j 1 -- --test-threads=1 --nocapture`，退出 101：agent 8/8、core 347/350、dev 4/4、MCP 34/34、smoke 20/20，stdio 生命周期目标 6/6；后续目标及 doc-tests 均已执行。三项 core 原生会话失败及 owned-worker 最终端点失败保留，未重跑或放宽断言。
- 后台消息回归在 `bg_input.rs:1918` 失败：越界坐标 `(40000,50)`、零投递、原 `validation_failed` 保留；前台 `10617728` 保持、光标 `(1280,719) → (1279,719)`，Provider 也报告光标不保持。遮挡矩阵在 line 2668 失败；同次目标 PNG 解码为 304×232、282,112 RGBA 字节，中心 RGB `(20,200,20)` 与绿色标记一致；前台 `10617728` 保持、光标 `(1279,720) → (1280,719)`、input ticks `299724703 → 299725203`。
- 原生 UIA 在 `uia_events_live_tests.rs:859` 失败：前台 `10617728` 保持，光标 `(1280,720) → 清理前 (1280,720) → (1279,720)`、input ticks `299742640 → 299742937 → 299742953`；属性事件、预期 Name 独立读回及 handlers 移除已完成。原生 wait 本轮通过最终端点断言，但保留光标 `(1279,719) → 清理前 (1279,720) → (1279,719)` 和 input ticks `299742953 → 299745343 → 299745562`；最终相同不验证连续会话安全。端点变化不确定是否由 Provider 造成。
- owned-worker 显式唤醒回执保留三阶段非输入桌面检查通过、恢复／状态变化、绝对底部读回和历史准入。父级／原生前后置身份检查均为 true，次级失败未提供。WGC item 非正尺寸后显式 `PrintWindow` 回退；产出／回读／交付／可靠性为 true，同次 PNG 解码为 450×275、495,000 RGBA 字节、54,532 PNG 字节和 12,420 绿色像素。`no_change_observed`、`visualChangeObserved=false`，原生 Worker／唤醒前台仍未知，Worker／父级 `backgroundSafe=false`、Provider `verified=false`、帧新鲜度未验证。
- 刻意 Z 序拒绝保留原 `provider_unavailable`、已恢复／状态变化及未准入；尝试、产出、回读、交付、PrintWindow 回退尝试均为 false，父级、原生和 `lastOperation` 一致。PNG 缺失且标记为 null，身份检查仍独立为 true。两次回执均保留前台 `10617728`、光标 `(1279,719)` 和 input tick `299747765` 保持。后续语义／只读预期状态及显式 close／Worker 退出／I/O 释放断言均已执行；整个 IPC 在 `owned_worker.rs:1774` 因长区间光标 `(1364,809) → (1279,719)` 失败，前台 `10617728` 保持。受控状态验证不证明真实应用或连续安全。
- 最终 debug workspace build 通过，构建前可用内存 8.32 GiB、项目／构建进程零。两项只读静态检查均为 `issueCount=0`；显式 debug core smoke 11/11、实际版本 0.10.51。MCP PID `39764` 自然退出 0、I/O 释放，独立确认该 PID 不存在且项目 target 进程零；这些通过不修复完整测试失败。
- 原生矩阵 PNG 已删除并独立确认不存在，夹具窗口销毁和 worker join 记录完成。既有 35,253 字节 describe 文件和 Rust caches 保留。没有打包、发布、更新或终止已安装服务；此前自动推送拒绝仍有效，没有等价重试或远端同步。
- 核对本记录后，仅按确切路径删除本轮 `.codex/tmp/validation-0.10.51.log`（290,939 字节），并确认不存在；没有递归删除。

0.10.50 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 修复后置窗口身份失败撤回 PNG 后仍返回 `captureOutputDelivered=true` 的缺陷。修复前一项回归确因 true／false 矛盾失败；修复后两项增强回归通过。已产出、回读和编码保持 true，交付／可靠性保持 false，父级回执及 `lastOperation` 保留修正状态；语义身份失败不新增捕获字段。原错误与已应用唤醒、目标基线重置保持不变。
- 当前版本二进制的纯 `--wake-frame-fixture` 8/8 和原 `--wake-receipt-fixture` 3/3 通过。覆盖同一次 PNG 的绿色／红色、32／33 边界、缺失／无效输入和失败响应区段；不重复采集、不泄漏图片／应用载荷、不提升 Provider 验证或验收范围。
- workspace／all-targets Clippy（`-j 1 -- -D warnings`）通过。完整 workspace 使用 `--no-fail-fast -j 1 -- --test-threads=1 --nocapture`，退出 101：agent 8/8、core 345/349、dev 4/4、MCP 34/34、smoke 20/20，独立 stdio 生命周期目标 6/6。后续目标和 doc-tests 均已执行。core 四项原生失败与 owned-worker 目标失败均保留，未重跑或放宽断言。
- 后台消息回归在 `bg_input.rs:1920` 的越界拒绝会话断言失败：坐标 `(40000,50)`、零投递、`foregroundPreserved=true`、`cursorPreserved=false`；该处未记录原始光标端点。遮挡矩阵在 line 2668 失败；同次目标 PNG 已解码为 304×232、282,112 RGBA 字节，中心 RGB `(20,200,20)` 与绿色标记一致，但前台 `10617728` 保持、光标 `(1279,720) → (1279,719)`、input ticks `297199312 → 297199875`，`backgroundSafe=false`。
- OCR 在 `ocr.rs:1004` 的安全断言失败：识别／结果交付完成、matchCount=1、前台保持、光标不保持；后续 bounds 断言未执行。原生 wait 在 `uia_events_live_tests.rs:687` 失败：前台 `10617728` 保持、光标 `(1280,720) → (1279,719)`、input ticks `297221140 → 297224078`。wait 已完成预期状态读回、停止／TTL 取消和 handlers 移除。端点变化不确定是否由 Provider 造成。
- owned-worker 显式唤醒成功回执在严格断言前保留同一次 PNG：三阶段自有非输入桌面检查通过，恢复／状态变化、绝对底部读回和历史准入已观测。WGC item 非正尺寸后显式 `PrintWindow` 回退；产出／回读／交付／可靠性为 true，解码为 450×275、495,000 RGBA 字节、54,532 PNG 字节及 12,420 绿色像素。`observationStatus="no_change_observed"`、`visualChangeObserved=false`；Worker 前台／光标及唤醒前台仍为 null，Worker／父级 `backgroundSafe=false`、Provider `verified=false`，帧新鲜度未验证。
- 刻意 Z 序拒绝回执保留 `provider_unavailable`、已恢复／状态变化、`captureAttempted=false`、`captureProduced=false`，回读／交付未提供，PNG 缺失且标记为 null。两次唤醒回执的独立端点均为前台 `10617728`、光标 `(1280,720)` 和 input tick `297229671` 保持。后续语义／只读状态检查及最终显式 close／Worker 退出／I/O 释放断言均已执行；整个 IPC 在 `owned_worker.rs:1740` 因长区间光标 `(1280,719) → (1279,719)` 失败，前台 `10617728` 保持。受控预期结果读回不验证连续会话安全或真实应用。
- 最终 debug workspace build 通过；构建前可用内存 9.15 GiB、项目／构建进程零。两项只读静态检查均为 `issueCount=0`，显式 debug core smoke 11/11、实际版本 0.10.50。MCP PID `5808` 自然退出 0、I/O 释放，独立确认该 PID 不存在且项目 target 进程零。这些独立通过不修复完整测试失败。
- 原生矩阵临时 PNG 已删除且独立确认不存在，夹具窗口销毁与 worker join 记录完成。既有 35,253 字节 describe 文件和 Rust caches 保留。没有打包、发布、更新或终止已安装服务；此前自动推送拒绝仍有效，未等价重试推送或进行远端同步。
- 核对本记录后，仅按确切路径删除本轮 `.codex/tmp/validation-0.10.50.log`（289,032 字节），并确认不存在；没有递归删除。

0.10.49 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 自有桌面最小化采集改用独立检查的非输入桌面准入策略。Worker 在唤醒前、采集前和操作后读取线程名称、持有句柄名称与输入状态。普通桌面的严格前台门控保持不变，未知原生前台／光标仍原样返回；较晚桌面失败必须撤回像素并仅重置该目标基线。`wakeCaptureAdmitted` 是历史准入，不是安全或预期结果验证。
- 五项新增纯回归全部通过：名称一致与非输入状态、部分查询失败及原错误、几何与已知前台变化、未知会话下准入并观测帧、产出／回读后的桌面失败。最后一项保留已记录的准入与原帧错误，标记交付／可靠性 false，并保留另一目标基线。这些是受控状态／帧测试，不是原生桌面切换或真实应用验收。
- 单独执行的纯唤醒回执夹具 3/3 通过，覆盖新增策略／检查字段、原成功／失败／传输响应区段、未知样本及不复制 PNG／应用载荷。未执行原生捕获或严格会话／真实应用验收，不是失败 IPC 的重试。
- 最终 workspace／all-targets Clippy（`-j 1 -- -D warnings`）通过。完整串行 workspace 命令退出 101：agent 8/8、core 346/349，三项原生端点失败；Cargo 未执行后续目标。后续原先未执行的目标独立运行：MCP 34/34、dev 4/4、smoke 20/20 通过。独立通过不修复完整运行失败；未重跑失败原生用例，未放宽断言。
- Win32 遮挡矩阵在 `bg_input.rs:1918` 失败：前台 `53937390 → 197394`、物理光标 `(670,931)` 保持。原生 UIA 在 `uia_events_live_tests.rs:859` 失败：前台 `10617728` 保持、光标 `(1279,720) → (1280,720)`。原生 wait 在 line 687 失败：前台 `10617728 → 53937390`、光标 `(1280,720) → (878,876)`、input ticks `293782515 → 293785156`。wait 夹具此前已独立读取预期状态并移除 handlers。端点变化不确定是否由 Provider 造成。
- 独立运行的 owned-worker IPC 到达成功的显式唤醒回执：`reply_received`、Worker／请求完成、三项自有非输入桌面检查通过、恢复／状态变化、绝对底部读回及 `wakeCaptureAdmitted=true`。`PrintWindow` 回退产出／回读／交付可靠的 450×275 帧、495,000 RGBA 字节；WGC 报告 item 非正尺寸。保留 `observationStatus="no_change_observed"`、`visualChangeObserved=false`。Worker 原生前台／光标及唤醒前台仍为 `null`，原因 `user_session_observation_unavailable`；Worker／父级 `backgroundSafe=false`、Provider `verified=false`。
- IPC 在 `owned_worker.rs:987` 因父级 `cursorPreserved=false` 退出 101。独立端点保留前台 `7147590`、光标 `(1674,1277) → (1656,1295)` 和 input ticks `293909171 → 293909281`。显式唤醒 PNG 标记解码、后续刻意 Z 序拒绝、语义／只读阶段及最终显式 close 断言未执行。此前 recovery 帧对已独立解码，尺寸／RGBA 不变、RGB／alpha 差异零、首个变化像素 null；此前检查不验证显式唤醒 PNG 或新鲜度。未重跑失败 IPC。
- 最终 debug workspace build 通过。两项只读静态检查均为 `issueCount=0`；显式 debug core smoke 11/11，实际版本 0.10.49。Smoke MCP PID `61300` 自然退出 0、I/O 释放并独立确认不存在。最终 build 前可用内存 6.70 GiB、项目 target 进程零；smoke 后没有原生夹具进程。进程不存在不能替代未执行的最终 IPC close 断言。
- 两个记录的临时 PNG 路径均独立确认不存在；矩阵 cleanup 确认删除，单独 bg-live cleanup 报告文件已缺失导致删除确认失败，但不存在已证实。既有 35,253 字节 describe 文件和 Rust caches 保留。没有打包、发布、更新或终止已安装服务。此前自动推送拒绝仍有效，未进行等价推送重试或远端同步。
- 本记录核对后，仅按确切路径删除本轮创建的 `.codex/tmp/validation-0.10.49.log`（143,931 字节），并确认不存在；未使用递归删除。

0.10.48 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 自有会话关闭现在先终止并观测进程／Job，再等待 worker 退出／I/O；进程阶段失败仍执行独立 worker 清理，任一阶段失败继续保留桌面及原诊断。返回的 `workerReady`／`workerProcessAlive` 使用清理后的实际读回。原截止时间、失败优先级、无业务重放和 `verified=false` 保持不变。
- 新受控回归使用等待自有进程退出信号的 task-owned I/O 替身。修复前 0/1：进程已终止、Job 已清空，但第一次关闭仍保留此前 I/O 超时；回归清理重试完成后仍报告原失败。修复后两项 Job 回归及忙桌面回归 3/3；依赖回归第一次关闭成功、退出／I/O 已观察到，不需要清理重试。替身不是真实 pipe，未进行原生采集或真实应用验收，不能据此归因 0.10.47 的 IPC 超时。
- 完整串行 workspace tests 退出 0：core 344/344、MCP 34/34、agent 8/8、dev 4/4、smoke 20/20；owned-worker IPC 完成原有严格断言及新增清理后 ready／alive 断言。workspace／all-targets Clippy（`-j 1 -- -D warnings`）、最终 debug workspace build、两项静态检查（`issueCount=0`）及显式 debug core smoke 11/11 通过。Smoke 实际版本为 0.10.48，PID `61280` 自然退出 0、I/O 释放并独立确认不存在；最终 build 前项目 target 进程零、可用内存 8.31 GiB。
- 受控 Win32 遮挡矩阵验证 owner、包含、双向直接邻居、可见性与非 topmost。遮挡和最小化唤醒均使用 WGC，原 PNG 独立解码为 304×232／282,112 RGBA 字节、PNG 9,046 字节、中心 RGB `(20,200,20)`，无 PrintWindow 回退。`report_only` 保持最小化，仅交付 1×1 占位 PNG，未产生实时帧。`background_wake` 记录恢复／状态变化、`wakeZOrderAtBottom=false`、`wakeZOrderAboveShell=true` 和 `immediate_shell_predecessor`。矩阵通过 `intended_click_count=3` 独立读回及原像素／会话断言；前台 `34082130`、物理光标 `(2178,1092)` 和采集端点 input tick `291076500` 保持。`frameFreshnessVerified=false`，不扩大为任意应用或保持最小化时的完整交互承诺。
- 刻意输出失败保留 `provider_unavailable`、`captureStage="output_write"`、`capture_output_write_failed` 和原目录创建错误 183；唤醒／状态变化、WGC 帧产生／回读已完成，但输出未交付、`captureReliable=false`，原 PNG 读取错误 3。前台／光标端点保持，WGC 清理记录五次 API 确认，`resourceReleaseVerified=false`。原失败没有因测试退出 0 而被改为成功。
- IPC 保留 `PrintWindow` 兼容路由及 WGC 非正尺寸原因，帧为 450×275／495,000 RGBA 字节；独立预期标题与红／绿标记各 12,599 像素通过，Provider 仍为 `verified=false`。Unicode 值 `Owned value 中文`、空值清除、选择 `-1 → 2`、直接选择 3、滚动 top index `0 → 2` 和只读拒绝的独立读回通过；只读原语零、原值／帧与 ListBox `(2,2)` 保持。最终 close 的进程清理、worker 退出／I/O、ready=false／alive=false 断言通过，调用方前台与物理光标保持。最终记录的严格会话／真实应用验收标志仍为 false，桌面对象销毁仍未验证。
- 两类 IPC 最小化唤醒仍返回已收到的原生错误：`reply_received`、worker 完成、已恢复／状态变化、`route="none"`、未尝试／产生采集和基线重置。普通唤醒读回绝对底部，但 native `wakeForegroundPreserved=null`；刻意拒绝的 bottom／above-shell 均 false、边界 `unconfirmed`。调用方端点保持，worker 前台／光标仍为 null、原因 `user_session_observation_unavailable`、`backgroundSafe=false`、`verified=false`。完整 IPC 测试通过包含对这些明确失败的检查，不代表隔离最小化截图已经成功。
- 五个已记录 PNG 路径均独立确认不存在；四个矩阵文件删除得到确认，单独后台 live PNG 的清理返回“文件不存在”、`removeAcknowledged=false`，不存在读回保持。窗口销毁与不存在、worker join 成功保留实际记录。历史光标／安全失败及 0.10.47 超时未归因，不以本次通过宣称已修复；未打包、发布、更新已安装服务或等价重跑未修改的 Win32 smoke。

0.10.47 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 匹配的有效 worker 采集回包现在保留 `workerCaptureObservationStage="reply_received"`，包括原生错误回包；非采集操作不新增采集阶段。`workerRequestCompleted=true` 只确认收到回包，父级 `verified=false` 不变。IPC 在既有显式／拒绝唤醒调用后、严格断言前记录实际 data/evidence 分支、原错误、原生与父级采集／状态证据及独立会话端点；不增加采集或重放，不输出原 PNG。
- 两项 core 回执回归通过；受控唤醒回执三个案例、原帧比较四个案例通过，均不代表实机验收。workspace／all-targets Clippy（`-j 1 -- -D warnings`）、最终 debug workspace build、两项静态检查（`issueCount=0`）及显式 debug core smoke 11/11 通过。Smoke 报告实际版本 0.10.47，PID `43560` 自然退出 0、I/O 释放并经独立检查不存在。
- 完整串行 workspace tests 退出 101：core 341/343、MCP 34/34、agent 8/8、dev 4/4、smoke 20/20；owned-worker IPC 另有关闭失败。两个 core 失败均为严格光标检查。未放宽断言，未为取得通过而重跑原生用例；同次运行中其他原生用例的通过不修复历史失败。
- 后台消息的越界坐标拒绝保留 `validation_failed`、`message_coordinate_out_of_range`、投递前原语零及前台保持，但 `cursorPreserved=false`、`backgroundSafe=false`。独立光标从预期 `(1132,759)` 变为 `(1093,725)`，前台为 `34082130`；原检查在 `bg_input.rs:1918` 失败，后续该用例步骤未执行。
- 遮挡矩阵验证 owned 遮挡窗口包含、owner、双向直接邻居、可见性和非 topmost；两个物理外框均为 `(140,140)` 处的 320×240。准备期间光标 `(1088,719) → (1081,712)`，输入 ticks `289585453 → 289585500`。原 WGC 帧独立解码为 304×232／282,112 RGBA 字节，PNG 9,046 字节，中心 RGB `(20,200,20)`，尺寸一致，无 PrintWindow 回退和窗口状态变化。但采集端点光标 `(1081,712) → (1078,717)`、ticks `289585500 → 289586312`，前台保持 `34082130`，`backgroundSafe=false`。原会话断言在 `bg_input.rs:2668` 失败；其后的像素断言、点击与最小化验收未执行，记录不证明帧新鲜度。
- IPC 两类早期唤醒回执均保留 `reply_received`、请求／worker 完成、`provider_unavailable`、`route="none"`、已恢复及窗口状态变化、未尝试／产生采集、基线重置和不可用观察。普通唤醒读回绝对底部，但 native `wakeForegroundPreserved=null`；刻意拒绝唤醒的底部／above-shell 均 false，边界为 `unconfirmed`，保留原 placement 错误。两次独立调用方前台 `34082130`、光标 `(1078,717)`、输入 tick `289586312` 保持；worker 前台／光标仍为 null，原因 `user_session_observation_unavailable`，`backgroundSafe=false`、`verified=false`。已唤醒不等于已采集或安全验收通过。
- IPC post-invoke／recovery 帧对独立匹配，均为 450×275／495,000 RGBA 字节，RGB／alpha 变化零，第二帧 `visualChangeObserved=false`。后续合成语义断言到达最终 close；只读拒绝原语零、原值保持、帧无变化，ListBox 状态 `(2,2)` 保持。最终 close 返回 `timeout`：Job 活跃进程零、`processCleanupVerified=true`，但 worker PID `57248` 的终止调用已确认而退出／I/O 未观察到，`desktopHandleClosed=false`、`cleanupPending=true`。最后一次采集回执仍保留 `reply_received`、`change_observed`、`verified=false`；最终 IPC／完整生命周期验收记录未产生。随后独立检查 PID 不存在，不能替换该失败的退出／I/O 验收。
- 实机清理记录窗口销毁确认与不存在读回、worker join 成功及唯一矩阵 PNG 删除；独立检查该 PNG 不存在。最终 build 前项目 target 进程零、可用内存 6.38 GiB。历史光标／安全失败和本次关闭失败未归因；未打包、发布、更新已安装服务或等价重试未修改的 Win32 smoke。

0.10.46 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 现有实机矩阵在严格断言前保留原采集结果／错误、采集／唤醒／清理字段、独立解码的原 PNG 尺寸／字节／中心像素、独立会话端点和输入 ticks；不重新采集，不改变生产路由／验证。owned 遮挡窗口在 Z 序中显示于降低后的目标直接上方，不显式置顶；API 确认与 owner、包含、双向直接邻居、可见性及非 topmost 读回保持分离。窗口销毁、线程 join 和临时文件清理现在保留实际观测结果。
- 三个受控采集记录回归通过，覆盖原生／独立样本分离、唤醒后错误、缺失样本、错误像素／尺寸和解码失败。工作区／全部 targets Clippy（`-j 1 -- -D warnings`）、最终 debug 工作区构建及两项静态检查（`issueCount=0`）通过。显式 debug core smoke 原生报告 11/11、实际版本 0.10.46；包装脚本最初误查 `version` 而非报告的 `serverVersion`，随后直接核对原生报告，未重新运行 smoke。
- 完整串行工作区测试退出 101：core 338/342、MCP 34/34、agent 8/8、dev 4/4、smoke 20/20，owned-worker IPC 另有失败。四项 core 及 IPC 均为严格光标／安全检查失败；未重试原生用例，未放宽断言。
- 矩阵准备验证 owned 遮挡窗口包含、双向直接邻居、可见性与非 topmost 样式；两个物理外框均为 `(140,140)` 处的 320×240。准备前后前台均为 `10617728`、光标 `(1276,719)`、输入 tick `287029093`。遮挡 WGC 截图通过原有断言：独立解码 304×232／282,112 RGBA 字节，PNG 9,046 字节，中心 RGB `(20,200,20)`，尺寸一致，无 PrintWindow 回退，窗口状态未变化，前台／光标端点保持；输入 ticks `287029093 → 287029265`。最小化前两个点击通过独立点击数 1/2 和预期蓝色标记检查，Provider 仍为 `verified=false`。
- 最小化 `report_only` 保留未尝试采集／未产生帧、`minimized_no_frame`、最小化状态未变和会话端点保持。1×1 占位 PNG 与报告的最小化窗口边界不同，不是实时帧。显式 `background_wake` 返回可解码的绿色 304×232 WGC 帧、已恢复／状态变化、`wakeZOrderAtBottom=false`、`wakeZOrderAboveShell=true` 及 `wakeZOrderBoundary="immediate_shell_predecessor"`。前台仍为 `10617728`，但原生与独立光标观测均为 false：`(1276,719) → (1284,716)`，输入 ticks `287029687 → 287029843`，`backgroundSafe=false`。原安全断言在 `bg_input.rs:2880` 失败，后续唤醒边界断言、唤醒后点击及输出失败验收未执行。目标像素不证明最小化帧新鲜度或严格会话验收通过。
- owned-desktop probe 在 `control_tests.rs:289` 失败：调用方光标 `(1279,720) → (1280,719)`，前台保持。保留 Invoke 确认、独立预期标题及红／绿标记各 12,599 像素，Provider 仍为 `verified=false`。WGC 非正尺寸后 PrintWindow 帧为 450×275／495,000 RGBA 字节，从 360×220 重采样；worker 样本为 null，`backgroundSafe=false`。清理记录 Job 活跃进程零、桌面句柄已关闭，桌面对象销毁未知。
- OCR 在 `ocr.rs:1004` 失败，前台保持，但 `cursorPreserved=false`、`backgroundSafe=false`；未保留精确光标端点。识别到 `text="H ELLO"`、一项匹配及语言 `zh-Hans-CN`，WGC 帧 344×152／209,152 RGBA 字节，识别／交付完成。OCR／WGC 清理分别记录 2/5 次确认，资源释放未验证。原生 wait 在 `uia_events_live_tests.rs:687` 失败：清理前光标 `(1280,720) → (1280,719)`，清理后未再变化，ticks `287047953 → 287050500 → 287050500`，前台保持，清理前目标非前台。匹配／无关唤醒各一次、周期复查一次、stop／TTL 取消与 handler 移除完成；未归因变化原因。
- IPC post-invoke 和 recovery 帧对独立匹配，均为 450×275／495,000 RGBA 字节、RGB／alpha 变化零、第二帧 `visualChangeObserved=false`。两对哈希分别为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`、`eb861c4f89fac645335c3a627b449452b0b0172de882abb1c87032737110587e`。两对调用方光标样本均为 false；worker 样本仍为 null，`workerBackgroundSafe=false`、`backgroundSafe=false`、`providerVerified=false`。显式唤醒通过请求完成、恢复／状态变化、独立非 topmost 绝对底部及前台断言，随后在 `owned_worker.rs:826` 因 `cursorPreserved=false` 失败，分支专属采集结果、刻意 Z 序拒绝、后续语义／只读及最终 IPC 验收／清理未执行。
- 矩阵清理记录两个窗口销毁确认及不存在读回、worker join 成功、三个 PNG 删除确认。独立检查确认四个已记录实机 PNG 均不存在，最终构建前项目验证进程零、可用内存 8.70 GiB。Core-smoke PID `41516` 自然退出 0、报告 I/O 释放并独立确认不存在。缺少最终 IPC 记录，不证明完整 Job／桌面生命周期验收。历史失败仍未归因；未打包、发布、更新已安装服务或等价重试未修改的 Win32 smoke。

0.10.45 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 隔离会话 TTL、内存、units 及 find／interact timeout 现在接受整值 JSON 表示，拒绝显式小数、错误类型及越界值，范围与缺省默认值不变。原生失败保留 `inputPath` 及未尝试采集／唤醒证据；MCP Schema 在 Runtime／manager／worker 提交前拒绝，保留 `route="none"`、原语计数零、不可用观察及 null 视觉变化。未新增采集截止时间、硬取消或输入路由。
- 修复前 core 三项与 MCP 两项 focused 回归失败；修复后 core 3/3、MCP 2/2 通过，包括整数／浮点整值边界等价、非法值证据及进程内 stdio 的 summary／standard 拒绝，新 Runtime manager 仍未启动。workspace／all-targets Clippy（`-j 1 -- -D warnings`）、最终 debug workspace build、两项静态检查（`issueCount=0`）及显式 debug core smoke 11/11 通过。
- 完整串行 workspace tests 退出 101：core 335/339、MCP 34/34、agent 8/8、dev 4/4、smoke 20/20；owned-worker IPC 另有失败。四项 core 失败及后续 IPC 失败均为严格光标端点检查；未放宽断言，未为取得通过而重跑原生用例。
- 后台消息校验在投递前拒绝合成越界坐标，payload 保留 `route="win32-bg-message"`、`dispatched=false`、`backgroundSafe=true`、`cursorPreserved=true`；后续独立光标样本 `(2138,859) → (2139,855)`。遮挡／最小化矩阵在遮挡采集的会话断言失败，光标 `(2135,855) → (1921,839)`、input ticks `285140937 → 285141453`，未到采集结果／标记及后续最小化状态验收，该次采集路由／可靠性／结果未保留。owned-desktop probe 保留 Invoke 确认、合成预期标题／标记与 Provider `verified=false`，但调用者光标 `(1703,745) → (1710,719)`。三者前台均保持 `10617728`；原因未归属。
- 原生 wait 保留匹配及无关 wakeup 各一、周期复查一、stop／TTL 取消及 handler 移除。光标在 cleanup 前 `(1222,908) → (1220,908)`、cleanup 后保持该位置；input ticks 为 `285160156 → 285162859 → 285162859`，前台保持 `10617728`，cleanup 前目标不在前台。core owned-desktop probe 记录 WGC 非正尺寸后的 PrintWindow 兼容帧，由 360×220 重采样为 450×275／495,000 RGBA bytes，Worker 会话样本 null、`backgroundSafe=false`、job 活跃进程零及 desktop handle 已关闭；desktop object 销毁仍为 null。
- 原生 IPC 现在以 `ttlMs=30000.0`、`memoryLimitMiB=512.0` 创建会话；后续操作前，expires-minus-created 精确 30,000 ms 与 512 MiB 读回断言通过。post-invoke 与恢复帧对独立匹配：450×275／495,000 RGBA bytes、RGB／alpha 变化零、第二帧 `visualChangeObserved=false`；两类帧对哈希分别为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7` 与 `eb861c4f89fac645335c3a627b449452b0b0172de882abb1c87032737110587e`。这些帧对的调用者前台／光标样本为 true，Worker 样本仍为 null，原因 `user_session_observation_unavailable`，`workerBackgroundSafe=false`、`backgroundSafe=false`、`providerVerified=false`。
- IPC 通过普通后台唤醒的状态、绝对底部／非 topmost 读回与调用者端点断言，随后到达刻意拒绝 Z 序的场景。拒绝保留 Worker 请求完成、唤醒应用／状态变化及 Z 序 API 确认，但独立 bottom／above-shell 检查为 false，`wakeZOrderBoundary="unconfirmed"`；正确保留 `provider_unavailable`、未尝试／产出采集、不可靠采集、基线重置、原语零及调用者前台保持。下一项 `cursorPreserved=false` 断言失败，未到 PNG 不存在检查、后续语义／只读及最终 IPC 验收／cleanup 检查。普通唤醒的分支专属采集结果与完整 IPC 生命周期验收未保留。
- 最终 build 前独立扫描发现项目验收进程零、IPC PID `31436` 不存在，可用内存 7.67 GiB。core-smoke PID `63668` 自然退出 0、记录 I/O 释放并经独立检查不存在。历史失败保持未归属，未等价重试未改的 Win32 smoke。未打包、发布或更新已安装服务。

0.10.44 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- owned-worker 集成现在对两次恢复采集都请求原始 PNG，并用同一比较器处理 post-invoke 与 recovery-stable 帧对。严格断言前保留解码尺寸／字节数、原始 RGBA 变化、RGB 阈值差分、alpha 变化、首个变化像素、原生哈希、基线／状态、路由、窗口状态及调用者／Worker 会话证据。独立比较以原始像素与尺寸为准，匹配哈希或零 RGB 差分不得隐藏 alpha／尺寸变化；采集／Provider 验证语义及既有原生断言保持不变。
- 自定义 `--frame-comparison-fixture` 入口的四个受控用例通过：像素不变、RGB 变化、仅 alpha 变化、字节相同但尺寸变化。保持已知 false 与不可用值，暴露合成 reported／hash 不匹配，并返回 `nativeCapturePerformed=false`。workspace／all-targets Clippy（`-j 1 -- -D warnings`）、最终 debug workspace build、两项静态检查（`issueCount=0`）及显式 debug core smoke 11/11 通过。
- 完整串行 workspace tests 退出 101：core 334/336、MCP 32/32、agent 8/8、dev 4/4、smoke 20/20；owned-worker IPC 另有失败。两项 core 失败及后续 IPC 失败均为严格光标保持检查。未删除或放宽光标断言，未为取得通过而重跑原生用例。
- core owned-desktop probe 观察到 Invoke 确认、预期标题及变更标记像素，保留 Provider `verified=false`。WGC 报非正尺寸后，PrintWindow 兼容帧由 360×220 重采样为 450×275／495,000 RGBA bytes；Worker 前台／光标样本为 null，`backgroundSafe=false`。独立调用者光标端点 `(2141,1100) → (2133,1032)`，前台保持 `10617728`，因此断言失败。cleanup 记录 job 活跃进程零、desktop handle 已关闭及进程清理验证；desktop object 销毁仍为 null。
- 原生 wait 记录匹配与无关原生 wakeup 各一、周期复查一、stop／TTL 取消及 handler 移除，但光标端点由 `(1280,720)` 变为 cleanup 前 `(1124,823)`、cleanup 后 `(1135,833)`。前台保持 `10617728`，input ticks 为 `283457906 → 283460484 → 283460484`，cleanup 前目标不在前台。该证据不归属光标变化原因。
- IPC post-invoke 与 recovery-stable 帧对独立匹配：每帧均为 450×275／495,000 RGBA bytes，RGB／alpha 变化零，变化 bounds／首像素为 null，第二次采集 `visualChangeObserved=false`。post-invoke 哈希均为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`；恢复哈希均为 `eb861c4f89fac645335c3a627b449452b0b0172de882abb1c87032737110587e`。恢复先保留 `baseline_established` 与 null 初始变化，再为 `no_change_observed`。两次恢复的调用者光标样本均 false；Worker 样本为 null，原因 `user_session_observation_unavailable`，`workerBackgroundSafe=false`、`backgroundSafe=false`、`providerVerified=false`。
- IPC 随后到显式 `background_wake`：请求完成、唤醒应用、最小化到恢复的状态变化、非 topmost 绝对底部读回及调用者前台保持的断言通过，Provider 仍为 `verified=false`。之后 `cursorPreserved=false` 与预期 true 冲突，在后续采集结果、语义／只读检查及最终 IPC 验收／cleanup 检查前失败。恢复稳定仅在本次两 PNG 均请求的新运行中通过，不构成复现或修复 0.10.43 恢复失败。
- 最终 build 前独立扫描发现项目验收进程零、IPC test PID `23620` 不存在，可用内存 4.42 GiB。core-smoke PID `30972` 自然退出 0、记录 I/O 释放并经独立检查不存在。失败 IPC 未产生最终生命周期记录，完整 owned job／desktop 验收仍未验证；未对未改的 UIA／WGC 产品路径等价重试失败的 0.10.43 Win32 smoke。历史失败保持未归属；未打包、发布或更新已安装服务。

0.10.43 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- 原生 UIA 新增可选 root／walker／遍历耗时证据，不改变搜索预算与遍历断言。窗口哈希查找仅在哈希匹配后读取可见性，不再请求未使用的窗口元数据。受控回归通过：完整性证据 1/1、解析预算 2/2、哈希／可见性谓词 1/1、MCP 计时格式 1/1；这些结果不是真实应用验收。
- workspace／all-targets Clippy（`-j 1 -- -D warnings`）、最终 debug workspace build 及两项静态检查通过；`workspace-check` 与 `publication-check` 均返回 `issueCount=0`。完整串行 workspace tests 退出 101：core 335/336、MCP 32/32、agent 8/8、dev 4/4、smoke 20/20；owned-worker IPC target 另有失败。未放宽原生断言，未为取得通过而重跑原生用例。
- 剩余 core 原生属性事件用例已收到事件、独立读到预期名称并移除 handler，但严格光标端点断言失败：初始 `(1129,715)`，cleanup 前后均为 `(1129,716)`。前台保持 `10617728`；last-input ticks 为 `281950078 → 281950312 → 281950312`；cleanup 前目标不在前台。原因未归属。
- owned-worker IPC 在显式非激活恢复后的 recovery-stable 断言失败：恢复基线状态及解码后的绿色标记检查（`>32`）通过，随后 `visualChangeObserved=true` 与预期 `false` 冲突。此阶段未保留恢复帧对的原始字节／尺寸／哈希／差分诊断，未到显式最小化唤醒、后续语义／只读检查及最终 IPC 验收／cleanup 记录；此前匹配帧对不得用于解释本次后续失败。
- 此前 IPC stable 帧对的独立比较通过：两帧均为 450×275、495,000 RGBA bytes，哈希均为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`，变化 RGB／alpha 像素为零，`visualChangeObserved=false`。调用者前台／光标样本保持；Worker 样本为 null，原因 `user_session_observation_unavailable`，`workerBackgroundSafe=false`、`backgroundSafe=false`、`providerVerified=false`。此帧对不构成恢复阶段或严格会话验收。
- 哈希查找改动前的一次有界 Win32 诊断为 13/13：初次 UIA root 35 ms、walker 0 ms、遍历 15 ms、总计 50 ms，保留请求预算 50 ms，访问 3 节点；预期名称读回 root 3 ms、walker 0 ms、遍历 6 ms、总计 9 ms。两帧 WGC 均为 432×266、459,648 RGBA bytes，初始／变更标记各 5,329 像素，每帧 33 项共享 data／evidence 字段一致。Invoke 确认仍保留 Provider `verified=false`；独立变更名称／标记检查仅建立合成预期结果。前台／光标端点保持，真实应用与严格会话验收仍为 false；该诊断不证明修复 0.10.42。
- 最终改动后的 Win32 smoke 退出 1，8 个已记录步骤中 7 个通过。首帧为可靠 WGC，尺寸／字节数同前，初始标记 5,329 像素，35 项共享 data／evidence 字段一致，但 `foregroundPreserved=true`、`cursorPreserved=false`、`backgroundSafe=false`，原因 `user_session_changed_during_operation`。初次 UIA 搜索保留 50 ms 请求：root 36 ms、walker 0 ms、遍历 13 ms、总计 50 ms，访问 1 节点，`budgetExpiredBeforeTraversal=false`、超时截断且观察不完整。Invoke、第二帧及变更名称／标记验证未执行；未提高预算或进行等价原生重试。
- 诊断 MCP／fixture PID `58232/43020` 与最终 smoke PID `64288/62400` 记录 I/O 释放；MCP 自然退出 0，fixture 被终止并观测退出 1。诊断两 PNG、最终 smoke 一 PNG 及各自 owned runtime 已移除。独立检查确认四 PID、三 PNG、两 runtime 均不存在；core-smoke PID `37524` 也不存在。独立的失败后进程扫描未发现项目验收二进制，但缺少最终 IPC 记录，不能建立完整 owned job／desktop 生命周期验收。
- 核对后的最终 debug 可执行文件 core smoke 11/11 通过；此前误写的显式可执行文件名在启动及验收步骤之前被拒绝。历史失败保持未归属；计时及只读可见性的哈希查找不建立任意应用支持、持续会话安全或仍保持最小化时的实时交互能力。未打包、发布或更新已安装服务。

0.10.42 在 2026-12-12（Asia/Tokyo）的串行验证及显式 debug 二进制验收记录：

- Workspace/all-targets Clippy（`-D warnings`）和 debug workspace build 均以 `-j 1` 通过；`workspace-check`、`publication-check` 均为 `issueCount=0`。未打包、发布或更新已安装 MCP。
- 修复前 focused core `0/2`、MCP `0/3` 均退出 101：Provider 回调将 `timeoutMs:50.0` 读为 800，null 仍创建 point 目标，stdio 接受 `50.5`，Schema 仍为 number，失败丢弃预算证据。修复后 focused core `2/2`、MCP `3/3` 通过，验证回调预算、默认值／边界、所有路由在目标存储前拒绝、两个 Schema 入口及 summary／standard 范围保留。新增 smoke 证据保留回归在完整运行中通过。捕获实现、物理光标采样及原有严格会话断言保持不变。
- 完整串行 workspace run 退出 101：core `331/335`（4 项原生失败）、MCP `31/31`、agent `8/8`、dev `4/4`、smoke `20/20`。Owned-worker IPC 到达最终记录且未失败，受控 MCP stdio lifecycle 六项通过。未重试原生用例或放宽断言；自有桌面／OCR 本次通过不归因或修复 0.10.41 的失败。
- 后台动作综合用例到达 longPress，在 `bg_input.rs:2239` 失败，保留三次消息尝试／确认、已完成序列、`dispatched=true`、`cursorPreserved=false`、`backgroundSafe=false`、前台保持、`verified=false`、`visualChangeObserved=null`。该 payload 未记录精确光标端点，后续动作阶段未到达。遮挡／最小化矩阵完成目标像素／点击检查及两种最小化零增量策略后，在屏幕坐标拒绝的 `bg_input.rs:1904` 会话比较失败。坐标 `(40000,-40000)` 保留尝试／确认 0、`dispatched=false`、最小化状态未变化及视觉验证未执行；光标 `(1129,716)` 到 `(1130,715)`，前台 `10617728` 保持。后续唤醒／新帧阶段未到达。
- 原生 UIA 属性事件／预期名称读回及处理器移除完成，但 `uia_events_live_tests.rs:859` 最终光标比较失败：`(1130,715)` 到 `(1130,716)`，last-input ticks `280324328` 到 `280324546`。Native wait 记录匹配唤醒 1、周期重查 1、无关唤醒 1、stop／TTL 取消及处理器移除，随后在 `uia_events_live_tests.rs:687` 失败：`(1130,716)` 到 `(1130,715)`，ticks `280324546` 到 `280327312`。前台保持，两项变化端点在夹具清理前已存在。这些记录不证明原因、严格会话验收或原生硬取消。
- IPC 稳定 PNG 均为 `450×275`／495,000 RGBA bytes，哈希均为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`；尺寸／RGBA 一致，RGB 阈值 1／alpha 差异为 0，变化 bounds／首像素为 null，原生未变化标记一致。两次父级捕获端点保持，但 Worker 样本未知，`workerBackgroundSafe=false`、`backgroundSafe=false`、Provider 未验证。最终父级光标端点均为 `(1129,715)`、前台 `10617728`；标题／红绿 marker 结果及 Worker 退出／I/O 释放已独立观察。只读拒绝保留零投递、值／ListBox `[2,2]`、哈希 `ed4ed0a35bed88419aa22678853c3d923641d8ca616c5d76c35bb1dd2dc15462`／RGBA 一致、RGB 差异 0、null bounds。Scroll 在两次确认后独立验证 ListBox `0→2`，但单独保留 `cursorPreserved=false`，最终端点保持不得覆盖它。
- 隔离唤醒保留恢复、独立确认绝对底部及 `windowStateChanged=true`，但 `wakeForegroundPreserved=null` 阻止捕获，`captureAttempted=false`、`captureProduced=false`、`provider_unavailable`。刻意非底部放置保留失败读回及状态变化；后续独立捕获建立新基线并验证 marker。`systemInputDispatched=false`、`desktopSwitchAttempted=false`、严格会话／真实应用验收 false 和未验证的新鲜度必须保持。
- Core smoke `11/11` 使用显式 debug Server、实际版本 0.10.42 通过，保留 `limit:5.0` 预算／count 5 及未完成枚举证据。Win32 smoke 退出 1，记录步骤 `7/8` 通过，不是功能 `13/13` 通过。首张限定目标 WGC 帧为 `432×266`／459,648 RGBA bytes，预算 67,108,864 bytes；独立解码尺寸、5,329 个初始 marker 像素及全部 33 项共享 data／evidence 字段一致。该捕获前台／光标端点保持、`backgroundSafe=true`、窗口状态未变化；清理五次尝试／确认、`resourceReleaseVerified=false`，PrintWindow fallback 为 false。
- 首次 Win32 UIA 查找保留实际 `timeoutMs=50`、`timeoutScope="uia_search"`、`requestedIndex=0`、访问节点 0、`searchComplete=false`、`truncated=true`、`observationStatus="incomplete"` 及 `target_not_found`。请求的 `50.0` 预算耗尽，未被替换为 800。查找端点保持，但未读到预期按钮结果，Invoke 未尝试，后帧／名称变化／marker 转换未验证。未增大预算或重试 smoke 来覆盖此样本。非零索引真实窗口选择、端到端截止时间和真实应用兼容性仍未验证。
- Core MCP PID 64760 和 Win32 MCP PID 33208 自然退出 0，夹具 PID 63148 终止确认、退出 1；退出／I/O 释放已观察。三 PID、单张 PNG 及自有临时 runtime 独立确认不存在。完整 tests 前可用内存 8.01 GiB、debug build 前 6.95 GiB、Win32 smoke 前 9.51 GiB、最终检查 8.13 GiB；build／smoke／最终检查的本项目验证进程为 0。已安装 MCP 服务未更新或终止。

0.10.41 在 2026-12-12（Asia/Tokyo）的历史验收记录保留如下；四项 core 原生失败、IPC 最终光标失败及 smoke 不安全捕获仍未归因：

- Workspace/all-targets Clippy（`-D warnings`）和 debug workspace build 均以 `-j 1` 通过；`workspace-check`、`publication-check` 均为 `issueCount=0`。锁文件仅变更五个工作区包版本。未打包或发布。
- 修复前两项 core 回归及一项 MCP 拒绝回归退出 101：`query.index:1.0` 选择 0，null 进入查找并返回 `target_not_found` 而非 `validation_failed`。修复后 focused core `2/2`、MCP `2/2` 通过；完整运行中的新增 smoke 保留回归也通过。覆盖整数／整值浮点选择、宿主大小边界及拒绝证据，未修改生产捕获、物理光标采样或原有严格会话断言。
- 完整串行 workspace run 退出 101：core `329/333`（4 项原生失败）、MCP `28/28`、agent `8/8`、dev `4/4`、smoke `19/19`。Owned-worker IPC 最终光标断言也失败；受控 MCP stdio lifecycle 六项通过。未重试原生用例或放宽断言以取得通过。
- 后台动作综合用例在 `bg_input.rs:2233` 的首次 click 断言失败：三次消息尝试／确认和已完成序列保留 `dispatched=true`、`cursorPreserved=false`、`backgroundSafe=false`、前台保持、`verified=false`、`visualChangeObserved=null`。该 payload 未记录精确光标端点，后续动作阶段未到达。遮挡／最小化矩阵在 `bg_input.rs:2602`、目标像素解码前失败：光标 `(1129,715)` 到 `(1129,716)`，前台 `10617728` 保持，last-input ticks `278915796` 到 `278916671`；未到最小化阶段。
- 自有桌面原生探针独立验证预期标题及红／绿 marker 各 12,599 像素，清理记录关闭、Job 活跃进程 0、native／cleanup failure 均为 null。最终 `control_tests.rs:289` 严格光标断言失败：`(1130,715)` 到 `(1130,716)`，前台保持。原生 UIA 属性事件／名称读回和 native-wait 本次通过；这些样本不归因或修复历史失败。
- OCR 观察到 `text="H ELLO"`、命中 1、语言 `zh-Hans-CN`，WGC 帧为 `344×152`／209,152 RGBA bytes，识别／结果完成。`ocr.rs:1004` 断言保留 `cursorPreserved=false`、`backgroundSafe=false` 和前台保持，未记录精确光标端点。OCR 清理为两次尝试／确认、WGC 为五次，`resourceReleaseVerified=false`。后续 bounds 断言未到达，观察到识别不等于严格 OCR 验收通过。
- IPC 稳定帧原始 PNG 均解码为 `450×275`／495,000 RGBA bytes，哈希均为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`。RGBA 一致，RGB 阈值 1／alpha 差异为 0，变化 bounds／首像素为 null，原生未变化标记一致。父级光标保持为前帧 false、后帧 true，Worker 安全未知且 `backgroundSafe=false`。最终 `owned_worker.rs:1334` 光标断言失败：`(1129,715)` 到 `(1129,716)`，前台 `10617728` 保持；标题／红绿 marker 各 12,599 像素及 Worker 退出／I/O 释放已独立观察。
- IPC 只读拒绝保留零投递、值／ListBox `[2,2]` 保持、RGBA／哈希 `ed4ed0a35bed88419aa22678853c3d923641d8ca616c5d76c35bb1dd2dc15462` 一致、RGB 差异 0、null bounds 及父级端点保持，未提升未知 Worker 安全。Scroll 保留两次尝试／确认，独立验证预期 ListBox `0→2` 方向，Provider `verified=false`。隔离唤醒恢复目标并独立确认绝对底部，但 `wakeForegroundPreserved=null` 阻止捕获，attempt／production 为 false，`windowStateChanged=true`。刻意非底部放置保留失败读回／状态变化；后续独立捕获建立新基线。`systemInputDispatched=false`、`desktopSwitchAttempted=false` 和严格会话／真实应用／新鲜度验收 false 必须保持。
- Core smoke `11/11` 使用显式 debug `--server-bin`、实际版本 0.10.41 通过，保留 `limit:5.0` 预算／count 5 和未完成枚举／非法 limit 证据。Win32 smoke `13/13` 的功能检查使用实际版本 0.10.41 通过：两张限定目标 WGC 帧均为 `432×266`／459,648 RGBA bytes，预算 67,108,864 bytes；marker 尺寸及每帧全部 35 项共享 data／evidence 字段独立一致。两次 UIA 查找均保留 data／evidence `requestedIndex=0`、访问节点 3、完成／found 状态。非零索引的真实窗口选择未单独实测。
- UIA Invoke 保留一次尝试／确认、`dispatched=true`、生产 `verified=false`、`visualChangeObserved=null`；新 `Name="Smoke Invoked"` 及 5,329 个蓝转绿像素独立验证合成预期结果。两次 smoke 捕获均保留 `cursorPreserved=false`、`backgroundSafe=false`、`sessionObservationReason="user_session_changed_during_operation"`，前台保持且窗口状态未变化。查找／Invoke 的端点保持不得覆盖捕获不安全样本。PrintWindow fallback 为 false，每帧清理为五次尝试／确认、`resourceReleaseVerified=false`。功能 smoke 通过不等于严格无打扰验收通过。
- Core 和 Win32 MCP PID 14060、60128 自然退出 0，夹具 PID 55192 终止后观察到退出 1；退出／I/O 释放均已观察。三 PID、两 PNG 及自有临时 runtime 独立确认不存在。完整 tests 后／debug build 前可用内存 8.41 GiB、Win32 smoke 前 9.2 GiB、最终检查 9.4 GiB，本项目验证进程为 0。已安装 MCP 服务未更新或终止。

0.10.40 在 2026-12-12（Asia/Tokyo）的历史验收记录保留如下；三项原生光标失败不得由后续通过样本覆盖：

- Workspace/all-targets Clippy（`-D warnings`）和 debug workspace build 均以 `-j 1` 通过；`workspace-check`、`publication-check` 均为 `issueCount=0`。Cargo 同步五个工作区包的锁文件版本。未打包或发布。
- 新增只读光标／宿主 DPI 对照。此前 focused run `1/1` 通过：16 组三点样本、32 个归一化端点、两个不同归一化点 `(1130,715)`／`(1129,716)`，相邻端点序列变化 1 次。三点内光标变化 0 次、前台保持 16 组、last-input ticks 变化 0 次；这些 ticks 比较只覆盖每组三点，不证明整个序列无输入。16 组原始宿主坐标均与归一化坐标不同，原始示例 `(904,572)` 不得作为物理像素。上下文读回及恢复通过；未投递输入、操作窗口、截图或调用 UIA。原有严格会话断言和生产采样保持不变，诊断通过不宣告原因或修复。
- 完整串行 workspace run 退出 101：core `328/331`（3 项原生失败）、MCP `26/26`、agent `8/8`、dev `4/4`、smoke `18/18`。Owned-worker IPC 本次到达最终验收记录，受控 MCP stdio lifecycle 六项通过。未重试原生用例或放宽原断言以取得通过。
- 后台消息用例到达后续截图，在 `bg_input.rs:2336` 的会话断言失败：采样前光标 `(1130,716)`、后 `(1130,715)`，last-input ticks `277366609` 到 `277367234`。遮挡／最小化矩阵在 `bg_input.rs:2602`、目标像素解码前失败：前 `(1130,715)`、后 `(1130,716)`，ticks `277367234` 到 `277367531`。两项前台 `10617728` 保持；矩阵未到达最小化阶段。不得将消息／API 确认或截图返回当作预期结果、严格会话或最小化新帧验收。
- 自有桌面原生探针以 `PrintWindow` 和 UIA Invoke 确认独立验证预期标题及红／绿 marker 各 12,599 像素，Provider `verified=false`，清理记录关闭及 Job 活跃进程 0。最终 `control_tests.rs:289` 光标断言失败：前 `(1130,716)`、后 `(1129,715)`，前台保持。本次原生 UIA 属性事件／名称读回和 native-wait 用例通过；这些通过样本不归因或修复此前失败，也不证明原生硬取消。
- IPC 稳定帧原始 PNG 均为 `450×275`／495,000 RGBA bytes，哈希均为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`；原始字节一致、RGB 阈值 1 和 alpha 差异均为 0，变化 bounds／首像素为 null，原生未变化帧标记一致。两次 `PrintWindow` 捕获的父级前台／光标比较均为 true，但 Worker 样本未知、`workerBackgroundSafe=false`、`backgroundSafe=false`、Provider `verified=false`。这不验证帧新鲜度或历史哈希变化的原因。
- Owned-worker IPC 最终父级端点均为 `(1130,715)`、前台均为 `10617728`；预期标题及红／绿 marker 独立验证，Worker 退出／I/O 释放已观察。只读拒绝保留零投递、值／ListBox `[2,2]` 保持、RGBA 一致，前后哈希均为 `ed4ed0a35bed88419aa22678853c3d923641d8ca616c5d76c35bb1dd2dc15462`，RGB 差异 0、null bounds。语义滚动保留两次尝试／确认、ListBox `0→2` 的独立预期方向验证，生产 `verified=false`。未知 Worker 安全状态仍阻止 `backgroundSafe=true`。必须保留 `systemInputDispatched=false`、`desktopSwitchAttempted=false` 和严格会话／真实应用验收 false。
- 隔离唤醒本次恢复目标并独立确认绝对底部，但 `wakeForegroundPreserved=null` 仍阻止捕获：`captureAttempted=false`、`captureProduced=false`、`windowStateChanged=true`。刻意非底部放置保留降序确认、底部读回失败及状态变化。后续独立捕获建立新基线并验证 marker，不证明目标仍最小化时的新鲜帧。
- Core smoke `11/11` 使用显式 debug `--server-bin`、实际版本 0.10.40 通过，保留 `limit:5.0` 的预算／count 5、截断／未完成枚举和非法 limit 的未枚举／采集／投递／验证证据。
- Win32 smoke `13/13` 的功能检查使用实际版本 0.10.40 通过。两张限定目标 WGC 帧均为 `432×266`、各 459,648 RGBA bytes／67,108,864-byte 预算；独立解码 marker 尺寸与帧元数据一致，前后各 33 项共享 data／evidence 字段独立一致。UIA Invoke 为一次尝试／确认、`dispatched=true`、生产 `verified=false`、`visualChangeObserved=null`；新名称 `Smoke Invoked` 及 5,329 个蓝转绿像素独立验证合成预期结果。本次前后捕获／Invoke 的前台、光标及安全比较为 true，窗口状态未变化；端点样本通过不证明连续保持、真实应用兼容或修复 0.10.39 后帧 unsafe。PrintWindow fallback 为 false，每帧清理为五次尝试／确认、`resourceReleaseVerified=false`。
- Core MCP 自然退出 0；Win32 MCP 终止尝试已确认、退出 0，夹具终止已确认、退出 1，均观察到退出／I/O 释放。PID 52684、18004、2824、两张 PNG 及自有 runtime 均独立确认不存在。完整 tests 后、debug build 前可用内存 12.41 GiB，Win32 smoke 前 10.05 GiB，本项目验证进程均为 0。已安装 MCP 服务未更新或终止。

0.10.39 在 2026-12-12（Asia/Tokyo）的历史验收记录保留如下；五项 core 光标失败、IPC 最终光标失败及后帧 unsafe 仍未归因，不得由本次通过样本覆盖：

- Workspace/all-targets Clippy（`-D warnings`）和 debug workspace build 均以 `-j 1` 通过。`workspace-check`、`publication-check` 均通过（`issueCount=0`）；Cargo 同步五个工作区包的锁文件版本。未打包或发布。
- 修复前三项 core、两项 MCP 回归均退出 101：`limit:1.0` 变成 50，显式非法 limit 进入枚举，原生路由／完成证据被丢弃，Schema 拒绝缺少未枚举证据。修复后五项回归通过，覆盖整数／整值浮点边界、缺省默认值、Provider 回调前拒绝、data／evidence 透传和 summary 保留。生产捕获代码及原生会话原断言未修改。
- 完整串行 workspace run 退出 101：core `325/330`（5 项原生失败）、MCP `26/26`、agent `8/8`、dev `4/4`、smoke `18/18`。独立 owned-worker IPC target 也失败，受控 MCP stdio lifecycle 通过。未重试原生用例或放宽原断言以取得通过。
- 越界点击 case 在 `bg_input.rs:1904` 失败，投递尝试／确认均为 0，保留 `dispatched=false`、`verified=false`、`visualChangeObserved=null`、Provider `cursorPreserved=false` 和 `backgroundSafe=false`。物理光标从 `(1130,715)` 到 `(1130,716)`，前台 `10617728` 保持。遮挡／最小化矩阵在 `bg_input.rs:2602`、目标像素解码前失败：光标 `(1130,716)` 到 `(1130,715)`，last-input ticks `275316671` 到 `275317453`。本轮未验证该 case 的目标像素，未到达最小化阶段；本轮及此前 0.10.36／0.10.38 光标失败仍未归因。
- 自有桌面原生探针使用 `PrintWindow` 和已确认 UIA Invoke（Provider `verified=false`），独立验证预期标题及红／绿 marker 各 12,599 像素。清理记录关闭状态及 Job 活跃进程 0，但原光标断言在 `control_tests.rs:289` 失败：`(1129,716)` 到 `(1129,715)`，前台保持。原生 UIA 属性事件／名称读回和 native-wait 检查均到达处理器移除；wait 记录匹配唤醒 1、周期重查 1、无关唤醒 1，以及显式 stop／TTL 取消。最终光标断言分别在 `uia_events_live_tests.rs:859` 和 `:687` 失败，端点为 `(1130,716)` 到 `(1130,715)`、`(1130,715)` 到 `(1129,716)`，前台保持。这些中间结果不证明严格会话验收或原生硬取消。
- 稳定帧一致性及原未变化帧断言通过。两张原始 PNG 均解码为 `450×275`／495,000 RGBA bytes，哈希均为 `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`；尺寸／原始字节一致，RGB 阈值 1 和 alpha 差异为 0，变化 bounds／首像素为 null。两次捕获均使用 `PrintWindow`；父级光标保持分别为前帧 false、后帧 true，原生 Worker 样本仍未知，`workerBackgroundSafe=false`、`backgroundSafe=false`、Provider `verified=false`。最终 IPC 证据保留 `stableFrameComparison`，未覆盖不安全样本。
- Owned-worker IPC 到达标题／marker、语义、只读拒绝、最小化恢复／唤醒及清理记录后，在 `owned_worker.rs:1334` 失败：整段光标 `(1129,715)` 到 `(1130,715)`，前台 `10617728` 保持。预期标题及红／绿 marker 独立验证，Worker 退出／I/O 释放已观察。只读拒绝保留零投递、值／ListBox `[2,2]` 保持、RGBA／哈希一致、RGB 差异 0、null bounds，父级 `cursorPreserved=true`。滚动单独保留 `cursorPreserved=false`；未知 Worker 安全状态未被覆盖。必须保留 `systemInputDispatched=false` 和 `desktopSwitchAttempted=false`。
- 隔离唤醒恢复目标并独立确认绝对底部，但 `wakeForegroundPreserved=null` 阻止捕获，attempt／production 为 false，保留 `windowStateChanged=true`。刻意非底部放置保留降序确认、读回失败及状态变化。后续独立 capture 建立新基线并独立验证 marker；这不验证目标仍最小化时的新鲜帧。
- Core smoke `11/11` 使用显式 debug `--server-bin` 通过，实际版本 0.10.39。真实 `limit:5.0` 请求保留预算／count 5、`route="win32-window-list"`、`truncated=true`、`observationCompleted=false`、`enumerationScope="visible_titled_top_level"`，四项原生字段在 data／evidence 一致。字符串 limit 拒绝保留 `inputPath="$.limit"`、`route="none"` 及未枚举／采集／投递／验证证据。枚举保留 `dispatched=false`、`verified=false`、`visualChangeObserved=null`；这验证选定预算，不证明完整发现或应用结果。
- Win32 smoke `13/13` 的功能检查通过，实际版本 0.10.39。两张限定目标 WGC 帧均为 `432×266`，各 459,648 RGBA bytes、67,108,864-byte 预算，独立解码 marker 尺寸一致；前帧全部 33 项、后帧全部 35 项共享 data／evidence 字段一致。PrintWindow fallback 为 false；每帧清理尝试／确认均为五次，`resourceReleaseVerified=false`。UIA Invoke 为一次尝试／确认、`dispatched=true`、Provider `verified=false`、`visualChangeObserved=null`；新读回 `Name="Smoke Invoked"` 和 5,329 个蓝转绿像素只独立验证合成预期结果。前帧／Invoke 的前台、光标及安全比较为 true，但后帧保留 `cursorPreserved=false`、`backgroundSafe=false`、`sessionObservationReason="user_session_changed_during_operation"`，前台保持且无最小化状态变化。功能 smoke 通过不得报告为无打扰验收通过。
- Core 与 Win32 MCP 均自然退出 0，显式终止夹具退出 1；退出／I/O 释放已观察，记录 PID 62908、19320、52588 均独立确认不存在。两张 PNG 和自有 runtime 均独立确认不存在。完整 tests 后、debug build 前可用内存约 10.75 GiB，本项目验证进程数为 0。已安装 MCP 服务未更新或终止。

此前 0.10.37 的稳定帧哈希变化（`da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7`／`5ef68c4d04f2492019b1e09f403670f4b6d7354616ee31581e11647e3cf7102a`）本轮未复现，仍未归因。本轮原始像素一致不证明其原因或修复。

此前 0.10.36 的拖拽／遮挡捕获光标失败仍未归因。本轮会话端点变化和独立的 0.10.37 稳定帧哈希变化不证明旧失败的原因或修复。

此前 0.10.33 只读拒绝后偶发的帧变化报告仍未复现、未归因。本轮像素一致不证明其原因或修复；独立的 0.10.37 稳定帧不一致不得视为复现了只读拒绝 case。

稳定帧验收只独立验证这些已捕获尺寸／字节一致及原生变化标记的一致性，不验证应用处理或帧新鲜度。诊断 `stableFrameComparison` 不得设置生产 `verified=true`。不得将上述结果报告为全套通过、光标／会话／帧失败已修复、原生硬取消或严格会话／真实应用验收。必须保留 `strictSessionAcceptancePerformed=false`、`realApplicationAcceptancePerformed=false` 和 `frameFreshnessVerified=false`。

独立物理光标验收必须在临时 Per-Monitor V2 线程上下文中使用 `GetPhysicalCursorPos` 读取前后端点，并恢复宿主上下文；未规范上下文的 `GetCursorPos` 样本不得标记为物理像素。owned-worker IPC 记录 `cursorCoordinateUnits="physical_pixels"`、`cursorSampleDpiAwareness="per_monitor_v2"`、`cursorSamplingApi="GetPhysicalCursorPos"`，并拒绝不可用的初始前台样本。API 名称、相同的 last-input ticks 或单次被动采样不得证明坐标规范、连续保持或变化归因。生产 `SessionSnapshot` 已拥有 Per-Monitor V2 物理光标采样作用域，保持不变。

仅测试使用的 `passive-cursor-dpi-probe` 通过既有生产 DPI 作用域记录 16 组有界的归一化前样本／未感知 DPI 宿主／归一化后样本。保留两种光标 API 坐标、前台样本、last-input ticks、上下文读回及宿主恢复，并记录精确的归一化端点／序列变化。原始宿主坐标使用 `hostRawCoordinateUnits="unverified_context_dependent_api_coordinates"`，不得作为物理像素。测试要求光标读取和 DPI 进入／读回／恢复成功，不要求光标或前台端点静止。采样不投递输入、不操作窗口、不截图、不调用 UIA；不得将变化归因于 Provider 或用户、排除其他进程活动、宣告旧失败已修复，或设置严格会话／应用／新鲜度验收为 true。原有严格会话断言及生产光标采样保持不变。

后台唤醒回归必须保留绝对底部未命中与未知采样，只有明确的绝对底部采样或实际 Shell 的精确相邻拓扑才可通过。小型非激活原生窗口检查恢复，并独立读取最末／下一／上一窗口句柄；不得以 `Progman` 类名匹配替代 Shell 身份。两条位置路径均未确认、降序失败或前台未知／变化时，仍必须阻止截图。普通 MCP 证据和自有 Worker 回执必须保留两项位置采样与选定边界，包括较晚失败。这些检查不证明连续 Z 序稳定、最小化新帧或真实应用验收。

DOM-PNG 回归使用有界回环夹具和小文件，区分目标校验、请求写入前／后的传输失败、缺失数据、无效 Base64、无效／截断 PNG、目录失败和文件写入失败。有效首帧／文件往返及 Runtime 证据复制必须独立于 CDP 确认检查。PNG 解码回归要求首帧已可读取时仍必须具有完整流；共享模板解码保持相同要求。失败必须保留原始错误、已知解码帧元数据、未知原生窗口状态及会话样本，不重放。这些夹具不证明真实浏览器兼容性、最小化新帧或严格会话安全。

内联 PNG 回归使用小型有效文件与小预算，验证精确边界的 Base64 往返、禁用请求不打开文件、缺失文件、部分读取失败及单哨兵溢出。本地读取错误必须保留 DOM／Win32 捕获、唤醒、回退及会话证据；即使捕获输出已完成，MCP 结果仍必须失败。standard 格式在超过输出估算时仍保留完整数据；摘要格式保留准备诊断。这些检查不证明客户端交付、真实应用捕获兼容性或连续会话安全。

按低并发串行方式执行以下验收命令：

```console
cargo clippy --manifest-path native/rust/Cargo.toml --workspace --all-targets -j 1 -- -D warnings
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 1
cargo test --manifest-path native/rust/Cargo.toml --workspace --no-fail-fast -j 1 -- --test-threads=1
native\rust\target\debug\windows-control-dev.exe workspace-check
native\rust\target\debug\windows-control-dev.exe publication-check
native\rust\target\debug\windows-control-dev.exe smoke-run core
native\rust\target\debug\windows-control-dev.exe smoke-run install-rollback
```

原生 `PrintWindow` 回退测试要求版本匹配的 `windows-control-mcp-native.exe`；debug 工作区构建必须先于这些测试。Worker 缺失或版本不匹配必须保持显式失败，不恢复进程内同步捕获。

Smoke 的 `--server-bin` 必须只使用所给文件。路径缺失、不可读或不是文件时，在 MCP／夹具启动前返回原始检查错误，不自动发现其他二进制或回退 Cargo。未提供该参数时保留自动发现，Cargo 回退使用 `-j 1`。`core` 与 `win32-fixture` 在初始化的 `detail.serverVersion` 记录实际 `serverInfo.version`，不得代填客户端／工作区版本。Win32 夹具必须在服务初始化成功后创建，并新增 `initialize` 步骤；`stepCount` 保持实际步骤数。这些协议／文件检查不证明真实应用捕获、输入或会话安全。

每个 smoke MCP 客户端仅持有一个短生命周期 I/O 线程和一槽命令队列。请求写入与响应等待默认使用 120000 ms 截止时间；响应行预算为 16 MiB，包含存在的分隔符，最多额外读取一个哨兵字节到行缓冲。超时、EOF、读取、JSON 或 ID 失败必须停止 transport，拒绝后续请求且不重放。错误保留 method／ID、`requestQueued`、`requestWrittenAtFailure`、清理后的 `requestWritten`、`responseReceived`、`requestOutcomeUnknown` 与清理证据。请求完整写入不证明应用已处理或预期结果生效。

正常 MCP 清理断开队列，给予 250 ms 自然退出宽限；异常清理不等待宽限。保留子进程的终止／退出观测与 I/O 线程释放共用五秒观测预算，并报告保留的 `processId`；分别保留终止确认、退出查询／终止失败及线程 panic。`core` 与 `win32-fixture` 包含显式 `mcp.shutdown` 步骤，清理未观测完成时必须失败；成功路径步骤数为 16 和 13。这些证据仅覆盖保留句柄的子进程，不证明 Cargo 后代已退出。无 GUI 的受控 stdio 回归覆盖连续两次匹配回包、静默／部分行超时、EOF、错误 JSON 和错误 ID；不验证应用效果或前台／光标保持。

`win32-fixture` 在服务初始化后创建自有非激活目标及其 owned 遮挡窗口，独立检查 owner 关系、矩形包含、直接 Z 序邻居及目标进程／句柄身份。前后截图必须采用可靠、限定目标的 WGC 或显式 PrintWindow 路由，交付可解码且尺寸一致的内联 PNG，并出现夹具预期的标记颜色转换。UIA 调用确认、夹具按钮处理回执、重新读取预期 Button Name 与预期像素转换分为独立步骤；仅后续观测验证合成夹具的预期结果。报告保留路由、派发、最小化状态、前台／光标和降级元数据，不重复 PNG 数据。必须明确保留 `verificationScope="synthetic-win32-button-name-and-marker"`、`realApplicationAcceptancePerformed=false` 与 `strictSessionAcceptancePerformed=false`；夹具报告通过不证明严格会话保持或任意应用兼容性。

夹具仅持有一个 stdout 读取线程、四槽信号队列，信号行上限 4096 字节、等待期限五秒；清理先断开队列，再复用有界进程／线程清理。初始化后的失败保留已完成步骤与失败的 `win32.failure`，`ok=false` 报告返回退出码 1。清理先在夹具存活时尝试停止 MCP，再独立停止夹具；MCP 清理失败不得阻止夹具清理。Runtime 清理要求目录准备成功且进程清理已观测完成，只预检普通的自有 `screenshots/shot_*.png` 产物，不递归删除目录树；未知条目必须保留并使清理失败。进程清理未完成时，空 Runtime 目录也必须缓存保留结果，`Drop` 不得随后删除。准备失败返回 `runtimePrepared=false`、`cleanupAttempted=false`、`runtimeRemoved=false` 与 `cleanupReason="runtime_not_prepared"`，不得删除既有目录或报告其已移除。

实机 Win32 夹具断言目标像素、消息驱动的状态变化、跨子控件拖拽接收坐标、指针/滚轮越界在派发前拒绝、Ctrl+Alt 消息 context、最小化无操作行为、最小化策略、唤醒失败元数据，以及前台／光标端点的精确保持。受控回归覆盖有符号坐标边界、拖拽插值、首次／后续拒绝、身份变化不调用实际投递器、清理受阻、逆序释放、清理错误、栈展开和独立的派发／清理计数；这些检查不证明真实应用接受操作。会话保持断言要求不存在并发输入的桌面时间段。断言失败必须保留为失败；空闲对照采样中观测到输入不证明移动由 Provider 引起。局部检查不得报告为全量测试通过。

现有遮挡／最小化矩阵必须以非激活方式在底层显示目标，将 owned 遮挡窗口显示于目标直接上方，不显式置于 Z 序顶部。准备阶段必须保留 API 确认，并独立检查 owner、物理矩形包含、双向直接邻居、可见性和非 topmost 样式。这些快照不证明持续位置或会话保持。

原有采集／会话断言前，`[live-capture-evidence]` 必须保留 `resultKind`、原 Provider 错误、白名单采集／唤醒／清理元数据，以及同次采集的 `originalPng` 解码结果，不重新采集、不输出原始 PNG／RGBA。尺寸、字节数、中心 RGB 与绿色中心观测必须独立于 Provider 成功状态。`fixtureSessionObservation` 单独保留物理光标／前台端点和最后输入 ticks；false／不可用样本不得覆盖 Provider 样本或被其覆盖。解码失败与严格断言失败必须仍为失败。`[live-window-cleanup]` 和 `[live-fixture-cleanup]` 保留销毁确认／读回、worker join，以及精确临时文件的删除／不存在观测。这些诊断不得提升 Provider 验证、严格会话／真实应用验收或帧新鲜度结论。

自有的隐藏 Win32 DPI 夹具覆盖 PMv2／不感知 DPI 的宿主与目标、物理外框／客户区几何、Maa 最后一行客户区边界、子窗口命中、指针／拖拽／滚轮消息投递及宿主上下文恢复。接收端独立将原生消息点投影回物理屏幕像素。受控失败测试在模拟恢复失败后保留完整派发及原始／清理错误；完成元数据不得覆盖类型化派发进度。这些夹具不得作为真实应用兼容性或严格前台／光标保持验收的通过证据。

自有非激活 `PrintWindow` 夹具组合受控 WGC 失败与实际目标绘制。内存夹具覆盖 PMv2／不感知 DPI 的宿主和目标、独立查询的原生尺寸、物理客户区标记投影、完整外框、边缘像素、源尺寸／重采样元数据及宿主上下文恢复。PNG 夹具在不感知 DPI 的宿主下分别验证两种目标 DPI、输出尺寸及投影后的标记像素。纯重采样检查覆盖通道顺序、不透明 alpha、恒等／放大／缩小和最后一个输出像素。`fixtureSessionObservation` 保留端点样本与比较，并标记 `strictSessionAcceptancePerformed=false`，不得替代严格会话实测。受控测试拒绝空／超限外框，保留采集／恢复错误及 Provider 不安全状态。这些检查不证明真实应用兼容性、最小化唤醒后的新帧或隔离执行。

PNG 结果回归以受控样本模拟已应用唤醒后的最终恢复、再次最小化和样本不可用，分别覆盖成功及较晚失败。历史唤醒字段必须保留，最终 `windowStateChanged` 根据端点样本返回 true、false 或 `null`。实际未知窗口的 Provider 调用返回未知最小化状态，不伪造未变化。宿主端点保持不得覆盖原生不安全状态或未知的唤醒前台。MCP 截图证据保留最小化样本、策略及 Z 序读回，不重复 PNG 像素。这些结果测试不证明真实应用的再次最小化行为、唤醒新帧或连续会话安全。

原生 UIA 夹具通过完整 `IRawElementProviderSimple` 与 `WM_GETOBJECT` 提供自有非激活窗口，发送真实属性变更与结构失效信号，分别检查消费者事件、独立的预期 Name 读取、MCP 事件序号／分页、重复注册所有权、显式移除和 TTL。原生等待检查信号后的独立预期状态读取、不发事件的变更通过定期复查匹配、无关信号必须超时、保留分页事件，以及 stop／TTL 取消。host provider 仅用于 `HostRawElementProvider`，不得直接作为发事件的完整 provider。受控回归覆盖空发送者／属性值不入缓冲、取消后的回调、缓冲中毒、容量、清理失败／超时、最后一个 lease 释放、仍持有观测副本时的取消、实时清理健康状态、接收／等待竞态、信号合并和无信号的通知。所有 MCP 事件保持未验证，不据合成夹具推定 WPF、WinUI 或其他实际应用的事件覆盖率。

受控桌面位置回归必须区分 API 确认、最终 ID 未变化／错误／未知、无操作读回竞态，以及 API 失败但观测到变化。摘要证据必须保留查询 HRESULT 与会话字段。这些回归不迁移真实用户窗口，不证明实机跨桌面迁移支持。

自有桌面 Win32 回归验证非输入桌面准入、保留的进程身份／Job 读回、独立枚举的夹具标题、容量、无需后续请求的 TTL、Runtime 释放及非零退出码。无窗口辅助线程受控占用自有桌面时，关闭必须保留 `0x800700AA`、`cleanupPending=true` 和已完成的进程清理，显式重试成功后仍保留首次失败。已释放句柄不得枚举调用方桌面。生命周期夹具记录前台／光标端点，并标记 `strictSessionAcceptancePerformed=false`、`appInteractionPerformed=false`；这些检查不证明应用交互或真实应用兼容性。

自有桌面原生探针与独立 Worker IPC 测试捕获受控 Win32 红色标记，投递 UIA `Invoke`，独立读取预期变更标题并捕获绿色标记。生产 IPC 测试同时检查 exec 门控、Worker 桌面／Job／版本读回、外部目标拒绝、PNG 解码、增量帧哈希与 Worker／I/O 清理。夹具实际捕获使用 `PrintWindow`；WGC 返回 `GraphicsCaptureItem reported non-positive dimensions`，作为显式回退证据保留。预期结果仅在受控夹具范围内验证；Provider `verified=false`、`realApplicationAcceptancePerformed=false`、`strictSessionAcceptancePerformed=false` 保持不变。回归覆盖缺省 text 的 IPC 序列化且不放宽 null 校验、启动失败不重放，以及相同 RGBA 字节但帧宽高不同的比较。这些检查不证明非输入桌面的 WGC 渲染、最小化帧新鲜度、连续会话安全或任意应用支持。

IPC 未变化帧检查从同一次原生捕获请求原始 PNG，不重拍、不增加等待。`owned-stable-frame-comparison` 记录独立解码的尺寸／RGBA byte 数、精确字节变化、RGB 阈值 1 差异、alpha 差异及首个变化像素，并保留路由、最小化状态以及分开的父级／Worker 会话观测。尺寸不同时，RGB／alpha 比较指标为 null。原生帧变化标记必须先与解码的尺寸或字节变化一致，再执行原有未变化帧断言；两项断言均不得放宽。到达最终 IPC 验收时保留该对照。此诊断不证明帧变化原因、新鲜度或应用结果。

现有显式／拒绝唤醒阶段必须在同一次 IPC 调用后、严格结果／会话断言前输出 `owned-explicit-wake-capture-receipt` 和 `owned-rejected-wake-capture-receipt`。`responseSection` 选择实际 data/evidence 分支。共享采集元数据必须保留独立的父级／原生采集状态、请求／Worker 阶段、投递计数、唤醒／状态变化、原错误 code/message、清理及 `fixtureSessionObservation` 端点／输入 ticks；不得打印原始 PNG 或完整 Worker 结果。不新增采集、inspect 或重放。受控 `--wake-receipt-fixture` 覆盖收到结果、收到原生错误和传输完成未知，返回 `nativeCapturePerformed=false`。这些记录不得提升 Provider 验证、严格会话／真实应用验收或帧新鲜度结论。

回执的 `decodedFrame` 必须在任何严格断言前，仅解码所选响应区段的 `workerResult.pngBase64`，记录 Base64／PNG 尝试与完成、实际 PNG 字节数、解码尺寸／RGBA 字节数及既有绿色标记计数（`G>200`、`R/B<80`、数量 `>32`）。PNG 缺失或无效时，标记观测保持 `null`；codec code/message/diagnostics 与原 Provider 错误分别保留。后续断言复用同一次解码计数，所有前台、光标、桌面、身份、Z 序和标记检查必须保持。解码成功不建立帧新鲜度或应用验收。

纯 `--wake-frame-fixture` 验证八种情况：绿色／红色帧、32／33 像素边界、PNG 缺失、无效 Base64、非 PNG 字节和失败 evidence 中的有效 PNG。必须保留 Provider 失败／验证状态，不输出 PNG 或应用载荷，不执行原生捕获或严格会话／真实应用验收。

捕获回执必须分开保留父级／原生的前后置身份检查与次级身份失败。收到成功结果的夹具保留已知 true 检查，传输观测缺失时保持 null；这些字段不建立操作验收或会话安全。

纯 `--wake-receipt-fixture` 另覆盖执行器前身份拒绝与缺失目标身份的拒绝：原错误、有效失败回包和五项捕获零尝试保持不变；已报告的父级／原生前置 false 保持 false，未执行的前后置检查、基线／观察和窗口样本保持 null。父级采集记录必须独立保留 `printWindowFallbackAttempted`，不得以原生记录代替；没有原生采集或验收范围提升。

IPC 夹具还提供标准 Win32 Edit、ListBox 和只读 Edit 控件，必须等待初始化完成后独立观测到的可见状态。测试专用控制器匹配自有 PID／窗口哈希，并在同一非输入桌面使用有超时的 `WM_GETTEXT`、`LB_GETCURSEL`、`LB_GETTOPINDEX` 读回。Unicode 写入、空值清除、选择索引从 `-1` 变为 `2`、向下滚动位置增加，分别与投递确认和帧变化区分。只读拒绝必须投递零个原语、保持原值并保留上一帧基线。各步骤保留父进程前台／光标端点、Worker 原生未知会话观测及窗口／身份信息；不使用系统输入，不切换桌面，不自动重试。

只读拒绝帧回归必须独立解码该受控夹具前后 PNG，检查尺寸和完整 RGBA，与 Worker 帧变化标志对照。在原零变化断言之前记录 `readOnlyFrameComparison`：哈希、路由、解码尺寸／bytes、RGB 差异（通道阈值 1）及 bounds、ListBox 状态、拒绝投递与会话证据；不得重复 PNG 数据、改写原断言或将一致像素解释为变化原因／修复证明。

捕获比较必须保留同一帧的 `printWindowWorker`，包括 false／未知生命周期值。测试专用 `owned-session-stage` 在既有滚动、capture-only preflight、读回、拒绝和清理步骤附近记录相邻物理光标／前台端点与会话最后输入 tick。采样不得派发输入、切换桌面、修改目标或替换严格端点断言。缺失样本保持 null；输入 tick 只是快照，不证明输入来源或连续保持。每阶段保持 `causeEstablished=false`、`strictSessionAcceptancePerformed=false`。

同一记录还必须保留独立的前后采集阶段、父级／Worker 会话观测、alpha 差异和首个变化像素。`fixtureRegions` 在两次捕获相邻位置通过既有 PMv2 查询作用域读取物理 outer／控件 bounds。只有可用且不变的 outer 几何与两张解码尺寸一致、两次均为 `print-window` 才允许投影；ListBox／只读控件的窗口或客户区还要求 bounds 不变、非空且完整位于帧内。不支持路由、未知／变化几何、尺寸不符或越界区域返回投影失败和 null 计数。有效投影分别统计区域内／外的精确 RGBA、RGB 阈值 1 和 alpha 变化，并保留首个变化像素，不复制或重拍帧。`--read-only-region-fixture` 使用受控小 RGBA 帧及负屏幕坐标验证测试专用投影。变化集中于某区域不建立原因、应用处理证明，也不得提升 Provider／严格会话／应用／新鲜度验证。

ListBox 夹具将 `Item 02 suffix` 排在精确项 `Item 02` 之前。相邻标准 Static 标签使容器自身具有相同的 `Item 02` Name，由一般 UIA `find` 独立读回。容器选择必须搜索后代并独立读回索引 `2`，同时排除容器自身与先遇到的前缀项。请求不存在的精确名称 `Item 0` 必须返回 `target_not_found`、后代范围诊断和零原语调用，选择／滚动位置不变，帧基线保持。直接解析并选择 `Item 03` 必须报告元素范围，独立读回索引 `3`；后续截图必须完成观测，但不要求像素变化。谓词回归分别检查一般子串选择器不变，以及精确匹配的大小写、空白和 Unicode。这些检查不证明真实应用的列表虚拟化或选择兼容性。

受控清理回归保持本任务 Worker I/O 线程，直到有界停止返回超时。首次关闭仍必须终止独立观测的夹具进程、读回自有 Job 活动进程为零，保留 Worker 失败及待清理桌面，并在显式重试后完成关闭。保持的线程为合成夹具，不证明任意应用的管道行为或应用交互。

帧预算回归使用小预算，不进行内存压力工作负载：检查精确边界、算术溢出、真实 WGC item 的帧池前拒绝、增大的 D3D11 帧在回读前拒绝、PrintWindow 两幅像素平面，以及 WGC 类型化拒绝后不执行兼容回退。受控非激活 PrintWindow 夹具在拒绝分配且不执行绘制时，保留 WGC 失败、已恢复 DPI 范围和前台／光标／窗口端点证据。这些检查不证明总内存上限或真实应用验收。

受控原生清理回归覆盖先关闭再释放局部引用、关闭拒绝、观测中毒和未尝试时的未知回执。合成 WGC 帧检查回读完成但内存／PNG 不交付且不执行兼容回退；原生／预算失败必须保留原始诊断。合成 OCR 结果区分识别完成与关闭失败后的交付。视觉／等待消费者必须保留清理记录，不得将未知或已变化的会话观测提升为安全成功或动作验证。这些检查不证明真实应用清理、原生回调排空或严格会话验收。

增量 Worker 回归使用有效合成 32 MiB 像素平面触发实际 16 MiB PNG 上限，并检查后置身份失败、Provider 捕获失败、无关语义失败、进程身份与十六项保留上限。捕获／身份失败必须保留原始诊断和部分捕获证据，清除对应基线，并在恢复后建立新基线。真实 IPC 测试的专用夹具控制器打开自有非输入桌面，匹配夹具 PID／哈希后最小化夹具，观测 `report_only` 捕获拒绝并独立确认仍处于最小化状态，再使用 `SW_SHOWNOACTIVATE` 恢复。恢复同时检查独立 inspect／标题、解码后的绿色标记，以及 `baseline_established`／`null` 和随后无变化的帧结果。该控制器驱动的状态变化本身不验证 Worker 唤醒或保持最小化时的实时渲染。

第二次最小化 IPC 阶段明确请求 Worker `background_wake`。独立读回必须验证恢复以及非置顶顶层窗口的底部位置，与 `zOrderLowered=true` 的 API 确认分开。已检查的自有非输入桌面夹具必须返回 `wakeCaptureAdmitted=true`、三项桌面检查通过、可解码的目标帧，并独立验证绿色标记。必须保留未知原生会话样本与 `backgroundSafe=false`，不得把父级端点保持或产出帧升级为预期结果验证。父级端点、唤醒／状态证据、策略检查与 `lastOperation` 分别验证。可见非激活参照窗口支持通过 `WM_WINDOWPOSCHANGING` 忽略降序的夹具：调用成功，但原生及后续独立读回均确认不在底部。IPC 必须返回 `wakeCaptureAdmitted=false`，保留已恢复状态、零截图尝试、失效基线及失败回执；既有单独采集建立新基线。纯回归覆盖名称不符、输入桌面读回、部分查询错误、前台未知与已变化的区别、几何门控及较晚桌面失败撤回交付且保留产出／回读证据与原错误。普通桌面前台未知的唤醒仍必须阻止。这些检查不证明非输入桌面 WGC 新帧、连续会话安全或真实应用兼容性。

工作流回归必须保留后续失败前的已调用前缀、原始 Native／Budget 错误、失败前已完成的派发、清理与 false／未知会话样本。二十个数字回执键必须在 summary 中保留，不重复步骤的顶层 data。受控 MCP 测试覆盖 standard／summary 失败和成功回放；每项测试独占 runtime 目录，仅删除自身 audit 文件和空目录。这些检查不证明应用效果或会话安全。

最小化图像定位夹具独立编码已知红色 `12×12` PNG 模板，并调用真实 `Runtime::run_tool("target.resolve")`。默认策略必须返回零捕获尝试，并独立确认仍最小化。显式唤醒必须在 data、evidence 和 target 保留采集／唤醒／清理证据；夹具独立检查完整模板得分与客户区偏移 `(32,64)` 的物理 bounds。实际 false／未知会话样本保持不变。合成匹配不得设置 Provider `verified=true`；严格会话、真实应用和帧新鲜度验收仍未执行。

| 应用类型 | 被遮挡采集 | 最小化目标 | 操作与验证边界 |
| --- | --- | --- | --- |
| 合成 Win32 夹具 | WGC 目标像素回归 | `report_only`、显式 `background_wake` 与零增量无操作夹具 | 消息原语、跨子控件拖拽坐标、点击计数及重绘检查；实机会话验收要求受控输入 |
| 自有非输入桌面夹具 | 受控目标与唤醒后的 PNG 通过 `PrintWindow` 捕获并解码；WGC 尺寸被拒绝 | 默认 `report_only` 保持最小化；显式检查唤醒后恢复并产出目标 PNG | 最终 0.10.80 IPC／UIA 状态及 close／Worker 退出／I/O 检查通过；此前 0.10.80 光标差异与 0.10.78 两项帧差异仍未归因。Worker 原生安全、新鲜度、真实应用及连续安全未验证 |
| UIA 应用，包括 WPF/WinUI | 目标 WGC 采集须按应用验证 | 唤醒后的新帧须按应用验证 | 仅使用暴露的 UIA 模式；具体应用验收仍未验证 |
| 浏览器/Electron/WebView2 | 已选择页面的 CDP 或目标窗口 WGC | 页面／窗口渲染策略须验证 | 要求显式本机回环 CDP；受控 headless Chrome 的目标定位／PNG 检查通过；其他应用／窗口状态兼容性未验证 |
| 自绘/DirectX 应用 | 目标采集须按应用验证 | 不保证保持最小化时的新帧 | 应用 API；显式门控的自有 Worker 仅提供有界目标采集／UIA。通用私有输入尚未实现，应用兼容性尚未验证 |

## 贡献边界

- 保持隐藏/高影响工具的能力门控，并在运行时代码中维持 `clippy::unwrap_used`、`clippy::expect_used`、`clippy::panic` 禁用约束。
- 严禁暂存或提交 `AGENTS.md`、本地客户端配置备份、验收证据转储、密钥或 `target/` 构建产物。
- 变更用户可见命令或契约时，须同步更新 `README.md`、`README.zh-CN.md` 与 `README.ja.md`。
