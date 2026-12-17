# Changelog

版本记录按仓库真实版本与提交整理；历史版本由本次补录，不表示当时已发布。日期取自源码提交，GitHub Release 发布时间取自实际发布。
历史版本未在本轮重新构建或验收。此记录保留提交说明，能力以对应版本的源码与实际应用验收为准。所有 Releases 均不附上传的构建包。

## [0.10.243](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.243)

- Character Map 验收在启动失败时，于清理前保留发现的窗口哈希／线程、进程身份、应用版本、启动读取记录及原生状态读回结果；状态读回错误与原始启动失败、清理回执分别保留。
- 清理后的前台恢复仅表示外层端点恢复，不覆盖启动阶段已记录的前台变化。现有中止条件保持有效。三语 README 同步版本与源码安装标签。

验证：

- 单并发工作区 all-targets Clippy（`-D warnings`）、842 项库／二进制测试及 MCP stdio 生命周期 6 个场景通过；仓库与发布约束检查均无问题。
- 真实 Character Map 首次验收在隐藏启动阶段观察到前台变化，中止并清理，未进入捕获或交互；修改后的实测启动通过，基线及遮挡捕获均交付 WGC 图像，但遮挡捕获期间物理光标端点变化 2 像素，验收再次中止并清理。两次失败均保留，未确定变化原因，未将后一次启动通过解释为先前问题已修复。
- 本轮没有派发语义／兼容后台交互，未验证预期应用结果或最小化唤醒；工具捕获保持 `dispatched=false`、`verified=false`。新启动失败回执分支未被修改后的实测动态覆盖，遮挡内容比较未执行；不承诺任意应用或窗口仍最小化时的前台等价交互。
- 仅发布源码 Release 说明，不打包、不上传构建产物。

