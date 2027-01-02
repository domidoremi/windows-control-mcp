# Windows Control MCP

[English](./README.md) · **简体中文** · [日本語](./README.ja.md)

版本 [0.102.0](./native/rust/Cargo.toml) · [更新记录](./CHANGELOG.md) · [工具目录](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP 是本地运行的 stdio MCP 服务，用于检查 Windows 应用、捕获指定窗口、定位控件，并在支持的操作后读回应用状态。

## 能力边界

- 原生执行需要 Windows 10 或 11；虚拟桌面归属管理使用 Windows 11 API。
- `maa.run` 默认只检查流水线。请求原生执行会返回 `provider_unavailable`，模拟执行会标记 `simulated=true`。检查和模拟都不会派发动作（`pipelineExecuted=false`）。
- `workflow.run` 在预览或执行前，按各工具的输入规范检查应用 `recoveryPatches` 后的步骤参数。嵌套的 `automation.step` 还会检查重放选项、预期计划 ID 和预算。输入规范不匹配时返回 `validation_failed`，`evidence.inputPath` 指向出错字段，`stepsRun: 0` 表示本次没有执行任何步骤。预检通过不保证执行时窗口或会话仍然可用。
- `target.preview` 仅读取缓存。请提供非空白的 `targetId`，省略 `includeScreenshot` 或设为 `false`。如需截图，请将 `targetId` 传给 `screenshot.capture`。
- 响应丢失时，使用原计划和原 `idempotencyKey` 再次调用 `automation.step` 或 `workflow.run`，设置 `replayOnly: true` 并省略 `dryRun`。此时只查缓存，不执行步骤。重启或缓存淘汰后，`idempotency_receipt_unavailable` 不代表计划从未执行。
- 工作流失败后，如已启用 audit.query，可用原 idempotencyKey、action=workflow.run、includeSummary=true 和 evidenceLevel=standard 查询失败步骤序号（failedStepIndex，从 0 开始）、工具名（failedStep）和副作用标记（sideEffectObserved）。记录缺失或标记为 false 均不能证明重试安全。
- `exec.run` 仅在未超时且退出码为 0 时成功。非零退出（`process_failed`）或超时（`timeout`）会中止工作流。进程启动后，即使工作流在后续步骤失败，同一运行时仍会在缓存期内阻止同一 `idempotencyKey` 重跑。重启或缓存淘汰后此保护失效；重试前须检查已产生的影响。
- 已应用的窗口刷新、原生事件队列读取和帧采样都计入工作流副作用。仅查看缓存事件不会在工作流失败时消耗幂等键。
- `workflow.run` 在前序步骤已产生副作用或出现无法确认是否派发的尝试后，会记录有界拒绝回执。该回执仍在缓存时不会重放同一 `idempotencyKey`；开始恢复前须检查 `evidence.priorFailure` 并使用新的键。
- 遮挡窗口捕获、语义操作和兼容后台消息均须按应用、版本和动作验证。不支持的语义操作会在分发前停止，不会回退到窗口消息或系统输入。
- 不保证任意应用兼容，也不保证窗口仍最小化时具备前台等价交互。

## 构建与配置

需要 Git、Rust 1.100+ 与 Cargo、MSVC 构建工具和 stdio MCP 客户端。在 PowerShell 中运行：

~~~powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
~~~

将输出的可执行文件路径填入客户端配置；服务不需要 HTTP 监听。

仅运行核心包原生捕获测试前，必须在同一 CARGO_TARGET_DIR 重建 wcm-mcp；单独测试 wcm-core 不会重建 windows-control-mcp-native.exe。PrintWindow 回包头解析完成后，在 printWindowWorker 中保留 replyVersionExpected 和 replyVersionReported，包括被拒绝的版本。workerReplyHeaderParsed 表示语法有效的 JSON 回包头已解析，包括进度回包头和身份校验拒绝的回包；workerReplyReceived 表示身份校验通过的终态回包。两者都不代表完整帧读回或动作成功。这些诊断不会接纳版本不匹配的帧，也不会验证动作结果。

`clipboard-station` 集成测试默认跳过。仅在具备命名 window station 创建权限时，显式运行 `cargo test --manifest-path native/rust/Cargo.toml -p wcm-core --test clipboard-station -- --ignored`。测试在新建非交互 station 中调用真实剪贴板 provider，DACL 仅允许当前用户。创建或隔离检查失败即在剪贴板调用前停止，不提权、不回退到用户剪贴板。正常 PR/main CI 显式运行此检查。

正常 `owned-worker` 验收测试需要支持 WPF 的 PowerShell 7（PATH 中的 `pwsh.exe`）。文档读回夹具使用私有非输入桌面、15 秒启动期限及 1024 MiB Job 内存上限；服务本身没有新增运行时依赖。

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

将 `<client-config-path>` 替换为客户端的 TOML 或 JSON 配置文件路径，在仓库根目录用 PowerShell 运行只读检查：

~~~powershell
./native/rust/target/debug/windows-control-dev.exe client-config-check --config-path '<client-config-path>' --strict
~~~

`--client` 仅接受 `auto`（默认）或 `codex`，忽略 ASCII 大小写。非法值在读取任何配置前返回退出码 2，指定 `--config-path` 时也不例外。显式配置路径优先，沿用现有 JSON/TOML 格式识别。Rust 调用方必须将 `ClientConfigOptions.client` 从字符串迁移为 `ConfigClient::Auto` 或 `ConfigClient::Codex`。

未指定 `--config-path` 时，`--client codex` 在 `CODEX_HOME` 非空时检查 `CODEX_HOME/config.toml`，否则使用用户目录下的 `.codex/config.toml`。自定义根目录必须已存在且为目录；相对路径以检查进程的工作目录为基准，不去除首尾空白。无效目录返回 `configStatus="path-error"` 和 `config_path_invalid`（启用 `--strict` 时退出码为 1），不回退、不写文件。`CODEX_HOME` 无效时，显式 `--config-path` 仍可正常检查。默认 `auto` 客户端及 `install-client` 行为不变。Rust 调用方须处理 `default_codex_config_path()` 新的 `Result<PathBuf, String>` 返回值。

检查工具会自动识别本项目 `native/rust/target/debug` 或 `native/rust/target/release` 目录中的 `windows-control-mcp-native.exe`。若使用自定义目录，请追加 `--entrypoint-path '<path-to-exe>'`，填入服务端可执行文件的完整路径。指定 `--strict` 后，检查发现问题时返回退出码 1。

JSON/TOML 的每个 `env` 成员都必须为字符串，自定义键也不例外。自定义值不是字符串时返回 `configStatus="entry-invalid"`；诊断只标明键名与类型，不输出值。空字符串及 `"42"` 等字符串仍然有效。检查不会改写配置或启动服务。

`hasWindowsControlMcp=true` 只表示命令和参数匹配，不代表服务可启动。Codex TOML 中 `enabled=false` 返回 `configStatus="entry-disabled"`，非布尔值返回 `entry-invalid`；检查只给出编辑该字段及重启客户端的提示，不会更改配置或启用服务。有效 Cargo 配置缺少可解析的 Cargo 时返回 `runtime-unavailable`；须让客户端进程的 PATH 能找到 Cargo，或配置独立 EXE，然后重启客户端。配置错误、停用或入口缺失的状态优先。

要核对实际生效的自动化模式，请追加 `--expected-profile input-auto`。名称不区分大小写，`full-auto` 等同于 `dev-auto`。省略该选项时不要求匹配指定模式。若收到 `expected_profile_invalid`，请先更正检查参数，无需因此重装客户端配置。

通过 Cargo 启动时，`client-config-check` 和 `install-client` 要求项目根目录下存在 `native/rust/Cargo.toml` 文件。遇到 `cargo_workspace_missing` 时请检查 `--root`，或用 `--entrypoint-path` 指向独立的服务端可执行文件。

`install-client` 还要求其进程的 PATH 能解析 Cargo；否则预览和 `--apply` 均在创建备份或修改客户端配置前返回 `cargo_command_unresolved`。须让客户端进程能找到 Cargo，或用 `--entrypoint-path` 选择独立服务端 EXE；EXE 安装不依赖 Cargo。PATH 解析通过不表示 Cargo 编译或服务启动已验证。

`install-client` 仅修复所选服务的启动命令和参数，保留已有客户端字段、环境变量及自定义字段中的数值字面量。未传入 `--profile` 时，现有模式不变，原本缺失的键也不添加；新条目默认 `manual`。显式指定时只更新该环境键，不移除优先级更高的 trusted full-auto 覆盖。条目或 env 结构无效、环境值不是字符串时，预览和应用均在备份或写入前停止。预览模板只列出启动字段及显式请求或新条目的模式，不回显保留的自定义字段和环境值，不可用作整体替换条目。修改已有文件时生成可回滚备份；匹配的条目不重写。

JSON 修复建议使用当前实际 `windows-control-dev` 可执行文件及 PowerShell 字面量引用，无 Cargo 源码的独立安装也可运行。未指定 `--expected-profile` 时不改变现有模式。保留的环境数据无效，或与 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` 冲突时，返回显式检查环境的提示，不建议破坏性或无效重装。检查不会自动修复，也不检查客户端当前会话。

### 验证 stdio 连接

构建完成后，独立于客户端配置检查服务程序：

~~~powershell
./native/rust/target/debug/windows-control-dev.exe smoke-run handshake --server-bin (Resolve-Path ./native/rust/target/debug/windows-control-mcp-native.exe).Path
~~~

握手必须显式指定已构建的 `--server-bin`，不会通过 Cargo 构建。检查以 `manual` 配置及禁用审计启动子进程，依次执行 `initialize`、`notifications/initialized`、`ping`、`tools/list`，然后关闭 stdin。成功要求报告中的四个步骤通过，且服务以退出码 0 正常结束、未被强制终止。报告包含服务版本、协商协议、工具数量及清理状态。每次协议请求期限为五秒，不代表总运行时间限制为五秒。

此检查不调用工具、不检查窗口、不创建观察会话、不修改客户端配置，也不验证第三方客户端能否启动该程序或应用操作是否成功。也可直接运行 `windows-control-smoke.exe handshake --server-bin <path-to-exe>`。

stdio 请求失败或异常关闭时，smoke 诊断中的 serverStderr 保留本次子进程 stderr 最后 8 KiB 原始字节、累计及保留字节数、截断标记和读取完成状态；非 UTF-8 字节用替换字符显示。独立读取线程持续排空 stderr，不混入 stdout，也不延长请求及清理期限。正常成功报告不输出日志。core 模式的 Cargo 回退错误也适用。子进程 stderr 可能包含应用输出，分享失败报告前必须检查并脱敏。

core smoke 的响应通过传输校验但未通过内容校验（例如服务端身份不符或工具元数据缺失）时，同样关闭子进程并附带清理结果及 stderr 诊断。原始校验错误保留，不继续执行后续检查。

从已检查的客户端配置中选择独立 EXE，无需再次填写服务程序路径：

~~~powershell
./native/rust/target/debug/windows-control-dev.exe smoke-run client-handshake --config-path '<client-config-path>'
~~~

该命令必须显式指定 JSON/TOML 配置路径，先执行与 client-config-check 相同的静态检查。无效、禁用或不匹配的条目不启动探测。自动识别项目 debug/release EXE；自定义位置需要 --entrypoint-path。Cargo 条目返回 standalone_binary_required，不构建或启动 Cargo。运行前必须构建 smoke 程序；与其他 smoke-run 命令相同，缺少同目录程序时 dev 包装器仍可通过 Cargo 构建 smoke 本身。

client.entrypoint 步骤分别报告 configurationValid、stdioProbeAttempted、stdioProbePassed。有效独立入口运行相同的四步握手，总计五个报告步骤。子进程使用 manual，并禁用 trusted full-auto 覆盖及审计。配置中的环境值不应用、不进入报告；其余环境继承当前进程，不重现第三方客户端的环境、工作目录或启动行为，realClientVerified 始终为 false。不调用工具、不修改配置、不创建备份。静态检查或探测失败返回退出码 1，CLI 参数错误返回 2。原 client-config-check 默认行为保持纯静态，不启动进程。

## 捕获与观察

1. 调用 window.list，传入 {"evidenceLevel":"standard"}，保留目标的 windowHandleHash；应用重建窗口后须重新定位。
   在 window.list 中，用 {"titleContains":"报告"} 匹配子串（仅 ASCII 字母忽略大小写），或用 {"titleExact":"报告"} 匹配完整标题（区分大小写，保留首尾空格）。两者互斥，均不接受空串或全空白字符串。先筛选，再应用 limit。titleFilterComplete=false 表示有标题无法完整确认，不能视为不匹配，空列表也不能证明目标不存在。
   用 {"className":"#32770"} 按 Win32 窗口类名精确筛选，区分大小写，空格也参与匹配。可与 processId 和任一标题条件组合，窗口必须满足所有条件才占用 limit 名额。若可能匹配的窗口类名无法读取，classNameFilterComplete 和 observationCompleted 均为 false。
   应用重启、进程 ID 改变后，可用 {"processName":"notepad"} 查找窗口。填写窗口记录中的完整 processName（不含 .exe），仅 ASCII 字母忽略大小写，空格参与匹配。可与 processId、className 和一种标题条件组合。若可能匹配的进程名无法读取，该窗口不列出，processNameFilterComplete 和 observationCompleted 均为 false。
   要复查已知窗口，可向 `window.list` 传入 `{"windowHandleHash":"<windowHandleHash>","processId":42}`。哈希忽略首尾空白和 ASCII 字母大小写。无标题窗口需设置 `includeUntitled:true`。窗口句柄可能被复用，建议同时核对所属进程或类名。按哈希筛选的列表也能作为 `windowFromStep` 的来源。
   窗口较多时，可先传 `{"processId":42,"limit":10,"evidenceLevel":"standard"}`。如果 `data.nextOffset` 为 10，下次保留原条件并加上 `"offset":10`。`offset` 默认为 0，只跳过已确认匹配的窗口。若有筛选条件无法完整判断，即使 `truncated=true` 也不返回 `nextOffset`。每次调用都重新枚举窗口，顺序可能变化。只有第一页可以为 `windowFromStep` 确认唯一匹配。
   使用以上任一筛选条件时，如果搜索完整且只有一个匹配项，默认摘要就会返回 summary.windowHandleHash。截断后只显示一行不算唯一匹配。进程退出后，Windows 可能复用其 ID。
   用 observe.waitFor 等待 window_present 或 window_absent 时，query 只接受 titleExact、titleContains、processId、className、processName 和 windowHandleHash，未知字段返回 validation_failed。未指定句柄时，标题、进程 ID、进程名或类名明确不匹配的窗口不占用 200 个候选名额。若标题无法读取且其他条件也无法排除该窗口，则不能确认目标不存在。
2. 将标识传给 screenshot.capture，通常先使用 minimizedStrategy: "report_only"。使用结果前检查 ok、error 和帧可靠性。默认摘要的 summary.path 保留已保存 PNG 的完整路径。保存后内联读取失败时，检查 evidence.path 和 pngReadError。
   默认情况下，同一服务进程中的窗口和 DOM 截图共用 1 秒冷却期，从捕获完成时起算。若收到 budget_exceeded，至少等待 evidence.retryAfterMs 指示的毫秒数，再单独重试截图。若 evidence.degradedReason 为 screenshot_in_progress，前一次截图仍在进行，暂时无法给出剩余时间。

支持图片的 MCP 客户端可直接调用 `screenshot.capture`，传入选定的 `windowHandleHash` 或 `targetId` 和 `includeImage: true`。即使使用默认摘要，成功时也会先返回文本元数据，再返回一个 `image/png` 图片块。使用前检查 `summary.captureReliable` 和 `summary.pngPlaceholder`。JSON 输出预算不含图片，PNG 默认仍会保存到本地。

两种内联格式只能选一种。需要 JSON 中的 Base64 时，改用 `includePixels: true` 和 `evidenceLevel: "standard"`。两种格式的 PNG 编码前均不得超过 16 MiB。省略两项则只返回元数据。图片块仅支持 MCP 直接调用，工作流步骤不支持。

反复读取画面而不需要截图文件时，在直接调用中同时设置 `saveFile: false` 和 `includeImage: true` 或 `includePixels: true`。原生窗口和 DOM 路由从有界内存返回已验证的 PNG，不创建截图目录、临时文件或保存路径。检查 `fileSaved=false`、`pngSource="memory"` 和 `pngInlinePrepared=true`；由于没有文件读回，`pngReadAttempted` 和 `pngReadCompleted` 保持 false。帧可靠性、占位图、选区、冷却及唤醒规则不变。默认 `saveFile: true` 保留现有保存行为。

`saveFile: false` 未请求内联格式时在捕获前拒绝。工作流截图步骤必须保存文件，应用 recovery patches 后也会检查。`automation.step.verify` 不接受 `saveFile`。此选项不会删除历史截图，也不保证选定画面不含敏感信息。

要截取原生窗口的局部区域，可向 `screenshot.capture` 传入 `region`，例如 `{"windowHandleHash":"<windowHandleHash>","region":{"left":20,"top":40,"width":320,"height":180}}`。以实际捕获帧的左上角为原点，单位为物理像素。偏移量必须是非负整数，宽高必须是正整数。DOM 目标不支持 `region`。未取得真实帧或矩形任何部分越界时，调用失败，不输出占位图或整图。

捕获仍按整帧计算预算，保存和内联输出的 PNG 仅含裁剪区域。`captureRegion` 记录相对偏移和尺寸，结果中的 `left` 和 `top` 是裁剪区域左上角的屏幕坐标。`pngDimensions` 表示输出尺寸，`captureFrameDimensions` 表示整帧尺寸。裁剪后全黑的图像会标记为不可靠。裁剪不能保证排除敏感信息。

在 `automation.step` 中，设置 `verify.screenshot=true` 后可用 `verify.region` 指定同样的矩形（仅限非 DOM 目标）。`point` 和 `window-region` 需要提供 `resolve.windowHandleHash` 或已绑定窗口的 `resolve.sessionId`。裁剪以动作后实际捕获的原生窗口帧左上角为原点，单位为物理像素。截图失败不会撤销动作。请先检查动作结果，只重试截图。已保存的裁剪区域见 `savedScreenshot.captureRegion`，工作流中见 `savedScreenshots[index].captureRegion`。

不确定要找的文字时，直接调用 `ocr.read`，传入 `{"windowHandleHash":"<windowHandleHash>","region":{"left":20,"top":40,"width":320,"height":180},"evidenceLevel":"standard"}`。窗口哈希取自 `window.list`。省略 `region` 可识别整帧；可选的 `language` 指定已安装的 OCR 语言标签。读取不唤醒窗口、不保存截图、不创建目标。默认摘要和工作流回执不含识别正文。

`data.lines` 中每行包含从 0 开始的 `index`、`text`（最多 512 个 Unicode 标量值）、`textTruncated`、整帧坐标 `frameBounds` 和屏幕坐标 `bounds`。`totalLines` 表示识别总行数，`count` 表示本页行数。`limit` 可设为 1–50（默认 20），有 `nextOffset` 时将其作为下次的 `offset`。每次翻页都会重新捕获，画面变化可能导致重复或漏行。未识别到文字不能证明窗口为空。

需要区分同一行中不同词的位置时，在请求中加上 `"granularity":"word"`。返回的 `data.words` 代替 `data.lines`，文字和坐标字段相同。`index` 是本次识别中的全局词序号，`lineIndex` 是行号，`wordIndex` 是行内词序号，均从 0 开始。`totalWords` 表示总词数，`count`、`offset`、`limit` 和 `nextOffset` 均按词计算。翻页时保持粒度不变。分词由 Windows OCR 决定，一个词不一定对应一个独立控件。

要限定 OCR 识别范围，可在 `target.resolve` 或 `automation.step.resolve`（`kind` 为 `ocr` 或 `text`）中设置 `query.region`。`observe.waitFor` 的 `text_present` 和 `text_absent` 条件也支持该字段。`target.resolve` 示例：`{"kind":"ocr","query":{"windowHandleHash":"<windowHandleHash>","text":"Save","region":{"left":20,"top":40,"width":320,"height":180}},"evidenceLevel":"standard"}`。

以实际捕获的窗口帧左上角为原点，单位为物理像素。偏移量必须是非负整数，宽高必须是正整数。先按整帧预算捕获，再裁剪并仅识别选区。越界的矩形会被拒绝，全黑的选区不可用，两者都不能证明文字不存在。`occurrence` 在选区内从 0 开始编号，`matchCount` 只统计选区内的匹配项。`frameBounds` 仍相对整帧，`bounds` 为屏幕坐标。使用 `standard` 级别的证据可查看选区 `ocrRegion`。

OCR 搜索完成但未找到指定序号时，`totalLines` 表示识别总行数，`matchCount` 表示候选数量。未命中诊断不附带识别正文或搜索词。`matchCount` 大于 0 时，其他序号的匹配项仍可能存在。要查看文字，可对同一窗口、选区和语言调用 `ocr.read`，该调用会重新捕获画面。

图像匹配使用 `query.region` 与捕获帧的交集。该区域必须容得下整张 PNG 模板，包括透明边缘。例如，23 × 24 的区域无法匹配 24 × 24 的模板。出现 `image_template_does_not_fit` 时，对比 `evidence.templateDimensions` 和 `evidence.searchDimensions`，扩大搜索区域或换用更小的模板。未能比较时，`image_absent` 不会确认图像消失。

要等待进度条发生变化，可向 `observe.waitFor` 传入 `query.region`：`{"condition":"frame_changed","windowHandleHash":"<windowHandleHash>","query":{"region":{"left":20,"top":200,"width":100,"height":20}},"minChangeRatio":0.05,"evidenceLevel":"standard"}`。

示例选区为 100 × 20，共 2,000 个像素（`diff.sampledPixels`）。`minChangeRatio: 0.05` 表示选区内至少 100 个像素发生变化才满足条件。选区外的变化或单纯调整窗口大小不会触发。以捕获帧左上角为原点，单位为物理像素，偏移量为非负整数，宽高为正整数。`frameRegion` 和 `diff.changedBounds` 使用同一整帧坐标系。捕获仍按整帧计算预算。两帧都必须完整容纳选区，越界时报错，不裁剪。不指定 `query.region` 时，默认比较整个画面，帧尺寸变化本身即可满足条件。

| 任务 | 路径与默认行为 |
| --- | --- |
| 捕获遮挡或最小化窗口 | screenshot.capture 使用 WGC/D3D11，并按应用能力回退到独立 PrintWindow 工作进程。report_only 不唤醒最小化目标。Win32 捕获及基于帧的文字/OCR/图像读取仅在显式 background_wake 下尝试无激活恢复；这会改变窗口状态，且不保证获得新帧。UIA/DOM 读取不唤醒。检查目标身份、前台/光标、唤醒和捕获证据。 |
| 原生、浏览器或兼容后台交互 | UIA 目标使用 target.resolve 和 action.interact；浏览器目标使用已配置的本机回环 CDP。兼容 Win32 消息须显式指定 executionMode="background"，并按应用和动作验证。background_wake 可能先恢复目标；只有身份与前台/光标检查通过后才会继续分发。分别检查分发、观察到的变化和验证证据；消息被接收或画面变化均不能证明预期结果。 |
| 视觉定位与变化观察 | WinRT OCR 和 PNG 模板匹配使用捕获帧；图像匹配不会分发输入。observe.waitFor 检查条件。observe.start 创建有时限的会话，不进行初始截图、OCR 或完整 UIA 扫描；原生 UIA 信号需显式启用，未经验证，也不能证明状态未变。observe.snapshot 读取或刷新有界的窗口/帧观察，observe.events 按页读取增量事件。须停止会话；原生回调清理未确认时，使用同一 sessionId 重试 observe.stop，会话过期后也可重试。 |

observe.snapshot 启用 includeFrameDiff 时及隔离桌面捕获时，切换捕获路径会重建像素基线。对同一目标，PrintWindow 和无时间戳的 WGC 帧保留最近有效的 WGC 合成时间。更早的 WGC 帧返回 stale_observation 和 visualChangeObserved=null，不覆盖基线。隔离捕获仍可交付该图像。

action.interact 指定 executionMode=background 和 verifyVisualChange=true 时，基线捕获必须确认前台和光标均未变化。采样变化或不完整会阻止消息发送，返回 baseline_session_unconfirmed、dispatchStage=before_dispatch 和 dispatched=false。仅捕获失败不阻止发送。发送后复查失败仍保留发送证据，返回 visualChangeObserved=null 和 verified=false。

显式运行字符映射表验收时，启动前最多等待 5 秒，要求连续 500 毫秒的采样稳定。启动、操作和清理期间核对前台窗口、物理光标与最近输入时间。即使勾选状态和布局符合预期，采样变化或缺失也可导致验收失败。应用可能自行取得前台。采样不能证明全程未受干扰，也不能判定变化原因；结果仅适用于所选场景。

不会以当前前台窗口或屏幕区域代替请求的目标。分发、观察到的变化和已验证结果是独立证据；操作后应读回应用状态，因为画面变化本身不能证明成功。工具参数、提供程序开关与失败行为见目录 native/rust/crates/wcm-core/src/catalog.rs。窗口标题、截图和识别文本可能含有隐私数据。

`target.resolve`、`automation.step.resolve` 和 `observe.waitFor` 的 UIA 查询使用 `query.name` 按子串匹配（忽略 ASCII 大小写），如 `{"name":"保存","controlType":"Button"}`。如需排除“保存副本”，使用 `{"nameExact":"保存","controlType":"Button"}`。`nameExact` 区分大小写并保留首尾空格，语义操作重新定位目标时也要求完整匹配。`name` 和 `nameExact` 不能同时指定。还可指定 `automationId`、`className`、`runtimeIdHash`、`windowHandleHash` 和从 0 开始的 `index`。所有筛选条件须同时匹配。不用的字段请省略，`nameContains` 等未知字段及空白字符串会返回 `validation_failed`。仅指定窗口哈希时可能匹配到窗口本身。

UIA 客户端在访问控件前禁用并确认 `AutoSetFocus`。客户端创建或配置失败返回 `provider_unavailable`，不回退到隐式聚焦客户端。该设置阻止 UIA 客户端自动聚焦，不保证应用自身的 Pattern 实现不改变焦点；仍须检查前台／光标证据，并独立核对应用状态。

### 在指定窗口中查找 UIA 控件

依次单独调用以下工具，设置 `evidenceLevel: "standard"` 查看完整记录。用前面返回的值替换占位符。

1. `window.list` — `{"evidenceLevel":"standard"}`。从 `data.windows` 选择窗口。
2. `target.list` — `{"windowHandleHash":"<windowHandleHash>","controlType":"Button","evidenceLevel":"standard"}`。从 `data.controls` 选择控件。
3. `target.resolve` — 如果该控件有 `runtimeIdHash`，在同一窗口内用它定位：`{"kind":"uia","windowHandleHash":"<windowHandleHash>","query":{"runtimeIdHash":"<runtimeIdHash>"},"evidenceLevel":"standard"}`。

按 `runtimeIdHash` 定位且省略 `index` 或设为 `0` 时，`target.resolve` 会跳过无法读取标识的控件。之后命中指定标识时，标准模式的 `evidence` 返回 `searchComplete=false` 和 `providerReadError`。未命中时不能据此判定目标不存在。`index` 非零时，遇到无法读取标识的候选项即停止，以免选错序号。

如果 `target.resolve` 返回 `stale_target` 且 `uiaFailureStage="target_readback"`，表示搜索命中后，回读时某个筛选条件已不匹配或无法确认。用 `evidenceLevel="standard"` 查看 `evidence.mismatchedSelector`。重新调用同一窗口的 `target.list`，确认控件后再定位。

`target.list` 必须且只能指定一种范围：`window.list` 得到的 `windowHandleHash`，或在窗口内通过 UIA `target.resolve` 得到的 `rootTargetId`。只列出后代，不包含根自身。不读取 UIA `Value`、不执行动作、不缓存目标或生成 `targetId`。可选的 `controlType` 按完整名称匹配，忽略 ASCII 大小写。`limit` 范围为 1–50（默认 20），`timeoutMs` 范围为 50–5000（默认 1000）。

使用 `{"rootTargetId":"<containerTargetId>","controlType":"Button","evidenceLevel":"standard"}` 列出单个容器。每页在原窗口中重新匹配缓存的 runtime identity 和筛选条件（包括 `nameExact`）；根消失或改变时，不改用同名控件，也不退回整窗。缓存内容和驻留时间保持不变。根定位、后代扫描和前后的窗口归属确认共用一个截止时间及总计 2,000 次节点访问额度，重复访问也计数。此模式仍需在整窗内定位根，不保证提速。剩余额度内无法完成最终身份或归属确认时，调用失败且不返回行。续页继续指定相同 `rootTargetId`，每页重新观察实时树。`rootTargetId` 不能与 `windowFromStep` 组合。在 `workflow.run` 的 `target.list` 上使用 `targetFromStep`，将前序窗口限定 UIA `target.resolve` 的结果绑定为 `rootTargetId`。省略显式 `rootTargetId`、`targetId`、`windowHandleHash` 及其他步骤绑定。预览检查补丁后的最终计划，不解析或扫描；来源缺少 ID 时在解析步骤停止，不执行中间操作。首次结果使用 `data.controlLists`；回放仅返回历史 `controlListSummaries`，不重新解析或列举。

`{"windowHandleHash":"<windowHandleHash>","name":"save","controlType":"Button","evidenceLevel":"standard"}` 可列出“Save”和“Save a copy”等按钮。只要“Save”时，将 `"name":"save"` 换成 `"nameExact":"Save"`。前者去除查询词首尾空白，按子串匹配并忽略 ASCII 大小写；后者区分大小写和首尾空白。两者不能同时使用。筛选依据完整的 UIA 名称，先匹配，再分页和截短预览。

按名称筛选时跳过受保护控件。若无法读取保护状态或名称，且其他条件不能排除该控件，本页返回 `truncationReason="name_unavailable"`、`searchComplete=false`，不返回 `nextOffset`。移除名称条件可查看其余可读字段。

按稳定 ID 检查控件时，添加 `"automationId":"SaveCommand"`。与 `target.resolve` 一致，请求值去除首尾空白后，按完整 AutomationId 匹配并忽略 ASCII 大小写。可与名称、类型和状态组合，所有条件先匹配再分页，匹配完整 ID 而非 `automationIdPreview`。受保护控件不参与匹配。若可能匹配的控件保护状态或 ID 无法读取，本页返回 `truncationReason="automation_id_unavailable"`、`searchComplete=false`，不返回 `nextOffset`；移除此条件可检查其余字段。组合筛选返回首先遇到的未知条件，因此 `state_unknown` 或 `name_unavailable` 可能优先。

按应用特定 UIA 类名筛选时，为 `target.list` 添加 `"className":"Button"`。与 `target.resolve` 一致，查询去除首尾空白后，按完整类名匹配且仅忽略 ASCII 大小写；可与其他条件组合，先匹配再分页。类名元数据筛选本身不排除受保护控件，名称和 AutomationId 条件仍保留保护检查。若可能匹配的类名不可读或不受支持，本页返回 `truncationReason="class_name_unavailable"`、`searchComplete=false`，不返回 `nextOffset`；组合条件仍优先报告首先遇到的未知字段。此筛选不向输出行新增类名字段。

查看 `target.list` 每一行或 `target.resolve` 返回的 UIA 目标中的 `isEnabled`（是否启用）和 `isOffscreen`（是否离屏）。`null` 表示无法读到有效的布尔值。这两个字段只反映读取时的状态，`target.preview` 返回缓存值。需要等待控件启用时，用 `observe.waitFor` 并指定 `condition="uia_enabled"`。

可单独或组合使用 `isEnabled` 和 `isOffscreen` 筛选。例如 `{"windowHandleHash":"<windowHandleHash>","controlType":"Button","isEnabled":true,"isOffscreen":false,"evidenceLevel":"standard"}` 只列出 UIA 报告为已启用且未离屏的按钮，不保证可点击。若状态未知且无法判断是否匹配，本页到此结束，返回 `data.truncationReason="state_unknown"`、`searchComplete=false`，不返回 `nextOffset`。移除 `evidence.unknownState` 指出的筛选条件，从 `offset=0` 重新查看。

`offset` 范围为 0–1998（默认 0），先应用全部筛选条件，再按广度优先顺序跳过指定数量的匹配控件。只有 `data.truncationReason="result_limit"` 表示已确认还有匹配项，并返回 `data.nextOffset`。例如，若该值为 20，保留同一窗口和筛选条件，请求下一页：`{"windowHandleHash":"<windowHandleHash>","controlType":"Button","offset":20,"evidenceLevel":"standard"}`。

每次调用都会重新扫描实时 UIA 树，界面变化可能导致跨页重复或遗漏。跳过的控件仍计入时间和遍历预算。`data.searchComplete` 只说明本次扫描是否完成，不表示已返回跳过的控件。若为 `false`，即使没有 `nextOffset`，也不能据此断定未列出的控件不存在。

控件受保护或保护状态未知时，`labelsOmitted` 说明省略 `name` 和 `automationId` 的原因。超过 128 个字符的标签只返回 `namePreview` 或 `automationIdPreview`，不能将预览前缀用作精确选择器。

`target.list` 还返回 `SelectionItem.IsSelected` 的 `isSelected` 快照，不执行选择。可用 `{"windowHandleHash":"<windowHandleHash>","controlType":"TabItem","isSelected":true,"evidenceLevel":"standard"}` 查找已选中的标签页。`false` 仅匹配已知未选中的项；不支持或不可读的状态仍为 `null`，不视为 false。选择、启用和离屏筛选均在分页前执行；候选项的所需状态未知时以 `state_unknown` 停止本页，不返回续页。

## 设置窗口位置和尺寸

布局最大化窗口前，先用 `WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE=1` 启用默认隐藏的侵入式工具，再显式调用 `window.restore`：`{"windowHandleHash":"<windowHandleHash>","restoreMaximized":true,"acknowledgeIntrusive":true,"expectedImpact":["windowMayRestore"],"reason":"将选定窗口恢复普通状态后布局"}`。省略或传 false 保留仅解除最小化的行为，不解除最大化；true 请求普通状态，也适用于从最大化状态最小化的窗口。已普通状态时不派发。最多调用一次 `ShowWindow`，再对同一 HWND／线程／进程独立读回；API 返回的此前可见性不代表成功确认。检查 `verified`、`windowIdentityMatched`、`restoreApplied`、`maximizedBefore` 和 `maximizedAfter`；true 请求成功须同时非最小化、非最大化。恢复可能改变前台与布局，同步调用不保证硬取消，不增加输入回退或自动重试。读回或身份失败保留派发证据，不把状态归属于另一 owner。工作流重放不再次恢复。`window.setBounds` 不隐式恢复窗口。

`window.list` 与 `window.active` 的实时窗口行包含 `monitor`。`monitor.available=true` 时，`bounds` 返回相交面积最大或最近的显示器矩形，`workArea` 返回扣除任务栏等保留区域的工作区，`primary` 标识主显示器；坐标均为物理屏幕像素，原点可为负数。可据此选择 `window.setBounds` 参数。窗口离屏时选择最近显示器，最小化时按最小化前的矩形选择。这些字段是实时采样，不预留布局，也不保证窗口尺寸适配。显示器或 DPI 查询失败时返回 `available=false`、空矩形和固定 `reason`，不伪造主屏尺寸，也不使其他可读的窗口字段失效。

`window.setBounds` 默认可见，只修改当前可见、非最小化且非最大化的顶层窗口。先从 `window.list` 取得哈希，再调用：

```json
{"windowHandleHash":"<windowHandleHash>","left":-100,"top":40,"width":800,"height":600,"evidenceLevel":"standard"}
```

四项几何参数均必填。坐标使用 `physical_screen` 物理像素和 `GetWindowRect` 外框，包含不可见缩放边框，**不同于** `window.list` 的 DWM 可见 `bounds` 和 `clientBounds`。原点允许负数；尺寸必须为正 i32，右/下坐标也必须在 i32 范围内。不裁剪、不居中、不自动恢复窗口。

最多调用一次 `SetWindowPos`，设置 `NOACTIVATE | NOZORDER | NOOWNERZORDER`，不派发输入，也不使用其他回退。布局变化可见，回执保持 `backgroundSafe=false`。这些标志不保证应用自身的窗口过程不改变焦点。同步调用没有硬取消保证。

`boundsSetAcknowledged` 只表示调用确认；`boundsMatched` 表示独立读回精确匹配；`boundsVerified` 还要求调用已确认、窗口状态和身份有效、DPI 上下文恢复成功。初始已匹配时仍独立复读，稳定匹配返回 `boundsAlreadyMatched=true`、`dispatched=false`、`boundsVerified=false`。应用尺寸约束或异步布局可能导致已派发但 `verification_failed`。检查 `requestedBounds`、`boundsBefore`、`boundsAfter`，不要盲目重试。

进入 PMV2 失败时零派发；恢复失败返回 `dpiContextRestored=false` 并保留实际进度。HWND/线程/进程检查与派发不是原子操作，不能完全识别同线程同进程的 HWND 重用。支持工作流预检、恢复参数校验及同连接幂等重放。可用 `windowFromStep` 在同一工作流中引用筛选后的 `window.list` 或 `window_present` 完整唯一结果，并省略布局步骤的显式哈希。没有匹配、匹配不唯一或搜索不完整时在来源步骤停止，不执行布局。绑定不恢复窗口、不聚焦，也不授予重试权限。第三方应用及跨显示器 DPI 兼容性须单独验收。

示例：在同一个可预览工作流中查找唯一窗口并调整布局。进程 ID 和标题须替换为目标窗口条件。

```json
{"idempotencyKey":"layout-report","steps":[
  {"tool":"window.list","arguments":{"processId":42,"titleExact":"Report"}},
  {"tool":"window.setBounds","windowFromStep":0,"arguments":{"left":-100,"top":40,"width":800,"height":600}}
]}
```

## 将已定位的项目滚动入视口

对已定位且提供 ScrollItemPattern 的项目调用 `action.interact`：`{"action":"scrollIntoView","targetId":"<targetId>","executionMode":"semantic"}`，也支持 `auto`。项目本身无需提供 ScrollPattern；已有 `action.scroll` 仍按方向和数量滚动容器。

`timeoutMs` 限制目标查找，不是 COM provider 调用的硬截止时间。该动作不显式选择、点击或聚焦项目，不回退到窗口消息、系统输入或虚拟项实体化。第三方 provider 仍可能改变焦点，须检查前台/光标观测。`scrollIntoViewAcknowledged` 记录 API 确认，`offscreenBefore/After` 采样 IsOffscreen，`targetInViewObserved` 表示读到未离屏状态。`visibilityChangeObserved` 区分状态变化与原本已在视口。`scrollIntoViewVerified` 要求 API 确认及身份匹配的未离屏样本，不证明完全可见、无遮挡或可点击；整体 `verified` 仍为 false。未知样本保持 null；身份丢失时清空样本，但保留分发进度。分发部分完成或未确认时不得盲目重试。

对已定位的 DOM 目标，同一动作支持 auto/semantic 模式，使用固定 instant/nearest 选项执行一次语义脚本滚动。它在原页面重新查询已存定位条件，可能滚动多个祖先容器；不发送 CDP 鼠标/键盘输入、focus、click 或滚轮回退。页面事件处理仍可能改变状态。DOM 不使用 UIA IsOffscreen 字段：检查可为 null 的 `viewportIntersectionBefore/After`、`viewportIntersectionChangeObserved` 和 `domTargetMatchedAfter`。这些字段只描述边界矩形与页面视口的相交，不证明未被祖先裁剪、无遮挡或可点击；整体 `verified` 保持 false。同一性丢失或读回失败会清空后采样，不撤销调用确认。

DOM 的 `timeoutMs` 限制 CDP 传输等待（50–5000 ms，有效上限 2500 ms），不取消浏览器已经收到的 JavaScript。已写出但未确认的命令保留未知分发状态，禁止盲目重试。滚动改变几何位置，后续坐标输入前须重新定位。background/intrusive 模式及其他目标类型在执行前拒绝，不回退。

## 修改控件前读取当前状态

`target.resolve` 返回窗口范围的 UIA `targetId` 后，调用 `target.read`，参数为 `{"targetId":"<targetId>"}`，可读取 `isEnabled`、`isOffscreen`、`isReadOnly`、`isSelected` 和 `toggleState`。不支持或不可读的属性返回 `null`，不伪造为 `false`。这是实时读取；`target.preview` 仍只读取缓存元数据。DOM 目标使用下述表单状态读取路径；点、图像、OCR 或整个桌面范围的目标仍不支持。

读取输入值必须显式传入 `{"targetId":"<targetId>","includeValue":true,"maxChars":4096,"evidenceLevel":"standard"}`。仅明确为非密码控件时才读取 ValuePattern 正文，并在 `data.values[0].text` 返回。检查 `valueObservation`、`valueLength`（Unicode 标量数）和 `valueTruncated`；成功读取空字符串与值不可用不同。默认摘要和工作流回执不包含正文。`maxChars` 范围为 1–16384，默认 4096。

读取会重新定位控件，在采样前后检查窗口和运行时身份；身份丢失时丢弃样本。不更新缓存目标，不点击、不聚焦、不写入、不唤醒、不截图，也不回退到 OCR 或剪贴板。`timeoutMs`（50–5000，默认 1000）限制目标搜索，不构成 COM 调用的硬截止时间。读取结果仅表示采样时状态，不保证后续操作前保持不变。

读取文档正文时，显式传入 `{"targetId":"<targetId>","includeText":true,"maxChars":4096,"evidenceLevel":"standard"}`。`includeText` 默认 `false`，与 `includeValue` 独立；确认控件未受保护后，仅读取 TextPattern 的 `DocumentRange`，在 `data.texts[0].text` 返回样本。`textObservation` 返回 `not_requested`、`observed`、`unsupported_pattern`、`protected_control`、`protection_unknown` 或 `read_failed`。`textReadAttempted` 标记已进入 DocumentRange 读取；不支持时不回退到其他正文来源。

`textReturnedChars` 为返回的 Unicode 标量数；`textTruncated` 标记样本超出 `maxChars`。未获得样本时两者均为 `null`。向 provider 传递有限 UTF-16 预算并预留一个额外标量作为截断探针，不报告全文长度。成功读取空文档返回 `""`。正文不进入摘要、evidence 或工作流及重放回执。DocumentRange 可能不包含页眉、脚注、批注等辅助内容。

### 分页读取文档

UIA 文档可传入 `{"targetId":"<targetId>","includeText":true,"textOffset":16384,"maxChars":16384,"evidenceLevel":"standard"}`。`textOffset` 默认 0，接受 0–65536，单位为 Unicode 标量，不是 UTF-16 单元或字形簇。显式传入（包括 0）要求 `includeText=true` 且为 document；DOM、selection 和非正文读取拒绝该字段。原有 DOM 或选区调用必须省略它。

仅当 `data.textNextOffset` 非 null 时用它读取下一页。每次请求仅读取有界前缀，不移动范围端点、选区、焦点或滚动位置。`textOffsetUnit=unicode_scalar`、`textConsistency=live_sequential_not_snapshot` 表示逐页实时读取，不保证快照；页间修改可能导致重复或遗漏。额外字符探针确认还有正文且下个起点不超过 65536 时才返回游标。有后文但超出续读上限时返回 `textTruncated=true`、`textContinuationLimitReached=true`、`textNextOffset=null`，不代表文末；成功读取空尾部或文末时两个标记均为 false。采样前后检查保护状态和身份，失败或受保护时丢弃正文及游标。游标仅进入直接 standard/debug data，不进入摘要、evidence、审计或工作流及重放回执；回执中的其他元数据描述历史读取，不代表重新观测。

### 读取文档选中文本

对已定位、限定窗口的 UIA 文档调用 `target.read`：`{"targetId":"<targetId>","includeText":true,"textScope":"selection","maxChars":4096,"evidenceLevel":"standard"}`。省略 `textScope` 或使用 `document` 时保持上面的 DocumentRange 行为。`selection` 必须同时设置 `includeText=true`，不支持 DOM 目标。

读取 `data.texts` 中按 provider 顺序排列的 `{rangeIndex,text}`。最多检查 16 个范围，共享一个以 Unicode 标量计数的 `maxChars` 预算，不插入分隔符。`selectionRangeCount` 为 provider 返回的范围数，`selectionRangesInspected` 为已检查范围数，`selectionCollapsedRanges` 为不读取正文的光标折叠范围数。完整空选区或仅含光标的选区返回 `texts=[]`；`unsupported_selection` 不代表确认没有选区。

`textTruncationReason` 为 null、`character_limit`、`range_limit` 或 `character_and_range_limit`；`textTruncated=true` 表示字符或范围覆盖不完整，不报告遗漏长度。任一已尝试范围读取失败时丢弃全部选中文本并返回 `textObservation=read_failed`；身份丢失丢弃全部样本。读取不调用修改选区、焦点、滚动位置或剪贴板的 API，不回退到 OCR。选区可在调用间变化，样本不是原子快照。正文仍不进入摘要、evidence 或工作流及重放回执。

### 无需滚动即可读取滚动位置

对窗口范围内的 UIA 目标或已解析的 DOM 元素，调用 `target.read` 并设置 `{"targetId":"<targetId>","includeScroll":true,"evidenceLevel":"standard"}`。默认 false。读取不调用滚动、聚焦、输入或截图 API。UIA 控件必须提供 ScrollPattern 并明确为非保护状态。

UIA 的 `data.scrollValues[0]` 包含：`horizontalScrollable`/`verticalScrollable` 表示可滚动轴，`horizontalPercent`/`verticalPercent` 表示位置百分比，`horizontalViewSize`/`verticalViewSize` 表示可视比例。百分比和比例仅接受 0–100 的有限数值；未知、非法值和 NoScroll=-1 返回 null。`horizontalAtStart`/`horizontalAtEnd` 及纵轴对应字段仅在该轴明确可滚动且百分比已知时返回布尔值；不可滚动轴不会被报告为已到端点。

UIA 的 `scrollObservation` 区分 `not_requested`、`unsupported_pattern`、`protected_control`、`protection_unknown`、`read_failed` 和 `observed`。部分属性失败保留其他已知字段，全部未知时为 read_failed。`scrollReadAttempted` 表示已开始读取滚动属性。这是顺序采样，不是原子快照，也不能证明应用不会继续增加内容。样本不进入摘要、证据或工作流/重放回执；身份失效时丢弃样本。

DOM 的 `data.scrollValues[0]` 则返回原始 `scrollLeft`、`scrollTop`、`scrollWidth`、`scrollHeight`、`clientWidth`、`clientHeight`，并标记 `unit="css_px"`、`scope="resolved_element"`。只采样已解析元素本身，不自动选择可滚动祖先或视口。保留负数和小数偏移，不推导百分比、可滚动性或起止端点，RTL／反向布局同样如此。`documentElement`、`body`、input/textarea/select/option/iframe、可编辑区域及非 HTMLElement 返回 `scrollObservation=unsupported_control`；没有布局框时返回 `no_layout_box`；指标非法时返回 `read_failed`，不保留部分数值或补零。六个有限指标与所请求的表单／正文状态在同一次页面求值中采样，仅进入直接 standard/debug `data.scrollValues`，不进入 evidence、摘要、审计、目标缓存或工作流／重放回执。目标失效、读取失败或超时时丢弃指标；不滚动、写入、聚焦或回退。

### 发现 DOM 候选元素

通过 `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` 或包含 DOM 的自动化配置启用 provider，并配置本机回环 CDP 端点。多个相似元素先用 `dom.list` 发现候选，再明确选择：

```json
{"selector":"form input","pageId":"<pageId>","offset":0,"limit":20,"evidenceLevel":"standard"}
```

从 `data.candidates` 选择一项，将其 `resolve` 对象原样传给 `target.resolve`，再用返回的 `targetId` 调用 `target.read` 或 `action.interact`。候选包含从零开始的过滤后 `index`、标签/类型、显式 role、启用/只读状态，不含字段值或元素文字。列表不创建缓存目标、不聚焦、点击、输入或截图。候选定位器仅在直接 standard/debug 的 data 中返回，不进入摘要、审计元数据或工作流回执。

`selector`、`text`、`role` 至少一项非空白。匹配沿用 `dom.find`：显式 role 相等、文字不区分大小写的子串匹配，与 selector 同时生效。仅搜索顶层文档。先过滤后分页；`offset` 为 0–1999，`limit` 为 1–50。最多检查 2000 个 selector 候选。只有观察到额外匹配才返回 `truncationReason="result_limit"` 和 `nextOffset`；`scan_limit` 表示尚未检查全部元素，不提供续页偏移。`searchComplete=false` 不能当作完整的空结果。

可复用定位器是精确结构 CSS 路径，最多 128 层、4096 字节；无法生成时返回 `resolve=null` 和 `locatorUnavailableReason`。路径表示文档位置，不保证节点身份，插入、重排或导航后必须重新列举。HTTP 发现的定位器固定真实 `pageId`；不带页面筛选的直连 WebSocket 固定配置端点，不将占位符 `direct` 作为页面筛选。页面查找失败不回退到其他页面。

`timeoutMs` 为 50–5000，默认 1000。页面选择和脚本求值共享 `min(timeoutMs,2500)` 毫秒的客户端 CDP I/O 预算，晚到结果丢弃；这不会取消浏览器 JavaScript，也不是 CSS 求值的硬截止时间。

### 读取 DOM 状态与正文

对 `target.resolve(kind="dom")` 返回的 `targetId`，`target.read` 实时读取表单属性 `isEnabled`、`isReadOnly`、`isSelected` 和 `toggleState`。不支持的属性为 null；`isOffscreen` 保持 null。每次读取在缓存的页面 WebSocket 端点按 selector/text/role 定位器重新查询。`identitySemantics="locator_requery"` 不证明多次调用间仍为同一 DOM 节点。目标缺失、连接失败或脚本异常会停止读取，不改选其他页面，不使用缓存状态。

`expansionState` 在同一次实时页面求值中采样。原生 `HTMLDetailsElement` 的 `open=true` 返回 `expanded`、`open=false` 返回 `collapsed`，优先于 `aria-expanded`。其他 HTMLElement 只接受精确的 `aria-expanded="true"` 或 `"false"`，分别返回 `expanded` 或 `collapsed`。属性缺失、空值、大小写变化、前后空白、其他 token 及非 HTML 元素均返回 null。DOM 不根据 CSS 或后代可见性推断展开状态，不返回 `leafNode` 或 `partiallyExpanded`。读取不展开、折叠、聚焦、派发输入或使用其他方法回退。只返回归一化状态，不返回原始 ARIA token；该标量可进入 evidence、摘要及首次执行的工作流回执。重放不重新读取页面，也不返回展开状态样本。

```json
{"targetId":"<domTargetId>","includeValue":true,"maxChars":4096,"evidenceLevel":"standard"}
```

值读取须显式启用，仅支持 textarea 或 `input type="text"`，且 `autocomplete` 为空、`on` 或 `off`。其他字段类型及自动填充语义不返回值。观察到的空串合法。值按 Unicode 标量数截断，仅出现在 standard/debug 级别直接响应的 `data.values[0].text`，不进入 evidence、审计元数据、工作流回执或缓存 target。检查 `valueObservation`、`valueLength` 和 `valueTruncated`。不点击、不设焦点、不写入、不截图，不回退到 OCR／剪贴板。

读取文章区域或状态提示时，对已定位的 DOM target ID 调用 `target.read`，设置 `includeText=true` 与 `evidenceLevel="standard"`。`textScope` 只能省略或为 `document`，表示已定位 HTMLElement 的子树，不是整页。`data.texts[0].text` 按 DOM 顺序返回过滤后的文本节点，非空节点间加入换行，保留原有空白。这不等同于浏览器排版，也不证明位于视口内或未被遮挡；不进入 iframe／shadow tree，不返回 HTML、属性或 CSS 生成文字。

正文路径跳过 input/textarea/select/option、可编辑区域、script/style/template/noscript/iframe，以及带 `hidden`、`display:none` 或 `visibility:hidden/collapse` 的子树；根的祖先也接受检查。根不可读取时返回 `unsupported_control` 或 `hidden_control`，不返回正文样本。正文路径不读取表单值，`includeValue` 仍独立控制。`maxChars` 按 Unicode 标量值计数，包含新增换行。`textTruncated=true` 表示已找到额外字符，`textScanComplete=false` 表示未遍历完整子树。正文采样最多检查 2048 个节点（含祖先），祖先与子树深度各限 64；这些预算不限制既有定位器匹配或整个浏览器执行。遍历预算耗尽时返回 `textObservation=incomplete` 并丢弃局部正文。完整空样本返回空串。检查 `textObservation`、`textReturnedChars`、`textTruncated` 与 `textScanComplete`。正文不进入 evidence、摘要、审计、目标缓存或工作流／重放回执。DOM 在访问页面前拒绝 `textScope=selection` 与 `includeRangeValue=true`；`includeScroll` 独立请求上文的元素滚动指标。

`timeoutMs` 接受 50–5000，默认 1000；DOM 客户端 CDP I/O 预算为 `min(timeoutMs,2500)` 毫秒，不取消远端 JavaScript，也不保证浏览器执行的硬期限。超时样本丢弃。工作流 `targetFromStep` 支持 DOM resolve 来源并沿用相同限制；重放返回历史回执，不重新查询，不保留值正文。

### 等待网页元素或状态

使用 `condition=dom_enabled` 或 `dom_disabled` 等待原生 HTML 启用状态，再单独显式执行动作。采样读取 `:enabled`/`:disabled`，包括禁用 fieldset 及其首个 legend 的例外语义。元素缺失或普通 div 等不适用元素继续等待，均不视为已禁用。完整采样返回 `isEnabled` 和 `enabledObservation`（`observed`、`not_found` 或 `not_exposed`）。不推断 `aria-disabled`、可见性或可点击性。等待固定页面、重新查询定位器，失败或迟到采样不能匹配；不点击、不聚焦、不滚动、不截图、不修改属性。工作流重放返回历史，不重新读取页面。不接受原生会话/窗口绑定或状态期望参数。

```json
{"condition":"dom_enabled","query":{"selector":"#submit"},"timeoutMs":3000}
```

使用 `condition=dom_expansion_state` 与 `expectedExpansionState=expanded` 或 `collapsed` 等待折叠面板。每次采样优先读取原生 `details.open`，其他 HTMLElement 只接受精确的 `aria-expanded="true"/"false"`。元素缺失、ARIA 缺失或无效、非 HTML 元素继续等待，均不视为 `collapsed`。完整采样返回 `expansionState` 和 `expansionStateObservation`（`observed`、`not_found` 或 `not_exposed`）；失败或迟到的读取不能匹配。不执行展开/折叠、不聚焦、不截图、不根据 CSS 推断。等待固定页面身份，但重新查询定位器，替换节点可以匹配。不接受原生会话/窗口绑定或 UIA 专属状态。工作流重放只返回历史，不重新检查页面。

```json
{"condition":"dom_expansion_state","expectedExpansionState":"expanded","query":{"selector":"#panel"},"timeoutMs":3000}
```

使用 `condition="dom_value_equals"` 与 `expectedValue` 等待当前 `.value` property，例如 `{"condition":"dom_value_equals","expectedValue":"Ready🦀","query":{"pageId":"<pageId>","selector":"#entry"}}`。仅支持 autocomplete 为空/on/off 的 textarea 和 text input；其他或受保护控件立即失败。精确比较保留大小写、空白和 Unicode，不做正规化，允许空串，上限 16384 个 Unicode scalar。元素缺失或有效的不匹配继续轮询。实际值和预期正文不进入结果、摘要、审计或 workflow/replay 回执。这只验证采样到的当前值，不读取 value attribute，也不证明保存完成。

启用 DOM provider 并配置本机回环 CDP 后，调用 `observe.waitFor`：`{"condition":"dom_present","query":{"pageId":"<pageId>","selector":"#save-success"},"timeoutMs":5000}`。等待加载指示消失时改用 `dom_absent`。`query` 只接受 `selector`、`text`、`role`、`pageId`、`pageUrl` 和 `pageTitle`；提供的字段必须为非空白字符串，至少指定一种元素定位条件。不接受窗口哈希或原生观察 sessionId。

首次读取必须唯一匹配一个页面。pageId 精确匹配，pageUrl/pageTitle 按区分大小写的子串匹配。该等待固定原页面的 endpoint 和 target ID，每次在读取前后检查身份，不因页面丢失而切换到另一个页面。定位器在原页面重新查询；不固定节点或文档，也不阻止同页导航。仅检查顶层 document，不进入 iframe 或 shadow tree。元素存在不代表可见、启用、可点击或保存成功。

对出现/消失条件，只有完整的布尔样本才能满足条件；页面关闭、脚本异常、传输失败或身份失效不能当作元素消失。每次读取共用剩余等待预算且 CDP 传输最多 2500 毫秒；迟到样本不能成功，客户端期限不硬取消远端 JavaScript。返回 `found`、完整性及身份诊断，不返回页面正文、表单值或目标对象，不输入、不聚焦、不截图、不写目标缓存。`conditionVerified=true` 只确认该次条件样本，整体 `verified=false`。成功工作流的同键重放只返回历史回执，不重新查询页面。

### 读取滑块或进度指示器

对已定位且限定窗口的 UIA 目标，向 `target.read` 传入 `{"targetId":"<targetId>","includeRangeValue":true,"evidenceLevel":"standard"}`，独立启用 RangeValuePattern 读取，不设值，不回退到文本、OCR 或输入。可用时 `supportedPatterns` 包含 `RangeValue`。

样本仅返回在 `data.rangeValues[0]`，含 `value`、`minimum`、`maximum`、`smallChange`、`largeChange` 和 `isReadOnly`。失败、不支持或非有限数属性为 `null`，保留零、负数和小数。读取使用 `GetCurrentPropertyValueEx(..., true)` 并严格检查数值/布尔类型，不接受 UIA 默认值替代。写入前置检查及读回遵循相同规则：未知边界阻止 setter，后值不可用时不能确认设零请求。`rangeValueObservation=observed` 仅表示至少一项属性读取成功，不代表全部已知，也不代表顺序读取是原子快照；全部不可读时为 `read_failed`，缺少模式时为 `unsupported_pattern`。

`includeRangeValue` 默认 `false`；`rangeValueReadAttempted` 在进入首个范围属性 getter 前保持 false。受保护或保护状态未知时不采样。身份丢失会丢弃全部样本，保留尝试标记。evidence、默认摘要、工作流回执及重放均不含数值样本，直接获取样本须用 standard/debug。`includeValue`、`includeText` 仍为独立选项。

### 设置滚动位置

对提供 ScrollPattern 的已解析窗口限定 UIA 目标，调用 action.interact，指定 action=setScrollPercent，以及 horizontalPercent 和／或 verticalPercent。每个已指定轴必须是 0（起点）至 100（终点）的有限 JSON 数字，至少指定一轴；省略轴通过 NoScroll=-1 保持不变。仅支持 auto/semantic；其他动作拒绝这两个字段。不换算像素、不裁剪或取整、不循环滚动，不回退到 DOM、消息或系统输入。

控件必须明确确认非保护；请求轴必须通过禁用 UIA 默认值替代的严格读取确认为可滚动且当前百分比已知。初始位置精确匹配时跳过变更并独立复读，否则最多调用一次 ScrollPattern.SetScrollPercent。scrollPercentAlreadyMatched 要求前后样本均匹配；scrollPercentSetAcknowledged 单独记录调用确认；scrollPercentVerified 要求 setter 确认、窗口／runtime 身份匹配且请求轴精确读回匹配。整体 verified 保持 false。省略轴的匹配字段为 null，读回失败时比较为 null；身份丢失撤销比较并保留派发进度。读回匹配不能弥补失败的 setter。

提供方量化或异步布局可能使已确认调用仍未匹配；须通过 target.read(includeScroll=true) 独立读取位置。查找超时不提供同步 COM 硬截止时间；顺序采样和身份检查非原子，不证明业务完成。动作和工作流回执不含位置数值；工作流重放不再次设置位置。

### 设置滑块数值

对已解析的窗口限定 UIA 目标，调用 `action.interact` 并传入 `{"action":"setRangeValue","targetId":"<targetId>","rangeValue":25.5,"executionMode":"semantic"}`。`rangeValue` 必须是有限 JSON 数字；仅接受 auto/semantic，不解析字符串，不裁剪、取整或按步长修正，不回退到拖动、按键、消息或 ValuePattern。其他动作不接受该字段。

必须明确确认控件非保护、可写、范围有限且有序，并且请求值处于闭区间内，才调用一次 RangeValuePattern.SetValue。分发前后检查窗口和元素身份；这些检查非原子，也不提供同步 COM 调用的硬截止时间。只读、未知状态、越界或身份失效会停止，不自动重试。

`rangeValueSetAcknowledged` 表示 setter 确认；`expectedRangeValueObserved` 比较有限后值是否精确等于请求值，`rangeValueChangeObserved` 比较前后值。`rangeValueVerified` 要求 setter 确认、身份匹配且后值精确相等；整体 `verified=false`，不证明应用完成了业务操作。量化后的不同值如实返回不匹配。读回不可用时比较为 null，身份失效会撤销比较并保留派发进度。动作回执不含请求数值、前后样本或上下限；实际数值须显式 `target.read(includeRangeValue=true)`。

重复设同一值仍可能有副作用。需要幂等恢复时使用下述 workflow.run；重放不再次设值。

### 指定复选框或开关状态

对提供 TogglePattern 的已解析窗口限定 UIA 目标或原生 DOM 复选框，调用 `action.interact` 并传入 `{"action":"setToggleState","targetId":"<targetId>","toggleState":"on","executionMode":"semantic"}`。`toggleState` 必填，仅接受 `on`／`off`；其他动作拒绝该字段。仅支持 auto/semantic。坐标、OCR、图像目标以及 background/intrusive 模式在派发前停止，不回退到按键、消息或系统输入。现有 `click` 仍执行切换。

DOM 仅支持原生 `input[type=checkbox]`。禁用控件（包括禁用 fieldset，保留首个 legend 例外）、indeterminate、单选按钮和 ARIA／自定义控件在派发前拒绝。同一次页面求值重新定位、检查当前状态，仅在不匹配时最多调用一次 `HTMLElement.click()`；已匹配时不点击、不发 input/change 事件。立即同节点读回分别决定点击后的 `toggleStateVerified` 或无操作的 `toggleAlreadySatisfied`；事件取消、同步改回及节点替换均不再次点击。求值前后检查 page 身份，但不阻止同页面导航或后续应用变化。不增加聚焦、滚动、截图或输入回退。整体 `verified` 保持 false。派发不确定时先检查再重试；工作流重放不再次点击。

初态必须通过禁用 UIA 默认值替代的严格 VT_I4 读取确认为 on/off；未知或 indeterminate 初态不循环切换。初态已匹配时跳过 Toggle，返回 `noOp=true` 和零派发尝试；否则最多调用一次 Toggle，三态控件随后进入 indeterminate 时也不再次切换。无操作分支的 `toggleAlreadySatisfied` 要求独立复读仍匹配。`toggleStateVerified` 要求变更得到确认、窗口及 runtime 身份匹配且后态符合请求；`toggleSetAcknowledged` 单独记录确认。整体 `verified` 保持 false。

Toggle 已确认但读到明确相反状态时，按 10 ms 间隔进行只读复查，调度预算为 250 ms，事后采样总数最多 26 次。无操作、调用确认失败、未知或 indeterminate 状态不轮询。每次额外采样前后检查身份，绝不再次 Toggle。通过 `toggleReadbackSamples`、`toggleReadbackMaxSamples` 和 `toggleReadbackBudgetMs` 查看复查进度。

采样及身份检查按顺序执行，不是原子操作。身份失效时丢弃状态样本，保留派发进度；读回匹配不弥补失败的调用确认。查找超时和复查预算均不限制同步 COM 调用。派发不确定时先检查再重试。控件状态匹配不证明应用层任务完成。工作流重放只返回历史回执，不重复 Toggle。

### 展开或折叠控件

对已解析、窗口限定且提供 ExpandCollapsePattern 的 UIA 目标，调用 `action.interact` 并传入 `{"action":"expand","targetId":"<targetId>","executionMode":"semantic"}`，折叠使用 `collapse`。仅支持 auto/semantic，不回退到点击、消息或系统输入；现有 `click` 行为不变。`target.read` 返回 `expansionState`：`collapsed`、`expanded`、`partiallyExpanded`、`leafNode`，不可读时为 null。`target.read` 的展开状态属性读取禁用 UIA 默认值替代，且必须返回严格的 VT_I4；不可读状态不得报告为 leafNode。

初始状态已匹配时跳过操作，返回 `noOp=true`、`expansionAlreadySatisfied=true` 和零次分发。否则最多尝试一次 Expand 或 Collapse。叶节点、未知或不可读状态在分发前停止。前后采样不具原子性：no-op 记录初始匹配，不保证状态随后不再变化。

`expansionSetAcknowledged` 记录 API 确认；`expansionVerified` 要求确认、身份匹配及后读状态符合请求，no-op 时保持 false；整体 `verified` 仍为 false。身份丢失时丢弃状态样本和比较，保留 API 确认与分发进度。`timeoutMs` 限制查找，不限制同步 COM 调用。分发结果不明确时先检查状态再重试；该操作不证明应用级完成，也不排除第三方 provider 副作用。

### 设置原生 DOM details 状态

DOM 目标匹配原生 `<details>` 元素时，同样使用 auto/semantic 模式的 `expand` 或 `collapse`。最多设置一次 `HTMLDetailsElement.open`，状态已匹配时不操作。`<summary>` 和仅含 ARIA 的自定义控件被拒绝。不执行点击、聚焦、滚动、输入、ARIA 改写或回退。原生浏览器行为可能关闭同名 details 分组中的其他元素。不抑制页面事件处理器，也不保证其他页面状态保持不变。

provider 重新查询缓存定位器，前后检查页面身份，不跨调用固定节点。同次求值的独立后读必须仍匹配同一已连接节点。操作确认、观测变化及状态匹配沿用 UIA 的展开证据字段，整体 `verified` 保持 false。状态随后可能变化，包括异步 toggle 处理器的修改；不自动重试或循环收敛。`timeoutMs` 限制传输等待，上限 2500 ms，不取消已接受的 JavaScript。结果不明确时先检查再重试。workflow replay 返回历史记录，不再次写入。

### 等待展开状态

展开请求后，使用 `observe.waitFor` 独立等待状态，不重新执行动作：

```json
{"condition":"uia_expansion_state","expectedExpansionState":"expanded","windowHandleHash":"<windowHandleHash>","query":{"automationId":"FolderNode"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

仅此条件要求并接受 `expectedExpansionState`，值为 `collapsed`、`expanded`、`partiallyExpanded` 或 `leafNode`；必须限定窗口并提供控件选择器。每次观察要求 `GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)` 返回严格的 `VT_I4`，拒绝 UIA 默认值替代。缺少 pattern、未知值、读取失败或窗口身份丢失时立即停止；完整搜索未找到控件或有效状态不匹配时继续等待。与展开动作不同，只读等待允许匹配 `leafNode`。

匹配只设置 `conditionVerified=true`，`verified=false`、`dispatched=false`，不证明先前动作导致该状态。`expansionStateObservation` 保留读取诊断。不派发输入、不截图、不唤醒窗口。可选原生 UIA 会话使用展开属性通知唤醒独立读取，并保留周期检查；通知本身不验证状态，也不消费事件队列。同步 COM 可能超过截止时间，但迟到匹配不能成功。该条件也支持工作流窗口／会话绑定和 `automation.step.verify.expected`（必须提供 `query.windowHandleHash`）；重放返回历史结果，不重新读取。

### 等待数值区间

使用 `observe.waitFor` 等待进度控件的 provider 原始值达到至少 80：

```json
{"condition":"uia_range_value","minimumRangeValue":80,"windowHandleHash":"<windowHandleHash>","query":{"automationId":"Progress"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

仅此条件接受 `minimumRangeValue` 和 `maximumRangeValue`，至少提供一个有限数值边界，包含边界值；同时提供时，下界不得大于上界。数值使用 provider 原单位，不归一化为百分比，不添加容差。每次采样要求严格的 `IsPassword=false`、RangeValuePattern，以及 `GetCurrentPropertyValueEx(RangeValue.Value, true)` 返回有限的 `VT_R8`。不支持或读取失败时停止；身份校验失败时丢弃样本。完整搜索未找到控件或有效数值尚未进入区间时继续等待。

结果返回 `rangeValue` 和 `rangeValueObservation`。匹配仅设置 `conditionVerified=true`，不派发输入、不唤醒、不截图，也不验证动作或因果关系。支持原生会话等待和工作流窗口／会话绑定，也可用于 `automation.step.verify.expected`（须提供 `query.windowHandleHash`）；重放返回历史观察结果。

### 等待控件值精确匹配

表单异步更新后，用 `observe.waitFor` 等待控件的 ValuePattern 文本，无需截图或 OCR：

```json
{"condition":"uia_value_equals","expectedValue":"Ready","windowHandleHash":"<windowHandleHash>","query":{"automationId":"StatusEntry"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

仅此条件接受且要求 `expectedValue`，最多 16384 个 Unicode 标量值，允许空串和纯空白。精确比较保留大小写、空白和 Unicode，不做归一化。每次读取要求确认 `IsPassword=false`、ValuePattern，以及 `GetCurrentPropertyValueEx(Value.Value, true)` 返回严格的 `VT_BSTR`；读取失败或不支持不是空串，必须停止等待。完整搜索未找到控件或读取到不同值时继续等待；窗口身份丢失时丢弃结果，超时后返回的匹配不能成功。

客户端只校验从 UIA 收到的 VARIANT：`VT_EMPTY`、`VT_NULL`、null BSTR 指针、非字符串类型及读取失败均不当作正常文本。UIA 可能把 provider 的 null BSTR 规范化为已分配的空 BSTR；客户端无法将该结果与空串区分，因此可以匹配 `expectedValue=""`。条件只确认客户端收到的值，不确认 provider 的原始表示。

结果仅返回 `valueMatches`（`true`、`false` 或 `null`）和 `valueObservation` 诊断，`rawState=null`；响应、回执和审计元数据均不含实际或预期文本，但 `expectedValue` 仍绑定 plan ID。匹配设置 `conditionVerified=true`，保持 `verified=false`、`dispatched=false`，不证明前序动作导致该状态。不派发输入、不设焦点、不截图、不回退。原生会话把值变化信号用作唤醒提示，并周期独立重读。支持工作流窗口／会话绑定和 `automation.step.verify.expected`（须提供 `query.windowHandleHash`，不接受会话）；重放返回历史观察结果，不重新读取。

### 在同一工作流中定位、操作并读取

新执行且整体成功的工作流在 `evidenceLevel=standard` 或 `debug` 时，通过 `data.targetReads["<stepIndex>"]` 返回各次 `target.read` 的实际结果。正文、值、数值区间和滚动样本仍须显式指定原有 `includeText`、`includeValue`、`includeRangeValue`、`includeScroll`，省略时不开始采样。默认 summary、步骤回执和审计不包含这些样本；工作流失败时不返回前序读取内容。幂等回放仅返回历史 `targetReadSummaries` 和 `readContentOmitted=true`，不含样本或 `textNextOffset`，也不会重新读取。当前内容须发起新的读取；首次响应丢失后，同一键无法恢复正文。新响应的文档游标仍是实时顺序读取而非快照，输出预算超限只报告 over-budget，不静默裁剪内容。

启用 `workflow.run` 后，用 `targetFromStep` 将前序 `target.resolve` 生成的 ID 传给 `target.read`、`target.preview`、`screenshot.capture`、`action.interact`、`action.setValue` 或 `action.select`，无需拆成两次调用。下例先预览，确认后将 `dryRun` 设为 `false` 执行。用真实窗口哈希和控件 AutomationId 替换占位符。

```json
{
  "dryRun": true,
  "steps": [
    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"<windowHandleHash>","query":{"automationId":"SaveCommand"}}},
    {"tool":"target.read","targetFromStep":0},
    {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"click","executionMode":"semantic"}},
    {"tool":"target.read","targetFromStep":0}
  ]
}
```

预览返回 `targetBindings: {"1":0,"2":0,"3":0}`，不定位控件或读取缓存。索引从 0 开始，只能引用更早的 `target.resolve`，不能引用等待或动作步骤。读取来源必须是 DOM 目标或窗口范围的 UIA 目标，UIA 窗口可直接指定，也可来自已有的窗口或会话步骤绑定。DOM 读取支持过滤后的 document 正文及原始元素滚动指标，在执行前拒绝 `textScope=selection` 与 `includeRangeValue=true`。动作仍执行原有路由、身份及权限检查，绑定不增加授权或回退；后读是独立观察，不自动证明动作成功。

表单工作流必须通过 `WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS=1` 或包含这些动作的配置档启用可选语义动作。`action.setValue`、`action.select` 接受 DOM 或 UIA 来源的 `targetFromStep` 以及字符串 `value`；setValue 的空字符串用于清空可编辑控件。DOM 按唯一精确选项值选择，UIA 容器按唯一精确条目名称选择。现有禁用／只读、身份及读回检查保持不变。动作未启用或补丁后参数非法时，整份计划在执行任何步骤前被拒绝。

引用步骤不得同时设置 `arguments.targetId`、`arguments.windowHandleHash`、`windowFromStep` 或 `sessionFromStep`；补丁后的冲突在第一步前被拒绝。来源成功但未提供 ID 时在来源处停止，`targetBindingSatisfied=false`，不运行中间或后续步骤。回执中的 `targetFromStep` 记录引用关系；即使启用值读取也不含正文。幂等重放只返回历史回执，不重新定位、读取或分发动作，状态仍可能在步骤之间变化。

## 找回观察会话 ID

调用 `observe.list`，参数为 `{}`，可列出当前服务进程保留的会话。默认摘要在 `summary.sessions` 中以完整 ID 为键保留条目（`evidenceLevel: "standard"` 时为 `data.sessions`）。将 ID 传给 `observe.stop` 释放会话；未过期的会话也可继续用于观察读取。

每项返回 `expiresAt`、`nativeSubscriptionRetained` 和 `state`：`unexpired`、`expired` 表示缓存会话的期限状态；`cleanup_retained` 表示原生清理重试记录。这些状态不代表订阅健康。列表只读取元数据，不枚举窗口，不返回标题、提示、事件或图像，不消耗事件、不延长 TTL、不淘汰记录、不尝试原生清理。

默认最多返回 20 项。可设置 `limit`（1–64），将 `nextOffset` 作为下一页 `offset`（0–128）。ID 按字典序排列；每页读取新快照，并发变化可能使分页位置移动。不包含尚未存储的启动请求或其他进程的会话。空列表不能证明所有原生清理均已完成。

## 在工作流内使用观察会话

`workflow.run` 在执行任何步骤前，先检查应用补丁后的 `target.resolve`、`automation.step.resolve` 和 `observe.waitFor` 图像查询。提供非空的 `templateBase64`（存在时优先）或 `templatePath`。`region` 的 `left`、`top`、`width`、`height` 使用 32 位无符号整数，宽高必须大于零。预览通过不代表文件可读、PNG 有效或捕获画面能容纳模板。

工作流也会在第一步前检查 OCR 查询和 `frame_changed`。`ocr` 和 `text` 需要非空白的 `query.text`，省略 `text` 时可用 `query.name`。`matchMode` 支持 `contains` 或 `exact`，`caseSensitive` 为布尔值，指定 `language` 时不能全为空白。视觉等待必须在顶层或 `query` 中提供 `windowHandleHash`，不能使用会话 ID。预览不捕获画面，也不检查 OCR 语言是否已安装。

启用 `workflow.run`（默认关闭）后，将 `sessionFromStep` 设为前面 `observe.start` 的步骤序号（从 0 开始）。下例读取新会话的缓存，不刷新窗口，随后释放会话。重试使用工作流的 `idempotencyKey`；被引用的启动步骤不传 `requestKey`，引用它的步骤不传 `arguments.sessionId`。

```json
{
  "evidenceLevel": "standard",
  "steps": [
    {"tool": "observe.start", "arguments": {"includeWindowSummary": false}},
    {"tool": "observe.snapshot", "sessionFromStep": 0, "arguments": {"cachedOnly": true}},
    {"tool": "observe.events", "sessionFromStep": 0, "arguments": {"cachedOnly": true}},
    {"tool": "observe.stop", "sessionFromStep": 0, "alwaysRun": true}
  ]
}
```

只有带 `sessionFromStep` 的 `observe.stop` 步骤可指定布尔值 `alwaysRun`（默认 `false`）。设为 `true` 会改变 `planId`。使用 `dryRun: true` 时，`data.sessionBindings` 显示全部会话引用，`data.alwaysRunStops` 将标记的停止步骤索引映射到启动步骤索引（本例为 `{"3":0}`）。

中途失败后，仅当引用的会话在本次运行中启动成功，才会尝试尚未执行的 `alwaysRun: true` 停止步骤。每步只尝试一次，原始失败不变。本例中，若步骤 1 失败，则跳过步骤 2，仍执行步骤 3，`stepsRun` 为 3。`evidence.stepReceipts` 保留原始索引和读取游标（`eventCursor` 或 `nextCursor`），不含完整事件列表。

读取已有会话时，用 `arguments.sessionId` 代替 `sessionFromStep`。摘要和标准响应的 `evidence.stepReceipts` 均保留相同的游标。续读 `observe.events` 时，将 `nextCursor` 作为下一次的 `cursor`。若 `missedEvents` 大于 0，请刷新快照后再依赖增量变化。

按停止步骤索引查看 `observationStops`：成功时在 `data`，失败时在 `evidence`，审计中在 `summary`，重试被拒时在 `evidence.priorFailure`。每个已尝试的标记步骤都记录 `afterFailure` 和停止结果。检查 `releasedBuffers` 和可用时的 `nativeHandlerRemovalAcknowledged`；若未确认释放，按启动步骤索引取 `observationSessionIds[source]`，仅重试 `observe.stop`。启动失败留下的 `observationCleanupSessionId` 须单独清理。幂等重放不会重新创建会话或再次停止。

工作流会在应用恢复补丁后、执行第一步前检查参数。`cachedOnly: true` 不能与 `refresh: true` 或 `includeFrameDiff: true` 同用。用 `sessionFromStep` 比较帧时，须在快照步骤或引用的启动步骤中指定 `windowHandleHash`（启动时也可用 `hints.windowHandleHash`），或在启动步骤中使用 `windowFromStep`。只有比较帧时才能使用 `background_wake`。

### 先选定一个窗口再启动观察

用 `windowFromStep` 代替固定窗口哈希，为帧比较、UIA 等待和目标定位指定窗口。把示例中的 `42` 和 `Report` 换成实际进程 ID 和窗口标题片段。来源步骤 `window.list` 可单独使用 `titleExact`，也可用它替代 `titleContains`，与 `processId` 或 `className` 组合。要在应用重启后复用工作流，可将 `"processId":42` 换成 `"processName":"notepad"`，并填入实际进程名。

```json
{
  "steps": [
    {"tool":"window.list","arguments":{"processId":42,"titleContains":"Report"}},
    {"tool":"observe.start","windowFromStep":0,"arguments":{"includeWindowSummary":false}},
    {"tool":"target.resolve","sessionFromStep":1,"arguments":{"kind":"uia","query":{"name":"Save","controlType":"Button"}}},
    {"tool":"observe.stop","sessionFromStep":1}
  ]
}
```

设置 `dryRun: true` 和 `evidenceLevel: "standard"` 后，`data.windowBindings` 显示 `{"1":0}`，不查询窗口。执行时必须确认恰好一个匹配。没有匹配、匹配多个或搜索不完整都会在 `window.list` 处停止，即使设置 `limit: 1` 也不会取第一项。可查看该步骤回执中的 `windowsCount`、`windowBindingSatisfied` 和 `result.evidence`。启动时省略 `requestKey`，启动步骤及引用该会话的步骤均不传窗口哈希。匹配结果仅反映查询时的状态。

如果窗口稍后才出现，可将第一步换成以下等待步骤。会话直接使用等待命中的窗口，无需再次调用 `window.list`：

```json
{"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42,"titleContains":"Report"},"timeoutMs":10000}}
```

单独等待 `window_present` 时，找到一个确定匹配即可成功。使用 `windowFromStep` 时，如果匹配不唯一或搜索不完整，工作流会在等待步骤停止，不会继续轮询到只剩一个窗口。请查看等待回执的 `windowBindingSatisfied` 和 `result.evidence.searchComplete`。仅完整搜索会返回 `result.evidence.windowMatchCount`。

### 列出所发现窗口的控件

在 `target.list` 步骤上使用 `windowFromStep`，一次 `workflow.run` 即可发现窗口并列出控件。预览不搜索窗口；替换进程名后，将 `dryRun` 设为 `false` 执行。

```json
{
  "dryRun":true,
  "evidenceLevel":"standard",
  "steps":[
    {"tool":"window.list","arguments":{"processName":"Editor"}},
    {"tool":"target.list","windowFromStep":0,"arguments":{"controlType":"Button","limit":10}}
  ]
}
```

来源必须在完整搜索中确认唯一窗口，也可使用带筛选条件的 `window_present` 等待。列表步骤省略显式窗口哈希、`targetId` 和会话绑定。首次成功的 standard/debug 响应在 `data.controlLists["1"]` 返回 `windowHandleHash`、`controls`、`count`、分页及完整性字段。将行中的 `runtimeIdHash` 和该窗口哈希传给 `target.resolve(kind="uia")`。行是实时采样，不是已缓存目标；逐页检查 `searchComplete` 和 `truncated`，下一页须使用新的发现请求。

摘要响应和步骤回执不含控件行；回执的 `controlList` 保留分页元数据。审计及幂等缓存不保留控件行。重放不重新枚举，只返回历史 `controlListSummaries` 和 `controlsOmitted=true`，不含 `controlLists`；其中的偏移量仅是历史记录。首次响应丢失时，发起新的只读请求获取当前控件。失败工作流不返回前序列表。此绑定不增加输入、聚焦、选择、值读取或回退。

### 读取本次发现窗口的文字

在 `ocr.read` 上设置 `windowFromStep`，即可读取同一工作流发现的窗口。替换进程筛选条件；以下预览不抓帧，设置 `dryRun:false` 后执行读取。

```json
{"dryRun":true,"evidenceLevel":"standard","steps":[
  {"tool":"window.list","arguments":{"processName":"Editor"}},
  {"tool":"ocr.read","windowFromStep":0,"arguments":{"granularity":"line","limit":10}}
]}
```

来源必须是带筛选的首页 `window.list` 或 `window_present` 等待，且完整搜索恰好匹配一个窗口。OCR 步骤省略显式窗口哈希、target ID 和会话绑定。全流程成功后，standard/debug 响应通过 `data.ocrReads["1"]` 返回与直接调用相同的 OCR 页，包括 `lines` 或 `words`、坐标与分页字段。使用 `region` 在识别前裁剪，或设置 `granularity:"word"` 读取单词。每次新分页请求都会重新抓帧，不构成稳定快照。

summary 不含识别文字；步骤回执只在 `ocrRead` 中保留元数据及 `textOmitted=true`。审计和幂等缓存不保存文字。重放不抓帧，只返回历史 `ocrReadSummaries` 与 `textOmitted=true`，不返回 `ocrReads`。回复丢失后，使用新的只读请求获取当前文字。失败工作流不返回先前 OCR 页。不增加输入、焦点变化、唤醒、截图文件或缓存 target。真实 OCR 仍要求可用帧和已安装的 Windows OCR 语言。

### 不创建会话，直接定位控件

只需定位一次“保存”按钮时，可用下面两步 `workflow.run`。替换进程名和自动化 ID。预览会返回 `windowBindings: {"1":0}`。将 `dryRun` 改为 `false` 执行，成功后把 `data.targetIds["1"]` 传给同一服务进程中的 `target.preview`。

```json
{
  "dryRun":true,
  "steps":[
    {"tool":"window.list","arguments":{"processName":"Editor"}},
    {"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia","query":{"automationId":"save"}}}
  ]
}
```

第 0 步必须完整搜索且只匹配一个窗口，也可用条件为 `window_present` 的 `observe.waitFor` 作为来源。直接绑定窗口的 `target.resolve` 不支持 DOM，须省略 `sessionFromStep`、`sessionId`、`windowHandleHash` 和 `query.windowHandleHash`。

### 不创建会话，直接等待控件

用下面的 `workflow.run` 预览确认第二步会在第一步找到的窗口内轮询。替换进程 ID、标题和控件的自动化 ID，将 `dryRun` 改为 `false` 即可等待“保存”按钮变为可用。

```json
{
  "dryRun": true, "evidenceLevel": "standard",
  "steps": [
    {"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42,"titleExact":"Report"}}},
    {"tool":"observe.waitFor","windowFromStep":0,"arguments":{"condition":"uia_enabled","query":{"automationId":"save"}}}
  ]
}
```

来源必须是从偏移量 0 开始的带筛选条件的 `window.list`，或 `window_present` 等待。只有搜索完整且恰好匹配一个窗口时才继续。绑定窗口的 `observe.waitFor` 支持 UIA、文字、图像和 `frame_changed` 条件。请省略 `windowHandleHash`（包括 `query` 内的同名字段）、`sessionId` 和 `sessionFromStep`。需要原生事件通知时，使用上面的会话流程。

### 截取匹配的窗口

只需截图时，可以让 `screenshot.capture` 直接引用上面的列表或等待步骤，无需启动观察会话。截图步骤及其恢复补丁均不传 `targetId` 和 `windowHandleHash`。

```json
{
  "dryRun": true,
  "evidenceLevel": "standard",
  "steps": [
    {"tool":"window.list","arguments":{"processId":42,"titleExact":"Report"}},
    {"tool":"screenshot.capture","windowFromStep":0}
  ]
}
```

替换筛选条件后，将 `dryRun` 改为 `false` 即可保存 PNG。工作流返回文件回执，不内嵌图片。请查看 `data.savedScreenshots["1"].fileName`、`captureReliable` 和 `pngPlaceholder`。默认的 `report_only` 不唤醒最小化窗口，此时保存的可能是占位图。

### 等待会话窗口中的控件

将 `<windowHandleHash>` 替换为 `window.list` 返回的值，并按实际按钮修改名称。等待步骤复用 UIA 订阅。收到信号后会重新读取控件，不消耗事件。订阅失败时工作流停止，不会改用轮询。

```json
{
  "steps": [
    {"tool":"observe.start","arguments":{"includeUiaEvents":true,"windowHandleHash":"<windowHandleHash>","includeWindowSummary":false}},
    {"tool":"observe.waitFor","sessionFromStep":0,"arguments":{"condition":"uia_present","query":{"name":"Save","controlType":"Button"},"timeoutMs":5000}},
    {"tool":"observe.stop","sessionFromStep":0,"alwaysRun":true}
  ]
}
```

仅 `uia_present`、`uia_absent`、`uia_toggle_state`、`uia_expansion_state`、`uia_range_value`、`uia_value_equals`、`uia_enabled`、`uia_disabled`、`uia_onscreen`、`uia_offscreen`、`uia_selected` 和 `uia_unselected` 支持这种绑定。等待步骤可省略窗口哈希；如果指定，须与启动步骤一致。`eventFallbackMs` 不能小于 `intervalMs`。等待失败时，`alwaysRun: true` 仍会尝试停止会话。可在 `evidence.observationStops` 中查看结果。

如果“保存”按钮已经出现但暂时不能点击，将示例中等待步骤的 `condition` 改为 `uia_enabled`。等待按钮被禁用时用 `uia_disabled`。这两个条件都需要指定窗口或原生会话，并提供 `automationId`、`nameExact` 等控件选择器。不使用会话时，`observe.waitFor` 轮询指定窗口。暂未找到控件会继续等待，属性读不到会返回错误。可在 `evidence.isEnabled` 和 `evidence.enabledObservation` 中查看读数。匹配只确认采样时的状态，不代表执行过点击或保存成功。

滚动表单后，可用 `uia_onscreen` 等待目标控件报告 `IsOffscreen=false`，或用 `uia_offscreen` 等待 `true`。窗口范围与选择器要求同 `uia_enabled`。读数见 `evidence.isOffscreen` 和 `evidence.offscreenObservation`。等待本身不会滚动页面。找不到控件时会继续等待，报告在屏内也不代表控件未被遮挡或可以点击。

### 在同一窗口中定位目标

三步工作流成功后，将 `summary.targetIds["1"]`（标准模式为 `data.targetIds["1"]`）传给同一服务进程的 `target.preview`，即可预览等待命中的按钮，无需再查找。`uia_absent` 等未返回目标的等待没有对应条目。

`uia_present` 和 `uia_absent` 使用指定窗口或会话窗口时，首次读取会记录窗口句柄、线程和进程，每次搜索前后都会核对。原窗口丢失或身份变化会结束等待，不会确认控件出现或消失。可在标准证据中查看 `uiaStateIdentityMatched` 和 `uiaStateIdentityPhase`。

如需重新定位按钮，在等待和停止之间插入以下步骤。只需定位时，可用它替换等待步骤，并省略启动时的 `includeUiaEvents`。

```json
{"tool":"target.resolve","sessionFromStep":0,"arguments":{"kind":"uia","query":{"name":"Save","controlType":"Button"}}}
```

启动步骤用 `windowHandleHash`、`hints.windowHandleHash` 或 `windowFromStep` 指定窗口。定位时可省略窗口哈希，显式提供时须一致。DOM 目标不支持这种绑定。

在四步示例中，索引 `"1"` 对应等待，`"2"` 对应重新定位。停止观察不会清除目标缓存，重放返回历史 ID。

预览只读缓存（`cacheOnly: true`、`liveReadAttempted: false`）。`cacheAgeMs` 是当前条目写入缓存后经过的毫秒数，读取不会重置它。同一 ID 被替换时重新计时。即使值为 0，也不能证明界面未变。动作后的 `automation.step` 预览可能仍显示动作前的坐标。要获取当前控件属性，请重新定位；要确认状态，请使用 `observe.waitFor`。

## 检查动作后的窗口或控件状态

在 `automation.step` 的 `verify.expected` 中指定 `window_present`（存在匹配的可见顶层窗口）或 `window_absent`（没有匹配的可见顶层窗口）。`query` 至少提供 `titleExact`、`titleContains`、`className`、`processName`、`processId`、`windowHandleHash` 中的一项，所有已提供的条件都必须匹配。与 `window.list` 一样，最多指定一种标题条件。

```json
{
  "verify": {
    "expected": {
      "condition": "window_present",
      "query": { "titleExact": "Save As", "className": "#32770" },
      "timeoutMs": 3000
    }
  }
}
```

等待控件时，按下例设置 `verify.expected`，将哈希替换为 `window.list` 返回的值。这里的查询独立于 `resolve`，可检查另一个控件。

```json
{
  "condition": "uia_enabled",
  "query": { "windowHandleHash": "<windowHandleHash>", "automationId": "Save" }
}
```

使用 `uia_present` 等待匹配的控件出现，或用 `uia_absent` 等待完整搜索确认无匹配项。例如，可用进度条的 `automationId` 配合 `uia_absent` 等待进度条消失。窗口丢失或控件树读取失败不能证明控件已消失。

要等待控件禁用，使用 `uia_disabled`；要等待开关状态，使用 `uia_toggle_state`，并指定 `expectedToggleState` 为 `on`、`off` 或 `indeterminate`。也支持 `uia_onscreen`、`uia_offscreen`、`uia_selected`、`uia_unselected` 和 `uia_expansion_state`；展开状态须指定 `expectedExpansionState`。`uia_range_value` 接受上述数值边界；`uia_value_equals` 要求上述 `expectedValue`。`verify.expected` 中所有 UIA 条件都要求 `query.windowHandleHash` 和控件选择器。检查只做轮询，不使用会话、不派发输入、不截图、不唤醒窗口。找不到控件不算禁用。

等待占用四步预算中的一步，在动作和可选预览之后、可选截图之前执行。超时会跳过截图。分别检查 `evidence.conditionResult` 和 `actionResult`。`conditionVerified: true` 只确认观察时的状态，不能证明该状态由本次动作引起。重放返回历史结果。如果动作可能已派发，仅使用相同的条件参数重试 `observe.waitFor`。

### 等待标签页或列表项的选择状态

在 `observe.waitFor` 中指定 `condition: "uia_selected"` 或 `"uia_unselected"`，读取控件当前是否被选中，不执行选择操作。例如：

```json
{"condition":"uia_selected","windowHandleHash":"<windowHandleHash>","query":{"automationId":"DetailsTab"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

两种条件都要求窗口范围和控件选择器，匹配本次读取的布尔型 `SelectionItem.IsSelected`，不使用缓存状态。不支持、缺失或非布尔属性立即失败，不能当作未选中。未找到控件时可以继续等待，但不能满足任一状态。`selectedObservation` 保留读取诊断。匹配只设置 `conditionVerified=true`，不验证动作或因果关系；不派发输入、不唤醒、不截图。已有原生会话沿用正常信号和周期复查，不新增选择事件订阅。

也可用于 `automation.step.verify.expected`（提供 `query.windowHandleHash`），以及使用既有窗口/会话绑定的工作流等待。自动化重放只返回历史结果，不重新读取。

## 找回丢失的 automation.step 回执

首次调用时设置 `recordAudit: true`，并指定唯一且不含敏感信息的 `idempotencyKey`（去除首尾空白后最多 256 个字符）。单步审计默认关闭。实际执行后可写一条本地记录，包括预览动作和目标解析失败；试运行、预检拒绝、重放均不写入。查看 `evidence.auditRecorded` 和 `auditId`；重放时可通过 `evidence.sourceAuditId` 找到原记录。

启用 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1` 后，在同一运行时目录调用 `audit.query`，进程重启后仍可查询：

```json
{"action":"automation.step","idempotencyKey":"preview-42","includeSummary":true,"evidenceLevel":"standard"}
```

检查 `summary.failedStep`、`actionDispatched`（null 表示未知）和 `windowEffectPossible`（可能唤醒窗口或改变窗口状态）。记录不含目标和动作参数，也不会恢复内存中的重放缓存。查不到记录或写入失败都不能证明可以安全重试。

用 `audit.query` 查看指定一小时的记录：包含起点 `since`，不含终点 `before`。两个时间参数都可单独使用。

```json
{"since":"2026-05-30T09:00:00+08:00","before":"2026-05-30T10:00:00+08:00","evidenceLevel":"standard"}
```

当 `scanTruncated=true` 时，即使当前页为空，也要保留原时间范围并将 `nextCursor` 作为 `cursor` 继续查询。工作流预检会检查时间范围和游标格式，执行查询时才会核对游标与日志是否匹配。

## 读取剪贴板文本

默认调用 `clipboard.get` 只返回元数据。先检查 `summary.clipboard.textAvailable`：false 表示 Windows 没有提供 Unicode 文本格式；true 且 `length=0` 表示文本为空。长度为零不代表剪贴板里没有其他格式的数据。

需要正文时，传入 `{"includeText":true,"maxChars":2000,"evidenceLevel":"standard"}`，读取 `data.clipboard.text`。`length`、`maxChars` 和 `returnedLength` 分别表示原文长度、上限和返回长度，单位均为 UTF-16 代码单元。遇到代理对边界会缩短前缀，例如 `A😀B` 在上限为 2 时返回 `A`，`returnedLength=1`、`truncated=true`。`truncated` 只说明读取时是否截短；默认摘要还可能将正文缩为 `textPreview`。

`summary.clipboard.sequenceNumber` 返回非零 32 位序号，不可用时为 `null`。序号在文本读取／呈现完成后、剪贴板仍打开时采样。显式启用剪贴板写入后，将该值作为 `clipboard.set.expectedSequenceNumber`，同时提供 `text`。序号已变化或未知时，在清空前拒绝写入（`sequenceMatched=false`、`clipboardEmptied=false`、`wroteText=false`、`dispatched=false`）。必须重新读取并确认当前剪贴板，再选择新的期望序号；不得静默刷新序号后重试。省略此字段保持原有无条件替换行为。

这是一次写入前的版本检查，不是长期锁或内容相等判断。序号可能回绕，延迟呈现可能推迟递增，其他应用也可能在调用结束后更新剪贴板。条件写入成功时返回 `expectedSequenceNumber`、`observedSequenceNumber` 和 `sequenceMatched=true`；observed 值描述替换**之前**的检查，不能作为下一次写入的序号。

从 `clipboard.get` 取得已知非零基线后，执行明确授权的 Copy 操作，再调用 `observe.waitFor({"condition":"clipboard_changed","sinceSequenceNumber":123,"timeoutMs":3000,"intervalMs":100})`，用实际基线替换示例序号。等待仅采样版本，不打开剪贴板、不读取／呈现正文、不复制、不写入或清空。截止前取得不同的非零序号时返回 `conditionVerified=true`、`sinceSequenceNumber`、`observedSequenceNumber` 和 `attempts`；零／不可用直接失败，未变化则超时。不接受 query、窗口／session 范围、其他状态期望或视觉参数；其他 condition 拒绝 `sinceSequenceNumber`。

版本变化不证明来源应用、Copy 成功或文本可读；随后必须显式 `clipboard.get` 并检查状态，序号回绕和延迟呈现限制仍适用。workflow 同 key 重放不重新采样，不能确认当前剪贴板；新观察必须使用新 key。`automation.step.verify.expected` 不支持剪贴板等待。

## 显式授权的组合快捷键

前台系统输入可使用 `action.interact`：`{"action":"hotkey","executionMode":"intrusive","combo":"Ctrl+Shift+S","windowHandleHash":"<windowHandleHash>"}`。仍须满足既有确认、reason 和包含 `keyboardInput` 的 `expectedImpact`；拒绝后不得自动补确认。auto/semantic 不回退到系统输入。

`combo` 和 `keys` 只能二选一。组合包含 2–5 键：不同修饰键家族（Ctrl、Alt、Shift、Win 及支持的别名）在前，末尾恰有一个支持的非修饰键。按指定顺序按下、逆序释放。拒绝 `targetId`；可选窗口哈希只在派发前核对前台窗口，不激活窗口或验证控件焦点。未指定哈希时发往当前焦点。OEM 标点依赖当前键盘布局。

派发前采样请求键及所有修饰键，观察到按住状态即停止输入。`keyStateSampledCount` 和 `keysObservedDown` 仅描述非原子采样，不证明全局状态已知；零值也可能来自不可访问的桌面。`inputStateVerified` 始终为 false。SendInput 部分插入时保持失败，并仅尝试一次逆序释放全部请求键的批次。原始 `inputEventsRequested`／`inputEventsInserted` 与清理 `cleanupInputEventsRequested`／`cleanupInputEventsInserted`、`cleanupDispatchAcknowledged` 和 `pendingReleaseCount` 分开保留。零插入不发送清理。清理确认不改变原动作失败，不证明按键已释放。不得自动重放，继续前须检查应用和键盘状态；完整插入也仍为 `verified=false`。

## 管理命令的后代进程

`exec.run` 默认使用 `processScope=direct_child`，超时仅终止直接子进程。命令及其后代不得超出本次调用存活时，显式选择 Windows 专用的 `owned_tree`。进程以暂停状态创建，加入本次独占的 Job 并确认归属后才恢复运行；归属确认失败时不回退到无管理执行。

```json
{"argv":["cmd.exe","/D","/C","echo ready"],"processScope":"owned_tree","timeoutMs":5000}
```

直接子进程退出即结束命令主体，即使退出码为 0，也会终止 Job 内剩余进程；超时或等待失败同样执行清理。只有 Job 为空（`remainingOwnedProcesses=0`）且确认直接子进程退出，才返回 `treeCleanupCompleted=true`，终止 API 的 acknowledgement 不代表清理完成。命令结束后最多轮询清理状态 1500 ms，因此总耗时可超过 `timeoutMs`。未确认清理完成时不得成功；原始超时、非零退出错误保持优先，并保留清理诊断。摘要 evidence 与 audit 仅保留结构化清理状态，不记录 argv 或输出。创建进程后工作流失败，同一缓存幂等键不得再次启动命令。

管理范围仅包括本次 Job 的成员，不涉及既有应用或通过外部代理创建的进程；这不是沙箱，也不会撤销已产生的影响。需要常驻的应用继续使用默认 scope。构建需要 Rust 1.100 或更新版本。

## 运行时控制

- 未提供 requestKey 时，observe.start 回执丢失后不要自动重试：每次成功调用都会新建会话，达到容量上限时可能淘汰其他会话。提供 requestKey 后，只能使用相同 key 和等价参数重试；key 在当前运行时内有效，并在会话或已跟踪的原生清理租约仍存在时保持绑定。若清理未确认且没有可用重试租约，key 将保持绑定至原 TTL 到期；运行时重启后不保留。tools/list 将 observe.start、observe.snapshot、observe.events 和 observe.stop 标记为 destructiveHint=true，涵盖会话及其有界缓冲区的变更，包括取走原生信号。
- observe.events 的 missedEvents 表示从请求游标（默认 0）起已被淘汰的事件数，droppedEvents 表示会话缓冲区累计淘汰数。missedEvents 大于 0 时，先刷新快照再依赖增量变化，使用 nextCursor 续读。
- 原生事件读取失败时，使用原游标和 cachedOnly=true、refresh=false 重试 observe.events。该模式只读已缓存事件，不取走待处理的原生信号。使用 standard 证据级别读取原始事件，读完该页后再推进游标。
- 只查看缓存窗口、保留待处理的 UIA 信号时，调用 observe.snapshot，设置 cachedOnly=true 和 evidenceLevel=standard。省略 refresh 和 includeFrameDiff 或将两者设为 false。使用 knownWindows 前先检查 stalenessMs 和 windowSummaryComplete。默认情况下，仅设 refresh=false 仍会取走原生信号。
- `WINDOWS_CONTROL_MCP_PROFILE` 默认是 `manual`。向 `capabilities.list` 传入 `{"includeHidden":true}`，在 `summary.optionalTools["workflow.run"]` 等条目中查看工具当前是否可见（`enabled`）和开关名称（`enableEnv`）。查询不会启用任何工具。
- 浏览器 DOM 目标使用 WINDOWS_CONTROL_MCP_DOM_CDP_URL。系统输入需要明确授权的 intrusive 路径，失败后不会重放。
- dom.find 和 DOM 类型的 target.resolve 在定位时同时检查全部非空页面条件。pageId 精确匹配，pageUrl 和 pageTitle 区分大小写、按子串匹配。直连页面 WebSocket 只检查当前连接的页面，不切换标签页。条件不符返回 dom_page_not_found；无法通过 Target.getTargetInfo 确认页面时返回 dom_page_info_unavailable，可改用本机 HTTP 端点的 /json/list。两者均不查询元素。直连时若未指定页面条件，返回的 direct 是占位符，不是可用于筛选的页面 ID。
- target.resolve 和 automation.step.resolve 可选用来自有效 observe.start 会话的 sessionId。会话必须带有明确的 windowHandleHash 提示；非 DOM 解析使用该提示，在路由或存储前拒绝冲突的显式哈希，且不会读取事件或延长会话 TTL。DOM 目标不支持 sessionId。会话缺失或过期返回 target_not_found；会话没有窗口提示返回 validation_failed。
- DOM 的 targetId 只在当前运行实例中有效。页面端点、页面 ID、选择器、文本和角色分别参与定位，CSS 和文本中的冒号不会混淆字段。DOM 脚本操作会重新查找当前匹配项，不绑定固定节点。重启或页面跳转后请重新定位。
- 选择 UIA 容器内的选项时，action.select 的 value 或 isolation.session select 的 text 必须是非空白的完整名称。若多个可选项同名，返回 ambiguous_target；搜索未完成也不会执行选择。可直接定位要选的列表项，此时不再按名称搜索。若容器已展开，请先核对当前状态。
- 对 DOM 目标，action.setValue 只写入可编辑的原生输入框和文本区。单选下拉框使用 action.select。禁用控件也会拒绝 action.click。上述拦截返回 unsupported_target 和 dispatched=false，domActionBlockedReason 标明 disabled、read_only 或 unsupported_control。
- 原生 input 需要能原样保留传入的字符串，例如数字框用 1234 而非 1,234。若浏览器会清空或改写该值，action.setValue 返回 validation_failed、domActionBlockedReason=value_would_change 和 dispatched=false，保留原值且不触发 input/change 事件。此检查不代替应用校验，也不确认已保存。
- Win32 后台 typeText 把每个 CRLF、CR 或 LF 作为一个回车字符发送，不额外模拟按键。要按回车键，请使用 pressKey。向 Unicode 窗口按顺序发送 UTF-16 字符消息，支持表情和扩展汉字。入队成功不代表文本已写入，部分发送后请先检查控件内容。
- DOM 脚本、UIA 操作或 Win32 后台消息失败时，若动作已派发或可能已派发，返回 error.recoverable=false。不要重复执行，请检查目标状态及待释放的按键或按钮。automation.step 仅核验失败时，检查 actionResult.evidence.dispatched，只重试观测。截图失败不会撤销点击。
- 对未指定 x/y 的 DOM 指针操作，action.interact 在输入前和每次按下前检查原中心点是否仍命中当前查询匹配的元素或其子元素。domHitTestPhase 和 domHitTestMatched 记录最后一次检查。检查失败会停止后续输入；若 dispatched=null，移动或第一次点击可能已经发生，应检查页面，不要重放。检查与输入并非原子操作，也不能证明节点身份未变。显式 x/y 是视口坐标，不做此检查。
- action.interact 使用 executionMode=intrusive 时，先核对影响，再提供 acknowledgeIntrusive=true、reason 和 expectedImpact 数组。click 须包含 "pointerClicked"，typeText、pressKey 和 hotkey 须包含 "keyboardInput"。遇到 intrusive_ack_required 时，复核已声明的影响，不要覆盖已有列表、自动补确认或自动重试。
- 系统键盘输入不能指定控件。action.interact 的 intrusive typeText、pressKey 和 hotkey 拒绝 targetId；如需操作特定控件，请使用支持该控件的语义操作。只指定 windowHandleHash 时，在 SendInput 前检查前台窗口，不会切换焦点。keyboardForegroundMatched 为 false（不匹配）或 null（无法读取）时不发送按键；为 true 也不证明控件有焦点或收到了输入。检查与发送并非原子操作。未指定窗口时，输入仍发往当前焦点。
- action.interact 的 intrusive 点击只支持屏幕像素坐标下的左键。DOM 目标须显式提供屏幕坐标 x 和 y。其他按键、客户区坐标或仅有 DOM 边界时，在请求授权或移动光标前返回 validation_failed。
- intrusive 点击如有显式指定或目标绑定的 windowHandleHash，在移动前和发送鼠标按键前分别核对物理屏幕点命中的顶层窗口。pointerWindowMatched 为 false（不匹配）或 null（无法读取）时不点击。此时 pointerWindowCheckPhase 为 before_move 表示尚未移动，为 before_click 表示光标可能已经移动，请勿自动重放。核对与点击并非原子操作，匹配也不证明具体控件收到输入。
- Win32 系统输入在移动后检查光标位置。读取失败或坐标不符时不发送点击；检查与点击并非原子操作。inputEventsRequested 和 inputEventsInserted 统计 SendInput 事件数，不是字符数。部分分发返回 dispatched=null；分发完成后回读失败仍保留 dispatched=true。两者均不能证明应用达到了预期结果。遇到这两种失败时，先检查目标及按键状态，不要重复执行。
- window.isolation 管理虚拟桌面归属，不会创建隔离执行平面。隐藏工具 isolation.session 需要 WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1；显式 startWorker 还需要 exec 确认和 reason。它在自有非输入桌面和关闭时终止的 Job 中执行有限且依赖应用兼容性的捕获与 UIA 操作。它不会切换桌面、提供系统输入或消息回退，不保证兼容任意应用，也不是安全边界。关闭自有隔离会话并停止观察会话；原生回调移除未确认时，检查清理证据并用同一 sessionId 重试 observe.stop，会话过期后也可重试。TTL 清理回执单独保存在 ttlCleanup 中，包含派发确认及可用的前台/光标观测；它不会替换 lastOperation，也不会伪造调用方请求。后续 inspect 会报告 cleanupAttempted=false；TTL 清理成功后的重复 close 也会报告该值。TTL 清理失败仍可检查，并可由显式 close 重试。已封存会话拒绝 launch 时会报告 cleanupAttempted=false，并保留原 cleanupReason 与 ttlCleanup；只有显式 close 会重试清理。
- window.isolation 的 move_to_desktop 要求 desktopId 为 8-4-4-4-12 位十六进制 UUID，可带一对花括号。移动已派发或派发情况不明时，报错不代表窗口没移动。请用原 windowHandleHash 执行 action=inspect 核对当前归属，不要自动重试移动。
- isolation.session 丢失回执、操作已派发或可能已派发、唤醒窗口后捕获失败时，返回 error.recoverable=false，请勿自动重放。用 sessionId 执行 inspect，对照 lastOperation.requestId 和失败请求的 requestId。检查排队过期记录时，不传 sessionId 运行 inspect，按 requestId 查 expiredRequestReceipts。只有 requestExpiredBeforeExecution=true 才能确认执行前过期；找不到记录不能据此推断未执行。