[完整变更](https://github.com/domidoremi/windows-control-mcp/compare/v0.10.242...v0.10.243)

## [0.10.242](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.242)

- 自有隔离桌面夹具在其绘制线程关闭 GDI 绘制批处理，并记录原值、当前值及父窗口／标签绘制回调；保留原批处理模式用于诊断对照。此设置仅作用于受控夹具，不改变生产捕获器或其他应用。
- 验收帧比较发现尺寸或 RGBA 变化时，记录用于该次比较的原始 IPC PNG，不重新捕获。只读拒绝后的日志保留完整比较结果，尺寸断言在诊断输出后执行。
- 三语 README 同步版本和源码安装标签，保持每份 125 行。

验证：

- 单并发工作区 all-targets Clippy（`-D warnings`）通过；842 项库／二进制测试全部通过。PNG 留存回归修复前失败、修复后通过，最终版本 5 项比较用例通过，包含保留 PNG 解码后的尺寸与 RGBA 一致性检查。
- 最终默认自有隔离桌面集成验收通过：动作收到派发 ACK、观察到帧变化，独立标题／标记及语义状态读回匹配；工具仍为 `verified=false`。窗口唤醒／状态变化、前台／物理光标端点与关闭回执均保留，清理后作业内进程为 0。
- 原批处理模式诊断先后有 2 次失败，分别出现只读操作前 5371 个、稳定帧比较 424 个变化像素；后续 1 次完整通过。失败日志保留，未确定旧失败的唯一原因，也未将对照通过解释为持续稳定。最终成功实测未动态覆盖帧差异时的 PNG 留存分支。
- core、agent lifecycle 和 MCP stdio 生命周期（6 个场景）验收通过。Magpie 资源库本机部署后，版本、完整能力配置及 35 个可见工具读回匹配，设置窗口 WGC 只读捕获生成非黑屏图像；捕获仍为 `verified=false`。未执行新的真实应用交互验收，未验证连续会话保持，不承诺任意应用或窗口仍最小化时的前台等价交互。
- 仅发布源码 Release 说明，不打包、不上传构建产物。

[完整变更](https://github.com/domidoremi/windows-control-mcp/compare/v0.10.241...v0.10.242)

## [0.10.241](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.241)

- `PrintWindow` 工作进程返回通过协议身份检查的错误后，立即保留完整的 `printWindowWorker.workerReportedError`（代码、消息和原始 payload）；后续 IPC、退出超时或非零退出仍保留为主错误。
- 预算实测在断言前记录原始错误与 `WM_PRINT` 计数，避免失败时丢失诊断；同步三语结果契约。

验证：

- 工作区 all-targets Clippy（`-D warnings`）通过；工作进程回归组 30 项通过。新增 2 项回归修复前失败、修复后通过，覆盖错误回执后的退出超时和非零退出。
- 库／二进制测试初跑 836 项通过、6 项因独立工作进程版本不匹配失败；重建本地验证程序后，受影响的 6 项全部通过，共完成 842 项唯一测试的通过验证。首次失败日志保留。core、agent lifecycle 和 MCP stdio 生命周期验收通过。
- 自有隔离桌面集成验收未通过：在缺失项搜索前检测到帧变化，后续步骤中止。此前 1 次语义调用收到派发 ACK，观察到帧变化，独立标题及标记读回匹配；工具仍为 `verified=false`。失败与前台／光标端点观测、关闭及进程清理回执均保留，未确定帧变化原因。
- 暂停窗口所有者消息的夹具返回有界超时且未交付帧；该验收不证明暂停消息循环时能够捕获完整内容。未验证连续会话保持，不承诺任意应用或窗口仍最小化时的前台等价交互。
- 仅发布源码 Release 说明，不打包、不上传构建产物。

[完整变更](https://github.com/domidoremi/windows-control-mcp/compare/v0.10.240...v0.10.241)

## [0.10.240](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.240)

- 后台 Win32 消息在准备、逐项派发和释放清理时保留预检窗口的线程/进程身份；身份检查失败阻止相应发送，保留部分派发与清理状态。检查为采样，不能证明 HWND 代次或原子性。
- 原生事件读取失败时保留请求的缓存事件页、历史窗口/帧回执与游标边界，并保留原始错误。
- 精简英、中、日三份 README，使用通用路径示例与固定版本源码安装；新增可追溯 CHANGELOG。

验证：

- 工作区 all-targets Clippy（`-D warnings`）通过；本轮 6 项新增回归通过。完整工作区测试为 827 项通过、13 项失败，未标记为全绿。
- 13 项失败包括 6 项唤醒/捕获/会话保护中断、3 项 PrintWindow 生命周期问题、3 项 UIA 会话验收失败和 1 项原因未定的预算断言；未将其归因于本轮修复。
- 自有窗口实测仅执行 1 次后台消息：收到派发 ACK、观察到像素变化，且独立应用状态读回符合预期；工具仍返回 `verified=false`。全生命周期的物理光标/最后输入保护验收失败，严格后台验收未通过。
- 按应用验证能力边界；不承诺任意应用或窗口仍最小化时的前台等价交互。

[完整变更](https://github.com/domidoremi/windows-control-mcp/compare/v0.10.239...v0.10.240)

## [0.10.239](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.239) · 历史补录

提交时间：`2026-12-17T03:37:32+09:00` · [源码 `16f9ba2`](https://github.com/domidoremi/windows-control-mcp/commit/16f9ba2eb8aa6177283c35e249008e4553c59d38) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/07a3d409c89b75cbff802fdb36161f9d3284aef1...16f9ba2eb8aa6177283c35e249008e4553c59d38)

- fix(observe): 保留摘要窗口回执及原生读取失败分页 ([`d5e380d`](https://github.com/domidoremi/windows-control-mcp/commit/d5e380d22549b7e5295c7ead32a99dc6eccb9af5))
- docs(observe): 同步窗口回执契约并更新至 0.10.239 ([`16f9ba2`](https://github.com/domidoremi/windows-control-mcp/commit/16f9ba2eb8aa6177283c35e249008e4553c59d38))

## [0.10.238](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.238) · 历史补录

提交时间：`2026-12-17T02:24:54+09:00` · [源码 `07a3d40`](https://github.com/domidoremi/windows-control-mcp/commit/07a3d409c89b75cbff802fdb36161f9d3284aef1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4733c949f028aff830be2b3140f5ef3995037e0f...07a3d409c89b75cbff802fdb36161f9d3284aef1)

- fix(observe): 保留不同身份失败后的当前帧基线 ([`aa3e368`](https://github.com/domidoremi/windows-control-mcp/commit/aa3e3687ddec0181583b318529a1b6a8fd60bb57))
- docs(observe): 同步帧失败身份契约并更新至 0.10.238 ([`07a3d40`](https://github.com/domidoremi/windows-control-mcp/commit/07a3d409c89b75cbff802fdb36161f9d3284aef1))

## [0.10.237](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.237) · 历史补录

提交时间：`2026-12-17T01:09:42+09:00` · [源码 `4733c94`](https://github.com/domidoremi/windows-control-mcp/commit/4733c949f028aff830be2b3140f5ef3995037e0f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a7adbf3cb0b4a56ae707539ad6d72611d127cb11...4733c949f028aff830be2b3140f5ef3995037e0f)

- test(charmap): 拆分独立后台控制验收场景 ([`82c26d5`](https://github.com/domidoremi/windows-control-mcp/commit/82c26d5ea7497c0e7723782835a2ee97c5d3297d))
- docs(validation): 同步专项验收边界并更新至 0.10.237 ([`4733c94`](https://github.com/domidoremi/windows-control-mcp/commit/4733c949f028aff830be2b3140f5ef3995037e0f))

## [0.10.236](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.236) · 历史补录

提交时间：`2026-12-17T00:22:34+09:00` · [源码 `a7adbf3`](https://github.com/domidoremi/windows-control-mcp/commit/a7adbf3cb0b4a56ae707539ad6d72611d127cb11) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/56cf4f7855e13cc79bce3e92334de6f96faaa408...a7adbf3cb0b4a56ae707539ad6d72611d127cb11)

- test(uia): 保留状态等待失败后的清理与会话证据 ([`5a55928`](https://github.com/domidoremi/windows-control-mcp/commit/5a559283ce63c64752fefaa7869bde7f5ff081b5))
- docs(validation): 同步失败清理契约并更新至 0.10.236 ([`a7adbf3`](https://github.com/domidoremi/windows-control-mcp/commit/a7adbf3cb0b4a56ae707539ad6d72611d127cb11))

## [0.10.235](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.235) · 历史补录

提交时间：`2026-12-16T22:06:40+09:00` · [源码 `56cf4f7`](https://github.com/domidoremi/windows-control-mcp/commit/56cf4f7855e13cc79bce3e92334de6f96faaa408) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f19fd56bfb4bab855d59b2509e38e9d892f8160a...56cf4f7855e13cc79bce3e92334de6f96faaa408)

- feat(observe): 新增独立的 UIA Toggle 状态等待 ([`07aaaf0`](https://github.com/domidoremi/windows-control-mcp/commit/07aaaf0d2ede12cf399bf9d51cb6cdcbcee79db1))
- test(charmap): 保留点击回执并独立等待 Toggle 状态 ([`955e6c4`](https://github.com/domidoremi/windows-control-mcp/commit/955e6c49af5e08c199f9fa7445a0942688a44a9f))
- chore(contracts): 同步三语状态等待契约并升级至 0.10.235 ([`56cf4f7`](https://github.com/domidoremi/windows-control-mcp/commit/56cf4f7855e13cc79bce3e92334de6f96faaa408))

## [0.10.234](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.234) · 历史补录

提交时间：`2026-12-16T20:17:55+09:00` · [源码 `f19fd56`](https://github.com/domidoremi/windows-control-mcp/commit/f19fd56bfb4bab855d59b2509e38e9d892f8160a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/050909778f0c71790c281566e20e87f85ba849f9...f19fd56bfb4bab855d59b2509e38e9d892f8160a)

- test(smoke): 增加字符映射表后台控制验收 ([`c273673`](https://github.com/domidoremi/windows-control-mcp/commit/c273673924dbd54c2b2262757d342689fb2c8b1f))
- chore(version): 同步 0.10.234 和三语应用验收契约 ([`f19fd56`](https://github.com/domidoremi/windows-control-mcp/commit/f19fd56bfb4bab855d59b2509e38e9d892f8160a))

## [0.10.233](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.233) · 历史补录

提交时间：`2026-12-16T18:47:03+09:00` · [源码 `0509097`](https://github.com/domidoremi/windows-control-mcp/commit/050909778f0c71790c281566e20e87f85ba849f9) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7cdde72da1cd0e6718152d3252b8aa4000227d6d...050909778f0c71790c281566e20e87f85ba849f9)

- fix(ocr): 向外取整原生文字边界 ([`98b5fd3`](https://github.com/domidoremi/windows-control-mcp/commit/98b5fd3cf2d0dd99084e675bd8ca4f0866692116))
- chore(version): 同步 0.10.233 和三语 OCR 契约 ([`0509097`](https://github.com/domidoremi/windows-control-mcp/commit/050909778f0c71790c281566e20e87f85ba849f9))

## [0.10.232](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.232) · 历史补录

提交时间：`2026-12-16T16:48:32+09:00` · [源码 `7cdde72`](https://github.com/domidoremi/windows-control-mcp/commit/7cdde72da1cd0e6718152d3252b8aa4000227d6d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/902501fc906a83e75cbbae3e349f24ea79dd0ebb...7cdde72da1cd0e6718152d3252b8aa4000227d6d)

- fix(scroll): 保留 Win32 后台滚轮失败增量 ([`c399484`](https://github.com/domidoremi/windows-control-mcp/commit/c399484e19515a65c38119fe3f15d7928e865bbe))
- chore(version): 同步 0.10.232 和三语滚轮契约 ([`7cdde72`](https://github.com/domidoremi/windows-control-mcp/commit/7cdde72da1cd0e6718152d3252b8aa4000227d6d))

## [0.10.231](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.231) · 历史补录

提交时间：`2026-12-16T14:18:15+09:00` · [源码 `902501f`](https://github.com/domidoremi/windows-control-mcp/commit/902501fc906a83e75cbbae3e349f24ea79dd0ebb) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/39d1f729fb65de1f9f4df7ba5259b357b7663961...902501fc906a83e75cbbae3e349f24ea79dd0ebb)

- fix(dom): 要求 CDP 输入应答有效后才确认 ([`4b59c88`](https://github.com/domidoremi/windows-control-mcp/commit/4b59c889d6aead88999c2d6c05ff538daf194236))
- chore(version): 同步 0.10.231 和三语 CDP 应答契约 ([`902501f`](https://github.com/domidoremi/windows-control-mcp/commit/902501fc906a83e75cbbae3e349f24ea79dd0ebb))

## [0.10.230](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.230) · 历史补录

提交时间：`2026-12-16T12:55:55+09:00` · [源码 `39d1f72`](https://github.com/domidoremi/windows-control-mcp/commit/39d1f729fb65de1f9f4df7ba5259b357b7663961) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d168f964c5dd4dca0c47747bfc1db52b53d03d5d...39d1f729fb65de1f9f4df7ba5259b357b7663961)

- fix(dom): 保留失败的 CDP 滚动增量 ([`bc1d117`](https://github.com/domidoremi/windows-control-mcp/commit/bc1d117a0eb9cf2eeb484abc0b971b106ba0fda1))
- chore(version): 同步 0.10.230 和 CDP 滚动契约 ([`39d1f72`](https://github.com/domidoremi/windows-control-mcp/commit/39d1f729fb65de1f9f4df7ba5259b357b7663961))

## [0.10.229](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.229) · 历史补录

提交时间：`2026-12-16T12:25:59+09:00` · [源码 `d168f96`](https://github.com/domidoremi/windows-control-mcp/commit/d168f964c5dd4dca0c47747bfc1db52b53d03d5d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1be8139ee3bbe5dac19533fdcf5c8cee800219ae...d168f964c5dd4dca0c47747bfc1db52b53d03d5d)

- fix(window): 保留唤醒稳定检查时的最小化状态 ([`e91490c`](https://github.com/domidoremi/windows-control-mcp/commit/e91490ca831dbf198aebd1a68bef7d62a242ff77))
- fix(isolation): 保留工作进程的唤醒稳定检查回执 ([`1088f37`](https://github.com/domidoremi/windows-control-mcp/commit/1088f373a542bd6c369951b062a848fd5f8b5bf3))
- chore(version): 同步 0.10.229 和三语唤醒状态契约 ([`d168f96`](https://github.com/domidoremi/windows-control-mcp/commit/d168f964c5dd4dca0c47747bfc1db52b53d03d5d))

## [0.10.228](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.228) · 历史补录

提交时间：`2026-12-16T12:02:44+09:00` · [源码 `1be8139`](https://github.com/domidoremi/windows-control-mcp/commit/1be8139ee3bbe5dac19533fdcf5c8cee800219ae) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3175986620751d529e11eba6068cee5d6ee7ad43...1be8139ee3bbe5dac19533fdcf5c8cee800219ae)

- fix(input): 保留唤醒后阻止派发的最小化复查结果 ([`85a8423`](https://github.com/domidoremi/windows-control-mcp/commit/85a84232e50ec2fc8aeeb8397f8b95d8fdd46aca))
- fix(observe): 在增量帧事件和历史回执中保留未派发状态 ([`650ce32`](https://github.com/domidoremi/windows-control-mcp/commit/650ce322c83e8a7e9b5efed96c6a7aad46ef4e33))
- chore(version): 同步 0.10.228 和三语唤醒复查及帧回执契约 ([`1be8139`](https://github.com/domidoremi/windows-control-mcp/commit/1be8139ee3bbe5dac19533fdcf5c8cee800219ae))

## [0.10.227](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.227) · 历史补录

提交时间：`2026-12-16T10:53:10+09:00` · [源码 `3175986`](https://github.com/domidoremi/windows-control-mcp/commit/3175986620751d529e11eba6068cee5d6ee7ad43) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b3c050bbb29090c1a6f0a5c66c44a0b7d2306c8a...3175986620751d529e11eba6068cee5d6ee7ad43)

- fix(input): 唤醒前拒绝超出消息范围的滚轮增量 ([`32916d0`](https://github.com/domidoremi/windows-control-mcp/commit/32916d05f9dc25ac99e25cbf52469af143c2bf47))
- fix(isolation): 清除归档查询继承的部分派发标记 ([`ccaad3f`](https://github.com/domidoremi/windows-control-mcp/commit/ccaad3f88145a61721232af7fc34aa57eef3b349))
- chore(version): 同步 0.10.227 和三语滚轮及归档回执契约 ([`3175986`](https://github.com/domidoremi/windows-control-mcp/commit/3175986620751d529e11eba6068cee5d6ee7ad43))

## [0.10.226](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.226) · 历史补录

提交时间：`2026-12-16T10:26:32+09:00` · [源码 `b3c050b`](https://github.com/domidoremi/windows-control-mcp/commit/b3c050bbb29090c1a6f0a5c66c44a0b7d2306c8a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/da5fe8dbbd62b46f39001d489a564714fc627d9e...b3c050bbb29090c1a6f0a5c66c44a0b7d2306c8a)

- fix(observe): 独立记录跨路由的 WGC 旧帧 ([`130a76f`](https://github.com/domidoremi/windows-control-mcp/commit/130a76feb8793ff6739056e808020ea3e51d74ea))
- chore(version): 同步 0.10.226 和三语帧等待契约 ([`b3c050b`](https://github.com/domidoremi/windows-control-mcp/commit/b3c050bbb29090c1a6f0a5c66c44a0b7d2306c8a))

## [0.10.225](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.225) · 历史补录

提交时间：`2026-12-16T09:51:36+09:00` · [源码 `da5fe8d`](https://github.com/domidoremi/windows-control-mcp/commit/da5fe8dbbd62b46f39001d489a564714fc627d9e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ae097a8cca3589bfabad5d15963a89ee755d588d...da5fe8dbbd62b46f39001d489a564714fc627d9e)

- test(isolation): 限定滚动后的重绘范围并记录标签帧差 ([`67196f6`](https://github.com/domidoremi/windows-control-mcp/commit/67196f61e73839f48a5ec750b1366305fe5107c7))
- chore(version): 同步 0.10.225 和三语隔离验收契约 ([`da5fe8d`](https://github.com/domidoremi/windows-control-mcp/commit/da5fe8dbbd62b46f39001d489a564714fc627d9e))

## [0.10.224](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.224) · 历史补录

提交时间：`2026-12-16T08:54:36+09:00` · [源码 `ae097a8`](https://github.com/domidoremi/windows-control-mcp/commit/ae097a8cca3589bfabad5d15963a89ee755d588d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/353e407430fa0844912a1a38be0dfd38f62267ae...ae097a8cca3589bfabad5d15963a89ee755d588d)

- fix(observe): 保留其他窗口失败采样前的帧基线 ([`f63d538`](https://github.com/domidoremi/windows-control-mcp/commit/f63d538a2301b3c659f1288493052c1870d4ceb9))
- chore(version): 同步 0.10.224 和三语帧基线契约 ([`ae097a8`](https://github.com/domidoremi/windows-control-mcp/commit/ae097a8cca3589bfabad5d15963a89ee755d588d))

## [0.10.223](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.223) · 历史补录

提交时间：`2026-12-16T08:13:18+09:00` · [源码 `353e407`](https://github.com/domidoremi/windows-control-mcp/commit/353e407430fa0844912a1a38be0dfd38f62267ae) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/0ea052532d33fcdc8e453b089404061b0d885ef3...353e407430fa0844912a1a38be0dfd38f62267ae)

- fix(interact): 拒绝空白目标标识并阻止整窗派发 ([`8e0beba`](https://github.com/domidoremi/windows-control-mcp/commit/8e0bebaa5144f4f6140b17e87a984efdf4ea5daa))
- chore(version): 同步 0.10.223 和三语交互目标契约 ([`353e407`](https://github.com/domidoremi/windows-control-mcp/commit/353e407430fa0844912a1a38be0dfd38f62267ae))

## [0.10.222](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.222) · 历史补录

提交时间：`2026-12-16T07:58:59+09:00` · [源码 `0ea0525`](https://github.com/domidoremi/windows-control-mcp/commit/0ea052532d33fcdc8e453b089404061b0d885ef3) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fc9f8b7b6a64c12a392bf8fcde2e1221d96fdf47...0ea052532d33fcdc8e453b089404061b0d885ef3)

- fix(observe): 保留唤醒前复查发现的窗口恢复 ([`3ad1b9d`](https://github.com/domidoremi/windows-control-mcp/commit/3ad1b9d8946d972aaba8fe797348dfe00862ef0e))
- chore(version): 同步 0.10.222 和三语唤醒观测契约 ([`0ea0525`](https://github.com/domidoremi/windows-control-mcp/commit/0ea052532d33fcdc8e453b089404061b0d885ef3))

## [0.10.221](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.221) · 历史补录

提交时间：`2026-12-16T07:44:58+09:00` · [源码 `fc9f8b7`](https://github.com/domidoremi/windows-control-mcp/commit/fc9f8b7b6a64c12a392bf8fcde2e1221d96fdf47) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c93d839456765ad7da8433e23dcd3106512f34fc...fc9f8b7b6a64c12a392bf8fcde2e1221d96fdf47)

- fix(capture): 保留内联截图读回结束时的会话观测 ([`16f98bf`](https://github.com/domidoremi/windows-control-mcp/commit/16f98bff30b3df704a43848a4bb53c577d924ce4))
- chore(version): 同步 0.10.221 和三语内联截图契约 ([`fc9f8b7`](https://github.com/domidoremi/windows-control-mcp/commit/fc9f8b7b6a64c12a392bf8fcde2e1221d96fdf47))

## [0.10.220](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.220) · 历史补录

提交时间：`2026-12-16T07:22:53+09:00` · [源码 `c93d839`](https://github.com/domidoremi/windows-control-mcp/commit/c93d839456765ad7da8433e23dcd3106512f34fc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e0f1b883b99aa7d616d1d76222d09ba9429fd262...c93d839456765ad7da8433e23dcd3106512f34fc)

- fix(isolation): PNG 编码失败时记录截图未交付 ([`a908554`](https://github.com/domidoremi/windows-control-mcp/commit/a908554685139f1882db49e9d8ac73b78b3ca19c))
- test(isolation): 在缺项搜索前独立比较列表帧并记录颜色分布 ([`5e10bbb`](https://github.com/domidoremi/windows-control-mcp/commit/5e10bbbebf18df8e98e43bab1e31eb187439aa96))
- chore(version): 同步 0.10.220 和三语隔离捕获契约 ([`c93d839`](https://github.com/domidoremi/windows-control-mcp/commit/c93d839456765ad7da8433e23dcd3106512f34fc))

## [0.10.219](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.219) · 历史补录

提交时间：`2026-12-16T07:07:25+09:00` · [源码 `e0f1b88`](https://github.com/domidoremi/windows-control-mcp/commit/e0f1b883b99aa7d616d1d76222d09ba9429fd262) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c2ba2cb547fa4e26531a499f3945a25fe8edbac9...e0f1b883b99aa7d616d1d76222d09ba9429fd262)

- fix(interact): 阻止把已解析的屏幕中心当作客户区坐标 ([`569d080`](https://github.com/domidoremi/windows-control-mcp/commit/569d0808dfe5b9a79e6520778db9994f4e74c048))
- chore(version): 同步 0.10.219 和三语后台坐标契约 ([`e0f1b88`](https://github.com/domidoremi/windows-control-mcp/commit/e0f1b883b99aa7d616d1d76222d09ba9429fd262))

## [0.10.218](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.218) · 历史补录

提交时间：`2026-12-16T06:48:31+09:00` · [源码 `c2ba2cb`](https://github.com/domidoremi/windows-control-mcp/commit/c2ba2cb547fa4e26531a499f3945a25fe8edbac9) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/024790e089ffbb98526cd64c292956457cd3e838...c2ba2cb547fa4e26531a499f3945a25fe8edbac9)

- fix(capture): 保留 PrintWindow 恢复 DPI 上下文失败前的读回状态 ([`5f7b261`](https://github.com/domidoremi/windows-control-mcp/commit/5f7b261cd8bbb7e2cd0884aa2cb3ae6640e9a32d))
- test(observe): 区分视觉等待提前结束和夹具命令失败 ([`f3c1fd2`](https://github.com/domidoremi/windows-control-mcp/commit/f3c1fd215faf20268a389c4d21c331ba075486cd))
- chore(version): 同步 0.10.218 和三语捕获与等待失败契约 ([`c2ba2cb`](https://github.com/domidoremi/windows-control-mcp/commit/c2ba2cb547fa4e26531a499f3945a25fe8edbac9))

## [0.10.217](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.217) · 历史补录

提交时间：`2026-12-16T06:25:19+09:00` · [源码 `024790e`](https://github.com/domidoremi/windows-control-mcp/commit/024790e089ffbb98526cd64c292956457cd3e838) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/32c79930e350448bfbb298f40e445d85a720f5b1...024790e089ffbb98526cd64c292956457cd3e838)

- fix(capture): 保留读回后拒绝交付的 PrintWindow 帧源尺寸 ([`e69976f`](https://github.com/domidoremi/windows-control-mcp/commit/e69976f45b035e66435e638f2737f126a8e9d22e))
- fix(observe): 保留最近完整视觉检查的重采样和清理记录 ([`4e29c2c`](https://github.com/domidoremi/windows-control-mcp/commit/4e29c2cccca1f414aaccbb4b701edbe327486ce0))
- test(isolation): 对照只读控件文字和连续帧深色像素 ([`8bba247`](https://github.com/domidoremi/windows-control-mcp/commit/8bba247e914166f72566a0a77ca1795510fdf5a6))
- chore(version): 同步 0.10.217 和三语读回失败契约 ([`024790e`](https://github.com/domidoremi/windows-control-mcp/commit/024790e089ffbb98526cd64c292956457cd3e838))

## [0.10.216](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.216) · 历史补录

提交时间：`2026-12-16T05:55:31+09:00` · [源码 `32c7993`](https://github.com/domidoremi/windows-control-mcp/commit/32c79930e350448bfbb298f40e445d85a720f5b1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/be01a8c85651f4a66a10aa753292c6d1cb08aab7...32c79930e350448bfbb298f40e445d85a720f5b1)

- fix(interact): 阻止向视觉基线期间最小化的目标派发消息 ([`990a63a`](https://github.com/domidoremi/windows-control-mcp/commit/990a63a8b70e298688a99275c3fb2b63a4091277))
- test(isolation): 核对连续帧的控件区域和恢复标记 ([`52c6636`](https://github.com/domidoremi/windows-control-mcp/commit/52c66364cf627216d07c6761cba7a27c21684d41))
- chore(version): 同步 0.10.216 和三语基线阻断契约 ([`32c7993`](https://github.com/domidoremi/windows-control-mcp/commit/32c79930e350448bfbb298f40e445d85a720f5b1))

## [0.10.215](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.215) · 历史补录

提交时间：`2026-12-16T05:17:52+09:00` · [源码 `be01a8c`](https://github.com/domidoremi/windows-control-mcp/commit/be01a8c85651f4a66a10aa753292c6d1cb08aab7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/049d66591e30ffeb9fbfd633e38f082ac98e5510...be01a8c85651f4a66a10aa753292c6d1cb08aab7)

- fix(interact): 按操作选择默认按钮并保留后台派发计划 ([`6e1bc36`](https://github.com/domidoremi/windows-control-mcp/commit/6e1bc3631cad15b4b6d797ce5bf643e66e21024e))
- fix(observe): 记录唤醒失败期间确认的中间最小化状态 ([`c50d264`](https://github.com/domidoremi/windows-control-mcp/commit/c50d264b26afa08d97272d2ab744521e042c6d6e))
- chore(version): 同步 0.10.215 和三语观察契约 ([`be01a8c`](https://github.com/domidoremi/windows-control-mcp/commit/be01a8c85651f4a66a10aa753292c6d1cb08aab7))

## [0.10.214](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.214) · 历史补录

提交时间：`2026-12-16T04:45:20+09:00` · [源码 `049d665`](https://github.com/domidoremi/windows-control-mcp/commit/049d66591e30ffeb9fbfd633e38f082ac98e5510) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ec569c4060ab9f58cc2e6c0c683f46581ba4d79c...049d66591e30ffeb9fbfd633e38f082ac98e5510)

- fix(interact): 阻止 UIA 将右键和中键误派为默认操作 ([`0836e11`](https://github.com/domidoremi/windows-control-mcp/commit/0836e11ddd1ac44d02df7d5091a43831e2a7d8a2))
- fix(isolation): 保留交互计划并核对滚动历史回执 ([`3917af9`](https://github.com/domidoremi/windows-control-mcp/commit/3917af9f6589dcba9d7da962b22cf2be50ef9dc8))
- chore(version): 同步 0.10.214 和三语交互契约 ([`049d665`](https://github.com/domidoremi/windows-control-mcp/commit/049d66591e30ffeb9fbfd633e38f082ac98e5510))

## [0.10.213](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.213) · 历史补录

提交时间：`2026-12-16T04:15:51+09:00` · [源码 `ec569c4`](https://github.com/domidoremi/windows-control-mcp/commit/ec569c4060ab9f58cc2e6c0c683f46581ba4d79c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/373d4bea945b25efb37e8446ef90d3e3c1ca4f90...ec569c4060ab9f58cc2e6c0c683f46581ba4d79c)

- fix(interact): 保留旧版 UIA 滚动失败时的请求计划 ([`5349aa4`](https://github.com/domidoremi/windows-control-mcp/commit/5349aa417ebca81fe60293dc14ff1febaf35d058))
- fix(window): 记录首次唤醒读回仍最小化的原因 ([`bb34096`](https://github.com/domidoremi/windows-control-mcp/commit/bb340961d5172aec54354a748b212e539a260ba9))
- fix(capture): 保留 WGC 异常尺寸并提前检查帧大小 ([`5bdb4bf`](https://github.com/domidoremi/windows-control-mcp/commit/5bdb4bf06cb23ac4443678c99759aba1abe3ae78))
- test(isolation): 分阶段保留调用和独立读回结果 ([`e2fd71a`](https://github.com/domidoremi/windows-control-mcp/commit/e2fd71a65b3abb76e6dff29a26e869899c39ad3f))
- chore(version): 同步 0.10.213 和三语失败回执契约 ([`ec569c4`](https://github.com/domidoremi/windows-control-mcp/commit/ec569c4060ab9f58cc2e6c0c683f46581ba4d79c))

## [0.10.212](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.212) · 历史补录

提交时间：`2026-12-16T03:30:44+09:00` · [源码 `373d4be`](https://github.com/domidoremi/windows-control-mcp/commit/373d4bea945b25efb37e8446ef90d3e3c1ca4f90) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c844df0ed7234a65662d37bfc78ff0867a4ffaf2...373d4bea945b25efb37e8446ef90d3e3c1ca4f90)

- fix(interact): 保留 UIA 滚动失败时的请求和部分派发证据 ([`145d89a`](https://github.com/domidoremi/windows-control-mcp/commit/145d89afc3903b7b31c350db550a452dea20f274))
- test(observe): 核对历史帧清理错误和读取时的会话观测 ([`2a7cd7a`](https://github.com/domidoremi/windows-control-mcp/commit/2a7cd7a411d0ac1f3bde9cd8480e2b7455683d21))
- test(isolation): 记录启动失败时的执行阶段和内存准入读数 ([`ede4e29`](https://github.com/domidoremi/windows-control-mcp/commit/ede4e295f05f1eeb41f8079f9f7dd5872caa0b9d))
- chore(version): 同步 0.10.212 和三语回执契约 ([`373d4be`](https://github.com/domidoremi/windows-control-mcp/commit/373d4bea945b25efb37e8446ef90d3e3c1ca4f90))

## [0.10.211](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.211) · 历史补录

提交时间：`2026-12-16T02:36:33+09:00` · [源码 `c844df0`](https://github.com/domidoremi/windows-control-mcp/commit/c844df0ed7234a65662d37bfc78ff0867a4ffaf2) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/2aa6212059d324edab152a8cb3a4b3f402d40ae3...c844df0ed7234a65662d37bfc78ff0867a4ffaf2)

- fix(observe): 保留视觉等待期间的 WGC 错误 ([`a3c1f1e`](https://github.com/domidoremi/windows-control-mcp/commit/a3c1f1e1ed2b340ba6d79b66ac9e9a31606e5ccb))
- fix(capture): 在 PNG 输出失败时保留原生帧诊断 ([`a9dd232`](https://github.com/domidoremi/windows-control-mcp/commit/a9dd2320755d2f19d485aadc54f49b76e9f68a2d))
- chore(version): 同步 0.10.211 和三语捕获回执契约 ([`c844df0`](https://github.com/domidoremi/windows-control-mcp/commit/c844df0ed7234a65662d37bfc78ff0867a4ffaf2))

## [0.10.210](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.210) · 历史补录

提交时间：`2026-12-16T01:43:06+09:00` · [源码 `2aa6212`](https://github.com/domidoremi/windows-control-mcp/commit/2aa6212059d324edab152a8cb3a4b3f402d40ae3) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/0fe8745d559daa3fcd5744da9a39e7c81efd4f98...2aa6212059d324edab152a8cb3a4b3f402d40ae3)

- fix(observe): 防止排队关闭覆盖 UIA 注册失败 ([`26331b4`](https://github.com/domidoremi/windows-control-mcp/commit/26331b4b572c5d1f679a717527b8393b8ce48ac6))
- fix(isolation): 在自有夹具启动失败时关闭会话并限制回执 ([`e8cd604`](https://github.com/domidoremi/windows-control-mcp/commit/e8cd60470e07ddade3ae5430ba33b672b9e86cd0))
- chore(version): 同步 0.10.210 和三语失败清理契约 ([`2aa6212`](https://github.com/domidoremi/windows-control-mcp/commit/2aa6212059d324edab152a8cb3a4b3f402d40ae3))

## [0.10.209](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.209) · 历史补录

提交时间：`2026-12-16T01:22:28+09:00` · [源码 `0fe8745`](https://github.com/domidoremi/windows-control-mcp/commit/0fe8745d559daa3fcd5744da9a39e7c81efd4f98) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/da05877b238f55fe1f5b8b08a41d3268425d2c1b...0fe8745d559daa3fcd5744da9a39e7c81efd4f98)

- fix(capture): 在服务和隔离工作进程退出前释放设备缓存 ([`2d8d9a8`](https://github.com/domidoremi/windows-control-mcp/commit/2d8d9a8e967f2daa1803f530b4fa7deecc92db77))
- fix(observe): 保留未挂接监听器的注册失败状态 ([`3875816`](https://github.com/domidoremi/windows-control-mcp/commit/3875816e67a3e50387b7b07ebb5a51135946b9ed))
- fix(smoke): 保留首次退出观测并支持独立 UIA 预算对照 ([`4ad0369`](https://github.com/domidoremi/windows-control-mcp/commit/4ad0369df821fa8202663ad2f6ad25aba17ce639))
- chore(version): 同步 0.10.209 和三语观察验收契约 ([`0fe8745`](https://github.com/domidoremi/windows-control-mcp/commit/0fe8745d559daa3fcd5744da9a39e7c81efd4f98))

## [0.10.208](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.208) · 历史补录

提交时间：`2026-12-16T00:50:00+09:00` · [源码 `da05877`](https://github.com/domidoremi/windows-control-mcp/commit/da05877b238f55fe1f5b8b08a41d3268425d2c1b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8a7d0db86c34c64aea5d31537313f6ccc733c07e...da05877b238f55fe1f5b8b08a41d3268425d2c1b)

- fix(capture): 在分配设备前校验目标并释放隔离工作进程缓存 ([`8c52107`](https://github.com/domidoremi/windows-control-mcp/commit/8c52107ff8637f94b97c2a4de9cb1f3cfd6787ea))
- test(isolation): 独立核验单帧标记和隔离会话关闭 ([`692ef2e`](https://github.com/domidoremi/windows-control-mcp/commit/692ef2e975a740351c57d1ee7009389106dd59f3))
- test(vision): 保留首次唤醒失败的层级和会话观测 ([`51277f2`](https://github.com/domidoremi/windows-control-mcp/commit/51277f23b1a6a60978710cee20a0806907fb37db))
- chore(version): 同步 0.10.208 和三语捕获清理契约 ([`da05877`](https://github.com/domidoremi/windows-control-mcp/commit/da05877b238f55fe1f5b8b08a41d3268425d2c1b))

## [0.10.207](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.207) · 历史补录

提交时间：`2026-12-16T00:01:42+09:00` · [源码 `8a7d0db`](https://github.com/domidoremi/windows-control-mcp/commit/8a7d0db86c34c64aea5d31537313f6ccc733c07e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4d8bb98f72ac43024b10bb78f50e321255053120...8a7d0db86c34c64aea5d31537313f6ccc733c07e)

- fix(isolation): 在清理作业前观察退出并准确记录工作进程终止 ([`023f404`](https://github.com/domidoremi/windows-control-mcp/commit/023f404af85722d6207b16cb414cbedd75ef8cf7))
- test(isolation): 核验自然退出并保留控制端桌面关闭回执 ([`d8f46eb`](https://github.com/domidoremi/windows-control-mcp/commit/d8f46eb98cf1ae0cdfaeccce1694338e8110c8b0))
- chore(version): 同步 0.10.207 和三语关闭契约 ([`8a7d0db`](https://github.com/domidoremi/windows-control-mcp/commit/8a7d0db86c34c64aea5d31537313f6ccc733c07e))

## [0.10.206](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.206) · 历史补录

提交时间：`2026-12-15T23:18:14+09:00` · [源码 `4d8bb98`](https://github.com/domidoremi/windows-control-mcp/commit/4d8bb98f72ac43024b10bb78f50e321255053120) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3a2f01069123e23004ba91792b9cfbc2a562dff9...4d8bb98f72ac43024b10bb78f50e321255053120)

- fix(smoke): 保留截图校验失败和独立会话观测 ([`2c26e2d`](https://github.com/domidoremi/windows-control-mcp/commit/2c26e2d9bbc36163bdb2def271b84f3e0f90a19b))
- test(vision): 区分视觉等待夹具的命令和回执阶段 ([`6e6a08d`](https://github.com/domidoremi/windows-control-mcp/commit/6e6a08dd31c80b516b3e7d67905453a85a7d1107))
- fix(isolation): 断言失败展开时保留会话关闭回执 ([`e64cb93`](https://github.com/domidoremi/windows-control-mcp/commit/e64cb9377b6549aedd66de6cf1264177d638a7db))
- chore(version): 同步 0.10.206 和三语验收契约 ([`4d8bb98`](https://github.com/domidoremi/windows-control-mcp/commit/4d8bb98f72ac43024b10bb78f50e321255053120))

## [0.10.205](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.205) · 历史补录

提交时间：`2026-12-15T22:20:58+09:00` · [源码 `3a2f010`](https://github.com/domidoremi/windows-control-mcp/commit/3a2f01069123e23004ba91792b9cfbc2a562dff9) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fb6fc862fe3bc4bf652dc4abc7ab7d24b38402d3...3a2f01069123e23004ba91792b9cfbc2a562dff9)

- perf(uia): 命中候选后跳过后续兄弟导航 ([`f450630`](https://github.com/domidoremi/windows-control-mcp/commit/f4506309c9b1363776b9dd206a855b001bb68c9d))
- fix(smoke): 保留首次关闭失败并有界复查资源 ([`c024f46`](https://github.com/domidoremi/windows-control-mcp/commit/c024f46628aed2b40ccac8138737618e567ec6fe))
- chore(version): 同步 0.10.205 和三语契约 ([`3a2f010`](https://github.com/domidoremi/windows-control-mcp/commit/3a2f01069123e23004ba91792b9cfbc2a562dff9))

## [0.10.204](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.204) · 历史补录

提交时间：`2026-12-15T19:03:00+09:00` · [源码 `fb6fc86`](https://github.com/domidoremi/windows-control-mcp/commit/fb6fc862fe3bc4bf652dc4abc7ab7d24b38402d3) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/737f96d5276c667a2fb05c04aae81a81155ac664...fb6fc862fe3bc4bf652dc4abc7ab7d24b38402d3)

- fix(isolation): 分别保留工作进程两条线程的回收和异常结果 ([`224cbdc`](https://github.com/domidoremi/windows-control-mcp/commit/224cbdc0df75fb00d543fbe31323243353732dc1))
- test(isolation): 在关闭断言前记录回执和独立会话采样 ([`250d921`](https://github.com/domidoremi/windows-control-mcp/commit/250d921d8ea759eafdfc4e81c643e1ff9c6d3aa5))
- fix(uia): 到达搜索截止时间后跳过后续绑定和属性读取 ([`ea04bae`](https://github.com/domidoremi/windows-control-mcp/commit/ea04baee7a9c01a224aae1de1430edd4f4895c96))
- fix(smoke): 区分缺失的会话采样和未确认的端点结果 ([`2c78f91`](https://github.com/domidoremi/windows-control-mcp/commit/2c78f91e69c641f5c2dd10ad5f4b2a50f7538dd3))
- chore(version): 同步 0.10.204 和三语后台控制契约 ([`fb6fc86`](https://github.com/domidoremi/windows-control-mcp/commit/fb6fc862fe3bc4bf652dc4abc7ab7d24b38402d3))

## [0.10.203](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.203) · 历史补录

提交时间：`2026-12-15T18:21:22+09:00` · [源码 `737f96d`](https://github.com/domidoremi/windows-control-mcp/commit/737f96d5276c667a2fb05c04aae81a81155ac664) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/dc58a007669df7543330eb722352c33468976fb2...737f96d5276c667a2fb05c04aae81a81155ac664)

- fix(target): 统一窗口标识校验并拒绝 DOM 目标混用窗口选择器 ([`42dc4d5`](https://github.com/domidoremi/windows-control-mcp/commit/42dc4d5305bf5fc42c68fbb1a877dac0bbd3b5eb))
- test(uia): 区分写入应答、数值变化与预期值读回 ([`61fbc07`](https://github.com/domidoremi/windows-control-mcp/commit/61fbc07ecb939f135a88232dafddce6ae56eb82d))
- fix(observe): 进程名不可读时不再判定窗口消失 ([`4d15acf`](https://github.com/domidoremi/windows-control-mcp/commit/4d15acf16198f7d6d0225b92f851d8153f8640b5))
- fix(isolation): 区分本次清理与已归档的工作进程回执 ([`4a4a4ff`](https://github.com/domidoremi/windows-control-mcp/commit/4a4a4ff0414241a71aebfa75d0cbbd2a8530a453))
- fix(capture): 记录 PrintWindow 回执首个身份失配字段 ([`c7352bb`](https://github.com/domidoremi/windows-control-mcp/commit/c7352bb36a5c2268eb75336bfac8658a3f4f93ae))
- fix(observe): 标题或类名读取不完整时保留窗口候选 ([`f10f88f`](https://github.com/domidoremi/windows-control-mcp/commit/f10f88f5e5e8a19425cab782d2654c603eff4174))
- fix(smoke): 保留 UIA 查找失败阶段与会话观测 ([`9dba850`](https://github.com/domidoremi/windows-control-mcp/commit/9dba85069afb9b407761e14ed2ce3e1af2df5c5e))
- chore(version): 同步 0.10.203 和三语后台控制契约 ([`737f96d`](https://github.com/domidoremi/windows-control-mcp/commit/737f96d5276c667a2fb05c04aae81a81155ac664))

## [0.10.202](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.202) · 历史补录

提交时间：`2026-12-15T15:17:45+09:00` · [源码 `dc58a00`](https://github.com/domidoremi/windows-control-mcp/commit/dc58a007669df7543330eb722352c33468976fb2) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1e18e046f990396f8cb3b87c89d8127ba7817848...dc58a007669df7543330eb722352c33468976fb2)

- fix(action): 让四个语义接口使用状态采样时的目标记录 ([`04b56a1`](https://github.com/domidoremi/windows-control-mcp/commit/04b56a113664f7c33270a6c3b9822220778d6854))
- chore(version): 升至 0.10.202 ([`dc58a00`](https://github.com/domidoremi/windows-control-mcp/commit/dc58a007669df7543330eb722352c33468976fb2))

## [0.10.201](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.201) · 历史补录

提交时间：`2026-12-15T15:10:08+09:00` · [源码 `1e18e04`](https://github.com/domidoremi/windows-control-mcp/commit/1e18e046f990396f8cb3b87c89d8127ba7817848) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/10e9d22e5d80899f05206be4e3a039214697c9a0...1e18e046f990396f8cb3b87c89d8127ba7817848)

- fix(action): 拒绝冲突的目标窗口并复用同一份目标记录 ([`2ca67e1`](https://github.com/domidoremi/windows-control-mcp/commit/2ca67e17429bd8af7e89e686d3b28592130d921c))
- chore(version): 同步 0.10.201 和三语窗口选择说明 ([`1e18e04`](https://github.com/domidoremi/windows-control-mcp/commit/1e18e046f990396f8cb3b87c89d8127ba7817848))

## [0.10.200](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.200) · 历史补录

提交时间：`2026-12-15T11:41:21+09:00` · [源码 `10e9d22`](https://github.com/domidoremi/windows-control-mcp/commit/10e9d22e5d80899f05206be4e3a039214697c9a0) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a5399d5a90706cd5f91d039a4f0e5efcd3e40816...10e9d22e5d80899f05206be4e3a039214697c9a0)

- fix(action): 视觉比较失败或跳过时明确标记观测未完成 ([`5b840cd`](https://github.com/domidoremi/windows-control-mcp/commit/5b840cd15c240277ba827ef5a22112774c71217d))
- chore(version): 同步 0.10.200 和三语画面比较说明 ([`10e9d22`](https://github.com/domidoremi/windows-control-mcp/commit/10e9d22e5d80899f05206be4e3a039214697c9a0))

## [0.10.199](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.199) · 历史补录

提交时间：`2026-12-15T10:30:57+09:00` · [源码 `a5399d5`](https://github.com/domidoremi/windows-control-mcp/commit/a5399d5a90706cd5f91d039a4f0e5efcd3e40816) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8917eff528e145ac4c8267ffd4dac74d2696c68c...a5399d5a90706cd5f91d039a4f0e5efcd3e40816)

- test(observe): 分别记录基线截图失败和测试窗口清理结果 ([`adba343`](https://github.com/domidoremi/windows-control-mcp/commit/adba343328835a1f7a17cee58a614469e6ad2cea))
- chore(version): 同步工作区版本至 0.10.199 ([`a5399d5`](https://github.com/domidoremi/windows-control-mcp/commit/a5399d5a90706cd5f91d039a4f0e5efcd3e40816))

## [0.10.198](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.198) · 历史补录

提交时间：`2026-12-15T10:18:01+09:00` · [源码 `8917eff`](https://github.com/domidoremi/windows-control-mcp/commit/8917eff528e145ac4c8267ffd4dac74d2696c68c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4e1f55f525988938e173b3a36a0e14d91daa57aa...8917eff528e145ac4c8267ffd4dac74d2696c68c)

- fix(observe): 跳过旧帧或采集失败时保留最近一次完整识别摘要 ([`c100270`](https://github.com/domidoremi/windows-control-mcp/commit/c10027031b2c4a658c60ca2c09132e945dfadfba))
- chore(version): 同步 0.10.198 和三语识别摘要说明 ([`8917eff`](https://github.com/domidoremi/windows-control-mcp/commit/8917eff528e145ac4c8267ffd4dac74d2696c68c))

## [0.10.197](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.197) · 历史补录

提交时间：`2026-12-15T10:03:20+09:00` · [源码 `4e1f55f`](https://github.com/domidoremi/windows-control-mcp/commit/4e1f55f525988938e173b3a36a0e14d91daa57aa) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/6626a1a78edeb22c491af53d75cb9d25ef6aea89...4e1f55f525988938e173b3a36a0e14d91daa57aa)

- fix(observe): 文字和模板等待在识别前跳过已知过时的 WGC 帧 ([`70ebd39`](https://github.com/domidoremi/windows-control-mcp/commit/70ebd39c0ef63f960f3882627c5e1296ee422319))
- chore(version): 同步 0.10.197 和三语视觉等待说明 ([`4e1f55f`](https://github.com/domidoremi/windows-control-mcp/commit/4e1f55f525988938e173b3a36a0e14d91daa57aa))

## [0.10.196](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.196) · 历史补录

提交时间：`2026-12-15T09:47:47+09:00` · [源码 `6626a1a`](https://github.com/domidoremi/windows-control-mcp/commit/6626a1a78edeb22c491af53d75cb9d25ef6aea89) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/2e42ec10855efc41fe2fc5ecfad5061cc9ef83aa...6626a1a78edeb22c491af53d75cb9d25ef6aea89)

- fix(capture): 快照和隔离截图在缺失时间戳时保留 WGC 合成顺序 ([`d0647ad`](https://github.com/domidoremi/windows-control-mcp/commit/d0647ade7dee6a19e313dc8e6b74f2ba622e90e0))
- chore(version): 同步 0.10.196 和三语截图顺序说明 ([`6626a1a`](https://github.com/domidoremi/windows-control-mcp/commit/6626a1a78edeb22c491af53d75cb9d25ef6aea89))

## [0.10.195](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.195) · 历史补录

提交时间：`2026-12-15T09:40:40+09:00` · [源码 `2e42ec1`](https://github.com/domidoremi/windows-control-mcp/commit/2e42ec10855efc41fe2fc5ecfad5061cc9ef83aa) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3a3c082a1ce8ffb443340ed48ec906ca27b90f18...2e42ec10855efc41fe2fc5ecfad5061cc9ef83aa)

- fix(observe): 重试停止时复用已完成的 UIA 监听器移除结果 ([`0589ccd`](https://github.com/domidoremi/windows-control-mcp/commit/0589ccde5a17959135022c1c72d45ad57d0c4baa))
- chore(version): 同步 0.10.195 和三语停止重试说明 ([`2e42ec1`](https://github.com/domidoremi/windows-control-mcp/commit/2e42ec10855efc41fe2fc5ecfad5061cc9ef83aa))

## [0.10.194](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.194) · 历史补录

提交时间：`2026-12-15T09:32:57+09:00` · [源码 `3a3c082`](https://github.com/domidoremi/windows-control-mcp/commit/3a3c082a1ce8ffb443340ed48ec906ca27b90f18) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/65f5c05a99fb5a602dbfa3707ef94a74b57a4975...3a3c082a1ce8ffb443340ed48ec906ca27b90f18)

- fix(observe): 按会话剩余时间限制 UIA 注册等待并保留超时清理状态 ([`25edf74`](https://github.com/domidoremi/windows-control-mcp/commit/25edf74e29383fb289db40ab18ad3a8a03885e2f))
- chore(version): 同步 0.10.194 和三语 UIA 注册超时说明 ([`3a3c082`](https://github.com/domidoremi/windows-control-mcp/commit/3a3c082a1ce8ffb443340ed48ec906ca27b90f18))

## [0.10.193](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.193) · 历史补录

提交时间：`2026-12-15T09:22:50+09:00` · [源码 `65f5c05`](https://github.com/domidoremi/windows-control-mcp/commit/65f5c05a99fb5a602dbfa3707ef94a74b57a4975) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c7710b602c51da9d2ecd0bc408962c740626de40...65f5c05a99fb5a602dbfa3707ef94a74b57a4975)

- fix(observe): 保留窗口枚举失败路由并标记未执行的采集和事件读取 ([`51abef3`](https://github.com/domidoremi/windows-control-mcp/commit/51abef352cae925b23cdcfe4b70f8aadfce068ce))
- chore(version): 同步 0.10.193 和三语枚举失败说明 ([`65f5c05`](https://github.com/domidoremi/windows-control-mcp/commit/65f5c05a99fb5a602dbfa3707ef94a74b57a4975))

## [0.10.192](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.192) · 历史补录

提交时间：`2026-12-15T09:14:10+09:00` · [源码 `c7710b6`](https://github.com/domidoremi/windows-control-mcp/commit/c7710b602c51da9d2ecd0bc408962c740626de40) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c5b4dcc8eed8401bf9ec18275420bc474d0a4e04...c7710b602c51da9d2ecd0bc408962c740626de40)

- fix(observe): 枚举窗口后在截图和唤醒前复查会话 ([`a2c3f76`](https://github.com/domidoremi/windows-control-mcp/commit/a2c3f769c9f3894979b00c75e123bdf48fed90a0))
- chore(version): 同步 0.10.192 和三语快照会话说明 ([`c7710b6`](https://github.com/domidoremi/windows-control-mcp/commit/c7710b602c51da9d2ecd0bc408962c740626de40))

## [0.10.191](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.191) · 历史补录

提交时间：`2026-12-15T09:07:34+09:00` · [源码 `c5b4dcc`](https://github.com/domidoremi/windows-control-mcp/commit/c5b4dcc8eed8401bf9ec18275420bc474d0a4e04) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5d8c6dc40708366b52d343a10236275107564145...c5b4dcc8eed8401bf9ec18275420bc474d0a4e04)

- fix(observe): 跳过等待期间迟到的旧 WGC 帧 ([`1f5ead2`](https://github.com/domidoremi/windows-control-mcp/commit/1f5ead23ca6b1640c32f49b21a5fb87f69f43dc1))
- chore(version): 同步 0.10.191 和三语乱序帧说明 ([`c5b4dcc`](https://github.com/domidoremi/windows-control-mcp/commit/c5b4dcc8eed8401bf9ec18275420bc474d0a4e04))

## [0.10.190](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.190) · 历史补录

提交时间：`2026-12-15T08:56:57+09:00` · [源码 `5d8c6dc`](https://github.com/domidoremi/windows-control-mcp/commit/5d8c6dc40708366b52d343a10236275107564145) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e7fe8c5ed8927e7850e50fec5bc6d56096ca5daa...5d8c6dc40708366b52d343a10236275107564145)

- fix(observe): 在等待和唤醒前统一校验窗口标识 ([`f0c863b`](https://github.com/domidoremi/windows-control-mcp/commit/f0c863bb2cfde609cfeb4180419eddda6063ab23))
- chore(version): 同步 0.10.190 和三语等待参数说明 ([`5d8c6dc`](https://github.com/domidoremi/windows-control-mcp/commit/5d8c6dc40708366b52d343a10236275107564145))

## [0.10.189](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.189) · 历史补录

提交时间：`2026-12-15T08:46:12+09:00` · [源码 `e7fe8c5`](https://github.com/domidoremi/windows-control-mcp/commit/e7fe8c5ed8927e7850e50fec5bc6d56096ca5daa) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/329e476902dad134c5e142c66ad8de4fd4cfae1c...e7fe8c5ed8927e7850e50fec5bc6d56096ca5daa)

- fix(dom): 在选择前校验唯一选项并读回同一项的状态 ([`6cc6d4a`](https://github.com/domidoremi/windows-control-mcp/commit/6cc6d4a786631b2886e73275e662ea1460f3fabb))
- chore(version): 同步 0.10.189 和三语选项验证说明 ([`e7fe8c5`](https://github.com/domidoremi/windows-control-mcp/commit/e7fe8c5ed8927e7850e50fec5bc6d56096ca5daa))

## [0.10.188](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.188) · 历史补录

提交时间：`2026-12-15T08:35:35+09:00` · [源码 `329e476`](https://github.com/domidoremi/windows-control-mcp/commit/329e476902dad134c5e142c66ad8de4fd4cfae1c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c4f9aba5b1a1e59d670319d79d2e6115e93eb464...329e476902dad134c5e142c66ad8de4fd4cfae1c)

- feat(dom): 分别报告文本框值变化和即时匹配结果 ([`9d8504e`](https://github.com/domidoremi/windows-control-mcp/commit/9d8504eecb24fcf09b08bca44144ea3a204848da))
- chore(version): 同步 0.10.188 和三语 DOM 读回说明 ([`329e476`](https://github.com/domidoremi/windows-control-mcp/commit/329e476902dad134c5e142c66ad8de4fd4cfae1c))

## [0.10.187](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.187) · 历史补录

提交时间：`2026-12-15T08:28:10+09:00` · [源码 `c4f9aba`](https://github.com/domidoremi/windows-control-mcp/commit/c4f9aba5b1a1e59d670319d79d2e6115e93eb464) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/07624fc910712438c843ccac8f56b65f00a806dd...c4f9aba5b1a1e59d670319d79d2e6115e93eb464)

- fix(runtime): 保留浏览器截图和操作失败时的实际提供方 ([`1c04244`](https://github.com/domidoremi/windows-control-mcp/commit/1c0424432cfcf466cc9096c6ff665538872f2d21))
- chore(version): 同步 0.10.187 和三语路由回执说明 ([`c4f9aba`](https://github.com/domidoremi/windows-control-mcp/commit/c4f9aba5b1a1e59d670319d79d2e6115e93eb464))

## [0.10.186](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.186) · 历史补录

提交时间：`2026-12-15T08:20:23+09:00` · [源码 `07624fc`](https://github.com/domidoremi/windows-control-mcp/commit/07624fc910712438c843ccac8f56b65f00a806dd) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3cb07233c492f5b0c32294a4a93b11e2b806a825...07624fc910712438c843ccac8f56b65f00a806dd)

- fix(screenshot): 校验内联 PNG 与写出内容一致 ([`d869e68`](https://github.com/domidoremi/windows-control-mcp/commit/d869e686ab415d451e1734be88c57e5d6b7682ce))
- chore(version): 同步 0.10.186 和三语 PNG 内容核对说明 ([`07624fc`](https://github.com/domidoremi/windows-control-mcp/commit/07624fc910712438c843ccac8f56b65f00a806dd))

## [0.10.185](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.185) · 历史补录

提交时间：`2026-12-15T08:10:18+09:00` · [源码 `3cb0723`](https://github.com/domidoremi/windows-control-mcp/commit/3cb07233c492f5b0c32294a4a93b11e2b806a825) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4f4aca35baba3474d9ebb585177f0b3b01949f33...3cb07233c492f5b0c32294a4a93b11e2b806a825)

- fix(screenshot): 拒绝长度异常的内联 PNG 并区分写盘与交付结果 ([`e6c9220`](https://github.com/domidoremi/windows-control-mcp/commit/e6c92207e4f26e3b427db54a366ab851247b9bf2))
- chore(version): 同步 0.10.185 和三语 PNG 读取契约 ([`3cb0723`](https://github.com/domidoremi/windows-control-mcp/commit/3cb07233c492f5b0c32294a4a93b11e2b806a825))

## [0.10.184](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.184) · 历史补录

提交时间：`2026-12-15T08:00:40+09:00` · [源码 `4f4aca3`](https://github.com/domidoremi/windows-control-mcp/commit/4f4aca35baba3474d9ebb585177f0b3b01949f33) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/9a95184edc4510ee8c26d92b87822ec8c8552603...4f4aca35baba3474d9ebb585177f0b3b01949f33)

- fix(capture): 在 PrintWindow 读回后复查目标并丢弃归属不明的图片 ([`be44fb5`](https://github.com/domidoremi/windows-control-mcp/commit/be44fb5210c1425ab801c9b8200d8a0fce5452ed))
- chore(version): 同步 0.10.184 并简化三语截图入门说明 ([`4f4aca3`](https://github.com/domidoremi/windows-control-mcp/commit/4f4aca35baba3474d9ebb585177f0b3b01949f33))

## [0.10.183](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.183) · 历史补录

提交时间：`2026-12-15T07:52:02+09:00` · [源码 `9a95184`](https://github.com/domidoremi/windows-control-mcp/commit/9a95184edc4510ee8c26d92b87822ec8c8552603) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/683a1f1683c3b086946f026667a68af1194a3e9d...9a95184edc4510ee8c26d92b87822ec8c8552603)

- fix(capture): 保留 PrintWindow 工作进程内的目标失效与回退记录 ([`ca9313b`](https://github.com/domidoremi/windows-control-mcp/commit/ca9313b5f2826319529d020beadafa623d9cc985))
- chore(version): 同步 0.10.183 和三语工作进程失效说明 ([`9a95184`](https://github.com/domidoremi/windows-control-mcp/commit/9a95184edc4510ee8c26d92b87822ec8c8552603))

## [0.10.182](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.182) · 历史补录

提交时间：`2026-12-15T07:43:59+09:00` · [源码 `683a1f1`](https://github.com/domidoremi/windows-control-mcp/commit/683a1f1683c3b086946f026667a68af1194a3e9d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c49be338f40030af2f8c2e77a6e7bfc5cebe4465...683a1f1683c3b086946f026667a68af1194a3e9d)

- fix(capture): 在 PrintWindow 回退前核对原窗口归属并阻止误派发 ([`b46eeef`](https://github.com/domidoremi/windows-control-mcp/commit/b46eeef2c80b96627e13b2481d79fd7120bc430b))
- chore(version): 同步 0.10.182 和三语回退检查说明 ([`683a1f1`](https://github.com/domidoremi/windows-control-mcp/commit/683a1f1683c3b086946f026667a68af1194a3e9d))

## [0.10.181](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.181) · 历史补录

提交时间：`2026-12-15T07:27:59+09:00` · [源码 `c49be33`](https://github.com/domidoremi/windows-control-mcp/commit/c49be338f40030af2f8c2e77a6e7bfc5cebe4465) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/9b5ea8db7db5561bb96cea7746608613367261f2...c49be338f40030af2f8c2e77a6e7bfc5cebe4465)

- fix(screenshot): 保存窗口截图前复核原目标并保留失效阶段 ([`97972d5`](https://github.com/domidoremi/windows-control-mcp/commit/97972d506a24d911ab308ba4ecedcb35e44e95dc))
- chore(version): 同步 0.10.181 和三语截图文件说明 ([`c49be33`](https://github.com/domidoremi/windows-control-mcp/commit/c49be338f40030af2f8c2e77a6e7bfc5cebe4465))

## [0.10.180](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.180) · 历史补录

提交时间：`2026-12-15T07:16:46+09:00` · [源码 `9b5ea8d`](https://github.com/domidoremi/windows-control-mcp/commit/9b5ea8db7db5561bb96cea7746608613367261f2) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/bb59330d23b2d2e79ac8b1c57e1cfe9624b89c25...9b5ea8db7db5561bb96cea7746608613367261f2)

- fix(vision): 单次文字识别和找图在采集前后核对同一窗口 ([`d66f80a`](https://github.com/domidoremi/windows-control-mcp/commit/d66f80a85c3969cd9b03437c3c980a6fb136179f))
- chore(version): 同步 0.10.180 和三语单次视觉查询说明 ([`9b5ea8d`](https://github.com/domidoremi/windows-control-mcp/commit/9b5ea8db7db5561bb96cea7746608613367261f2))

## [0.10.179](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.179) · 历史补录

提交时间：`2026-12-15T07:09:15+09:00` · [源码 `bb59330`](https://github.com/domidoremi/windows-control-mcp/commit/bb59330d23b2d2e79ac8b1c57e1cfe9624b89c25) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/25b8c670d1d120f17ba3d1c15e296d0db6001d13...bb59330d23b2d2e79ac8b1c57e1cfe9624b89c25)

- fix(isolation): 截图前复查唤醒窗口的位置和最小化状态 ([`f4be9c4`](https://github.com/domidoremi/windows-control-mcp/commit/f4be9c412cc4d139be140cd39bfd41f2feeb306c))
- chore(version): 同步 0.10.179 和三语唤醒复查说明 ([`bb59330`](https://github.com/domidoremi/windows-control-mcp/commit/bb59330d23b2d2e79ac8b1c57e1cfe9624b89c25))

## [0.10.178](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.178) · 历史补录

提交时间：`2026-12-15T06:57:03+09:00` · [源码 `25b8c67`](https://github.com/domidoremi/windows-control-mcp/commit/25b8c670d1d120f17ba3d1c15e296d0db6001d13) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/578fd2bacd55efb2817c69ca40c52f62638df489...25b8c670d1d120f17ba3d1c15e296d0db6001d13)

- fix(isolation): 恢复自有窗口前核对原目标归属和会话期限 ([`2b2e8db`](https://github.com/domidoremi/windows-control-mcp/commit/2b2e8dbe4b6e6976882d60fa367a965c6fa3ac04))
- chore(version): 同步 0.10.178 和三语隔离桌面唤醒说明 ([`25b8c67`](https://github.com/domidoremi/windows-control-mcp/commit/25b8c670d1d120f17ba3d1c15e296d0db6001d13))

## [0.10.177](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.177) · 历史补录

提交时间：`2026-12-15T06:45:24+09:00` · [源码 `578fd2b`](https://github.com/domidoremi/windows-control-mcp/commit/578fd2bacd55efb2817c69ca40c52f62638df489) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f681aec8dafafd94f7c8a07b38a714d344ed63fd...578fd2bacd55efb2817c69ca40c52f62638df489)

- fix(capture): 视觉等待恢复窗口前沿用已核对的目标归属 ([`f0df962`](https://github.com/domidoremi/windows-control-mcp/commit/f0df962e4f1f5faeeda903b6a731da17562988f7))
- chore(version): 同步 0.10.177 和三语视觉等待唤醒说明 ([`578fd2b`](https://github.com/domidoremi/windows-control-mcp/commit/578fd2bacd55efb2817c69ca40c52f62638df489))

## [0.10.176](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.176) · 历史补录

提交时间：`2026-12-15T06:36:54+09:00` · [源码 `f681aec`](https://github.com/domidoremi/windows-control-mcp/commit/f681aec8dafafd94f7c8a07b38a714d344ed63fd) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/51c9b56781f416fa8211c7d5ada19ec964255496...f681aec8dafafd94f7c8a07b38a714d344ed63fd)

- fix(observe): 保留等待期间最近一次唤醒预检查和中途恢复记录 ([`8367f49`](https://github.com/domidoremi/windows-control-mcp/commit/8367f49c16ce9b9a3afcdf2dcf7001a02666d2a6))
- chore(version): 同步 0.10.176 和三语窗口状态回执说明 ([`f681aec`](https://github.com/domidoremi/windows-control-mcp/commit/f681aec8dafafd94f7c8a07b38a714d344ed63fd))

## [0.10.175](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.175) · 历史补录

提交时间：`2026-12-15T06:21:06+09:00` · [源码 `51c9b56`](https://github.com/domidoremi/windows-control-mcp/commit/51c9b56781f416fa8211c7d5ada19ec964255496) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1f25e2212c6cc086907935934212c6b699d2f211...51c9b56781f416fa8211c7d5ada19ec964255496)

- fix(window): 在恢复最小化窗口前复查线程和进程 ([`f557634`](https://github.com/domidoremi/windows-control-mcp/commit/f557634e1599b5b126051d4b0f75d8726d248247))
- chore(version): 同步 0.10.175 和三语唤醒前检查说明 ([`51c9b56`](https://github.com/domidoremi/windows-control-mcp/commit/51c9b56781f416fa8211c7d5ada19ec964255496))

## [0.10.174](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.174) · 历史补录

提交时间：`2026-12-15T06:14:25+09:00` · [源码 `1f25e22`](https://github.com/domidoremi/windows-control-mcp/commit/1f25e2212c6cc086907935934212c6b699d2f211) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/573dd2c4a1a233e8875f3c3d70f940819e8597ff...1f25e2212c6cc086907935934212c6b699d2f211)

- fix(smoke): 在夹具失败时区分未请求点击和派发未确认 ([`92d0b76`](https://github.com/domidoremi/windows-control-mcp/commit/92d0b76fbf34507349875b75c3be8680a5426ab1))
- chore(version): 同步 0.10.174 和三语失败回执说明 ([`1f25e22`](https://github.com/domidoremi/windows-control-mcp/commit/1f25e2212c6cc086907935934212c6b699d2f211))

## [0.10.173](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.173) · 历史补录

提交时间：`2026-12-15T06:06:26+09:00` · [源码 `573dd2c`](https://github.com/domidoremi/windows-control-mcp/commit/573dd2c4a1a233e8875f3c3d70f940819e8597ff) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/dbd160629764a14ccd51f25812ac19ef11cd856e...573dd2c4a1a233e8875f3c3d70f940819e8597ff)

- fix(smoke): 单独检查夹具操作的前台和光标观测 ([`a6fe627`](https://github.com/domidoremi/windows-control-mcp/commit/a6fe62731b752631c846d51ef4813b0d340b0868))
- chore(version): 同步 0.10.173 和三语夹具验收说明 ([`573dd2c`](https://github.com/domidoremi/windows-control-mcp/commit/573dd2c4a1a233e8875f3c3d70f940819e8597ff))

## [0.10.172](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.172) · 历史补录

提交时间：`2026-12-15T05:50:39+09:00` · [源码 `dbd1606`](https://github.com/domidoremi/windows-control-mcp/commit/dbd160629764a14ccd51f25812ac19ef11cd856e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f69a7d6067e925bc83e6cdba6239efed8ad0214e...dbd160629764a14ccd51f25812ac19ef11cd856e)

- fix(isolation): 使用已核对的窗口句柄截图并复核归属 ([`89a3308`](https://github.com/domidoremi/windows-control-mcp/commit/89a3308d21dd76ccd354f24182ce8c97b790c0ac))
- chore(version): 同步 0.10.172 和三语隔离截图说明 ([`dbd1606`](https://github.com/domidoremi/windows-control-mcp/commit/dbd160629764a14ccd51f25812ac19ef11cd856e))

## [0.10.171](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.171) · 历史补录

提交时间：`2026-12-15T05:34:06+09:00` · [源码 `f69a7d6`](https://github.com/domidoremi/windows-control-mcp/commit/f69a7d6067e925bc83e6cdba6239efed8ad0214e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/342588b35d6c31f403dec0264b966a43836118cc...f69a7d6067e925bc83e6cdba6239efed8ad0214e)

- fix(input): 接收控件身份或释放未确认时撤回后台安全标记 ([`e6ce398`](https://github.com/domidoremi/windows-control-mcp/commit/e6ce3985fb4dbb19003a67687087b13b5a2d1cb6))
- chore(version): 同步 0.10.171 和三语后台输入安全回执 ([`f69a7d6`](https://github.com/domidoremi/windows-control-mcp/commit/f69a7d6067e925bc83e6cdba6239efed8ad0214e))

## [0.10.170](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.170) · 历史补录

提交时间：`2026-12-15T05:23:38+09:00` · [源码 `342588b`](https://github.com/domidoremi/windows-control-mcp/commit/342588b35d6c31f403dec0264b966a43836118cc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/028e35bb48893c40741dc8479b1cb4bb83813ab1...342588b35d6c31f403dec0264b966a43836118cc)

- fix(interact): 明确坐标越界预检未截图及画面变化未知 ([`8c0e0e7`](https://github.com/domidoremi/windows-control-mcp/commit/8c0e0e77587407e22e263f369e3bd8db634ac195))
- chore(version): 同步 0.10.170 和三语后台滚动坐标约束 ([`342588b`](https://github.com/domidoremi/windows-control-mcp/commit/342588b35d6c31f403dec0264b966a43836118cc))

## [0.10.169](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.169) · 历史补录

提交时间：`2026-12-15T05:13:32+09:00` · [源码 `028e35b`](https://github.com/domidoremi/windows-control-mcp/commit/028e35bb48893c40741dc8479b1cb4bb83813ab1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7df197a90640083a06714433ddef68e3069cc46a...028e35bb48893c40741dc8479b1cb4bb83813ab1)

- fix(smoke): 拒绝跨截图路径验证 Win32 标记变色 ([`35a8222`](https://github.com/domidoremi/windows-control-mcp/commit/35a822236eb6334e4ac048cb5cc8cc0772e6a1f0))
- chore(version): 同步 0.10.169 和三语截图验收说明 ([`028e35b`](https://github.com/domidoremi/windows-control-mcp/commit/028e35bb48893c40741dc8479b1cb4bb83813ab1))

## [0.10.168](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.168) · 历史补录

提交时间：`2026-12-15T05:08:06+09:00` · [源码 `7df197a`](https://github.com/domidoremi/windows-control-mcp/commit/7df197a90640083a06714433ddef68e3069cc46a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4733e102df7c786c2250b625b8a2e58d4b2baae1...7df197a90640083a06714433ddef68e3069cc46a)

- fix(isolation): 隔离截图跳过旧帧比较并保留原基线 ([`3e9392c`](https://github.com/domidoremi/windows-control-mcp/commit/3e9392c07bb2f5ce309406b0ea9cc6021651c4f0))
- chore(version): 同步 0.10.168 和三语隔离截图回执说明 ([`7df197a`](https://github.com/domidoremi/windows-control-mcp/commit/7df197a90640083a06714433ddef68e3069cc46a))

## [0.10.167](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.167) · 历史补录

提交时间：`2026-12-15T04:59:45+09:00` · [源码 `4733e10`](https://github.com/domidoremi/windows-control-mcp/commit/4733e102df7c786c2250b625b8a2e58d4b2baae1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/02e81e9f728df18128a23b1767a44bb9ff873d6a...4733e102df7c786c2250b625b8a2e58d4b2baae1)

- fix(vision): 跳过早于基线合成的等待和操作后画面 ([`4dc682a`](https://github.com/domidoremi/windows-control-mcp/commit/4dc682af58d1d764e727029b6b00f074373bf7d5))
- chore(version): 同步 0.10.167 和三语旧帧比较说明 ([`4733e10`](https://github.com/domidoremi/windows-control-mcp/commit/4733e102df7c786c2250b625b8a2e58d4b2baae1))

## [0.10.166](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.166) · 历史补录

提交时间：`2026-12-15T04:49:08+09:00` · [源码 `02e81e9`](https://github.com/domidoremi/windows-control-mcp/commit/02e81e9f728df18128a23b1767a44bb9ff873d6a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fcaa9b31af46d4a1ec950b5d9a0a187174459374...02e81e9f728df18128a23b1767a44bb9ff873d6a)

- docs(capture): 说明帧时间和应用重绘的验证边界 ([`24a88a3`](https://github.com/domidoremi/windows-control-mcp/commit/24a88a3cda3a10995e921a5b2685134b34a18d7d))
- fix(observe): 拦截晚到的旧 WGC 帧以保留较新基线 ([`5db9143`](https://github.com/domidoremi/windows-control-mcp/commit/5db9143e5fd844feafc540abe8ca611dc1c5c057))
- chore(version): 同步 0.10.166 和三语快照排序说明 ([`02e81e9`](https://github.com/domidoremi/windows-control-mcp/commit/02e81e9f728df18128a23b1767a44bb9ff873d6a))

## [0.10.165](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.165) · 历史补录

提交时间：`2026-12-15T04:40:18+09:00` · [源码 `fcaa9b3`](https://github.com/domidoremi/windows-control-mcp/commit/fcaa9b31af46d4a1ec950b5d9a0a187174459374) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ff0818bd1157ebb0563d619913fca53fb017a7da...fcaa9b31af46d4a1ec950b5d9a0a187174459374)

- feat(capture): 记录 WGC 合成时间与采集区间的关系 ([`fcaa9b3`](https://github.com/domidoremi/windows-control-mcp/commit/fcaa9b31af46d4a1ec950b5d9a0a187174459374))

## [0.10.164](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.164) · 历史补录

提交时间：`2026-12-15T04:22:40+09:00` · [源码 `ff0818b`](https://github.com/domidoremi/windows-control-mcp/commit/ff0818bd1157ebb0563d619913fca53fb017a7da) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a0bad0f1c099336dbac748c3fdbb74885e9ed3c7...ff0818bd1157ebb0563d619913fca53fb017a7da)

- fix(isolation): 分开记录工作进程初始化应答和就绪校验 ([`9da3f9f`](https://github.com/domidoremi/windows-control-mcp/commit/9da3f9f6de2ff8620dbbfe263ca19adc2b6d86e4))
- test(isolation): 独立验收工作进程启动和资源释放 ([`b798207`](https://github.com/domidoremi/windows-control-mcp/commit/b798207b0751676d0f7080abd136f9890ebc722a))
- chore(version): 同步 0.10.164 和三语初始化回执说明 ([`ff0818b`](https://github.com/domidoremi/windows-control-mcp/commit/ff0818bd1157ebb0563d619913fca53fb017a7da))

## [0.10.163](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.163) · 历史补录

提交时间：`2026-12-15T04:08:32+09:00` · [源码 `a0bad0f`](https://github.com/domidoremi/windows-control-mcp/commit/a0bad0f1c099336dbac748c3fdbb74885e9ed3c7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fb25915a79eca44b10e664d83ae5dc9e0354b90d...a0bad0f1c099336dbac748c3fdbb74885e9ed3c7)

- fix(isolation): 区分工作进程未收到请求和管理器未回复 ([`9496419`](https://github.com/domidoremi/windows-control-mcp/commit/9496419537aa1461c8345ef1037ea781c21d4348))
- chore(version): 同步 0.10.163 和三语请求入队说明 ([`a0bad0f`](https://github.com/domidoremi/windows-control-mcp/commit/a0bad0f1c099336dbac748c3fdbb74885e9ed3c7))

## [0.10.162](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.162) · 历史补录

提交时间：`2026-12-15T03:55:31+09:00` · [源码 `fb25915`](https://github.com/domidoremi/windows-control-mcp/commit/fb25915a79eca44b10e664d83ae5dc9e0354b90d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7657396bed24ab028e3f751990ab3ae15eeda7bc...fb25915a79eca44b10e664d83ae5dc9e0354b90d)

- fix(isolation): 初始化失败时保留工作进程创建和作业分配回执 ([`16b5ffc`](https://github.com/domidoremi/windows-control-mcp/commit/16b5ffcd51e5e8ece3724efb8f018c56fa43c772))
- chore(version): 同步 0.10.162 和三语进程启动说明 ([`fb25915`](https://github.com/domidoremi/windows-control-mcp/commit/fb25915a79eca44b10e664d83ae5dc9e0354b90d))

## [0.10.161](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.161) · 历史补录

提交时间：`2026-12-15T03:48:14+09:00` · [源码 `7657396`](https://github.com/domidoremi/windows-control-mcp/commit/7657396bed24ab028e3f751990ab3ae15eeda7bc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f6bc34ddbc1343318a1f6efb81cc65fcfbe3a09e...7657396bed24ab028e3f751990ab3ae15eeda7bc)

- fix(isolation): 工作进程回执缺失时保留未知状态并阻止后台安全误报 ([`8013bab`](https://github.com/domidoremi/windows-control-mcp/commit/8013babf3a58003673d68e9e1c4b2f93fddbe2ec))
- docs(readme): 用日常场景介绍窗口操作并说明隔离回执 ([`f0edd86`](https://github.com/domidoremi/windows-control-mcp/commit/f0edd868f7011e7533c496ccf9096b79ac6276b5))
- chore(version): 更新工作区版本至 0.10.161 ([`7657396`](https://github.com/domidoremi/windows-control-mcp/commit/7657396bed24ab028e3f751990ab3ae15eeda7bc))

## [0.10.160](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.160) · 历史补录

提交时间：`2026-12-15T03:37:37+09:00` · [源码 `f6bc34d`](https://github.com/domidoremi/windows-control-mcp/commit/f6bc34ddbc1343318a1f6efb81cc65fcfbe3a09e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ed38f5fff73f167843f5d4c49520f19e7ee5c8a6...f6bc34ddbc1343318a1f6efb81cc65fcfbe3a09e)

- test(isolation): 保留唤醒回执的光标观测和目标身份复查 ([`2054fc4`](https://github.com/domidoremi/windows-control-mcp/commit/2054fc4571023003604a67116ca5bd61e61d2043))
- chore(version): 同步 0.10.160 和三语隔离唤醒说明 ([`f6bc34d`](https://github.com/domidoremi/windows-control-mcp/commit/f6bc34ddbc1343318a1f6efb81cc65fcfbe3a09e))

## [0.10.159](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.159) · 历史补录

提交时间：`2026-12-15T03:25:32+09:00` · [源码 `ed38f5f`](https://github.com/domidoremi/windows-control-mcp/commit/ed38f5fff73f167843f5d4c49520f19e7ee5c8a6) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b78ee6a3f1254cb78825a7042819b44f3de7d554...ed38f5fff73f167843f5d4c49520f19e7ee5c8a6)

- fix(observe): 统一等待结果中前台与光标变化的采样区间 ([`b9834b8`](https://github.com/domidoremi/windows-control-mcp/commit/b9834b8bbc0eb3fcdd794ede8a37b2047f8f3f95))
- chore(version): 同步 0.10.159 和三语等待观测说明 ([`ed38f5f`](https://github.com/domidoremi/windows-control-mcp/commit/ed38f5fff73f167843f5d4c49520f19e7ee5c8a6))

## [0.10.158](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.158) · 历史补录

提交时间：`2026-12-15T03:08:39+09:00` · [源码 `b78ee6a`](https://github.com/domidoremi/windows-control-mcp/commit/b78ee6a3f1254cb78825a7042819b44f3de7d554) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1c90d232ece72b8161f048e41a409d84de552347...b78ee6a3f1254cb78825a7042819b44f3de7d554)

- fix(smoke): 校验目标按钮的 UIA 派发回执 ([`62e84bb`](https://github.com/domidoremi/windows-control-mcp/commit/62e84bbbfbcfba7bc835eb6e8330c9a61a25b0f7))
- chore(version): 同步 0.10.158 和三语按钮验收说明 ([`b78ee6a`](https://github.com/domidoremi/windows-control-mcp/commit/b78ee6a3f1254cb78825a7042819b44f3de7d554))

## [0.10.157](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.157) · 历史补录

提交时间：`2026-12-15T02:53:12+09:00` · [源码 `1c90d23`](https://github.com/domidoremi/windows-control-mcp/commit/1c90d232ece72b8161f048e41a409d84de552347) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e316680f8de177990062c9a6dbd0b34c3ba680d8...1c90d232ece72b8161f048e41a409d84de552347)

- fix(smoke): 区分画面变化和原位置标记变色 ([`840bb60`](https://github.com/domidoremi/windows-control-mcp/commit/840bb60f4954f712c50b21e6a3682da7ef763d86))
- chore(version): 同步 0.10.157 和三语遮挡窗口验收说明 ([`1c90d23`](https://github.com/domidoremi/windows-control-mcp/commit/1c90d232ece72b8161f048e41a409d84de552347))

## [0.10.156](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.156) · 历史补录

提交时间：`2026-12-15T02:31:53+09:00` · [源码 `e316680`](https://github.com/domidoremi/windows-control-mcp/commit/e316680f8de177990062c9a6dbd0b34c3ba680d8) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b8b230a704dc4ccf9286f419cdaf20a54ebdb80b...e316680f8de177990062c9a6dbd0b34c3ba680d8)

- fix(observe): 保留 UIA 等待期间的前台与光标变化和缺测 ([`f13a90b`](https://github.com/domidoremi/windows-control-mcp/commit/f13a90b5a8492a339e99581a6f34e01abbb22c23))
- fix(observe): 补齐 UIA 订阅中断时的未派发与观测状态 ([`8015a20`](https://github.com/domidoremi/windows-control-mcp/commit/8015a20f7d5f44d5ab10a0e2fd34cabc58849bc1))
- chore(version): 同步 0.10.156 和三语 UIA 等待与中断说明 ([`e316680`](https://github.com/domidoremi/windows-control-mcp/commit/e316680f8de177990062c9a6dbd0b34c3ba680d8))

## [0.10.154](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.154) · 历史补录

提交时间：`2026-12-15T01:26:56+09:00` · [源码 `b8b230a`](https://github.com/domidoremi/windows-control-mcp/commit/b8b230a704dc4ccf9286f419cdaf20a54ebdb80b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/0cc6612b0b0b507f72530651607623f654bf23b8...b8b230a704dc4ccf9286f419cdaf20a54ebdb80b)

- fix(wait): 让等待命中的控件保留 UIA 语义路由并拒绝无效目标 ID ([`383936b`](https://github.com/domidoremi/windows-control-mcp/commit/383936bd26e8085ccd9b3ba5e963435f8bfe0d3b))
- fix(isolation): 保留 UIA 查询证据并丢弃身份失效的目标 ([`68692a6`](https://github.com/domidoremi/windows-control-mcp/commit/68692a66f737358fa06105c2c4e1130c87f06246))
- chore(version): 同步 0.10.154 和三语 UIA 等待与隔离说明 ([`b8b230a`](https://github.com/domidoremi/windows-control-mcp/commit/b8b230a704dc4ccf9286f419cdaf20a54ebdb80b))

## [0.10.152](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.152) · 历史补录

提交时间：`2026-12-14T22:57:46+09:00` · [源码 `0cc6612`](https://github.com/domidoremi/windows-control-mcp/commit/0cc6612b0b0b507f72530651607623f654bf23b8) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e2f0742db2061ff71bdaff22826a19b035d774db...0cc6612b0b0b507f72530651607623f654bf23b8)

- fix(uia): 拒绝过期搜索结果并保留查询与失败阶段证据 ([`ecdfc1e`](https://github.com/domidoremi/windows-control-mcp/commit/ecdfc1ec76d2aab06b335467179ac764348d7632))
- chore(version): 同步 0.10.152 和三语 UIA 搜索预算说明 ([`0cc6612`](https://github.com/domidoremi/windows-control-mcp/commit/0cc6612b0b0b507f72530651607623f654bf23b8))

## [0.10.150](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.150) · 历史补录

提交时间：`2026-12-14T21:37:08+09:00` · [源码 `e2f0742`](https://github.com/domidoremi/windows-control-mcp/commit/e2f0742db2061ff71bdaff22826a19b035d774db) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/0e67f654fb95064dbfbf9c6f0f9ce9d7977f6470...e2f0742db2061ff71bdaff22826a19b035d774db)

- fix(resolve): 统一视觉目标回执并保留去重后 OCR 候选序号 ([`30c1149`](https://github.com/domidoremi/windows-control-mcp/commit/30c1149583f66c2ff035fd0be1b625bfce5f0f3c))
- chore(version): 同步 0.10.150 和三语视觉目标选择说明 ([`e2f0742`](https://github.com/domidoremi/windows-control-mcp/commit/e2f0742db2061ff71bdaff22826a19b035d774db))

## [0.10.148](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.148) · 历史补录

提交时间：`2026-12-14T19:50:07+09:00` · [源码 `0e67f65`](https://github.com/domidoremi/windows-control-mcp/commit/0e67f654fb95064dbfbf9c6f0f9ce9d7977f6470) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1093426e8b04c070ff0012ff8b92f0eccf9c747b...0e67f654fb95064dbfbf9c6f0f9ce9d7977f6470)

- fix(ocr): 跨线程保留系统识别模块并在像素转换前校验尺寸 ([`815803b`](https://github.com/domidoremi/windows-control-mcp/commit/815803b55a9854ccfb34d8eb0e06c1b92e6a27cf))
- chore(version): 同步 0.10.148 和三语 OCR 尺寸与生命周期说明 ([`0e67f65`](https://github.com/domidoremi/windows-control-mcp/commit/0e67f654fb95064dbfbf9c6f0f9ce9d7977f6470))

## [0.10.147](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.147) · 历史补录

提交时间：`2026-12-14T16:52:05+09:00` · [源码 `1093426`](https://github.com/domidoremi/windows-control-mcp/commit/1093426e8b04c070ff0012ff8b92f0eccf9c747b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/90ebc7bfea928bad48a287c212af6bfa2a78ba0e...1093426e8b04c070ff0012ff8b92f0eccf9c747b)

- fix(ocr): 区分识别调用、结果读取与匹配交付 ([`5f4e847`](https://github.com/domidoremi/windows-control-mcp/commit/5f4e847226a43b3e3396470b7a020cb9794407c7))
- chore(version): 同步 0.10.147 和三语 OCR 进度说明 ([`1093426`](https://github.com/domidoremi/windows-control-mcp/commit/1093426e8b04c070ff0012ff8b92f0eccf9c747b))

## [0.10.146](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.146) · 历史补录

提交时间：`2026-12-14T15:41:35+09:00` · [源码 `90ebc7b`](https://github.com/domidoremi/windows-control-mcp/commit/90ebc7bfea928bad48a287c212af6bfa2a78ba0e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/79885e85ab58acf456b4b92475255c5cc1d3f548...90ebc7bfea928bad48a287c212af6bfa2a78ba0e)

- fix(vision): 模板准备失败时明确报告未唤醒和未采集 ([`eaf2f63`](https://github.com/domidoremi/windows-control-mcp/commit/eaf2f63db41fa075db111f8af40267cfefdabae3))
- fix(observe): 保留迟到采集失败的丢弃状态和原始错误 ([`ee9195e`](https://github.com/domidoremi/windows-control-mcp/commit/ee9195e08e7ab3d3fcbdb542364456e1a04358bd))
- chore(version): 同步 0.10.146 和三语模板与增量观察说明 ([`90ebc7b`](https://github.com/domidoremi/windows-control-mcp/commit/90ebc7bfea928bad48a287c212af6bfa2a78ba0e))

## [0.10.144](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.144) · 历史补录

提交时间：`2026-12-14T13:42:38+09:00` · [源码 `79885e8`](https://github.com/domidoremi/windows-control-mcp/commit/79885e85ab58acf456b4b92475255c5cc1d3f548) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1f5559cba87c2996fd2ccc7bf2eb93dd44cef85a...79885e85ab58acf456b4b92475255c5cc1d3f548)

- fix(vision): 单次图片等待固定模板并复用解码像素 ([`ea6d8a9`](https://github.com/domidoremi/windows-control-mcp/commit/ea6d8a97fcb7c30d1fe7aa7e15f16be40812a43a))
- chore(version): 同步 0.10.144 和三语模板生命周期说明 ([`79885e8`](https://github.com/domidoremi/windows-control-mcp/commit/79885e85ab58acf456b4b92475255c5cc1d3f548))

## [0.10.143](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.143) · 历史补录

提交时间：`2026-12-14T12:38:49+09:00` · [源码 `1f5559c`](https://github.com/domidoremi/windows-control-mcp/commit/1f5559cba87c2996fd2ccc7bf2eb93dd44cef85a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/417604f81a7b975ac8bb051504b09fef720efd2c...1f5559cba87c2996fd2ccc7bf2eb93dd44cef85a)

- fix(window): 共享桌面唤醒等待后复查置底位置并保留两次观测 ([`2eafb70`](https://github.com/domidoremi/windows-control-mcp/commit/2eafb70fc78ebe3f194a8ca8aea6991d2b242eff))
- chore(version): 同步 0.10.143 和三语唤醒位置复查说明 ([`1f5559c`](https://github.com/domidoremi/windows-control-mcp/commit/1f5559cba87c2996fd2ccc7bf2eb93dd44cef85a))

## [0.10.142](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.142) · 历史补录

提交时间：`2026-12-14T11:49:57+09:00` · [源码 `417604f`](https://github.com/domidoremi/windows-control-mcp/commit/417604f81a7b975ac8bb051504b09fef720efd2c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c5213a3241c35d395fcb7f406590bb8dca86aefe...417604f81a7b975ac8bb051504b09fef720efd2c)

- fix(action): 将失去目标身份的交互帧标记为未交付 ([`e0533a4`](https://github.com/domidoremi/windows-control-mcp/commit/e0533a464b10468ef307e3a264a60a42dd88aa91))
- chore(version): 同步 0.10.142 和三语帧丢弃说明 ([`417604f`](https://github.com/domidoremi/windows-control-mcp/commit/417604f81a7b975ac8bb051504b09fef720efd2c))

## [0.10.141](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.141) · 历史补录

提交时间：`2026-12-14T11:06:48+09:00` · [源码 `c5213a3`](https://github.com/domidoremi/windows-control-mcp/commit/c5213a3241c35d395fcb7f406590bb8dca86aefe) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/9cd8b5b8865d19574a85374cc3ef56ca73e3eb1b...c5213a3241c35d395fcb7f406590bb8dca86aefe)

- fix(action): 使用已核对的窗口句柄采集操作前后帧 ([`0c90aef`](https://github.com/domidoremi/windows-control-mcp/commit/0c90aef7bfb1d4a100df3c75605ccf86e0fa5454))
- chore(version): 同步 0.10.141 和三语交互截图说明 ([`c5213a3`](https://github.com/domidoremi/windows-control-mcp/commit/c5213a3241c35d395fcb7f406590bb8dca86aefe))

## [0.10.140](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.140) · 历史补录

提交时间：`2026-12-14T10:53:28+09:00` · [源码 `9cd8b5b`](https://github.com/domidoremi/windows-control-mcp/commit/9cd8b5b8865d19574a85374cc3ef56ca73e3eb1b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d03574106fe51da8d75cebdb8316a7eb9021f432...9cd8b5b8865d19574a85374cc3ef56ca73e3eb1b)

- fix(action): 在后台消息派发前核对唤醒时的窗口身份 ([`a49f859`](https://github.com/domidoremi/windows-control-mcp/commit/a49f8596ddbd05ed32a6ffc0ccf0519c9d67ad19))
- chore(version): 同步 0.10.140 和三语唤醒后派发说明 ([`9cd8b5b`](https://github.com/domidoremi/windows-control-mcp/commit/9cd8b5b8865d19574a85374cc3ef56ca73e3eb1b))

## [0.10.139](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.139) · 历史补录

提交时间：`2026-12-14T10:31:34+09:00` · [源码 `d035741`](https://github.com/domidoremi/windows-control-mcp/commit/d03574106fe51da8d75cebdb8316a7eb9021f432) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/edfa7b88745f0dc49d3328c4fd73ca967a86ca89...d03574106fe51da8d75cebdb8316a7eb9021f432)

- fix(window): 后台唤醒等待结束后复查前台和物理光标 ([`4255a7b`](https://github.com/domidoremi/windows-control-mcp/commit/4255a7b53c07695cfcd9fb8e19a8bf51b969437e))
- chore(version): 同步 0.10.139 和三语唤醒检查说明 ([`d035741`](https://github.com/domidoremi/windows-control-mcp/commit/d03574106fe51da8d75cebdb8316a7eb9021f432))

## [0.10.138](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.138) · 历史补录

提交时间：`2026-12-14T10:24:56+09:00` · [源码 `edfa7b8`](https://github.com/domidoremi/windows-control-mcp/commit/edfa7b88745f0dc49d3328c4fd73ca967a86ca89) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/409eedf0391fad515600c2e4b483c6bd95ed1efc...edfa7b88745f0dc49d3328c4fd73ca967a86ca89)

- fix(observe): 在文字和模板等待期间核对原窗口身份 ([`4a8afde`](https://github.com/domidoremi/windows-control-mcp/commit/4a8afdee377b2637cb82ce591dd1712f06b784f2))
- chore(version): 同步 0.10.138 和三语视觉等待说明 ([`edfa7b8`](https://github.com/domidoremi/windows-control-mcp/commit/edfa7b88745f0dc49d3328c4fd73ca967a86ca89))

## [0.10.137](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.137) · 历史补录

提交时间：`2026-12-14T10:16:36+09:00` · [源码 `409eedf`](https://github.com/domidoremi/windows-control-mcp/commit/409eedf0391fad515600c2e4b483c6bd95ed1efc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d1c7b7ca29502c6e1c4a68eb88cf0a45bb273863...409eedf0391fad515600c2e4b483c6bd95ed1efc)

- feat(observe): 分开统计快照请求与实际采集尝试 ([`ebe3700`](https://github.com/domidoremi/windows-control-mcp/commit/ebe3700b092f350ae8eec598d0a81fa2a79f7340))
- chore(version): 同步采集计数契约并更新至 0.10.137 ([`409eedf`](https://github.com/domidoremi/windows-control-mcp/commit/409eedf0391fad515600c2e4b483c6bd95ed1efc))

## [0.10.136](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.136) · 历史补录

提交时间：`2026-12-14T10:11:10+09:00` · [源码 `d1c7b7c`](https://github.com/domidoremi/windows-control-mcp/commit/d1c7b7ca29502c6e1c4a68eb88cf0a45bb273863) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/11bee330b94a6676a396907d55074ad854819661...d1c7b7ca29502c6e1c4a68eb88cf0a45bb273863)

- fix(observe): 绑定快照基线目标并核对并发写回身份 ([`5fcedad`](https://github.com/domidoremi/windows-control-mcp/commit/5fcedad087467e1e3ac4e9233727578b07517cae))
- chore(version): 同步快照基线契约并更新至 0.10.136 ([`d1c7b7c`](https://github.com/domidoremi/windows-control-mcp/commit/d1c7b7ca29502c6e1c4a68eb88cf0a45bb273863))

## [0.10.135](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.135) · 历史补录

提交时间：`2026-12-14T10:04:42+09:00` · [源码 `11bee33`](https://github.com/domidoremi/windows-control-mcp/commit/11bee330b94a6676a396907d55074ad854819661) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ea4dc1884194b5228096b2e3a3221967dacc22f4...11bee330b94a6676a396907d55074ad854819661)

- fix(observe): 逐帧核对等待目标并丢弃身份失效的画面 ([`fc8290c`](https://github.com/domidoremi/windows-control-mcp/commit/fc8290cb4b50f421010ae18b07a5b61e86e77c8e))
- chore(version): 同步帧等待身份契约并更新至 0.10.135 ([`11bee33`](https://github.com/domidoremi/windows-control-mcp/commit/11bee330b94a6676a396907d55074ad854819661))

## [0.10.134](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.134) · 历史补录

提交时间：`2026-12-14T09:53:47+09:00` · [源码 `ea4dc18`](https://github.com/domidoremi/windows-control-mcp/commit/ea4dc1884194b5228096b2e3a3221967dacc22f4) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c21608a9d482d79e3d76f9a3a313a4a0164ba887...ea4dc1884194b5228096b2e3a3221967dacc22f4)

- fix(interact): 复查视觉采样目标并在丢失时停止派发或比对 ([`181856c`](https://github.com/domidoremi/windows-control-mcp/commit/181856cc6cbeea1ffc4db71a4379f5eda2952773))
- docs: 同步三语视觉目标检查契约和 0.10.134 版本 ([`ea4dc18`](https://github.com/domidoremi/windows-control-mcp/commit/ea4dc1884194b5228096b2e3a3221967dacc22f4))

## [0.10.133](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.133) · 历史补录

提交时间：`2026-12-14T09:43:03+09:00` · [源码 `c21608a`](https://github.com/domidoremi/windows-control-mcp/commit/c21608a9d482d79e3d76f9a3a313a4a0164ba887) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3cc196bf28f76cd62a44e5db360f32099a92959b...c21608a9d482d79e3d76f9a3a313a4a0164ba887)

- fix(window): 唤醒期间复查目标归属并保留失效阶段 ([`e0a2e71`](https://github.com/domidoremi/windows-control-mcp/commit/e0a2e71f6806d85d9ed1339a85f34e15341571a2))
- docs: 同步三语唤醒检查契约和 0.10.133 版本 ([`c21608a`](https://github.com/domidoremi/windows-control-mcp/commit/c21608a9d482d79e3d76f9a3a313a4a0164ba887))

## [0.10.132](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.132) · 历史补录

提交时间：`2026-12-14T09:30:24+09:00` · [源码 `3cc196b`](https://github.com/domidoremi/windows-control-mcp/commit/3cc196bf28f76cd62a44e5db360f32099a92959b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/25b19b80d2011aec755d7204947ca1be54e52734...3cc196bf28f76cd62a44e5db360f32099a92959b)

- fix(window): 单独检查唤醒期间的物理光标并拦截不安全的后台操作 ([`0e59233`](https://github.com/domidoremi/windows-control-mcp/commit/0e59233a4eeb19256fc05b35ef3035784eef1497))
- docs(window): 同步唤醒期间的光标检查并更新至 0.10.132 ([`3cc196b`](https://github.com/domidoremi/windows-control-mcp/commit/3cc196bf28f76cd62a44e5db360f32099a92959b))

## [0.10.131](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.131) · 历史补录

提交时间：`2026-12-14T09:24:27+09:00` · [源码 `25b19b8`](https://github.com/domidoremi/windows-control-mcp/commit/25b19b80d2011aec755d7204947ca1be54e52734) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e5f57e13a7095d11a86523ac4368c15557a9573e...25b19b80d2011aec755d7204947ca1be54e52734)

- fix(observe): 拒绝写入已过期的新会话并保留订阅清理结果 ([`5b02ba3`](https://github.com/domidoremi/windows-control-mcp/commit/5b02ba3ff45bee2c2967b885dca75556205c939c))
- docs(observe): 说明会话创建超时并更新至 0.10.131 ([`25b19b8`](https://github.com/domidoremi/windows-control-mcp/commit/25b19b80d2011aec755d7204947ca1be54e52734))

## [0.10.130](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.130) · 历史补录

提交时间：`2026-12-14T09:17:34+09:00` · [源码 `e5f57e1`](https://github.com/domidoremi/windows-control-mcp/commit/e5f57e13a7095d11a86523ac4368c15557a9573e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/01099ece725b35cf927e338fa83f7f3bb9bd4824...e5f57e13a7095d11a86523ac4368c15557a9573e)

- fix(observe): 在同一次会话更新中取出 UIA 信号并分配序号 ([`83009e8`](https://github.com/domidoremi/windows-control-mcp/commit/83009e88494a936f9fe7a93dc06bd0f46ef12e21))
- docs(observe): 同步原生队列读取契约并更新至 0.10.130 ([`e5f57e1`](https://github.com/domidoremi/windows-control-mcp/commit/e5f57e13a7095d11a86523ac4368c15557a9573e))

## [0.10.129](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.129) · 历史补录

提交时间：`2026-12-14T09:07:56+09:00` · [源码 `01099ec`](https://github.com/domidoremi/windows-control-mcp/commit/01099ece725b35cf927e338fa83f7f3bb9bd4824) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8808235c3e1ccd4178c8c346228ba8ec3031d7d7...01099ece725b35cf927e338fa83f7f3bb9bd4824)

- fix(interact): 语义路由阻断时保留未派发和未回退证据 ([`2106e7b`](https://github.com/domidoremi/windows-control-mcp/commit/2106e7bc48694ff4fa4b29a8d72ff7cf481a2e8a))
- chore(version): 同步语义路由三语说明并更新至 0.10.129 ([`01099ec`](https://github.com/domidoremi/windows-control-mcp/commit/01099ece725b35cf927e338fa83f7f3bb9bd4824))

## [0.10.128](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.128) · 历史补录

提交时间：`2026-12-14T09:00:55+09:00` · [源码 `8808235`](https://github.com/domidoremi/windows-control-mcp/commit/8808235c3e1ccd4178c8c346228ba8ec3031d7d7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/12a53e5d0b86d1796ae7b32c179a9fe05adfb847...8808235c3e1ccd4178c8c346228ba8ec3031d7d7)

- fix(interact): 区分最小化拦截和部分派发的操作回执 ([`0fdbcff`](https://github.com/domidoremi/windows-control-mcp/commit/0fdbcff1c5c32f8f7bf7eade44c50ed73ab6064b))
- chore(version): 同步后台消息三语说明并更新至 0.10.128 ([`8808235`](https://github.com/domidoremi/windows-control-mcp/commit/8808235c3e1ccd4178c8c346228ba8ec3031d7d7))

## [0.10.127](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.127) · 历史补录

提交时间：`2026-12-14T08:53:38+09:00` · [源码 `12a53e5`](https://github.com/domidoremi/windows-control-mcp/commit/12a53e5d0b86d1796ae7b32c179a9fe05adfb847) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/915d3019f1bda1055ecb350920a00e94ec7fd7d7...12a53e5d0b86d1796ae7b32c179a9fe05adfb847)

- fix(observe): 保留帧等待期间观察到的短暂变化 ([`a4d1a77`](https://github.com/domidoremi/windows-control-mcp/commit/a4d1a779d164dec36be0bf51f90229458b532fcd))
- chore(version): 同步帧等待三语说明并更新至 0.10.127 ([`12a53e5`](https://github.com/domidoremi/windows-control-mcp/commit/12a53e5d0b86d1796ae7b32c179a9fe05adfb847))

## [0.10.126](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.126) · 历史补录

提交时间：`2026-12-14T08:45:29+09:00` · [源码 `915d301`](https://github.com/domidoremi/windows-control-mcp/commit/915d3019f1bda1055ecb350920a00e94ec7fd7d7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a147207b5b0a47ded8306b9ee0b4021fb6cdf695...915d3019f1bda1055ecb350920a00e94ec7fd7d7)

- fix(actions): 分别报告后台消息后的画面变化和比例达标结果 ([`cdc2310`](https://github.com/domidoremi/windows-control-mcp/commit/cdc23100e1c23c0b8784db04e0dd40a502b529f4))
- chore(release): 更新至 0.10.126 并说明后台操作画面比较结果 ([`915d301`](https://github.com/domidoremi/windows-control-mcp/commit/915d3019f1bda1055ecb350920a00e94ec7fd7d7))

## [0.10.125](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.125) · 历史补录

提交时间：`2026-12-14T08:38:52+09:00` · [源码 `a147207`](https://github.com/domidoremi/windows-control-mcp/commit/a147207b5b0a47ded8306b9ee0b4021fb6cdf695) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e91a1bbd7aace989b8ea29c9af32006065aca40a...a147207b5b0a47ded8306b9ee0b4021fb6cdf695)

- fix(observe): 区分检测到的像素变化和画面等待比例条件 ([`c41ffd1`](https://github.com/domidoremi/windows-control-mcp/commit/c41ffd161e7b39ac616f2ee7989ce973358f0257))
- chore(release): 更新至 0.10.125 并说明画面比较阈值 ([`a147207`](https://github.com/domidoremi/windows-control-mcp/commit/a147207b5b0a47ded8306b9ee0b4021fb6cdf695))

## [0.10.124](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.124) · 历史补录

提交时间：`2026-12-14T08:33:05+09:00` · [源码 `e91a1bb`](https://github.com/domidoremi/windows-control-mcp/commit/e91a1bbd7aace989b8ea29c9af32006065aca40a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/346071258fccae4f3320cd45dc71284e1744470f...e91a1bbd7aace989b8ea29c9af32006065aca40a)

- fix(observe): 等待失败缺少采样时不沿用先前的前台和光标保持结果 ([`e81a02b`](https://github.com/domidoremi/windows-control-mcp/commit/e81a02bc79238ac7af955744af9d7a75e25dab05))
- chore(release): 更新至 0.10.124 并说明等待采样与调用端点的区别 ([`e91a1bb`](https://github.com/domidoremi/windows-control-mcp/commit/e91a1bbd7aace989b8ea29c9af32006065aca40a))

## [0.10.123](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.123) · 历史补录

提交时间：`2026-12-14T08:23:34+09:00` · [源码 `3460712`](https://github.com/domidoremi/windows-control-mcp/commit/346071258fccae4f3320cd45dc71284e1744470f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fdca801e76de621a9e7a136ef08ef8d64ac578f8...346071258fccae4f3320cd45dc71284e1744470f)

- fix(isolation): 在操作回执和最近操作中保留派发阶段与方法 ([`edf9d4f`](https://github.com/domidoremi/windows-control-mcp/commit/edf9d4f7d69a8b12477bd948d69cc23287674a4a))
- chore(version): 更新至 0.10.123 并同步三语隔离派发说明 ([`3460712`](https://github.com/domidoremi/windows-control-mcp/commit/346071258fccae4f3320cd45dc71284e1744470f))

## [0.10.122](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.122) · 历史补录

提交时间：`2026-12-14T08:17:21+09:00` · [源码 `fdca801`](https://github.com/domidoremi/windows-control-mcp/commit/fdca801e76de621a9e7a136ef08ef8d64ac578f8) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5d11cff4d5ae9550589163c42dcb84eaa99e565c...fdca801e76de621a9e7a136ef08ef8d64ac578f8)

- fix(uia): 拦截无效展开操作并核对展开折叠状态 ([`e97f556`](https://github.com/domidoremi/windows-control-mcp/commit/e97f5566ba1df9693d9b92f79d566d6b14f2a3d9))
- chore(version): 更新至 0.10.122 并同步三语展开验证契约 ([`fdca801`](https://github.com/domidoremi/windows-control-mcp/commit/fdca801e76de621a9e7a136ef08ef8d64ac578f8))

## [0.10.121](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.121) · 历史补录

提交时间：`2026-12-14T08:10:32+09:00` · [源码 `5d11cff`](https://github.com/domidoremi/windows-control-mcp/commit/5d11cff4d5ae9550589163c42dcb84eaa99e565c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3efb8a7c4e490adeffb0745dc15be6204999e86d...5d11cff4d5ae9550589163c42dcb84eaa99e565c)

- fix(uia): 保留列表项默认调用并独立观察选中状态 ([`3d583dc`](https://github.com/domidoremi/windows-control-mcp/commit/3d583dc231b7a81374962a35aea76716cf6db441))
- chore(version): 更新至 0.10.121 并同步三语列表项调用契约 ([`5d11cff`](https://github.com/domidoremi/windows-control-mcp/commit/5d11cff4d5ae9550589163c42dcb84eaa99e565c))

## [0.10.120](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.120) · 历史补录

提交时间：`2026-12-14T08:01:03+09:00` · [源码 `3efb8a7`](https://github.com/domidoremi/windows-control-mcp/commit/3efb8a7c4e490adeffb0745dc15be6204999e86d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5867eacecd97bc73727b1efcedf4a85ac156c571...3efb8a7c4e490adeffb0745dc15be6204999e86d)

- fix(uia): 点击和显式选择共用选中状态读回并保留失败观测 ([`4192a5d`](https://github.com/domidoremi/windows-control-mcp/commit/4192a5d5a0f97441692733b547cd4686931eb0b1))
- chore(version): 更新至 0.10.120 并同步三语选择验证范围 ([`3efb8a7`](https://github.com/domidoremi/windows-control-mcp/commit/3efb8a7c4e490adeffb0745dc15be6204999e86d))

## [0.10.119](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.119) · 历史补录

提交时间：`2026-12-14T07:53:41+09:00` · [源码 `5867eac`](https://github.com/domidoremi/windows-control-mcp/commit/5867eacecd97bc73727b1efcedf4a85ac156c571) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8d48423080bd3512020f6ec848fa65e67301f4df...5867eacecd97bc73727b1efcedf4a85ac156c571)

- fix(capture): 保留截图摘要和后续错误中的窗口状态采样 ([`652b926`](https://github.com/domidoremi/windows-control-mcp/commit/652b926ad0d67b16bc4a907d9441d56375b19efb))
- chore(version): 更新至 0.10.119 并同步三语截图状态说明 ([`5867eac`](https://github.com/domidoremi/windows-control-mcp/commit/5867eacecd97bc73727b1efcedf4a85ac156c571))

## [0.10.118](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.118) · 历史补录

提交时间：`2026-12-14T07:47:34+09:00` · [源码 `8d48423`](https://github.com/domidoremi/windows-control-mcp/commit/8d48423080bd3512020f6ec848fa65e67301f4df) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/29062d0420e137d182957888ab36310f09560b52...8d48423080bd3512020f6ec848fa65e67301f4df)

- fix(capture): 采集前复查窗口可见性并保留失败原因 ([`29a921c`](https://github.com/domidoremi/windows-control-mcp/commit/29a921cc699ea90871bb597a76f9a34151cfe855))
- chore(version): 更新至 0.10.118 并同步三语窗口可见性契约 ([`8d48423`](https://github.com/domidoremi/windows-control-mcp/commit/8d48423080bd3512020f6ec848fa65e67301f4df))

## [0.10.117](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.117) · 历史补录

提交时间：`2026-12-14T07:40:46+09:00` · [源码 `29062d0`](https://github.com/domidoremi/windows-control-mcp/commit/29062d0420e137d182957888ab36310f09560b52) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/662b51b668a52490a366ba321e34d778d82aabb6...29062d0420e137d182957888ab36310f09560b52)

- fix(capture): 区分透明占位图与采集到的全黑窗口帧 ([`3c2e29d`](https://github.com/domidoremi/windows-control-mcp/commit/3c2e29d4aab204f133b30a88a53b934fb071ec16))
- chore(version): 更新至 0.10.117 并同步三语黑帧判定契约 ([`29062d0`](https://github.com/domidoremi/windows-control-mcp/commit/29062d0420e137d182957888ab36310f09560b52))

## [0.10.116](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.116) · 历史补录

提交时间：`2026-12-14T07:33:45+09:00` · [源码 `662b51b`](https://github.com/domidoremi/windows-control-mcp/commit/662b51b668a52490a366ba321e34d778d82aabb6) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d6614a6f9bf32a4d563b585238251003ea11a6fc...662b51b668a52490a366ba321e34d778d82aabb6)

- fix(observe): 跨视觉等待样本保留光标设置失败次数和最近错误 ([`fcf8ce7`](https://github.com/domidoremi/windows-control-mcp/commit/fcf8ce7ccc73a1bd1803714fae2dcbee4d241818))
- chore(version): 更新至 0.10.116 并同步三语等待契约 ([`662b51b`](https://github.com/domidoremi/windows-control-mcp/commit/662b51b668a52490a366ba321e34d778d82aabb6))

## [0.10.115](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.115) · 历史补录

提交时间：`2026-12-14T07:26:58+09:00` · [源码 `d6614a6`](https://github.com/domidoremi/windows-control-mcp/commit/d6614a6f9bf32a4d563b585238251003ea11a6fc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7e638aafdd3078efaa5c94a9c521be6f4a8f505d...d6614a6f9bf32a4d563b585238251003ea11a6fc)

- fix(capture): 为内存视觉采集保留 WGC 光标设置结果 ([`bce0ead`](https://github.com/domidoremi/windows-control-mcp/commit/bce0ead61d6eb434604342b950cd904f87fa4bd4))
- chore(version): 更新至 0.10.115 并同步三语视觉采集契约 ([`d6614a6`](https://github.com/domidoremi/windows-control-mcp/commit/d6614a6f9bf32a4d563b585238251003ea11a6fc))

## [0.10.114](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.114) · 历史补录

提交时间：`2026-12-14T07:18:05+09:00` · [源码 `7e638aa`](https://github.com/domidoremi/windows-control-mcp/commit/7e638aafdd3078efaa5c94a9c521be6f4a8f505d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/502325f304ff29b5711e55bc11fd19eaec2e039c...7e638aafdd3078efaa5c94a9c521be6f4a8f505d)

- fix(capture): 保留全黑帧的实际采集路径与降级原因 ([`10df8b7`](https://github.com/domidoremi/windows-control-mcp/commit/10df8b793ad6c266d7dc3b39185e8edd34ae9ed8))
- chore(version): 更新至 0.10.114 并同步三语黑帧说明 ([`7e638aa`](https://github.com/domidoremi/windows-control-mcp/commit/7e638aafdd3078efaa5c94a9c521be6f4a8f505d))

## [0.10.113](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.113) · 历史补录

提交时间：`2026-12-14T07:10:32+09:00` · [源码 `502325f`](https://github.com/domidoremi/windows-control-mcp/commit/502325f304ff29b5711e55bc11fd19eaec2e039c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7d13ec40011b987a0b2567b26f4d49b06643b9c7...502325f304ff29b5711e55bc11fd19eaec2e039c)

- fix(capture): 区分窗口占位图和真实帧并保留写入失败原因 ([`9fea601`](https://github.com/domidoremi/windows-control-mcp/commit/9fea6010203b9f72901625acaa747586a1877089))
- chore(version): 更新至 0.10.113 并同步三语截图说明 ([`502325f`](https://github.com/domidoremi/windows-control-mcp/commit/502325f304ff29b5711e55bc11fd19eaec2e039c))

## [0.10.112](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.112) · 历史补录

提交时间：`2026-12-14T06:59:37+09:00` · [源码 `7d13ec4`](https://github.com/domidoremi/windows-control-mcp/commit/7d13ec40011b987a0b2567b26f4d49b06643b9c7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1cd459dcfd353411a16754cdbe62d57d6727b212...7d13ec40011b987a0b2567b26f4d49b06643b9c7)

- fix(capture): 区分单帧截图请求、输入派发和结果验证 ([`6f6e5a7`](https://github.com/domidoremi/windows-control-mcp/commit/6f6e5a7209e64367041afc1a197db3d9843c4115))
- chore(version): 升至 0.10.112 并同步单帧截图证据说明 ([`7d13ec4`](https://github.com/domidoremi/windows-control-mcp/commit/7d13ec40011b987a0b2567b26f4d49b06643b9c7))

## [0.10.111](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.111) · 历史补录

提交时间：`2026-12-14T06:52:44+09:00` · [源码 `1cd459d`](https://github.com/domidoremi/windows-control-mcp/commit/1cd459dcfd353411a16754cdbe62d57d6727b212) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/71eade6a8495a5e8310a4cc97ab2a8fa02e31bd0...1cd459dcfd353411a16754cdbe62d57d6727b212)

- fix(capture): 保留 WGC 光标设置的确认结果和失败原因 ([`c404b7e`](https://github.com/domidoremi/windows-control-mcp/commit/c404b7ef5fb312ddc173458dcb7b9e8deb6c7263))
- chore(version): 升至 0.10.111 并同步光标捕获契约 ([`1cd459d`](https://github.com/domidoremi/windows-control-mcp/commit/1cd459dcfd353411a16754cdbe62d57d6727b212))

## [0.10.110](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.110) · 历史补录

提交时间：`2026-12-14T06:46:22+09:00` · [源码 `71eade6`](https://github.com/domidoremi/windows-control-mcp/commit/71eade6a8495a5e8310a4cc97ab2a8fa02e31bd0) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/16ad5b931cfe21a543d6be14d206b79825da26fe...71eade6a8495a5e8310a4cc97ab2a8fa02e31bd0)

- fix(capture): 避免黑底细线被误判为全黑帧并触发回退 ([`8413a26`](https://github.com/domidoremi/windows-control-mcp/commit/8413a26f3c0b3f56f6c10c771a643a947949cf54))
- chore(version): 升至 0.10.110 并说明黑帧判定边界 ([`71eade6`](https://github.com/domidoremi/windows-control-mcp/commit/71eade6a8495a5e8310a4cc97ab2a8fa02e31bd0))

## [0.10.109](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.109) · 历史补录

提交时间：`2026-12-14T06:35:14+09:00` · [源码 `16ad5b9`](https://github.com/domidoremi/windows-control-mcp/commit/16ad5b931cfe21a543d6be14d206b79825da26fe) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/804dbba50205172930dea04691b830afc214d780...16ad5b931cfe21a543d6be14d206b79825da26fe)

- fix(observe): 停止过期会话时准确记录缓冲区释放与原生清理 ([`327fcf5`](https://github.com/domidoremi/windows-control-mcp/commit/327fcf5873b05e21e4dbefb086e58834e1f0838a))
- chore(version): 同步 0.10.109 与三语会话停止契约 ([`16ad5b9`](https://github.com/domidoremi/windows-control-mcp/commit/16ad5b931cfe21a543d6be14d206b79825da26fe))

## [0.10.108](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.108) · 历史补录

提交时间：`2026-12-14T06:26:00+09:00` · [源码 `804dbba`](https://github.com/domidoremi/windows-control-mcp/commit/804dbba50205172930dea04691b830afc214d780) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/0670d197c8539e95685b4f37c6fc73edf23889c3...804dbba50205172930dea04691b830afc214d780)

- docs(readme): 重写三语接入指南与后台操作验证说明 ([`77e3302`](https://github.com/domidoremi/windows-control-mcp/commit/77e33020a875220e10a636d26543059e018bcb14))
- fix(observe): 标明 UIA 等待因会话或订阅不可用而跳过 ([`646ed55`](https://github.com/domidoremi/windows-control-mcp/commit/646ed55377880ac3126ac7f4aec8330420042048))
- chore(version): 同步 0.10.108 与三语等待失败契约 ([`804dbba`](https://github.com/domidoremi/windows-control-mcp/commit/804dbba50205172930dea04691b830afc214d780))

## [0.10.107](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.107) · 历史补录

提交时间：`2026-12-14T06:14:32+09:00` · [源码 `0670d19`](https://github.com/domidoremi/windows-control-mcp/commit/0670d197c8539e95685b4f37c6fc73edf23889c3) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/16651593b39797b5a6a61bcfeae19fe793310b97...0670d197c8539e95685b4f37c6fc73edf23889c3)

- fix(observe): 保留会话失效时的采样与唤醒证据 ([`ed4b439`](https://github.com/domidoremi/windows-control-mcp/commit/ed4b439c0f308ff4892be4313b9b355b66e74687))
- chore(version): 同步 0.10.107 版本与三语观察契约 ([`0670d19`](https://github.com/domidoremi/windows-control-mcp/commit/0670d197c8539e95685b4f37c6fc73edf23889c3))

## [0.10.106](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.106) · 历史补录

提交时间：`2026-12-14T06:06:38+09:00` · [源码 `1665159`](https://github.com/domidoremi/windows-control-mcp/commit/16651593b39797b5a6a61bcfeae19fe793310b97) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c753d4f7d59d086326e4ca789a2892364b9c6f69...16651593b39797b5a6a61bcfeae19fe793310b97)

- feat(observe): 支持单次帧快照显式请求后台唤醒 ([`58dc2ea`](https://github.com/domidoremi/windows-control-mcp/commit/58dc2ea41010fbf59d139284ffbb17c04bc0f4b6))
- chore(version): 同步 0.10.106 版本和三语快照唤醒契约 ([`1665159`](https://github.com/domidoremi/windows-control-mcp/commit/16651593b39797b5a6a61bcfeae19fe793310b97))

## [0.10.105](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.105) · 历史补录

提交时间：`2026-12-14T06:00:29+09:00` · [源码 `c753d4f`](https://github.com/domidoremi/windows-control-mcp/commit/c753d4f7d59d086326e4ca789a2892364b9c6f69) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5f88246d51d07b73b65258a0c03e074a64c50d8c...c753d4f7d59d086326e4ca789a2892364b9c6f69)

- fix(observe): 拒绝空白窗口选择器并阻止误用会话目标 ([`9bae704`](https://github.com/domidoremi/windows-control-mcp/commit/9bae704ba12309f33a71b6b58655cb92cb25a32e))
- chore(version): 同步 0.10.105 版本和三语窗口选择契约 ([`c753d4f`](https://github.com/domidoremi/windows-control-mcp/commit/c753d4f7d59d086326e4ca789a2892364b9c6f69))

## [0.10.104](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.104) · 历史补录

提交时间：`2026-12-14T05:55:22+09:00` · [源码 `5f88246`](https://github.com/domidoremi/windows-control-mcp/commit/5f88246d51d07b73b65258a0c03e074a64c50d8c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/eb12ede37070dc0234617b013684694b330fd3c9...5f88246d51d07b73b65258a0c03e074a64c50d8c)

- fix(observe): 在事件摘要中按页保留历史帧回执 ([`4f40282`](https://github.com/domidoremi/windows-control-mcp/commit/4f402821f8c61f4681e892a4db9ef1153eb63a7c))
- chore(version): 同步 0.10.104 版本和三语帧回执契约 ([`5f88246`](https://github.com/domidoremi/windows-control-mcp/commit/5f88246d51d07b73b65258a0c03e074a64c50d8c))

## [0.10.103](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.103) · 历史补录

提交时间：`2026-12-14T05:45:23+09:00` · [源码 `eb12ede`](https://github.com/domidoremi/windows-control-mcp/commit/eb12ede37070dc0234617b013684694b330fd3c9) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/12a7001711b19772b84ff01b29e5dde5e8f37e79...eb12ede37070dc0234617b013684694b330fd3c9)

- fix(observe): 在快照摘要和事件读取失败时保留帧报告 ([`adb12a3`](https://github.com/domidoremi/windows-control-mcp/commit/adb12a3897bd3ddbc0a91b0f76c6d89ee02da635))
- docs(mcp): 同步快照失败契约并更新到 0.10.103 ([`eb12ede`](https://github.com/domidoremi/windows-control-mcp/commit/eb12ede37070dc0234617b013684694b330fd3c9))

## [0.10.102](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.102) · 历史补录

提交时间：`2026-12-14T05:37:08+09:00` · [源码 `12a7001`](https://github.com/domidoremi/windows-control-mcp/commit/12a7001711b19772b84ff01b29e5dde5e8f37e79) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f051b0b67691269aafdb0b24da30e8743cf46715...12a7001711b19772b84ff01b29e5dde5e8f37e79)

- fix(automation): 观察失败时引导核对实际派发回执 ([`f6fd96c`](https://github.com/domidoremi/windows-control-mcp/commit/f6fd96c5d2ecbcd8021745e672edf23008577520))
- fix(runtime): 区分历史唤醒和动作首尾最小化状态变化 ([`d3f0e46`](https://github.com/domidoremi/windows-control-mcp/commit/d3f0e4692ef7e995b100a57436c62ba368a3f677))
- docs(mcp): 同步唤醒记录和重试契约并更新到 0.10.102 ([`12a7001`](https://github.com/domidoremi/windows-control-mcp/commit/12a7001711b19772b84ff01b29e5dde5e8f37e79))

## [0.10.101](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.101) · 历史补录

提交时间：`2026-12-14T05:29:53+09:00` · [源码 `f051b0b`](https://github.com/domidoremi/windows-control-mcp/commit/f051b0b67691269aafdb0b24da30e8743cf46715) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/aa7d31a7dded4f49651b9af55b561e3a54419521...f051b0b67691269aafdb0b24da30e8743cf46715)

- fix(runtime): 将视觉采样安全性纳入后台动作回执 ([`9937f52`](https://github.com/domidoremi/windows-control-mcp/commit/9937f52fdb2432a4c32dc60e6f3a9b03624bf3a1))
- docs(mcp): 同步截图安全契约并更新到 0.10.101 ([`f051b0b`](https://github.com/domidoremi/windows-control-mcp/commit/f051b0b67691269aafdb0b24da30e8743cf46715))

## [0.10.100](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.100) · 历史补录

提交时间：`2026-12-14T05:18:41+09:00` · [源码 `aa7d31a`](https://github.com/domidoremi/windows-control-mcp/commit/aa7d31a7dded4f49651b9af55b561e3a54419521) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4e4bf482924f860451f8ec2bd231897147ab8284...aa7d31a7dded4f49651b9af55b561e3a54419521)

- fix(interact): 排除采集路由不同或不可靠的操作前后帧 ([`fbe47d2`](https://github.com/domidoremi/windows-control-mcp/commit/fbe47d2c39183abf9db31b4155a9c87ce47f1e8a))
- docs(interact): 同步视觉比较契约并更新至 0.10.100 ([`aa7d31a`](https://github.com/domidoremi/windows-control-mcp/commit/aa7d31a7dded4f49651b9af55b561e3a54419521))

## [0.10.99](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.99) · 历史补录

提交时间：`2026-12-14T05:12:40+09:00` · [源码 `4e4bf48`](https://github.com/domidoremi/windows-control-mcp/commit/4e4bf482924f860451f8ec2bd231897147ab8284) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4ab2595c60a2ccbd610e45946461a9dcddb45e82...4e4bf482924f860451f8ec2bd231897147ab8284)

- fix(observe): 帧等待跳过与首帧采集路由不同的样本 ([`1d6aa2d`](https://github.com/domidoremi/windows-control-mcp/commit/1d6aa2d6d778000848c0252cba96b2bf6f1c9710))
- fix(isolation): 按目标重建切换采集路由后的帧基线 ([`5ad4550`](https://github.com/domidoremi/windows-control-mcp/commit/5ad4550eb60e5de4508d3f7b3b6576bc9caff002))
- docs(observe): 同步帧等待和隔离采集契约至 0.10.99 ([`4e4bf48`](https://github.com/domidoremi/windows-control-mcp/commit/4e4bf482924f860451f8ec2bd231897147ab8284))

## [0.10.98](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.98) · 历史补录

提交时间：`2026-12-14T05:02:23+09:00` · [源码 `4ab2595`](https://github.com/domidoremi/windows-control-mcp/commit/4ab2595c60a2ccbd610e45946461a9dcddb45e82) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/db69cf3f3e735d9e37b08bc483cfd9a8662a1008...4ab2595c60a2ccbd610e45946461a9dcddb45e82)

- fix(observe): 切换截图路由时重建窗口帧基线 ([`4dda8a9`](https://github.com/domidoremi/windows-control-mcp/commit/4dda8a95c602732b48c0d4bc5008b7438643fd09))
- docs(observe): 同步路由切换契约并更新至 0.10.98 ([`4ab2595`](https://github.com/domidoremi/windows-control-mcp/commit/4ab2595c60a2ccbd610e45946461a9dcddb45e82))

## [0.10.97](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.97) · 历史补录

提交时间：`2026-12-14T04:55:27+09:00` · [源码 `db69cf3`](https://github.com/domidoremi/windows-control-mcp/commit/db69cf3f3e735d9e37b08bc483cfd9a8662a1008) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8fdacc7434a02f780e844e2f435462789e6063c0...db69cf3f3e735d9e37b08bc483cfd9a8662a1008)

- fix(uia): 优先读回复选框切换状态并核验隔离窗口身份 ([`67ef77a`](https://github.com/domidoremi/windows-control-mcp/commit/67ef77a8b2304baba4982eb0c57d1247185797f4))
- test(isolation): 独立核对自有复选框切换和进程回收 ([`141db90`](https://github.com/domidoremi/windows-control-mcp/commit/141db90297207db45e05a36b4de46dc0d2ae274a))
- chore(contract): 同步 0.10.97 复选框验证契约与三语文档 ([`db69cf3`](https://github.com/domidoremi/windows-control-mcp/commit/db69cf3f3e735d9e37b08bc483cfd9a8662a1008))

## [0.10.96](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.96) · 历史补录

提交时间：`2026-12-14T04:46:01+09:00` · [源码 `8fdacc7`](https://github.com/domidoremi/windows-control-mcp/commit/8fdacc7434a02f780e844e2f435462789e6063c0) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4986941865c57afe08680f1a01c18f01f13422aa...8fdacc7434a02f780e844e2f435462789e6063c0)

- fix(winrt): 核对 WGC 和 OCR 资源清理登记与回执 ([`25ae0e9`](https://github.com/domidoremi/windows-control-mcp/commit/25ae0e9f8c47da0bf00aa2653801caffad15b0cb))
- test(ocr): 验证位图关闭记录缺失时阻止识别结果交付 ([`2230ba4`](https://github.com/domidoremi/windows-control-mcp/commit/2230ba45401b4431e2cf1a0406fbd598c4d1c474))
- chore(contract): 同步 0.10.96 清理观测契约与三语文档 ([`8fdacc7`](https://github.com/domidoremi/windows-control-mcp/commit/8fdacc7434a02f780e844e2f435462789e6063c0))

## [0.10.95](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.95) · 历史补录

提交时间：`2026-12-14T04:39:19+09:00` · [源码 `4986941`](https://github.com/domidoremi/windows-control-mcp/commit/4986941865c57afe08680f1a01c18f01f13422aa) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1306710ffd2d8b78c4accbdbe69fa57110536fb9...4986941865c57afe08680f1a01c18f01f13422aa)

- fix(scroll): 保留单轴滚动方向并拒绝 UIA 双轴请求 ([`54da3f2`](https://github.com/domidoremi/windows-control-mcp/commit/54da3f2c8392c9c9f99cd968aa3d09234e5f060c))
- fix(cdp): 水平滚动不再附加垂直滚轮增量 ([`9c7e5ff`](https://github.com/domidoremi/windows-control-mcp/commit/9c7e5ffb426000f24fee41a40485e2074fed7260))
- chore(contract): 同步滚动轴默认值与 0.10.95 三语契约 ([`4986941`](https://github.com/domidoremi/windows-control-mcp/commit/4986941865c57afe08680f1a01c18f01f13422aa))

## [0.10.94](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.94) · 历史补录

提交时间：`2026-12-14T04:30:37+09:00` · [源码 `1306710`](https://github.com/domidoremi/windows-control-mcp/commit/1306710ffd2d8b78c4accbdbe69fa57110536fb9) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/2a8d3890db8c86aced42916ca69943b6ccb307e6...1306710ffd2d8b78c4accbdbe69fa57110536fb9)

- feat(uia): 核对实际滚动方向并保留部分派发观测 ([`8f434aa`](https://github.com/domidoremi/windows-control-mcp/commit/8f434aa908b8937b9ee09ceaeed8dc0e4983f4d4))
- test(isolation): 对照列表首项位置验收滚动和顶端边界 ([`18b3c90`](https://github.com/domidoremi/windows-control-mcp/commit/18b3c906c525325beb6a0cae671efa0a0b18bd86))
- chore(release): 同步滚动方向契约并提升至 0.10.94 ([`1306710`](https://github.com/domidoremi/windows-control-mcp/commit/1306710ffd2d8b78c4accbdbe69fa57110536fb9))

## [0.10.93](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.93) · 历史补录

提交时间：`2026-12-14T04:25:17+09:00` · [源码 `2a8d389`](https://github.com/domidoremi/windows-control-mcp/commit/2a8d3890db8c86aced42916ca69943b6ccb307e6) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d9a3d7eebfeaeddbf9181ce12db8db5bfee7268d...2a8d3890db8c86aced42916ca69943b6ccb307e6)

- feat(uia): 读取同一列表项选择前后的选中状态 ([`734b6ed`](https://github.com/domidoremi/windows-control-mcp/commit/734b6edec6a7e84c759b42c6af7ecf3c18f0810a))
- feat(isolation): 核对选择回执与自有列表项实际状态 ([`cece8dc`](https://github.com/domidoremi/windows-control-mcp/commit/cece8dc748cb22702ac7e54647e20f782b3e78dd))
- chore(release): 同步列表选择验证契约并提升至 0.10.93 ([`2a8d389`](https://github.com/domidoremi/windows-control-mcp/commit/2a8d3890db8c86aced42916ca69943b6ccb307e6))

## [0.10.92](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.92) · 历史补录

提交时间：`2026-12-14T04:16:09+09:00` · [源码 `d9a3d7e`](https://github.com/domidoremi/windows-control-mcp/commit/d9a3d7eebfeaeddbf9181ce12db8db5bfee7268d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/098405404db8e428513ddcdee5036ea9ff56e7c2...d9a3d7eebfeaeddbf9181ce12db8db5bfee7268d)

- feat(uia): 区分值写入确认、变化与同控件目标值读回 ([`fc6c04b`](https://github.com/domidoremi/windows-control-mcp/commit/fc6c04bb5d62d2b9a1c1dc2b860f1d3c13d04c43))
- feat(isolation): 保留值读回证据并验证自有桌面写入与清空 ([`442468e`](https://github.com/domidoremi/windows-control-mcp/commit/442468e0f6f3ee4865799a5605b3e456b40b8b59))
- chore(release): 同步 UIA 读回契约并提升至 0.10.92 ([`d9a3d7e`](https://github.com/domidoremi/windows-control-mcp/commit/d9a3d7eebfeaeddbf9181ce12db8db5bfee7268d))

## [0.10.91](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.91) · 历史补录

提交时间：`2026-12-14T03:31:35+09:00` · [源码 `0984054`](https://github.com/domidoremi/windows-control-mcp/commit/098405404db8e428513ddcdee5036ea9ff56e7c2) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c40af02d074d9d6e28f1475beb7ade8b6cdaba5b...098405404db8e428513ddcdee5036ea9ff56e7c2)

- fix(runtime): 防止并发重复执行同键计划并记录实际调用次数 ([`8452827`](https://github.com/domidoremi/windows-control-mcp/commit/8452827e0d516ca2caa9b720166aa48d8056b7b5))
- test(mcp): 验证幂等键拒绝和重放的零执行回执 ([`631ca9d`](https://github.com/domidoremi/windows-control-mcp/commit/631ca9df9617205b596d757d13e86f727be9d428))
- docs(native): 同步 0.10.91 并发去重和重放契约 ([`0984054`](https://github.com/domidoremi/windows-control-mcp/commit/098405404db8e428513ddcdee5036ea9ff56e7c2))

## [0.10.90](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.90) · 历史补录

提交时间：`2026-12-14T02:53:43+09:00` · [源码 `c40af02`](https://github.com/domidoremi/windows-control-mcp/commit/c40af02d074d9d6e28f1475beb7ade8b6cdaba5b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b054146b0299277f92522f4644a43a39f04a946d...c40af02d074d9d6e28f1475beb7ade8b6cdaba5b)

- 区间包含 9 个提交；以下列出最后 8 个，完整变更见提交区间。
- fix(capture): 区分采集子进程进度、管道结束和完整回执 ([`5262ded`](https://github.com/domidoremi/windows-control-mcp/commit/5262ded3088f9b74b3c9a886ee70fcce0bbd8d4b))
- fix(plan): 校验自动化动作和工作流补丁并定位错误字段 ([`a907065`](https://github.com/domidoremi/windows-control-mcp/commit/a907065428fca2f7720299bb30e7ce77763bdffc))
- fix(providers): 在查找目标和执行语义操作前校验选择器与参数 ([`a886ff8`](https://github.com/domidoremi/windows-control-mcp/commit/a886ff8fd7fc84dbe9cfc474f954d396c4613519))
- fix(isolation): 在提交自有桌面命令前校验参数并保留拒绝原因 ([`99ef025`](https://github.com/domidoremi/windows-control-mcp/commit/99ef0253a9259abfe57a446fe0a2988aa9470b8d))
- fix(orchestration): 按计划传递动作参数并保留验证阶段回执 ([`2968fcf`](https://github.com/domidoremi/windows-control-mcp/commit/2968fcf9eaf329c79492e4833a8c1c3ba650f845))
- fix(runtime): 拒绝冲突截图目标和无效输入并记录未执行状态 ([`ab01834`](https://github.com/domidoremi/windows-control-mcp/commit/ab01834dd1f0c17f7e7414361cab8a1e732b3c45))
- fix(mcp): 对齐标准输入工具校验和运行时失败证据 ([`8a43692`](https://github.com/domidoremi/windows-control-mcp/commit/8a436920d9f90994b4fe964be1b215e5e09ce5ba))
- docs(native): 同步 0.10.90 工具契约和原生验收边界 ([`c40af02`](https://github.com/domidoremi/windows-control-mcp/commit/c40af02d074d9d6e28f1475beb7ade8b6cdaba5b))

## [0.10.81](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.81) · 历史补录

提交时间：`2026-12-13T18:15:15+09:00` · [源码 `b054146`](https://github.com/domidoremi/windows-control-mcp/commit/b054146b0299277f92522f4644a43a39f04a946d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/adc869ba304648e07d27de36bc6ce8378ecc2156...b054146b0299277f92522f4644a43a39f04a946d)

- docs(native): 记录 0.10.80 捕获子进程验收边界 ([`19ea586`](https://github.com/domidoremi/windows-control-mcp/commit/19ea5864e3a13e0bc1ac55ed478e40a6f5f6edb9))
- perf(capture): 使用原生事件等待捕获子进程 ([`b054146`](https://github.com/domidoremi/windows-control-mcp/commit/b054146b0299277f92522f4644a43a39f04a946d))

## [0.10.80](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.80) · 历史补录

提交时间：`2026-12-13T17:41:13+09:00` · [源码 `adc869b`](https://github.com/domidoremi/windows-control-mcp/commit/adc869ba304648e07d27de36bc6ce8378ecc2156) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/163389fa1c20b2175eb0d5ec076da44c390eb714...adc869ba304648e07d27de36bc6ce8378ecc2156)

- fix(capture): 隔离 PrintWindow 并保留请求清理证据 ([`adc869b`](https://github.com/domidoremi/windows-control-mcp/commit/adc869ba304648e07d27de36bc6ce8378ecc2156))

## [0.10.79](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.79) · 历史补录

提交时间：`2026-12-13T15:16:39+09:00` · [源码 `163389f`](https://github.com/domidoremi/windows-control-mcp/commit/163389fa1c20b2175eb0d5ec076da44c390eb714) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/48d478a556baa52034eab0898eae4bd8bb0013dd...163389fa1c20b2175eb0d5ec076da44c390eb714)

- fix(isolation): 保留语义帧回执并确认夹具绘制准备 ([`6a11dbe`](https://github.com/domidoremi/windows-control-mcp/commit/6a11dbe9009aaceeefda07852b2bc5e2b043bfa3))
- docs(native): 记录 0.10.79 所属线程绘制验收 ([`163389f`](https://github.com/domidoremi/windows-control-mcp/commit/163389fa1c20b2175eb0d5ec076da44c390eb714))

## [0.10.78](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.78) · 历史补录

提交时间：`2026-12-13T14:32:43+09:00` · [源码 `48d478a`](https://github.com/domidoremi/windows-control-mcp/commit/48d478a556baa52034eab0898eae4bd8bb0013dd) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a010c46f6238d22b63bc8b0d182988d8860ce824...48d478a556baa52034eab0898eae4bd8bb0013dd)

- test(dom): 保留键盘释放失败的传输诊断 ([`6e887e0`](https://github.com/domidoremi/windows-control-mcp/commit/6e887e0f2db69c97f64faa578abf993082e40e5b))
- docs(native): 记录 0.10.77 动态视觉等待验收 ([`6c9de86`](https://github.com/domidoremi/windows-control-mcp/commit/6c9de8610d0e85a392e64ca9b2c86401cd66faeb))
- test(observe): 验证真实帧等待变化与窗口丢失 ([`e260249`](https://github.com/domidoremi/windows-control-mcp/commit/e2602493dba3639e47015e7939af3281c177afe2))
- test(isolation): 增加只读拒绝前的帧对照 ([`85566c1`](https://github.com/domidoremi/windows-control-mcp/commit/85566c148132fb58b8f730d1a240b4d363665cc7))
- docs(native): 记录 0.10.78 帧等待与隔离验收 ([`48d478a`](https://github.com/domidoremi/windows-control-mcp/commit/48d478a556baa52034eab0898eae4bd8bb0013dd))

## [0.10.77](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.77) · 历史补录

提交时间：`2026-12-13T13:49:56+09:00` · [源码 `a010c46`](https://github.com/domidoremi/windows-control-mcp/commit/a010c46f6238d22b63bc8b0d182988d8860ce824) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/2b95778807312c747b42a9f1112a9f883884e1d7...a010c46f6238d22b63bc8b0d182988d8860ce824)

- docs(native): 记录 0.10.76 视觉等待验收 ([`490d406`](https://github.com/domidoremi/windows-control-mcp/commit/490d4063f377fdf16cd61d3c8ae78b5fe8844896))
- test(observe): 验证动态视觉等待与窗口消失 ([`a010c46`](https://github.com/domidoremi/windows-control-mcp/commit/a010c46f6238d22b63bc8b0d182988d8860ce824))

## [0.10.76](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.76) · 历史补录

提交时间：`2026-12-13T12:56:24+09:00` · [源码 `2b95778`](https://github.com/domidoremi/windows-control-mcp/commit/2b95778807312c747b42a9f1112a9f883884e1d7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4f5362aad8706c2976337b2e21963afd9b48c442...2b95778807312c747b42a9f1112a9f883884e1d7)

- docs(native): 记录 0.10.75 多帧等待验收 ([`dfc05d3`](https://github.com/domidoremi/windows-control-mcp/commit/dfc05d3b039ce6750ddb163c3956005eda941ea0))
- fix(observe): 保留固定窗口视觉等待的累计证据 ([`2b95778`](https://github.com/domidoremi/windows-control-mcp/commit/2b95778807312c747b42a9f1112a9f883884e1d7))

## [0.10.75](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.75) · 历史补录

提交时间：`2026-12-13T12:03:07+09:00` · [源码 `4f5362a`](https://github.com/domidoremi/windows-control-mcp/commit/4f5362aad8706c2976337b2e21963afd9b48c442) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e56c1fdffe2da15132f9d9e067cbc6b5e91bf047...4f5362aad8706c2976337b2e21963afd9b48c442)

- docs(native): 记录 0.10.74 阈值边界验收 ([`a9160ca`](https://github.com/domidoremi/windows-control-mcp/commit/a9160cae2ecbe71fb0b4f5c9d33fc9175ceb7f74))
- fix(observe): 保留多帧等待的唤醒与状态证据 ([`4f5362a`](https://github.com/domidoremi/windows-control-mcp/commit/4f5362aad8706c2976337b2e21963afd9b48c442))

## [0.10.74](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.74) · 历史补录

提交时间：`2026-12-13T11:13:10+09:00` · [源码 `e56c1fd`](https://github.com/domidoremi/windows-control-mcp/commit/e56c1fdffe2da15132f9d9e067cbc6b5e91bf047) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/aafe4cae202a8f6b10d297f9b77254dd04146b55...e56c1fdffe2da15132f9d9e067cbc6b5e91bf047)

- docs(native): 记录 0.10.73 缺帧提示验收 ([`97d7d02`](https://github.com/domidoremi/windows-control-mcp/commit/97d7d02be898368c621795aa783c211a931b6055))
- fix(observe): 拒绝非法帧变化阈值 ([`e56c1fd`](https://github.com/domidoremi/windows-control-mcp/commit/e56c1fdffe2da15132f9d9e067cbc6b5e91bf047))

## [0.10.73](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.73) · 历史补录

提交时间：`2026-12-13T10:41:47+09:00` · [源码 `aafe4ca`](https://github.com/domidoremi/windows-control-mcp/commit/aafe4cae202a8f6b10d297f9b77254dd04146b55) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f2fb8a4f9fded8059a2d079f723599dcecf4d4ea...aafe4cae202a8f6b10d297f9b77254dd04146b55)

- test(native): 复核图像预算与夹具打印帧 ([`c6faae1`](https://github.com/domidoremi/windows-control-mcp/commit/c6faae19e7f908ee4cded954b86460d717d6ec25))
- docs(native): 记录 0.10.72 图像预算验收 ([`b1fa0f9`](https://github.com/domidoremi/windows-control-mcp/commit/b1fa0f9b70a70cdcef3d738aaa000ce64a086541))
- fix(vision): 修正最小化无帧恢复提示 ([`aafe4ca`](https://github.com/domidoremi/windows-control-mcp/commit/aafe4cae202a8f6b10d297f9b77254dd04146b55))

## [0.10.72](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.72) · 历史补录

提交时间：`2026-12-13T10:13:12+09:00` · [源码 `f2fb8a4`](https://github.com/domidoremi/windows-control-mcp/commit/f2fb8a4f9fded8059a2d079f723599dcecf4d4ea) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fddca520e38facc40304f7b3b9e8e5b71f109ec5...f2fb8a4f9fded8059a2d079f723599dcecf4d4ea)

- docs(native): 记录 0.10.71 遮挡与清理验收 ([`c91d05b`](https://github.com/domidoremi/windows-control-mcp/commit/c91d05b96b970e5788f44d2bfa9168bfeb99b9f0))
- fix(vision): 限制图像匹配并明确观察状态 ([`f2fb8a4`](https://github.com/domidoremi/windows-control-mcp/commit/f2fb8a4f9fded8059a2d079f723599dcecf4d4ea))

## [0.10.71](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.71) · 历史补录

提交时间：`2026-12-13T08:43:06+09:00` · [源码 `fddca52`](https://github.com/domidoremi/windows-control-mcp/commit/fddca520e38facc40304f7b3b9e8e5b71f109ec5) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fea909f006f92c6d0deff564fd3ecc5069f29dc2...fddca520e38facc40304f7b3b9e8e5b71f109ec5)

- test(smoke): 验证图像阈值的原生 MCP 拒绝 ([`2539c87`](https://github.com/domidoremi/windows-control-mcp/commit/2539c8763443d16296af92f352f8c69a1666b436))
- docs(native): 记录 0.10.70 阈值契约与验收 ([`eeb6907`](https://github.com/domidoremi/windows-control-mcp/commit/eeb6907c6e8506092923c0c844c6e945ea5c1629))
- test(native): 复核遮挡状态与夹具清理端点 ([`fddca52`](https://github.com/domidoremi/windows-control-mcp/commit/fddca520e38facc40304f7b3b9e8e5b71f109ec5))

## [0.10.70](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.70) · 历史补录

提交时间：`2026-12-13T08:14:25+09:00` · [源码 `fea909f`](https://github.com/domidoremi/windows-control-mcp/commit/fea909f006f92c6d0deff564fd3ecc5069f29dc2) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1eb8dae7921a4146577084b42cbb13bb47368cf1...fea909f006f92c6d0deff564fd3ecc5069f29dc2)

- docs(native): 记录 0.10.69 模板验证与原生验收 ([`83025cd`](https://github.com/domidoremi/windows-control-mcp/commit/83025cd3852fd2515eb7a7a94d8f99e6246100d8))
- fix(vision): 在解码和唤醒前校验图像阈值 ([`fea909f`](https://github.com/domidoremi/windows-control-mcp/commit/fea909f006f92c6d0deff564fd3ecc5069f29dc2))

## [0.10.69](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.69) · 历史补录

提交时间：`2026-12-13T07:40:11+09:00` · [源码 `1eb8dae`](https://github.com/domidoremi/windows-control-mcp/commit/1eb8dae7921a4146577084b42cbb13bb47368cf1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d92c77785189d23f2c6f5245230f8fd3bc538918...1eb8dae7921a4146577084b42cbb13bb47368cf1)

- docs(native): 记录 0.10.68 精确匹配与原生验收 ([`a466460`](https://github.com/domidoremi/windows-control-mcp/commit/a4664604928ce6118ddb99f871314eec33ffb4da))
- fix(vision): 捕获前拒绝空模板掩码 ([`1eb8dae`](https://github.com/domidoremi/windows-control-mcp/commit/1eb8dae7921a4146577084b42cbb13bb47368cf1))

## [0.10.68](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.68) · 历史补录

提交时间：`2026-12-13T07:21:16+09:00` · [源码 `d92c777`](https://github.com/domidoremi/windows-control-mcp/commit/d92c77785189d23f2c6f5245230f8fd3bc538918) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/11631b61a95c90cc1b920fac212b33f5da36a488...d92c77785189d23f2c6f5245230f8fd3bc538918)

- docs(native): 记录 0.10.67 命中边界与原生验收 ([`7782679`](https://github.com/domidoremi/windows-control-mcp/commit/77826793132e9c74165e5966d74957b108ccd9b6))
- fix(vision): 完整搜索避免模板漏检与错选 ([`d92c777`](https://github.com/domidoremi/windows-control-mcp/commit/d92c77785189d23f2c6f5245230f8fd3bc538918))

## [0.10.67](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.67) · 历史补录

提交时间：`2026-12-13T06:25:14+09:00` · [源码 `11631b6`](https://github.com/domidoremi/windows-control-mcp/commit/11631b61a95c90cc1b920fac212b33f5da36a488) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1c83057154ea90a15850eb8f380565073922d36b...11631b61a95c90cc1b920fac212b33f5da36a488)

- docs(native): 记录 0.10.66 会话证据与原生验收 ([`bb55ba5`](https://github.com/domidoremi/windows-control-mcp/commit/bb55ba5cc82629ff37e3507fe88998629ab46ab0))
- fix(bg-input): 拒绝截断的子窗口命中 ([`11631b6`](https://github.com/domidoremi/windows-control-mcp/commit/11631b61a95c90cc1b920fac212b33f5da36a488))

## [0.10.66](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.66) · 历史补录

提交时间：`2026-12-13T05:43:15+09:00` · [源码 `1c83057`](https://github.com/domidoremi/windows-control-mcp/commit/1c83057154ea90a15850eb8f380565073922d36b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/035071426b531fc3c787a2e65ff1a7b4d2475c51...1c83057154ea90a15850eb8f380565073922d36b)

- docs(native): 记录 0.10.65 区域校验与原生验收 ([`0d34533`](https://github.com/domidoremi/windows-control-mcp/commit/0d345337724ad07dcda7ae46ab2e7185b178a719))
- fix(actions): 保留旧交互完整会话观测 ([`1c83057`](https://github.com/domidoremi/windows-control-mcp/commit/1c83057154ea90a15850eb8f380565073922d36b))

## [0.10.65](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.65) · 历史补录

提交时间：`2026-12-13T05:06:58+09:00` · [源码 `0350714`](https://github.com/domidoremi/windows-control-mcp/commit/035071426b531fc3c787a2e65ff1a7b4d2475c51) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/91d3a7d5554de5a4befd7ee1cb6eed45798ef69f...035071426b531fc3c787a2e65ff1a7b4d2475c51)

- docs(native): 记录 0.10.64 分块响应与会话验收 ([`6e145eb`](https://github.com/domidoremi/windows-control-mcp/commit/6e145ebed073408ccd17a6af277711d8693b946e))
- fix(vision): 拒绝非法图像搜索区域 ([`0350714`](https://github.com/domidoremi/windows-control-mcp/commit/035071426b531fc3c787a2e65ff1a7b4d2475c51))

## [0.10.64](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.64) · 历史补录

提交时间：`2026-12-13T04:27:18+09:00` · [源码 `91d3a7d`](https://github.com/domidoremi/windows-control-mcp/commit/91d3a7d5554de5a4befd7ee1cb6eed45798ef69f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/824770de899d0cf46c7096d605057b4b84f4618f...91d3a7d5554de5a4befd7ee1cb6eed45798ef69f)

- docs(native): 记录 0.10.63 HTTP 截止与会话失败 ([`b9b778d`](https://github.com/domidoremi/windows-control-mcp/commit/b9b778d733b4d8d06397d58ba4b7a4d13dadec85))
- fix(dom): 按字节读取 chunked HTTP 完成边界 ([`91d3a7d`](https://github.com/domidoremi/windows-control-mcp/commit/91d3a7d5554de5a4befd7ee1cb6eed45798ef69f))

## [0.10.63](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.63) · 历史补录

提交时间：`2026-12-13T03:57:52+09:00` · [源码 `824770d`](https://github.com/domidoremi/windows-control-mcp/commit/824770de899d0cf46c7096d605057b4b84f4618f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1c0292801fe9863453f628271f8e703cfa89c36c...824770de899d0cf46c7096d605057b4b84f4618f)

- docs(native): 记录 0.10.62 截止时间与实测失败 ([`3d8dcb7`](https://github.com/domidoremi/windows-control-mcp/commit/3d8dcb767e4da5a9f0b7726ac2ec64b7c04d0d4b))
- fix(dom): 为 CDP HTTP 发现共享截止时间 ([`824770d`](https://github.com/domidoremi/windows-control-mcp/commit/824770de899d0cf46c7096d605057b4b84f4618f))

## [0.10.62](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.62) · 历史补录

提交时间：`2026-12-13T03:27:25+09:00` · [源码 `1c02928`](https://github.com/domidoremi/windows-control-mcp/commit/1c0292801fe9863453f628271f8e703cfa89c36c) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/db991d8c9eadf9d217d833e7bbadd5c8a4a4d194...1c0292801fe9863453f628271f8e703cfa89c36c)

- docs(native): 记录 0.10.61 指针释放与会话失败 ([`29b6cdd`](https://github.com/domidoremi/windows-control-mcp/commit/29b6cdd3b3dab2feeeb24514d4a4635977d299b7))
- fix(dom): 为 CDP WebSocket 共享传输截止时间 ([`1c02928`](https://github.com/domidoremi/windows-control-mcp/commit/1c0292801fe9863453f628271f8e703cfa89c36c))

## [0.10.61](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.61) · 历史补录

提交时间：`2026-12-13T02:41:13+09:00` · [源码 `db991d8`](https://github.com/domidoremi/windows-control-mcp/commit/db991d8c9eadf9d217d833e7bbadd5c8a4a4d194) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/85be9299140bcd3a1df69ecc5bb734fa436ef984...db991d8c9eadf9d217d833e7bbadd5c8a4a4d194)

- docs(native): 记录 0.10.60 键释放与会话验收 ([`8ffa410`](https://github.com/domidoremi/windows-control-mcp/commit/8ffa4105e5e85f620da3f7473a157c72f1381df0))
- fix(input): 清理 CDP 失败指针序列的按住按钮 ([`db991d8`](https://github.com/domidoremi/windows-control-mcp/commit/db991d8c9eadf9d217d833e7bbadd5c8a4a4d194))

## [0.10.60](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.60) · 历史补录

提交时间：`2026-12-13T01:53:11+09:00` · [源码 `85be929`](https://github.com/domidoremi/windows-control-mcp/commit/85be9299140bcd3a1df69ecc5bb734fa436ef984) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/410b981cfcf70028bc13e371063cfe8902c044e4...85be9299140bcd3a1df69ecc5bb734fa436ef984)

- docs(native): 记录 0.10.59 组合键拒绝与会话验收 ([`35f9c42`](https://github.com/domidoremi/windows-control-mcp/commit/35f9c426f7ab147baae621075e66bccf4a6c9284))
- fix(input): 清理 CDP 失败键序列的按下前缀 ([`85be929`](https://github.com/domidoremi/windows-control-mcp/commit/85be9299140bcd3a1df69ecc5bb734fa436ef984))

## [0.10.59](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.59) · 历史补录

提交时间：`2026-12-13T00:47:00+09:00` · [源码 `410b981`](https://github.com/domidoremi/windows-control-mcp/commit/410b981cfcf70028bc13e371063cfe8902c044e4) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d3639f65815d535cbfeba7e240a36d34c0582e5f...410b981cfcf70028bc13e371063cfe8902c044e4)

- docs(native): 记录 0.10.58 编辑与严格会话验收 ([`10916cc`](https://github.com/domidoremi/windows-control-mcp/commit/10916cc788c3aa86c8d05cc1461c2edfd8b27e1b))
- fix(input): 完整校验后台组合键参数 ([`410b981`](https://github.com/domidoremi/windows-control-mcp/commit/410b981cfcf70028bc13e371063cfe8902c044e4))

## [0.10.58](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.58) · 历史补录

提交时间：`2026-12-12T23:53:48+09:00` · [源码 `d3639f6`](https://github.com/domidoremi/windows-control-mcp/commit/d3639f65815d535cbfeba7e240a36d34c0582e5f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/58115e45d7e9bc48ca48be8433d555de3a87610d...d3639f65815d535cbfeba7e240a36d34c0582e5f)

- docs(native): 记录 0.10.57 键盘结果与会话观测 ([`6f29066`](https://github.com/domidoremi/windows-control-mcp/commit/6f29066d6de9c314ef6387a94ce2428132b6eb9c))
- fix(dom): 修复可打印键与 Enter 的编辑输入 ([`d3639f6`](https://github.com/domidoremi/windows-control-mcp/commit/d3639f65815d535cbfeba7e240a36d34c0582e5f))

## [0.10.57](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.57) · 历史补录

提交时间：`2026-12-12T23:12:53+09:00` · [源码 `58115e4`](https://github.com/domidoremi/windows-control-mcp/commit/58115e45d7e9bc48ca48be8433d555de3a87610d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b459f0348b8d110e0db360b12f5e915fc6059d08...58115e45d7e9bc48ca48be8433d555de3a87610d)

- docs(native): 记录 0.10.56 目标聚焦与验收结果 ([`f58be01`](https://github.com/domidoremi/windows-control-mcp/commit/f58be01d0c184c2a98118045bc2b2c6ba5668140))
- fix(dom): 补齐 CDP 键事件元数据 ([`58115e4`](https://github.com/domidoremi/windows-control-mcp/commit/58115e45d7e9bc48ca48be8433d555de3a87610d))

## [0.10.56](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.56) · 历史补录

提交时间：`2026-12-12T21:45:38+09:00` · [源码 `b459f03`](https://github.com/domidoremi/windows-control-mcp/commit/b459f0348b8d110e0db360b12f5e915fc6059d08) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/649e178eab6678d7a55d74db17202f71136393c6...b459f0348b8d110e0db360b12f5e915fc6059d08)

- docs(native): 记录 0.10.55 控件区域与验收结果 ([`680a527`](https://github.com/domidoremi/windows-control-mcp/commit/680a52731575e6d195850cf9358f52b665c2fff5))
- fix(dom): 绑定 CDP 键盘输入目标 ([`b459f03`](https://github.com/domidoremi/windows-control-mcp/commit/b459f0348b8d110e0db360b12f5e915fc6059d08))

## [0.10.55](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.55) · 历史补录

提交时间：`2026-12-12T20:27:31+09:00` · [源码 `649e178`](https://github.com/domidoremi/windows-control-mcp/commit/649e178eab6678d7a55d74db17202f71136393c6) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b0fd6bada960594fffc84a113522808f3dde15a2...649e178eab6678d7a55d74db17202f71136393c6)

- docs(native): 记录 0.10.54 CDP 修复与验收结果 ([`202705c`](https://github.com/domidoremi/windows-control-mcp/commit/202705ca91b7dcbb2be715fe1bb79a6640af57f2))
- test(isolation): 保留只读拒绝帧的控件区域诊断 ([`649e178`](https://github.com/domidoremi/windows-control-mcp/commit/649e178eab6678d7a55d74db17202f71136393c6))

## [0.10.54](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.54) · 历史补录

提交时间：`2026-12-12T19:55:40+09:00` · [源码 `b0fd6ba`](https://github.com/domidoremi/windows-control-mcp/commit/b0fd6bada960594fffc84a113522808f3dde15a2) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3f5cd5936058cb7483db5cfebcc41955074ded32...b0fd6bada960594fffc84a113522808f3dde15a2)

- docs(native): 记录 0.10.53 缺失目标拒绝与验收结果 ([`0196cb1`](https://github.com/domidoremi/windows-control-mcp/commit/0196cb19643954fd6f3771016856c8e3c6ca229d))
- fix(dom): 按响应长度读取 CDP HTTP 正文 ([`b0fd6ba`](https://github.com/domidoremi/windows-control-mcp/commit/b0fd6bada960594fffc84a113522808f3dde15a2))

## [0.10.53](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.53) · 历史补录

提交时间：`2026-12-12T19:04:31+09:00` · [源码 `3f5cd59`](https://github.com/domidoremi/windows-control-mcp/commit/3f5cd5936058cb7483db5cfebcc41955074ded32) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5eb2f50fd9b9ee31b1acd162fe012da709345604...3f5cd5936058cb7483db5cfebcc41955074ded32)

- docs(native): 记录 0.10.52 捕获前拒绝与实测边界 ([`4047af4`](https://github.com/domidoremi/windows-control-mcp/commit/4047af4c74179e885cae7db985ab87453188f3b1))
- fix(isolation): 为缺失目标身份的捕获拒绝保留零尝试 ([`3f5cd59`](https://github.com/domidoremi/windows-control-mcp/commit/3f5cd5936058cb7483db5cfebcc41955074ded32))

## [0.10.52](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.52) · 历史补录

提交时间：`2026-12-12T18:16:00+09:00` · [源码 `5eb2f50`](https://github.com/domidoremi/windows-control-mcp/commit/5eb2f50fd9b9ee31b1acd162fe012da709345604) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/78d103a7ee9eb2b27d5b7c26aa3c08841d29528f...5eb2f50fd9b9ee31b1acd162fe012da709345604)

- docs(native): 记录 0.10.51 身份与零尝试验收 ([`b942b92`](https://github.com/domidoremi/windows-control-mcp/commit/b942b920b90c5110b7ca22febf85c02688564591))
- fix(isolation): 记录执行器前捕获拒绝的零尝试 ([`5eb2f50`](https://github.com/domidoremi/windows-control-mcp/commit/5eb2f50fd9b9ee31b1acd162fe012da709345604))

## [0.10.51](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.51) · 历史补录

提交时间：`2026-12-12T17:35:34+09:00` · [源码 `78d103a`](https://github.com/domidoremi/windows-control-mcp/commit/78d103a7ee9eb2b27d5b7c26aa3c08841d29528f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e3b8e659b2922a6bbccaa06a566df90084e68853...78d103a7ee9eb2b27d5b7c26aa3c08841d29528f)

- docs(native): 记录 0.10.50 交付修复与唤醒图像验收 ([`82dfbff`](https://github.com/domidoremi/windows-control-mcp/commit/82dfbffba144382c79d95c4a142a8e6633ac6792))
- fix(isolation): 保留身份诊断与采集前拒绝证据 ([`78d103a`](https://github.com/domidoremi/windows-control-mcp/commit/78d103a7ee9eb2b27d5b7c26aa3c08841d29528f))

## [0.10.50](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.50) · 历史补录

提交时间：`2026-12-12T16:50:00+09:00` · [源码 `e3b8e65`](https://github.com/domidoremi/windows-control-mcp/commit/e3b8e659b2922a6bbccaa06a566df90084e68853) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7d50efbdaef3c643f59ee86286bc841affa76f4d...e3b8e659b2922a6bbccaa06a566df90084e68853)

- docs(native): 记录 0.10.49 隔离唤醒验收与失败 ([`b1c2f96`](https://github.com/domidoremi/windows-control-mcp/commit/b1c2f960cd82601786d18e31ce88c461b1ab1cc2))
- fix(isolation): 更正身份失败交付并保留唤醒图像诊断 ([`e3b8e65`](https://github.com/domidoremi/windows-control-mcp/commit/e3b8e659b2922a6bbccaa06a566df90084e68853))

## [0.10.49](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.49) · 历史补录

提交时间：`2026-12-12T15:59:39+09:00` · [源码 `7d50efb`](https://github.com/domidoremi/windows-control-mcp/commit/7d50efbdaef3c643f59ee86286bc841affa76f4d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7373161017d8737a2b220656cac41828d9a7522f...7d50efbdaef3c643f59ee86286bc841affa76f4d)

- fix(isolation): 独立判定非输入桌面的唤醒捕获准入 ([`7d50efb`](https://github.com/domidoremi/windows-control-mcp/commit/7d50efbdaef3c643f59ee86286bc841affa76f4d))

## [0.10.48](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.48) · 历史补录

提交时间：`2026-12-12T15:08:03+09:00` · [源码 `7373161`](https://github.com/domidoremi/windows-control-mcp/commit/7373161017d8737a2b220656cac41828d9a7522f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/dcfd87be747613c3d1554e235ab9c3d3ad574da3...7373161017d8737a2b220656cac41828d9a7522f)

- fix(isolation): 按进程依赖顺序清理后台 worker ([`ca4acae`](https://github.com/domidoremi/windows-control-mcp/commit/ca4acae20b5c80e8b1e1bd555f36a1d460998598))
- docs(native): 同步 0.10.48 清理顺序验收 ([`7373161`](https://github.com/domidoremi/windows-control-mcp/commit/7373161017d8737a2b220656cac41828d9a7522f))

## [0.10.47](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.47) · 历史补录

提交时间：`2026-12-12T14:39:16+09:00` · [源码 `dcfd87b`](https://github.com/domidoremi/windows-control-mcp/commit/dcfd87be747613c3d1554e235ab9c3d3ad574da3) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d7f18e88f765819342db7ce5b76b591acf7c16fc...dcfd87be747613c3d1554e235ab9c3d3ad574da3)

- fix(isolation): 标记已收到的原生采集回包 ([`b07c88c`](https://github.com/domidoremi/windows-control-mcp/commit/b07c88c8c387d44ae0ad4922b88a2261f9aa7366))
- test(isolation): 保留唤醒采集的早期回执 ([`ddb9b00`](https://github.com/domidoremi/windows-control-mcp/commit/ddb9b00da45ae5385c715dbd89c7fdac9e545035))
- docs(native): 同步 0.10.47 回执与验收边界 ([`dcfd87b`](https://github.com/domidoremi/windows-control-mcp/commit/dcfd87be747613c3d1554e235ab9c3d3ad574da3))

## [0.10.46](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.46) · 历史补录

提交时间：`2026-12-12T13:59:39+09:00` · [源码 `d7f18e8`](https://github.com/domidoremi/windows-control-mcp/commit/d7f18e88f765819342db7ce5b76b591acf7c16fc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/63d3e8568cff11d74b232ba57e7430abfd7b80d5...d7f18e88f765819342db7ce5b76b591acf7c16fc)

- fix(acceptance): 保留遮挡采集与会话失败证据 ([`d8eaae9`](https://github.com/domidoremi/windows-control-mcp/commit/d8eaae912c0d7844a9db2f8f6e40585fc6561784))
- docs(native): 同步 0.10.46 遮挡采集验收 ([`d7f18e8`](https://github.com/domidoremi/windows-control-mcp/commit/d7f18e88f765819342db7ce5b76b591acf7c16fc))

## [0.10.45](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.45) · 历史补录

提交时间：`2026-12-12T13:27:41+09:00` · [源码 `63d3e85`](https://github.com/domidoremi/windows-control-mcp/commit/63d3e8568cff11d74b232ba57e7430abfd7b80d5) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/762dc0e2f1d540db353590c8bd301852d9148852...63d3e8568cff11d74b232ba57e7430abfd7b80d5)

- fix(isolation): 统一整数预算并保留提交前拒绝证据 ([`677c02f`](https://github.com/domidoremi/windows-control-mcp/commit/677c02fcbf2a70c02484b83c045a631a86fd9654))
- fix(mcp): 保留隔离参数拒绝与原生验收证据 ([`b42a144`](https://github.com/domidoremi/windows-control-mcp/commit/b42a1444df0082f7d3053e2aa04c77141913b484))
- docs(native): 同步 0.10.45 整数契约与失败验收 ([`63d3e85`](https://github.com/domidoremi/windows-control-mcp/commit/63d3e8568cff11d74b232ba57e7430abfd7b80d5))

## [0.10.44](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.44) · 历史补录

提交时间：`2026-12-12T12:55:29+09:00` · [源码 `762dc0e`](https://github.com/domidoremi/windows-control-mcp/commit/762dc0e2f1d540db353590c8bd301852d9148852) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/33f622c02d2d38388fdd84813017926d7fec6d99...762dc0e2f1d540db353590c8bd301852d9148852)

- test(isolation): 保留恢复帧对并独立验证变化 ([`2b5ac1d`](https://github.com/domidoremi/windows-control-mcp/commit/2b5ac1db96cd942414c418b9331ec7ca808dcf07))
- docs(native): 同步 0.10.44 恢复帧与会话失败验收 ([`762dc0e`](https://github.com/domidoremi/windows-control-mcp/commit/762dc0e2f1d540db353590c8bd301852d9148852))

## [0.10.43](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.43) · 历史补录

提交时间：`2026-12-12T12:39:32+09:00` · [源码 `33f622c`](https://github.com/domidoremi/windows-control-mcp/commit/33f622c02d2d38388fdd84813017926d7fec6d99) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ea484b4486fb98882305e9a617254cb7582ce4d5...33f622c02d2d38388fdd84813017926d7fec6d99)

- fix(target): 保留 UIA 阶段证据并缩减窗口查找读取 ([`b518a1f`](https://github.com/domidoremi/windows-control-mcp/commit/b518a1f8d264edc9b683d3851fc2e4043524601b))
- test(mcp): 保留 UIA 阶段耗时与失败状态 ([`dc935e3`](https://github.com/domidoremi/windows-control-mcp/commit/dc935e36deb9b7bb3e0b184e1b803a96ce072488))
- docs(native): 同步 0.10.43 阶段证据与失败验收 ([`33f622c`](https://github.com/domidoremi/windows-control-mcp/commit/33f622c02d2d38388fdd84813017926d7fec6d99))

## [0.10.42](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.42) · 历史补录

提交时间：`2026-12-12T12:05:55+09:00` · [源码 `ea484b4`](https://github.com/domidoremi/windows-control-mcp/commit/ea484b4486fb98882305e9a617254cb7582ce4d5) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a45c1b6c1af747d9e5428770d47ef3ace286f130...ea484b4486fb98882305e9a617254cb7582ce4d5)

- fix(target): 严格校验并报告解析超时预算 ([`a2c2599`](https://github.com/domidoremi/windows-control-mcp/commit/a2c25994ba45a01feaab82d65b1ba238c89f62b6))
- fix(mcp): 同步目标预算拒绝与验收证据 ([`9053e58`](https://github.com/domidoremi/windows-control-mcp/commit/9053e5845bb64ecf80c97488c7afe5d1c5ac9563))
- docs(native): 同步 0.10.42 查询预算与失败验收 ([`ea484b4`](https://github.com/domidoremi/windows-control-mcp/commit/ea484b4486fb98882305e9a617254cb7582ce4d5))

## [0.10.41](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.41) · 历史补录

提交时间：`2026-12-12T11:41:07+09:00` · [源码 `a45c1b6`](https://github.com/domidoremi/windows-control-mcp/commit/a45c1b6c1af747d9e5428770d47ef3ace286f130) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f22cd9c10a3af2ba57799ca75aef9ea76f465d8b...a45c1b6c1af747d9e5428770d47ef3ace286f130)

- fix(target): 校验并保留原生 UIA 查询索引 ([`825598b`](https://github.com/domidoremi/windows-control-mcp/commit/825598b1a11955fdcb4fa3cbc5349cc84109c963))
- test(mcp): 核对 UIA 索引与查询拒绝证据 ([`5e650df`](https://github.com/domidoremi/windows-control-mcp/commit/5e650dfd919689b58031ad81a2e94850f80c31c7))
- docs(native): 同步 0.10.41 UIA 索引契约与验收 ([`a45c1b6`](https://github.com/domidoremi/windows-control-mcp/commit/a45c1b6c1af747d9e5428770d47ef3ace286f130))

## [0.10.40](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.40) · 历史补录

提交时间：`2026-12-12T11:11:54+09:00` · [源码 `f22cd9c`](https://github.com/domidoremi/windows-control-mcp/commit/f22cd9c10a3af2ba57799ca75aef9ea76f465d8b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/32aaa8c0c006385acbc87039f198d62795cb0752...f22cd9c10a3af2ba57799ca75aef9ea76f465d8b)

- test(native): 对照只读光标采样与宿主 DPI ([`956c0f4`](https://github.com/domidoremi/windows-control-mcp/commit/956c0f4a27d335e54e757134ba5f1cd6218033b0))
- docs(native): 同步 0.10.40 光标对照与验收边界 ([`f22cd9c`](https://github.com/domidoremi/windows-control-mcp/commit/f22cd9c10a3af2ba57799ca75aef9ea76f465d8b))

## [0.10.39](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.39) · 历史补录

提交时间：`2026-12-12T10:44:48+09:00` · [源码 `32aaa8c`](https://github.com/domidoremi/windows-control-mcp/commit/32aaa8c0c006385acbc87039f198d62795cb0752) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/456d00649ccdfc885eff3c8526db331e3e27dda5...32aaa8c0c006385acbc87039f198d62795cb0752)

- fix(window): 保留枚举预算与截断证据 ([`e28039e`](https://github.com/domidoremi/windows-control-mcp/commit/e28039eef57b72d13ccbd2a70fed67690d7b02b2))
- fix(mcp): 保留窗口枚举拒绝证据并验证预算 ([`6c9186a`](https://github.com/domidoremi/windows-control-mcp/commit/6c9186a2abff6e1d9c7b3e94606499e9d9d42ce0))
- docs(native): 同步 0.10.39 窗口枚举契约与验收 ([`32aaa8c`](https://github.com/domidoremi/windows-control-mcp/commit/32aaa8c0c006385acbc87039f198d62795cb0752))

## [0.10.38](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.38) · 历史补录

提交时间：`2026-12-12T10:18:44+09:00` · [源码 `456d006`](https://github.com/domidoremi/windows-control-mcp/commit/456d00649ccdfc885eff3c8526db331e3e27dda5) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/2c3295792b355dec919b03384516b99b0f3d520d...456d00649ccdfc885eff3c8526db331e3e27dda5)

- test(native): 对照稳定帧的同次原始像素 ([`4270b42`](https://github.com/domidoremi/windows-control-mcp/commit/4270b42bba2340f98bca5838b0e18415caaa684c))
- docs(native): 同步 0.10.38 稳定帧验收与边界 ([`456d006`](https://github.com/domidoremi/windows-control-mcp/commit/456d00649ccdfc885eff3c8526db331e3e27dda5))

## [0.10.37](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.37) · 历史补录

提交时间：`2026-12-12T09:49:59+09:00` · [源码 `2c32957`](https://github.com/domidoremi/windows-control-mcp/commit/2c3295792b355dec919b03384516b99b0f3d520d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/928ef77352d425d07983403056a8a5de1174abcf...2c3295792b355dec919b03384516b99b0f3d520d)

- fix(observe): 保留会话整数寿命并提前拒绝非法值 ([`7db7247`](https://github.com/domidoremi/windows-control-mcp/commit/7db724795cbc2c9b7370a04d5b4ef33a577c757f))
- fix(mcp): 标记观察会话参数拒绝的未创建证据 ([`7974083`](https://github.com/domidoremi/windows-control-mcp/commit/79740830bf4f5886af239e8d92c8b37de4e0a0d6))
- docs(native): 同步 0.10.37 寿命契约与验收 ([`2c32957`](https://github.com/domidoremi/windows-control-mcp/commit/2c3295792b355dec919b03384516b99b0f3d520d))

## [0.10.36](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.36) · 历史补录

提交时间：`2026-12-12T09:28:59+09:00` · [源码 `928ef77`](https://github.com/domidoremi/windows-control-mcp/commit/928ef77352d425d07983403056a8a5de1174abcf) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/234a098ac7f6db4d9895704fb46ca199d80aa190...928ef77352d425d07983403056a8a5de1174abcf)

- fix(observe): 保留事件分页整数参数并提前拒绝非法值 ([`0cec793`](https://github.com/domidoremi/windows-control-mcp/commit/0cec793e3e25f1a486e85cbc96f2523340080a5b))
- fix(mcp): 标记观察分页的提前拒绝证据 ([`f9e5dec`](https://github.com/domidoremi/windows-control-mcp/commit/f9e5dec405a3d133b544e79c49f7e0c0db6719c1))
- docs(native): 同步 0.10.36 分页契约与验收 ([`928ef77`](https://github.com/domidoremi/windows-control-mcp/commit/928ef77352d425d07983403056a8a5de1174abcf))

## [0.10.35](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.35) · 历史补录

提交时间：`2026-12-12T08:55:48+09:00` · [源码 `234a098`](https://github.com/domidoremi/windows-control-mcp/commit/234a098ac7f6db4d9895704fb46ca199d80aa190) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/b820087c1a9509a0350e0f36876fb36fcb9568b1...234a098ac7f6db4d9895704fb46ca199d80aa190)

- fix(input): 保留后台动作整数参数与零增量语义 ([`8521f44`](https://github.com/domidoremi/windows-control-mcp/commit/8521f441bd448f99802e2604868a574126a4910e))
- fix(mcp): 标记交互参数拒绝的未执行证据 ([`27d5a94`](https://github.com/domidoremi/windows-control-mcp/commit/27d5a9475beb2e85adff37348ff93f16074cd63d))
- docs(native): 同步 0.10.35 后台参数契约与验收 ([`234a098`](https://github.com/domidoremi/windows-control-mcp/commit/234a098ac7f6db4d9895704fb46ca199d80aa190))

## [0.10.34](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.34) · 历史补录

提交时间：`2026-12-12T08:31:25+09:00` · [源码 `b820087`](https://github.com/domidoremi/windows-control-mcp/commit/b820087c1a9509a0350e0f36876fb36fcb9568b1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/47983f2242e1c8ff88658c80504366e8329d4cec...b820087c1a9509a0350e0f36876fb36fcb9568b1)

- fix(observe): 保留整数等待参数并拒绝小数降级 ([`3973656`](https://github.com/domidoremi/windows-control-mcp/commit/39736560ac43f11e3a0dfb8c8e1751657caf0c48))
- test(native): 对照只读拒绝后的原始像素 ([`d2166aa`](https://github.com/domidoremi/windows-control-mcp/commit/d2166aa9e6f7481e98325c0d49fd23df828886b8))
- docs(native): 同步 0.10.34 参数契约与验收 ([`b820087`](https://github.com/domidoremi/windows-control-mcp/commit/b820087c1a9509a0350e0f36876fb36fcb9568b1))

## [0.10.33](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.33) · 历史补录

提交时间：`2026-12-12T07:53:24+09:00` · [源码 `47983f2`](https://github.com/domidoremi/windows-control-mcp/commit/47983f2242e1c8ff88658c80504366e8329d4cec) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/190e4ab85d035b1f04ab24185277d13434f12f99...47983f2242e1c8ff88658c80504366e8329d4cec)

- test(native): 规范独立物理光标采样 ([`b8a685b`](https://github.com/domidoremi/windows-control-mcp/commit/b8a685b653c98a8347aff24c386c46c1cf434273))
- docs(native): 同步 0.10.33 取样契约与验收 ([`47983f2`](https://github.com/domidoremi/windows-control-mcp/commit/47983f2242e1c8ff88658c80504366e8329d4cec))

## [0.10.32](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.32) · 历史补录

提交时间：`2026-12-12T07:21:23+09:00` · [源码 `190e4ab`](https://github.com/domidoremi/windows-control-mcp/commit/190e4ab85d035b1f04ab24185277d13434f12f99) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d7b012160fb851fe7c786efaf02e38107338e295...190e4ab85d035b1f04ab24185277d13434f12f99)

- docs(native): 同步 0.10.31 无回执契约与验收 ([`657b6aa`](https://github.com/domidoremi/windows-control-mcp/commit/657b6aabaad29154161181a92eb5637acde4a47c))
- fix(native): 拒绝执行过期的隔离队列请求 ([`b918958`](https://github.com/domidoremi/windows-control-mcp/commit/b918958470f5eb1b3a3246e7104273ce90542c25))
- docs(native): 同步 0.10.32 队列准入契约与验收 ([`190e4ab`](https://github.com/domidoremi/windows-control-mcp/commit/190e4ab85d035b1f04ab24185277d13434f12f99))

## [0.10.31](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.31) · 历史补录

提交时间：`2026-12-12T06:58:13+09:00` · [源码 `d7b0121`](https://github.com/domidoremi/windows-control-mcp/commit/d7b012160fb851fe7c786efaf02e38107338e295) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/527c657ce0de2d5724c92da7e79e2afc816c0662...d7b012160fb851fe7c786efaf02e38107338e295)

- docs(native): 同步 0.10.30 隔离捕获证据契约与验收 ([`1ceeebb`](https://github.com/domidoremi/windows-control-mcp/commit/1ceeebb0f45beb6c7a600a3ba5d2626471a1511b))
- fix(native): 阻止无回执请求误报后台安全 ([`d7b0121`](https://github.com/domidoremi/windows-control-mcp/commit/d7b012160fb851fe7c786efaf02e38107338e295))

## [0.10.30](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.30) · 历史补录

提交时间：`2026-12-12T06:34:20+09:00` · [源码 `527c657`](https://github.com/domidoremi/windows-control-mcp/commit/527c657ce0de2d5724c92da7e79e2afc816c0662) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/0b6fa5d02bcd288163b1e6e18cf9f9f0fc5fc988...527c657ce0de2d5724c92da7e79e2afc816c0662)

- fix(native): 保留隔离捕获回执与未知阶段证据 ([`527c657`](https://github.com/domidoremi/windows-control-mcp/commit/527c657ce0de2d5724c92da7e79e2afc816c0662))

## [0.10.29](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.29) · 历史补录

提交时间：`2026-12-12T05:52:19+09:00` · [源码 `0b6fa5d`](https://github.com/domidoremi/windows-control-mcp/commit/0b6fa5d02bcd288163b1e6e18cf9f9f0fc5fc988) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a536cf11aec9e441ab9b28dc6bcc8993ddc86196...0b6fa5d02bcd288163b1e6e18cf9f9f0fc5fc988)

- fix(native): 为默认窗口捕获设置帧预算 ([`e14d024`](https://github.com/domidoremi/windows-control-mcp/commit/e14d0244d10e931b3fe1255c918f95245d915110))
- docs(native): 同步 0.10.29 帧预算契约与验收 ([`0b6fa5d`](https://github.com/domidoremi/windows-control-mcp/commit/0b6fa5d02bcd288163b1e6e18cf9f9f0fc5fc988))

## [0.10.28](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.28) · 历史补录

提交时间：`2026-12-12T04:59:03+09:00` · [源码 `a536cf1`](https://github.com/domidoremi/windows-control-mcp/commit/a536cf11aec9e441ab9b28dc6bcc8993ddc86196) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/bf2d6bb1f86505778a124b18783731dec8a0fd27...a536cf11aec9e441ab9b28dc6bcc8993ddc86196)

- test(native): 验收最小化窗口图像定位 ([`1ad789c`](https://github.com/domidoremi/windows-control-mcp/commit/1ad789c66011e7543694fccc6b59c2fc2ecd9abb))
- docs(native): 同步工作流回执与验收边界 ([`06679b4`](https://github.com/domidoremi/windows-control-mcp/commit/06679b4d8f347fbe6f9f84517c906424cefbe313))
- fix(native): 补齐原生截图产出与交付证据 ([`72feb46`](https://github.com/domidoremi/windows-control-mcp/commit/72feb46a7ff44fe8ca9a7d6629805bc22776e820))
- test(native): 验收截图阶段与无帧输出边界 ([`e27736b`](https://github.com/domidoremi/windows-control-mcp/commit/e27736b56125cdf7b829ba677cc24d5a086a1ab1))
- docs(native): 同步 0.10.28 捕获契约与验收 ([`a536cf1`](https://github.com/domidoremi/windows-control-mcp/commit/a536cf11aec9e441ab9b28dc6bcc8993ddc86196))

## [0.10.27](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.27) · 历史补录

提交时间：`2026-12-12T03:56:23+09:00` · [源码 `bf2d6bb`](https://github.com/domidoremi/windows-control-mcp/commit/bf2d6bb1f86505778a124b18783731dec8a0fd27) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8ed036a95b4c3bb9c9be73873b7f3cac93d29922...bf2d6bb1f86505778a124b18783731dec8a0fd27)

- fix(runtime): 保留自动步骤阶段回执 ([`011bc98`](https://github.com/domidoremi/windows-control-mcp/commit/011bc98d6372522d92e1953efff7391fbfd08761))
- fix(mcp): 同步后台唤醒查询注解 ([`5b6dbfd`](https://github.com/domidoremi/windows-control-mcp/commit/5b6dbfd9481f768cfc1f7fd931aa9aaf42d6271a))
- docs(native): 同步视觉唤醒与验收边界 ([`2fbce83`](https://github.com/domidoremi/windows-control-mcp/commit/2fbce83e860fc13ca8aad32474f3979247044892))
- fix(runtime): 保留工作流步骤执行回执 ([`bf2d6bb`](https://github.com/domidoremi/windows-control-mcp/commit/bf2d6bb1f86505778a124b18783731dec8a0fd27))

## [0.10.26](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.26) · 历史补录

提交时间：`2026-12-12T03:07:36+09:00` · [源码 `8ed036a`](https://github.com/domidoremi/windows-control-mcp/commit/8ed036a95b4c3bb9c9be73873b7f3cac93d29922) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1573cb367dfca45b6b0a22c207785ddc2f598fe0...8ed036a95b4c3bb9c9be73873b7f3cac93d29922)

- docs(native): 同步原生清理与帧交付契约 ([`3ba6969`](https://github.com/domidoremi/windows-control-mcp/commit/3ba6969d674daea2e87be12fc8f6aee2b17b3c27))
- feat(native): 视觉查询支持显式后台唤醒 ([`8ed036a`](https://github.com/domidoremi/windows-control-mcp/commit/8ed036a95b4c3bb9c9be73873b7f3cac93d29922))

## [0.10.25](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.25) · 历史补录

提交时间：`2026-12-12T02:13:07+09:00` · [源码 `1573cb3`](https://github.com/domidoremi/windows-control-mcp/commit/1573cb367dfca45b6b0a22c207785ddc2f598fe0) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/76cfa5d1b4e51897f96747543004e1afbe7b159b...1573cb367dfca45b6b0a22c207785ddc2f598fe0)

- docs(smoke): 同步夹具验证与资源清理契约 ([`994f627`](https://github.com/domidoremi/windows-control-mcp/commit/994f627be2645ce33b2e99edc5024dff90acd8db))
- fix(native): 保留 WGC 与 OCR 清理回执 ([`1573cb3`](https://github.com/domidoremi/windows-control-mcp/commit/1573cb367dfca45b6b0a22c207785ddc2f598fe0))

## [0.10.24](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.24) · 历史补录

提交时间：`2026-12-12T01:17:17+09:00` · [源码 `76cfa5d`](https://github.com/domidoremi/windows-control-mcp/commit/76cfa5d1b4e51897f96747543004e1afbe7b159b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/bd85c9d33d27ecc8bd05510e52c1edf801984ffc...76cfa5d1b4e51897f96747543004e1afbe7b159b)

- docs(smoke): 同步响应期限与进程清理验收契约 ([`9838134`](https://github.com/domidoremi/windows-control-mcp/commit/9838134bf2efb68ecc83de883dfc68c9be21d502))
- fix(smoke): 验证遮挡目标与独立操作结果 ([`76cfa5d`](https://github.com/domidoremi/windows-control-mcp/commit/76cfa5d1b4e51897f96747543004e1afbe7b159b))

## [0.10.23](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.23) · 历史补录

提交时间：`2026-12-11T23:49:48+09:00` · [源码 `bd85c9d`](https://github.com/domidoremi/windows-control-mcp/commit/bd85c9d33d27ecc8bd05510e52c1edf801984ffc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e8a7490cfb8cc30e03bc9c8c61ec41d716e26960...bd85c9d33d27ecc8bd05510e52c1edf801984ffc)

- docs(smoke): 同步服务选择与初始化验收契约 ([`42f29a1`](https://github.com/domidoremi/windows-control-mcp/commit/42f29a1c5d654fb1dc490fe054c4d49bfb76d687))
- fix(smoke): 有界等待服务响应并验证进程清理 ([`bd85c9d`](https://github.com/domidoremi/windows-control-mcp/commit/bd85c9d33d27ecc8bd05510e52c1edf801984ffc))

## [0.10.22](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.22) · 历史补录

提交时间：`2026-12-11T23:20:29+09:00` · [源码 `e8a7490`](https://github.com/domidoremi/windows-control-mcp/commit/e8a7490cfb8cc30e03bc9c8c61ec41d716e26960) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/877652a021a76effcbbc6953ecdc799cbdfebe00...e8a7490cfb8cc30e03bc9c8c61ec41d716e26960)

- docs(observe): 同步 UIA 取消与清理观测契约 ([`33fb3d4`](https://github.com/domidoremi/windows-control-mcp/commit/33fb3d42d33b0b4de95c5470a3eebde9185d1870))
- fix(smoke): 严格选择服务二进制并记录实际版本 ([`e8a7490`](https://github.com/domidoremi/windows-control-mcp/commit/e8a7490cfb8cc30e03bc9c8c61ec41d716e26960))

## [0.10.21](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.21) · 历史补录

提交时间：`2026-12-11T22:33:57+09:00` · [源码 `877652a`](https://github.com/domidoremi/windows-control-mcp/commit/877652a021a76effcbbc6953ecdc799cbdfebe00) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/11f4a5e0319aa929edfafcea4cf3c6adefd11146...877652a021a76effcbbc6953ecdc799cbdfebe00)

- docs(vision): 同步模板输入预算与失败阶段契约 ([`e03254d`](https://github.com/domidoremi/windows-control-mcp/commit/e03254d425c48f493da9a73d9f2e2e312b31593f))
- fix(observe): 拒绝过期注册确认并保留首次取消原因 ([`877652a`](https://github.com/domidoremi/windows-control-mcp/commit/877652a021a76effcbbc6953ecdc799cbdfebe00))

## [0.10.20](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.20) · 历史补录

提交时间：`2026-12-11T22:06:28+09:00` · [源码 `11f4a5e`](https://github.com/domidoremi/windows-control-mcp/commit/11f4a5e0319aa929edfafcea4cf3c6adefd11146) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7b9bb32a841b8450a91c4fe800508f81d47b5063...11f4a5e0319aa929edfafcea4cf3c6adefd11146)

- docs(vision): 同步 PNG 平面预算与失败阶段契约 ([`abf08e2`](https://github.com/domidoremi/windows-control-mcp/commit/abf08e2d1c3ccf9d5e054597accc50052abc53d7))
- fix(vision): 有界读取模板 PNG 并保留输入失败阶段 ([`11f4a5e`](https://github.com/domidoremi/windows-control-mcp/commit/11f4a5e0319aa929edfafcea4cf3c6adefd11146))

## [0.10.19](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.19) · 历史补录

提交时间：`2026-12-11T20:55:04+09:00` · [源码 `7b9bb32`](https://github.com/domidoremi/windows-control-mcp/commit/7b9bb32a841b8450a91c4fe800508f81d47b5063) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/8dea091c6bc513bb9cd6408e56fc4b6c0037617e...7b9bb32a841b8450a91c4fe800508f81d47b5063)

- docs(window): 同步唤醒双路径与会话验收契约 ([`d88d730`](https://github.com/domidoremi/windows-control-mcp/commit/d88d73055ebc1f0f28b166407ff7242559f57bd6))
- fix(vision): 限制 PNG 归一化平面并保留 DOM 预算错误 ([`7b9bb32`](https://github.com/domidoremi/windows-control-mcp/commit/7b9bb32a841b8450a91c4fe800508f81d47b5063))

## [0.10.18](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.18) · 历史补录

提交时间：`2026-12-11T20:19:54+09:00` · [源码 `8dea091`](https://github.com/domidoremi/windows-control-mcp/commit/8dea091c6bc513bb9cd6408e56fc4b6c0037617e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d1ec93829ce74baca16036d1703bd73b14e3306f...8dea091c6bc513bb9cd6408e56fc4b6c0037617e)

- docs(capture): 同步 DOM PNG 校验与输出契约 ([`49e02f0`](https://github.com/domidoremi/windows-control-mcp/commit/49e02f0db3fedc13220f6f38605c6dfc3b5e93cc))
- fix(window): 验证后台唤醒的真实 Shell 相邻边界 ([`8dea091`](https://github.com/domidoremi/windows-control-mcp/commit/8dea091c6bc513bb9cd6408e56fc4b6c0037617e))

## [0.10.17](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.17) · 历史补录

提交时间：`2026-12-11T19:28:12+09:00` · [源码 `d1ec938`](https://github.com/domidoremi/windows-control-mcp/commit/d1ec93829ce74baca16036d1703bd73b14e3306f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/071cd1a11b38d8a423ef66e551e50a92f06c592a...d1ec93829ce74baca16036d1703bd73b14e3306f)

- docs(capture): 同步 PNG 内联准备与失败契约 ([`91f94d0`](https://github.com/domidoremi/windows-control-mcp/commit/91f94d0e6508bfdb5c4c9f45d633b53e86a6366b))
- fix(capture): 校验 DOM 截图并保留失败阶段 ([`d1ec938`](https://github.com/domidoremi/windows-control-mcp/commit/d1ec93829ce74baca16036d1703bd73b14e3306f))

## [0.10.16](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.16) · 历史补录

提交时间：`2026-12-11T18:20:08+09:00` · [源码 `071cd1a`](https://github.com/domidoremi/windows-control-mcp/commit/071cd1a11b38d8a423ef66e551e50a92f06c592a) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e997e677e46751c71012cdf4b00ec91bf42a4a18...071cd1a11b38d8a423ef66e551e50a92f06c592a)

- docs(capture): 同步最终窗口状态与历史唤醒契约 ([`b729d29`](https://github.com/domidoremi/windows-control-mcp/commit/b729d29d8e59e2f1fe43d1cc4721e3608ddc45e4))
- fix(capture): 显式报告内联 PNG 读取失败并限制预算 ([`071cd1a`](https://github.com/domidoremi/windows-control-mcp/commit/071cd1a11b38d8a423ef66e551e50a92f06c592a))

## [0.10.15](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.15) · 历史补录

提交时间：`2026-12-11T17:30:49+09:00` · [源码 `e997e67`](https://github.com/domidoremi/windows-control-mcp/commit/e997e677e46751c71012cdf4b00ec91bf42a4a18) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5fe64e551d467b34f6498dbf1286b5c0fd143088...e997e677e46751c71012cdf4b00ec91bf42a4a18)

- docs(capture): 同步唤醒 Z 序读回与验收边界 ([`ec079fd`](https://github.com/domidoremi/windows-control-mcp/commit/ec079fd3fe262a14c8928430a1906ebf698de342))
- fix(capture): 保留最终窗口状态与历史唤醒 ([`e997e67`](https://github.com/domidoremi/windows-control-mcp/commit/e997e677e46751c71012cdf4b00ec91bf42a4a18))

## [0.10.14](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.14) · 历史补录

提交时间：`2026-12-11T16:48:25+09:00` · [源码 `5fe64e5`](https://github.com/domidoremi/windows-control-mcp/commit/5fe64e551d467b34f6498dbf1286b5c0fd143088) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/83de5bdcb96b0e6e4652fc1274e46869579a6e78...5fe64e551d467b34f6498dbf1286b5c0fd143088)

- docs(isolation): 同步后台唤醒失败与观测契约 ([`9856ae0`](https://github.com/domidoremi/windows-control-mcp/commit/9856ae041f8dc3d33f6053ecdb7bf369d83de37b))
- fix(window): 读回 Z 序后门控后台唤醒 ([`5fe64e5`](https://github.com/domidoremi/windows-control-mcp/commit/5fe64e551d467b34f6498dbf1286b5c0fd143088))

## [0.10.13](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.13) · 历史补录

提交时间：`2026-12-11T15:45:41+09:00` · [源码 `83de5bd`](https://github.com/domidoremi/windows-control-mcp/commit/83de5bdcb96b0e6e4652fc1274e46869579a6e78) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/6ecdee321d1d49d8c7e8c90fa730c950b7fa93e7...83de5bdcb96b0e6e4652fc1274e46869579a6e78)

- docs(uia): 明确后代选择范围与实测边界 ([`e201c9f`](https://github.com/domidoremi/windows-control-mcp/commit/e201c9fac33294dc42793fb6999f85beada2d4aa))
- feat(isolation): 接入可记录的最小化后台唤醒 ([`83de5bd`](https://github.com/domidoremi/windows-control-mcp/commit/83de5bdcb96b0e6e4652fc1274e46869579a6e78))

## [0.10.12](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.12) · 历史补录

提交时间：`2026-12-11T14:53:57+09:00` · [源码 `6ecdee3`](https://github.com/domidoremi/windows-control-mcp/commit/6ecdee321d1d49d8c7e8c90fa730c950b7fa93e7) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/855b86d8cb8384b32e0a6df7e6ab2035453a4fbb...6ecdee321d1d49d8c7e8c90fa730c950b7fa93e7)

- docs(uia): 同步精确选择与拒绝读回契约 ([`b8a86fe`](https://github.com/domidoremi/windows-control-mcp/commit/b8a86fe96f2dd944b1d2c89d10a72ec8e202c3db))
- fix(uia): 容器选择排除同名根节点 ([`6ecdee3`](https://github.com/domidoremi/windows-control-mcp/commit/6ecdee321d1d49d8c7e8c90fa730c950b7fa93e7))

## [0.10.11](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.11) · 历史补录

提交时间：`2026-12-11T14:13:31+09:00` · [源码 `855b86d`](https://github.com/domidoremi/windows-control-mcp/commit/855b86d8cb8384b32e0a6df7e6ab2035453a4fbb) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/089e2bf62962cfb95871ede6fc853c99ebf9917e...855b86d8cb8384b32e0a6df7e6ab2035453a4fbb)

- docs(uia): 同步清空契约与语义夹具验收 ([`a4c5183`](https://github.com/domidoremi/windows-control-mcp/commit/a4c518378461649789dd3fbcb4f20652af685c6f))
- fix(uia): 按完整名称选择容器子项 ([`855b86d`](https://github.com/domidoremi/windows-control-mcp/commit/855b86d8cb8384b32e0a6df7e6ab2035453a4fbb))

## [0.10.10](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.10) · 历史补录

提交时间：`2026-12-11T13:53:23+09:00` · [源码 `089e2bf`](https://github.com/domidoremi/windows-control-mcp/commit/089e2bf62962cfb95871ede6fc853c99ebf9917e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/9ca401b9816baa8a093e91af36989f2c6430b1e9...089e2bf62962cfb95871ede6fc853c99ebf9917e)

- docs(observe): 同步失败基线与恢复观察契约 ([`7ce1cbe`](https://github.com/domidoremi/windows-control-mcp/commit/7ce1cbe2541096b96b15fbd9e57b84f94bd22dea))
- fix(uia): 修复空值设置与隔离文本校验 ([`089e2bf`](https://github.com/domidoremi/windows-control-mcp/commit/089e2bf62962cfb95871ede6fc853c99ebf9917e))

## [0.10.9](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.9) · 历史补录

提交时间：`2026-12-11T13:22:48+09:00` · [源码 `9ca401b`](https://github.com/domidoremi/windows-control-mcp/commit/9ca401b9816baa8a093e91af36989f2c6430b1e9) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/44a01f0ea60b7607ad4ef3a3b29748342a10c219...9ca401b9816baa8a093e91af36989f2c6430b1e9)

- docs(capture): 同步帧预算与拒绝回退契约 ([`d675045`](https://github.com/domidoremi/windows-control-mcp/commit/d675045b2695c3c34c020154019d087c9d1cce6c))
- fix(observe): 仅提交已确认的隔离捕获基线 ([`9ca401b`](https://github.com/domidoremi/windows-control-mcp/commit/9ca401b9816baa8a093e91af36989f2c6430b1e9))

## [0.10.8](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.8) · 历史补录

提交时间：`2026-12-11T12:32:48+09:00` · [源码 `44a01f0`](https://github.com/domidoremi/windows-control-mcp/commit/44a01f0ea60b7607ad4ef3a3b29748342a10c219) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/ddd9c20925171793faebde030415083060863804...44a01f0ea60b7607ad4ef3a3b29748342a10c219)

- docs(isolation): 同步独立清理与失败保留契约 ([`216606c`](https://github.com/domidoremi/windows-control-mcp/commit/216606c94062303e9d5c8138995e9ab9d7f96ee0))
- fix(capture): 在原生分配前执行隔离帧预算 ([`44a01f0`](https://github.com/domidoremi/windows-control-mcp/commit/44a01f0ea60b7607ad4ef3a3b29748342a10c219))

## [0.10.7](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.7) · 历史补录

提交时间：`2026-12-11T11:59:54+09:00` · [源码 `ddd9c20`](https://github.com/domidoremi/windows-control-mcp/commit/ddd9c20925171793faebde030415083060863804) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7ca7eb05ffa6d3d028b3bef199db0eb76bd42068...ddd9c20925171793faebde030415083060863804)

- docs(isolation): 同步原生 Worker 契约与验收边界 ([`e46efef`](https://github.com/domidoremi/windows-control-mcp/commit/e46efef11ee267ff7945f5704ebe61551b494cc7))
- fix(isolation): 避免 Worker 失败阻断 Job 清理 ([`ddd9c20`](https://github.com/domidoremi/windows-control-mcp/commit/ddd9c20925171793faebde030415083060863804))

## [0.10.6](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.6) · 历史补录

提交时间：`2026-12-11T11:37:05+09:00` · [源码 `7ca7eb0`](https://github.com/domidoremi/windows-control-mcp/commit/7ca7eb05ffa6d3d028b3bef199db0eb76bd42068) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/252c42b36ad8cd837189d261ad6e6e4c00156c4d...7ca7eb05ffa6d3d028b3bef199db0eb76bd42068)

- docs(isolation): 同步自有桌面生命周期边界 ([`ee3ecb3`](https://github.com/domidoremi/windows-control-mcp/commit/ee3ecb3fd460fac481e30f4e6299007d1b077a1a))
- feat(isolation): 增加有界原生桌面控制 Worker ([`7ca7eb0`](https://github.com/domidoremi/windows-control-mcp/commit/7ca7eb05ffa6d3d028b3bef199db0eb76bd42068))

## [0.10.5](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.5) · 历史补录

提交时间：`2026-12-11T10:40:52+09:00` · [源码 `252c42b`](https://github.com/domidoremi/windows-control-mcp/commit/252c42b36ad8cd837189d261ad6e6e4c00156c4d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/846d3c44e3ca1ddad9550adf3876e7a5f1178bac...252c42b36ad8cd837189d261ad6e6e4c00156c4d)

- docs(capture): 同步原生帧归一化与验收边界 ([`0363489`](https://github.com/domidoremi/windows-control-mcp/commit/0363489c1d93a10aa377d296de82f80bfb49c6bc))
- feat(isolation): 实现自有桌面进程生命周期 ([`252c42b`](https://github.com/domidoremi/windows-control-mcp/commit/252c42b36ad8cd837189d261ad6e6e4c00156c4d))

## [0.10.4](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.4) · 历史补录

提交时间：`2026-12-11T09:02:37+09:00` · [源码 `846d3c4`](https://github.com/domidoremi/windows-control-mcp/commit/846d3c44e3ca1ddad9550adf3876e7a5f1178bac) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7f9284841f2e20123d5db25e812d12b37cc55fbc...846d3c44e3ca1ddad9550adf3876e7a5f1178bac)

- docs(dpi): 同步物理坐标与恢复失败契约 ([`efc70b3`](https://github.com/domidoremi/windows-control-mcp/commit/efc70b31fa1f9b44e6033f994abd284e4ff7d7ee))
- fix(capture): 统一 PrintWindow 外框与物理像素 ([`846d3c4`](https://github.com/domidoremi/windows-control-mcp/commit/846d3c44e3ca1ddad9550adf3876e7a5f1178bac))

## [0.10.3](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.3) · 历史补录

提交时间：`2026-12-11T07:33:41+09:00` · [源码 `7f92848`](https://github.com/domidoremi/windows-control-mcp/commit/7f9284841f2e20123d5db25e812d12b37cc55fbc) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/fd42b0cff42e2d41bebe790eeb61bcec14fb3fda...7f9284841f2e20123d5db25e812d12b37cc55fbc)

- docs(isolation): 同步桌面迁移证据与验收边界 ([`9e027a2`](https://github.com/domidoremi/windows-control-mcp/commit/9e027a29eb6de29287d133fcd2f4d7aa5dab07fb))
- fix(dpi): 固定后台物理坐标并保留恢复失败证据 ([`7f92848`](https://github.com/domidoremi/windows-control-mcp/commit/7f9284841f2e20123d5db25e812d12b37cc55fbc))

## [0.10.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.2) · 历史补录

提交时间：`2026-12-11T06:18:22+09:00` · [源码 `fd42b0c`](https://github.com/domidoremi/windows-control-mcp/commit/fd42b0cff42e2d41bebe790eeb61bcec14fb3fda) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/28ccb7981e01e11acd609ecf2e54edd3ab990d03...fd42b0cff42e2d41bebe790eeb61bcec14fb3fda)

- docs(observe): 同步光标与桌面查询能力边界 ([`c28bed7`](https://github.com/domidoremi/windows-control-mcp/commit/c28bed721b2f5b1196fa16226bff3f30e80323e9))
- fix(isolation): 独立验证桌面迁移并保留会话证据 ([`fd42b0c`](https://github.com/domidoremi/windows-control-mcp/commit/fd42b0cff42e2d41bebe790eeb61bcec14fb3fda))

## [0.10.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.1) · 历史补录

提交时间：`2026-12-11T05:37:18+09:00` · [源码 `28ccb79`](https://github.com/domidoremi/windows-control-mcp/commit/28ccb7981e01e11acd609ecf2e54edd3ab990d03) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/711aa79dff6284f41c98c9bbbbd0c17ae9025455...28ccb7981e01e11acd609ecf2e54edd3ab990d03)

- docs(observe): 同步原生等待与窗口查询边界 ([`72fc8d9`](https://github.com/domidoremi/windows-control-mcp/commit/72fc8d9de5f382314351e5b4200f9a1218e7f3a6))
- fix(observe): 固定光标采样坐标并保留桌面查询失败 ([`28ccb79`](https://github.com/domidoremi/windows-control-mcp/commit/28ccb7981e01e11acd609ecf2e54edd3ab990d03))

## [0.10.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.10.0) · 历史补录

提交时间：`2026-12-11T04:48:34+09:00` · [源码 `711aa79`](https://github.com/domidoremi/windows-control-mcp/commit/711aa79dff6284f41c98c9bbbbd0c17ae9025455) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/e37808bbfab4a94e726e2a920d9a6cacfdc8fe30...711aa79dff6284f41c98c9bbbbd0c17ae9025455)

- docs(control): 同步原生事件与后台控制能力边界 ([`e1d70fc`](https://github.com/domidoremi/windows-control-mcp/commit/e1d70fcfd8aacc53a8eeabe6125d7033c15390be))
- feat(observe): 复用原生 UIA 信号驱动条件等待 ([`711aa79`](https://github.com/domidoremi/windows-control-mcp/commit/711aa79dff6284f41c98c9bbbbd0c17ae9025455))

## [0.9.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.9.0) · 历史补录

提交时间：`2026-12-11T03:19:50+09:00` · [源码 `e37808b`](https://github.com/domidoremi/windows-control-mcp/commit/e37808bbfab4a94e726e2a920d9a6cacfdc8fe30) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/05404e3d8250fa3020fb2bc59fe3baae4eb801e6...e37808bbfab4a94e726e2a920d9a6cacfdc8fe30)

- fix(input): 拒绝越界消息并校验派发目标身份 ([`5c26413`](https://github.com/domidoremi/windows-control-mcp/commit/5c26413cfe480252e186553dee38cc437d705e6a))
- feat(observe): 接入有界原生 UIA 事件订阅 ([`e37808b`](https://github.com/domidoremi/windows-control-mcp/commit/e37808bbfab4a94e726e2a920d9a6cacfdc8fe30))

## [0.8.5](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.8.5) · 历史补录

提交时间：`2026-12-11T01:19:53+09:00` · [源码 `05404e3`](https://github.com/domidoremi/windows-control-mcp/commit/05404e3d8250fa3020fb2bc59fe3baae4eb801e6) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f5bbd078c900ecf773b29daeda63675892890374...05404e3d8250fa3020fb2bc59fe3baae4eb801e6)

- fix(input): 保留后台派发进度并释放未确认松开的输入 ([`c429d79`](https://github.com/domidoremi/windows-control-mcp/commit/c429d7949620636239d48f0d3aca79d491cc9c90))
- docs(desktop): 同步后台输入契约并更新至 0.8.5 ([`05404e3`](https://github.com/domidoremi/windows-control-mcp/commit/05404e3d8250fa3020fb2bc59fe3baae4eb801e6))

## [0.8.4](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.8.4) · 历史补录

提交时间：`2026-12-11T00:33:18+09:00` · [源码 `f5bbd07`](https://github.com/domidoremi/windows-control-mcp/commit/f5bbd078c900ecf773b29daeda63675892890374) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5a9c0e8938e73304246e80f7cd2bc10b8bdcd9ee...f5bbd078c900ecf773b29daeda63675892890374)

- fix(observe): 完善增量观察与后台工具契约 ([`16fbde6`](https://github.com/domidoremi/windows-control-mcp/commit/16fbde6dece2ac8675c2e758b7c5c800c42acb1e))
- docs(desktop): 明确后台控制能力与验收边界 ([`f496436`](https://github.com/domidoremi/windows-control-mcp/commit/f496436606a1910041ac3ce08291e5190fb0b05e))
- fix(actions): 保留后台交互的真实派发与会话证据 ([`add51ff`](https://github.com/domidoremi/windows-control-mcp/commit/add51ff0e36eef101d34a96f1afc866af7430dd6))
- docs(desktop): 同步后台动作契约并更新至 0.8.4 ([`f5bbd07`](https://github.com/domidoremi/windows-control-mcp/commit/f5bbd078c900ecf773b29daeda63675892890374))

## [0.8.3](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.8.3) · 历史补录

提交时间：`2026-12-10T23:39:04+09:00` · [源码 `5a9c0e8`](https://github.com/domidoremi/windows-control-mcp/commit/5a9c0e8938e73304246e80f7cd2bc10b8bdcd9ee) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/17ce1dc03b5dd81d491e2de88701389b514f1913...5a9c0e8938e73304246e80f7cd2bc10b8bdcd9ee)

- fix(native): 修正后台捕获与兼容交互的结果证据 ([`5a9c0e8`](https://github.com/domidoremi/windows-control-mcp/commit/5a9c0e8938e73304246e80f7cd2bc10b8bdcd9ee))

## [0.8.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.8.2) · 历史补录

提交时间：`2026-12-10T20:56:14+09:00` · [源码 `17ce1dc`](https://github.com/domidoremi/windows-control-mcp/commit/17ce1dc03b5dd81d491e2de88701389b514f1913) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/7b5595879c426bc30b1fe6176a1f7485aab7df06...17ce1dc03b5dd81d491e2de88701389b514f1913)

- feat(verify): 区分动作已发送与已验证、补齐最小化唤醒状态上报与实机 WGC 遮挡验收测试 (v0.8.2) ([`17ce1dc`](https://github.com/domidoremi/windows-control-mcp/commit/17ce1dc03b5dd81d491e2de88701389b514f1913))

## [0.8.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.8.1) · 历史补录

提交时间：`2026-12-10T20:45:22+09:00` · [源码 `7b55958`](https://github.com/domidoremi/windows-control-mcp/commit/7b5595879c426bc30b1fe6176a1f7485aab7df06) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/521aa965598155f259ac9508d17b1208b2061aca...7b5595879c426bc30b1fe6176a1f7485aab7df06)

- docs(architecture): 加固进程句柄 RAII 并发测试并同步多语言文档 (v0.8.1) ([`7b55958`](https://github.com/domidoremi/windows-control-mcp/commit/7b5595879c426bc30b1fe6176a1f7485aab7df06))

## [0.8.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.8.0) · 历史补录

提交时间：`2026-12-10T20:40:35+09:00` · [源码 `521aa96`](https://github.com/domidoremi/windows-control-mcp/commit/521aa965598155f259ac9508d17b1208b2061aca) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f3c4bc1257845ddb9110f8671ac3f2c95caee42f...521aa965598155f259ac9508d17b1208b2061aca)

- feat(isolation): 新增 Windows 11 虚拟桌面隔离、UI 框架能力矩阵与无侵入本机 CDP 发现 (v0.8.0) ([`521aa96`](https://github.com/domidoremi/windows-control-mcp/commit/521aa965598155f259ac9508d17b1208b2061aca))

## [0.7.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.7.2) · 历史补录

提交时间：`2026-12-10T20:30:28+09:00` · [源码 `f3c4bc1`](https://github.com/domidoremi/windows-control-mcp/commit/f3c4bc1257845ddb9110f8671ac3f2c95caee42f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/37cbd300f782014a012da98023d20d8876dce55b...f3c4bc1257845ddb9110f8671ac3f2c95caee42f)

- feat(observe): 实现增量窗口与帧变化事件观测及有界事件环缓冲 (v0.7.2) ([`f3c4bc1`](https://github.com/domidoremi/windows-control-mcp/commit/f3c4bc1257845ddb9110f8671ac3f2c95caee42f))

## [0.7.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.7.1) · 历史补录

提交时间：`2026-12-10T20:27:18+09:00` · [源码 `37cbd30`](https://github.com/domidoremi/windows-control-mcp/commit/37cbd300f782014a012da98023d20d8876dce55b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5159b1dc8e5b3dceeb77c30595da9e116982b39d...37cbd300f782014a012da98023d20d8876dce55b)

- feat(vision): 实现后台模板匹配、帧差分与 observe.waitFor 条件等待 (v0.7.1) ([`37cbd30`](https://github.com/domidoremi/windows-control-mcp/commit/37cbd300f782014a012da98023d20d8876dce55b))

## [0.7.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.7.0) · 历史补录

提交时间：`2026-12-10T20:16:14+09:00` · [源码 `5159b1d`](https://github.com/domidoremi/windows-control-mcp/commit/5159b1dc8e5b3dceeb77c30595da9e116982b39d) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/9c9c391aeff3a3ba8e7d1482fba9b388f4907474...5159b1dc8e5b3dceeb77c30595da9e116982b39d)

- feat(ocr): 集成 Windows 11 原生 WinRT OCR 后台定位并加固 WGC 并发与公寓生命周期 (v0.7.0) ([`5159b1d`](https://github.com/domidoremi/windows-control-mcp/commit/5159b1dc8e5b3dceeb77c30595da9e116982b39d))

## [0.6.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.6.0) · 历史补录

提交时间：`2026-12-10T20:06:01+09:00` · [源码 `9c9c391`](https://github.com/domidoremi/windows-control-mcp/commit/9c9c391aeff3a3ba8e7d1482fba9b388f4907474) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/712349c7e4219bd929642401ac81f3d2f18c77a4...9c9c391aeff3a3ba8e7d1482fba9b388f4907474)

- feat(mcp): 新增统一后台优先交互工具 action.interact 与 CDP Input.* 原生分发 (v0.6.0) ([`9c9c391`](https://github.com/domidoremi/windows-control-mcp/commit/9c9c391aeff3a3ba8e7d1482fba9b388f4907474))

## [0.5.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.5.2) · 历史补录

提交时间：`2026-12-10T19:56:50+09:00` · [源码 `712349c`](https://github.com/domidoremi/windows-control-mcp/commit/712349c7e4219bd929642401ac81f3d2f18c77a4) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/6ac7fadd259a9bac3563f163528435476d593b6e...712349c7e4219bd929642401ac81f3d2f18c77a4)

- feat(input): 实现无打扰后台键鼠全动作引擎与真窗口回归测试 (v0.5.2) ([`712349c`](https://github.com/domidoremi/windows-control-mcp/commit/712349c7e4219bd929642401ac81f3d2f18c77a4))

## [0.5.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.5.1) · 历史补录

提交时间：`2026-12-10T19:51:52+09:00` · [源码 `6ac7fad`](https://github.com/domidoremi/windows-control-mcp/commit/6ac7fadd259a9bac3563f163528435476d593b6e) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/792808bedcb2bf8613e71459513e20f4ebfceae1...6ac7fadd259a9bac3563f163528435476d593b6e)

- feat(capture): 引入 Windows 11 WGC+D3D11 后台采集引擎并淘汰 BitBlt 主路径 (v0.5.1) ([`6ac7fad`](https://github.com/domidoremi/windows-control-mcp/commit/6ac7fadd259a9bac3563f163528435476d593b6e))

## [0.5.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.5.0) · 历史补录

提交时间：`2026-12-10T19:46:44+09:00` · [源码 `792808b`](https://github.com/domidoremi/windows-control-mcp/commit/792808bedcb2bf8613e71459513e20f4ebfceae1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/422aeb9326d3d5ff94c7bb3eda7085084b2d5871...792808bedcb2bf8613e71459513e20f4ebfceae1)

- feat(core): 统一 Per-Monitor V2 DPI 坐标与最小化无打扰唤醒策略 (v0.5.0) ([`792808b`](https://github.com/domidoremi/windows-control-mcp/commit/792808bedcb2bf8613e71459513e20f4ebfceae1))

## [0.4.6](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.6) · 历史补录

提交时间：`2026-12-10T18:37:46+09:00` · [源码 `422aeb9`](https://github.com/domidoremi/windows-control-mcp/commit/422aeb9326d3d5ff94c7bb3eda7085084b2d5871) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/cfbe69c73b0bcee24b61e76ad2fd4f0baaa7e359...422aeb9326d3d5ff94c7bb3eda7085084b2d5871)

- fix(core): 修复 exec 管道死锁、审计内存上限、CDP 握手与运行时缓存淘汰 (v0.4.6) ([`422aeb9`](https://github.com/domidoremi/windows-control-mcp/commit/422aeb9326d3d5ff94c7bb3eda7085084b2d5871))

## [0.4.5](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.5) · 历史补录

提交时间：`2026-12-10T18:26:04+09:00` · [源码 `cfbe69c`](https://github.com/domidoremi/windows-control-mcp/commit/cfbe69c73b0bcee24b61e76ad2fd4f0baaa7e359) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/1edd4ebb61f8a3c5606960097e458efd0a92b66b...cfbe69c73b0bcee24b61e76ad2fd4f0baaa7e359)

- test(rust): 增加审计脱敏与计划/MAA/TOML 单元测试 (v0.4.5) ([`cfbe69c`](https://github.com/domidoremi/windows-control-mcp/commit/cfbe69c73b0bcee24b61e76ad2fd4f0baaa7e359))

## [0.4.4](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.4) · 历史补录

提交时间：`2026-12-10T18:19:57+09:00` · [源码 `1edd4eb`](https://github.com/domidoremi/windows-control-mcp/commit/1edd4ebb61f8a3c5606960097e458efd0a92b66b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/23623d6468f9a30e71ff3c4c362c982e9c0027e1...1edd4ebb61f8a3c5606960097e458efd0a92b66b)

- refactor(rust): 将 runtime 与 checks 拆分为职责清晰的子模块 (v0.4.4) ([`1edd4eb`](https://github.com/domidoremi/windows-control-mcp/commit/1edd4ebb61f8a3c5606960097e458efd0a92b66b))

## [0.4.3](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.3) · 历史补录

提交时间：`2026-12-10T18:15:35+09:00` · [源码 `23623d6`](https://github.com/domidoremi/windows-control-mcp/commit/23623d6468f9a30e71ff3c4c362c982e9c0027e1) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/acee32706cbffe7038b0b29078908550b720a7ea...23623d6468f9a30e71ff3c4c362c982e9c0027e1)

- feat(mcp): 加固有界 stdio 读取并补全 JSON Schema 校验 (v0.4.3) ([`23623d6`](https://github.com/domidoremi/windows-control-mcp/commit/23623d6468f9a30e71ff3c4c362c982e9c0027e1))

## [0.4.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.2) · 历史补录

提交时间：`2026-12-10T18:13:43+09:00` · [源码 `acee327`](https://github.com/domidoremi/windows-control-mcp/commit/acee32706cbffe7038b0b29078908550b720a7ea) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/3d24cedc9679d33c7fdcf8a682c75a7730a5f791...acee32706cbffe7038b0b29078908550b720a7ea)

- feat(core): 强化 UIA 遍历截断与 ExpandCollapse 支持及截图黑屏检测 (v0.4.2) ([`acee327`](https://github.com/domidoremi/windows-control-mcp/commit/acee32706cbffe7038b0b29078908550b720a7ea))

## [0.4.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.1) · 历史补录

提交时间：`2026-12-10T18:10:02+09:00` · [源码 `3d24ced`](https://github.com/domidoremi/windows-control-mcp/commit/3d24cedc9679d33c7fdcf8a682c75a7730a5f791) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/12a0f2850593726fc51f73130b1be391677d03e4...3d24cedc9679d33c7fdcf8a682c75a7730a5f791)

- fix(rust): 加固 agent HTTP 边界与 DOM CDP WebSocket 帧处理 (v0.4.1) ([`3d24ced`](https://github.com/domidoremi/windows-control-mcp/commit/3d24cedc9679d33c7fdcf8a682c75a7730a5f791))

## [0.4.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.4.0) · 历史补录

提交时间：`2026-12-10T17:54:38+09:00` · [源码 `12a0f28`](https://github.com/domidoremi/windows-control-mcp/commit/12a0f2850593726fc51f73130b1be391677d03e4) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/f7677921595faf132fb5647bf4dd4d9e02372016...12a0f2850593726fc51f73130b1be391677d03e4)

- refactor(runtime): 移除旧 native/go 运行时并完成 Rust-only 切换 (v0.4.0) ([`12a0f28`](https://github.com/domidoremi/windows-control-mcp/commit/12a0f2850593726fc51f73130b1be391677d03e4))

## [0.3.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.3.2) · 历史补录

提交时间：`2026-12-10T17:28:40+09:00` · [源码 `f767792`](https://github.com/domidoremi/windows-control-mcp/commit/f7677921595faf132fb5647bf4dd4d9e02372016) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/81ec1273971c6b488e7f4b257da42c8e88f00114...f7677921595faf132fb5647bf4dd4d9e02372016)

- feat(agent): 补齐后台启动就绪等待与 agent-lifecycle 端到端冒烟 (v0.3.2) ([`f767792`](https://github.com/domidoremi/windows-control-mcp/commit/f7677921595faf132fb5647bf4dd4d9e02372016))

## [0.3.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.3.1) · 历史补录

提交时间：`2026-12-10T17:20:26+09:00` · [源码 `81ec127`](https://github.com/domidoremi/windows-control-mcp/commit/81ec1273971c6b488e7f4b257da42c8e88f00114) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/5be5b6f8e90eaacad81816b37a42ec22c6ed05c5...81ec1273971c6b488e7f4b257da42c8e88f00114)

- feat(smoke): 新增 Win32 窗口夹具与 COM UIA 端到端冒烟并清理 Windows 路径前缀 (v0.3.1) ([`81ec127`](https://github.com/domidoremi/windows-control-mcp/commit/81ec1273971c6b488e7f4b257da42c8e88f00114))

## [0.3.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.3.0) · 历史补录

提交时间：`2026-12-10T17:15:48+09:00` · [源码 `5be5b6f`](https://github.com/domidoremi/windows-control-mcp/commit/5be5b6f8e90eaacad81816b37a42ec22c6ed05c5) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/d35e3481e9b746168156545af9f8bf91ac198e0f...5be5b6f8e90eaacad81816b37a42ec22c6ed05c5)

- docs(rust): 同步三语 README 至原生 Rust 运行时并升级至 v0.3.0 ([`5be5b6f`](https://github.com/domidoremi/windows-control-mcp/commit/5be5b6f8e90eaacad81816b37a42ec22c6ed05c5))

## [0.2.3](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.2.3) · 历史补录

提交时间：`2026-12-10T17:11:30+09:00` · [源码 `d35e348`](https://github.com/domidoremi/windows-control-mcp/commit/d35e3481e9b746168156545af9f8bf91ac198e0f) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/4bd4bac9b4fd9104cb2deef93c02f17a81993562...d35e3481e9b746168156545af9f8bf91ac198e0f)

- feat(rust): 完成本地 HTTP Agent、Dev CLI 与端到端 Smoke 套件 (v0.2.3) ([`d35e348`](https://github.com/domidoremi/windows-control-mcp/commit/d35e3481e9b746168156545af9f8bf91ac198e0f))

## [0.2.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.2.2) · 历史补录

提交时间：`2026-12-10T16:56:26+09:00` · [源码 `4bd4bac`](https://github.com/domidoremi/windows-control-mcp/commit/4bd4bac9b4fd9104cb2deef93c02f17a81993562) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/937c45d0b75bd9fe754c1a179eafbf5470aee988...4bd4bac9b4fd9104cb2deef93c02f17a81993562)

- feat(core): 实现 DOM/CDP、Maa Provider 与自动化编排和审计引擎 ([`4bd4bac`](https://github.com/domidoremi/windows-control-mcp/commit/4bd4bac9b4fd9104cb2deef93c02f17a81993562))

## [0.2.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.2.1) · 历史补录

提交时间：`2026-12-10T16:50:03+09:00` · [源码 `937c45d`](https://github.com/domidoremi/windows-control-mcp/commit/937c45d0b75bd9fe754c1a179eafbf5470aee988) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/a1091f8e3c3edaeb49513fb6cefdbf389cf5830b...937c45d0b75bd9fe754c1a179eafbf5470aee988)

- feat(core): 实现 Win32 原生 Provider 与 COM IUIAutomation 能力 ([`937c45d`](https://github.com/domidoremi/windows-control-mcp/commit/937c45d0b75bd9fe754c1a179eafbf5470aee988))

## [0.2.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.2.0) · 历史补录

提交时间：`2026-12-10T16:39:01+09:00` · [源码 `a1091f8`](https://github.com/domidoremi/windows-control-mcp/commit/a1091f8e3c3edaeb49513fb6cefdbf389cf5830b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/cbaf98b62c89c8f289005919166069022b9e682b...a1091f8e3c3edaeb49513fb6cefdbf389cf5830b)

- feat(rust): 初始化 Rust Workspace 并实现 31 工具目录与 MCP stdio 服务端 ([`a1091f8`](https://github.com/domidoremi/windows-control-mcp/commit/a1091f8e3c3edaeb49513fb6cefdbf389cf5830b))

## [0.1.2](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.1.2) · 历史补录

提交时间：`2026-12-10T16:16:39+09:00` · [源码 `cbaf98b`](https://github.com/domidoremi/windows-control-mcp/commit/cbaf98b62c89c8f289005919166069022b9e682b) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/83bf3c23d83a0e05306605ec2f516579cf1d6763...cbaf98b62c89c8f289005919166069022b9e682b)

- fix(win32): resolve go vet unsafe.Pointer warnings and bump version to 0.1.2 ([`cbaf98b`](https://github.com/domidoremi/windows-control-mcp/commit/cbaf98b62c89c8f289005919166069022b9e682b))

## [0.1.1](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.1.1) · 历史补录

提交时间：`2026-12-10T16:08:38+09:00` · [源码 `83bf3c2`](https://github.com/domidoremi/windows-control-mcp/commit/83bf3c23d83a0e05306605ec2f516579cf1d6763) · [完整变更](https://github.com/domidoremi/windows-control-mcp/compare/c62d0df3efef56572b99610a11f609a356dc93fd...83bf3c23d83a0e05306605ec2f516579cf1d6763)

- fix(mcpstdio): use runtime env for tools/list and unify ServerVersion to 0.1.1 ([`83bf3c2`](https://github.com/domidoremi/windows-control-mcp/commit/83bf3c23d83a0e05306605ec2f516579cf1d6763))

## [0.1.0](https://github.com/domidoremi/windows-control-mcp/releases/tag/v0.1.0) · 历史补录

提交时间：`2026-12-10T16:08:38+09:00` · [源码 `c62d0df`](https://github.com/domidoremi/windows-control-mcp/commit/c62d0df3efef56572b99610a11f609a356dc93fd) · [完整变更](https://github.com/domidoremi/windows-control-mcp/commits/c62d0df3efef56572b99610a11f609a356dc93fd)

- 区间包含 82 个提交；以下列出最后 8 个，完整变更见提交区间。
- refactor(go): remove legacy package workspace ([`c56da4f`](https://github.com/domidoremi/windows-control-mcp/commit/c56da4f5eb6998cb2f82e633593b5e5c49af738f))
- refactor(go): complete Go-only runtime migration ([`389a5ab`](https://github.com/domidoremi/windows-control-mcp/commit/389a5ab91ef54f7cef95d6222857e97ad7eff9d1))
- build(go): require patched Go 1.26.5 toolchain ([`484a30d`](https://github.com/domidoremi/windows-control-mcp/commit/484a30de47176f32b8929909f6176c0781b80bf5))
- fix(maa): reuse cached EnumWindows callback in nativeMaaFindWindow ([`8937678`](https://github.com/domidoremi/windows-control-mcp/commit/893767870d69724c0253272bf2b5acae6a0d0746))
- test(devcheck): shorten publication contract temp repo paths for Windows ([`77bfa4e`](https://github.com/domidoremi/windows-control-mcp/commit/77bfa4e7471ec6331dce414dbfbb3e20b853b455))
- fix(core): synchronize Runtime mutable state for concurrent tool calls ([`1be2008`](https://github.com/domidoremi/windows-control-mcp/commit/1be200832221f64969bd04818bb0983fc248d68c))
- fix(agentcli): replace tasklist process check with native Win32/POSIX APIs ([`822eea1`](https://github.com/domidoremi/windows-control-mcp/commit/822eea17edb728d3d8c55780e499e1c451707ced))
- fix(maa): convert screen coordinates to validated client coordinates on click ([`c62d0df`](https://github.com/domidoremi/windows-control-mcp/commit/c62d0df3efef56572b99610a11f609a356dc93fd))
