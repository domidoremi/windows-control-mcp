# Windows Control MCP

言語：[English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP は、Windows デスクトップ自動化向けのローカル stdio MCP サーバーです。MCP クライアントと同じ Windows ユーザーアカウントで動作し、境界付きのデスクトップ観測、単一ステップの閉ループ自動化、ターゲット解決、UI Automation 操作、スクリーンショット取得、任意の DOM/CDP 解決、任意の Maa 連携、制御されたローカル実行、直列ワークフローを提供します。

プロジェクトの範囲は、信頼済み Windows デスクトップ上のローカル自動化に限定されます。リモート管理サービスとして使用してはならず、Windows の権限境界を回避してはなりません。

## プロジェクト範囲

- MCP サーバーは stdio 経由でローカルに実行しなければなりません。
- Windows Host は MCP クライアントと同じマシン上で実行しなければなりません。
- デフォルト構成は、観測、メタデータ取得、低影響アクションルーティングを優先しなければなりません。
- 任意 Provider は機能を拡張しなければなりませんが、デフォルト実行時を DOM/CDP または Maa に依存させてはなりません。
- マシン固有のクライアント設定は、対象マシン上で生成しなければなりません。

## アーキテクチャ

- `native/go` は既定のローカル stdio MCP control-plane entrypoint を実装します。
- `native/go/internal/core` は正式な tool catalog、capability gates、result model、Provider routing、observation sessions、target cache、`automation.step`、workflow runtime を実装します。
- `native/go/internal/core/maa_provider.go` は Go runtime から利用できる正式な任意 Maa mock と Win32 Provider boundary を実装します。
- `packages/mcp`、`packages/core`、`packages/agent`、`packages/maa-provider` は archived private metadata-only package manifests としてのみ保持します。package source directories、generated outputs、TypeScript configs、package scripts、dependencies、public entrypoints、publish metadata、`main`、`types`、`exports`、`bin` surfaces を保持または定義してはなりません。
- Windows window、screenshot、clipboard、pointer、keyboard、UIA provider routes は `native/go/internal/core` に Go で実装されています。external host process は不要です。
- `native/go/internal/devinstall`、`native/go/internal/devcheck`、Go command entrypoints はインストール、ロールバック、クライアント設定、smoke 検証を実装します。
- MCP client は解決済み Go executable を直接呼び出し、`-C <repo>\native\go run ./cmd/windows-control-mcp-native` を渡します。CMD launcher と client working-directory 設定は不要です。
- Native Go smoke coverage は default tool ordering、metadata、annotations、`structuredContent` parity、response-budget metadata、hidden-tool failure behavior、Go-native window read/foreground/restore probes、Go-native screenshot probes、Go-native clipboard read/write probes、Go-native pointer/keyboard fallback probes、Go-native UIA-compatible resolve/click/scroll/value/select probes、Go in-process Windows Host diagnostic provider visibility を保持しなければなりません。

### Native Rewrite Status

- `native/go` は、MCP stdio initialization、tool catalog publication、result shaping、policy gating、`provider.health`、Go-native window read/foreground/restore、Go-native screenshot capture、clipboard read/write probes、Go-native pointer/keyboard fallback、Go-native UIA-compatible target resolution/click/scroll/value/select actions、任意 DOM/CDP provider health、任意 Maa mock provider health、Go-native Maa Win32 provider health/window-region/capture/click/scroll routes、`automation.step` dry-run、observe-only preview execution、UIA low-impact action execution、configured DOM target resolution/action/capture routes、Maa mock target resolution/action/capture routes、expected verification、screenshot verification、`workflow.run` dry-run/execution planning の既定ローカル Go control-plane path です。
- Native Go `automation.step` execution は preview plans、Go Win32/Provider screenshot verification、Go-native UIA click/scroll/setValue/select routes、configured DOM/CDP click、scroll、setValue、select、screenshot capture routes、`WINDOWS_CONTROL_MCP_MAA_MOCK=1` の Maa mock click/scroll routes、Go-native Maa Win32 window-region/capture/click/scroll routes を受け付けます。Maa OCR/template semantic adapters と Maa pipeline real execution を含む未 port の Provider routes は、引き続き明示的な native boundary failures を返さなければなりません。
- 現在のローカル acceptance evidence は `go test ./...`、`go -C native\go run ./cmd/windows-control-dev task smoke:native-go`、`go -C native\go run ./cmd/windows-control-dev task check:all` です。
- Hidden window focus/restore actions と hidden pointer/keyboard intrusive actions は Go Win32 Provider 経由で port 済みであり、automation profile または explicit env と acknowledgement evidence による gate を維持します。UIA-compatible target resolution、HWND-backed Button `action.click`、HWND-backed `action.scroll`、HWND-backed `action.setValue`、HWND-backed `action.select` は Go Win32 Provider 経由で port 済みです。DOM/CDP provider actions は `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` と `WINDOWS_CONTROL_MCP_CDP_ENDPOINT` が configured の場合に Go に port 済みです。Maa mock text/image/window-region resolution、mock click/scroll/capture、`maa.run` pipeline scan/dry-run/mock execution は `WINDOWS_CONTROL_MCP_MAA_MOCK=1` の場合に Go に port 済みです。Maa Win32 window-region resolution、`PrintWindow` background capture、`PostMessageW` click/scroll は Go Win32 Provider 経由で port 済みです。Maa OCR/template semantic adapters と Maa pipeline real task execution は、Provider が port され検証されるまで、Go から明示的な native boundary failure を返さなければなりません。Generic `not-ported` catalog fallthrough は許容されません。
- Window metadata、window foreground/restore、screenshot capture、pointer/keyboard fallback、clipboard read/write operations、UIA-compatible target resolution、UIA Button click operations、UIA HWND scroll operations、UIA HWND value operations、UIA HWND selection operations は Go Win32 Provider が提供します。Runtime path に non-Go host compatibility surface は残りません。

## 能力境界

- デフォルトの `tools/list` は、境界付きの読み取り、観測、`automation.step`、ターゲットプレビュー、低影響アクションルーティング、スクリーンショット、ウィンドウ読み取り、クリップボード読み取りツールのみを公開しなければなりません。
- `automation.step` は唯一のデフォルト高レベル閉ループツールでなければなりません。1 つのターゲットを解決し、任意の preview/click/scroll/setValue/select 操作を 1 つ実行し、任意の preview またはスクリーンショット検証を実行し、境界付きステップ summary を返します。
- `capabilities.list` は、現在の automation profile、public/visible/hidden tool count、response-control と plan identity contract、audit-required tools、明示的な env-only tools、profile gate preview、現在の profile gate state を含むコンパクトな `policyManifest` を返し、デフォルト tool surface を拡張してはなりません。
- Top-level `policyManifest.hiddenToolScope` は `profile-gateable-hidden-tools` でなければなりません。`hiddenToolCount` と `hiddenToolsPreview` は明示的な env-only tools を含めてはなりません。
- Profile gate manifest は `profileGateToolScope=profile-gateable-hidden-tools` を設定し、除外された明示的な env-only tools を公開しなければなりません。`allHiddenTools` は profile-gateable hidden tools にのみ適用します。
- 隠しツールは、対応する能力ゲートまたは自動化 profile が有効になるまで利用不可でなければなりません。
- 隠しツールには、Go-native clipboard write、Go-native window foreground/restore fallback、Go-native pointer fallback、Go-native keyboard fallback、argv-only コマンド実行、管理者要求記録、Maa pipeline、DOM 検索、任意のセマンティック操作、直列ワークフローが含まれます。コンパクト audit query は明示的な env-gated surface のままであり、自動化 profile だけで有効化してはなりません。
- Windows Host status evidence は `windowsStatus` 値 `available`、`unsupported`、`unavailable`、`permission_denied`、`host_unreachable`、`timeout` を使用しなければなりません。Tool error code `permission_boundary` は Windows permission rejection の failure code のままです。
- 自動化 profile は `desktop-auto`、`input-auto`、`system-auto`、`dev-auto` です。
- 旧式の `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` と `WINDOWS_CONTROL_MCP_PROFILE=full-auto` は `dev-auto` にマップされます。
- 自動化 profile は、呼び出しごとの確認を免除したゲート付き操作に `automationProfile` と `trustedFullAuto=true` を記録しなければなりません。
- MCP アダプターは HTTP agent を自動起動してはなりません。Agent ライフサイクルは明示的な `start:agent`、`status:agent`、`stop:agent` コマンドを使用しなければなりません。

## デフォルト動作

- クライアント設定は既定で automation profile のみを設定します。Go stdio runtime は in-process Windows providers を使用します。
- 旧 Host provider diagnostic env handling は install/client configuration contract の範囲外です。
- 実行時成果物ディレクトリはデフォルトで `%LOCALAPPDATA%\WindowsControlMcp` を使用します。
- スクリーンショット取得は、最小 1000 ms 間隔でスロットリングされなければなりません。
- スクリーンショット取得は `targetId` または `windowHandleHash` を要求します。ターゲットなしのデスクトップスクリーンショットは拒否されます。
- ブラウザーターゲットは、利用可能な場合 DOM/CDP content capture を使用しなければなりません。DOM/CDP page selection は一意でなければなりません。複数ページが存在する場合、呼び出し元は `pageId`、`pageUrl`、または `pageTitle` を渡さなければなりません。期限切れ DOM target は別ページへフォールバックせず、`stale_target` を返さなければなりません。
- クライアントへ返すウィンドウハンドルは、マスクまたはハッシュ化されなければなりません。
- クリップボード読み取りはデフォルトで metadata-only output を返します。`includeText=true` の場合だけテキストを返せます。クリップボード本文を証跡として記録してはなりません。
- DOM/CDP と Maa Provider は任意機能です。`desktop-auto`、`input-auto`、`system-auto`、`dev-auto` は DOM 検索と Maa 低影響アクションルーティングを有効化します。システム実行ツールは、選択された profile が許可する場合だけ公開されます。
- `windowHandleHash` なしで解決された UIA target は `targetScope=foreground-or-root` と `captureReliable=false` を公開しなければなりません。信頼できる window evidence は明示的な `windowHandleHash` を要求します。
- `target.preview includeScreenshot=true` は `validation_failed` を返さなければなりません。Screenshot evidence は `screenshot.capture` で要求しなければなりません。
- Maa mock target と mock capture は `captureReliable=false` と `fallbackRequired=true` を返さなければなりません。Native Maa Win32 background capture は、native capture が成功した場合だけ `captureReliable=true` を返せます。

## 入力と出力の契約

- MCP 入力はツール引数と環境変数で受け取ります。
- ローカルコマンド実行は argv-only 入力だけを受け取り、shell 文字列を実行してはなりません。
- MCP ツール引数は `evidenceLevel` を受け取り、値は `summary`、`standard`、`debug` です。任意の `maxOutputTokens` を client output budget hint として受け取ります。
- `summary` はデフォルトの MCP 応答レベルであり、境界付き summary とコンパクトな evidence を返し、大きな `data` は返しません。
- `applyEvidenceLevel` が生成する各 response は `outputBudget` を含めなければなりません。Fields は `evidenceLevel`、`payloadBytes`、`estimatedTokens`、`estimateMethod=utf8-json-bytes-div-4`、`dataIncluded`、`summaryBytes`、`evidenceBytes`、`dataBytes`、`errorBytes`、`warningBytes`、`warningCount`、`status`、`recommendedEvidenceLevel`、`canReduceEvidenceLevel`、`minimumEvidenceLevelReached` です。`payloadBytes` は `outputBudget` を追加する前の返却 JSON size を推定しなければなりません。`estimatedTokens` は `ceil(payloadBytes / 4)` でなければなりません。`maxOutputTokens` が指定された場合、`outputBudget` は `requestedMaxTokens` を含め、`status=within-budget` または `status=over-budget` を設定しなければなりません。未指定の場合は `status=not-requested` を設定しなければなりません。Over-budget responses は lower evidence level を選択できる場合にのみ `canReduceEvidenceLevel=true` を設定しなければなりません。Over-budget `summary` responses は `minimumEvidenceLevelReached=true` を設定しなければなりません。Budget hints は evidence を切り詰めたり削除したりしてはなりません。Callers は evidence level escalation decisions にこの metadata を使用し、デフォルトで `debug` を要求してはなりません。
- Top-level `summary` scalar strings は、name、version、limit scope、route、window state、capture method、action preflight state、verification status を含め、短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。
- `summary` はコンパクトな `verification` status、`verificationCheckCount`、`verificationFailedCount`、`verificationFailedCheckNameCount`、境界付き `verificationFailedCheckNamesPreview`、最大 4 件の `verificationChecks` を返します。`standard` と `debug` は完全な verification 詳細を保持します。
- `summary.verificationChecks` は短い check names を保持し、長い check names を `nameLength` と `namePreview` に変換し、短い scalar values を保持し、長い strings を `{ type, length, preview }` に切り詰め、arrays を type と length で要約し、objects を bounded key preview items を持つ `{ type, keyCount, keysPreview }` として要約しなければなりません。
- `summary.verification` status と nested provider fields、および `summary.pipeline` mode と execution state は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。
- `summary` と `summary.evidence` の string preview fields は、string lists と object previews 内の string fields を含めて、item count と item length の両方を制限しなければなりません。各 string preview item は最大 80 文字でなければなりません。
- `summary` と `summary.evidence` の scalar allowlists は number、boolean、null values のみをコピーしなければなりません。Object、array、string values は明示的な summary functions を使用するか、省略しなければなりません。
- ネストされた verification `artifactRef` fields と `summary.execution.cwd` は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。
- `summary` は automation steps に対してコンパクトな `stepSummary` を返さなければならず、完全な `stepResults` または `plannedStepResults` を返してはなりません。`standard` と `debug` は完全な step 詳細を保持します。
- `summary` は `automation.step` に対してコンパクトな `targetSummary` と `actionSummary` を返さなければならず、完全な `resolvedTarget` または `actionResult` を返してはなりません。`standard` と `debug` は完全な target と action 詳細を保持します。
- Target、action、window、provider preview object string fields は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。
- `summary.windowsPreview` は最大 5 件でなければならず、安定した window fields のみを含めます: `processId`、`processName`、`titleLength`、`titlePreview`、`handleHash`、`windowState`、`minimized`、`maximized`、`visible`。完全な window titles は `standard` と `debug` にのみ保持しなければなりません。
- `summary` responses は top-level `warningCount` と最大 4 件の top-level `warnings` を公開しなければなりません。provider arrays は `providerCount` と最大 4 件の `providersPreview` を公開しなければなりません。provider summaries は `warningCount` と最大 4 件の `warningsPreview` を公開し、完全な provider warning arrays を返してはなりません。`provider.health` summary data は provider status counts、境界付き `issueProvidersPreview`、境界付き `providerActionHintsPreview`、境界付き `unknownRequestedProvidersPreview` を含めなければなりません。`standard` と `debug` は完全な provider arrays、完全な provider action hints、完全な unknown requested provider arrays を保持します。
- `summary.execution` は `argvCount` と最大 4 件の `argvPreview` を公開しなければならず、完全な `argv` 配列または stdout/stderr text を返してはなりません。
- `summary.pipeline` は `blockedActionCount`、最大 4 件の `blockedActionsPreview`、`executionState` を公開しなければなりません。blocked action preview の `path`、`type`、`reason` fields は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。完全な `blockedActions` または nested `execution` details を返してはなりません。
- `summary.bounds` は `left`、`top`、`width`、`height` のみを含めなければなりません。`summary.budget` と `summary.evidence.budget` は安定した budget scalar fields のみを含めなければなりません: `maxSteps`、`maxScreenshots`、`plannedSteps`、`plannedScreenshots`、`screenshotAllowed`、`screenshotRequested`。
- `summary` は `tools`、`defaultTools`、`visibleTools`、`hiddenTools` などの catalog arrays を count と preview fields で要約しなければなりません。capability arrays は `capabilityCount` と境界付き `capabilityPreview` を返し、完全な capability records を返してはなりません。Capability preview string fields は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。
- `summary` は自由形式の automation `goal` text を `goalLength` と `goalPreview` として公開しなければならず、完全な `goal` value を返してはなりません。
- `summary.evidence` は自由形式の call `reason` text を `reasonLength` と `reasonPreview` として公開しなければならず、完全な `reason` value を返してはなりません。列挙型の `auditSummary.reason` と `recoverySummary.reason` values は変更しません。
- `summary.evidence` の runtime scalar strings は、automation profile、policy、environment key、impact、capture method、window state、mode、route、direction、preflight state、verification status、failed trace id、provider fields を含め、短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。`pointerMoved`、`pointerClicked`、`foregroundChanged` を含む runtime side-effect booleans は保持しなければなりません。
- Screenshot throttle failures は、呼び出し元が完全な evidence を調べずに待機できるように、`summary.evidence` で `minIntervalMs`、`elapsedMs`、計算済み `retryAfterMs` を公開しなければなりません。
- `summary.error` は `code` と `recoverable` を保持しなければなりません。`capability`、`provider`、`message`、`nextAction` は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。`standard` と `debug` は完全な error text を保持します。
- `summary` と `summary.evidence` 内のネストされた `planSummary`、`auditSummary`、`recoverySummary`、`executionSummary`、`policyClassification` objects は、安定した scalar fields の allowlist を使用しなければなりません。未知 fields、nested objects、未承認 arrays は `summary` で返してはなりません。
- `summary` と `summary.evidence` は短い identifier/reference strings を保持し、長い identifier/reference strings を `Length` と `Preview` fields に変換しなければなりません。この規則は `sessionId`、`artifactRef`、`planId`、`previousPlanId`、`expectedPlanId`、`idempotencyKey`、`auditId`、`sourceAuditId`、`targetId` に適用し、ネストされた `targetSummary.targetId` と `actionSummary.targetId` も含みます。
- `summary.evidence` は required automation profile lists を `requiredProfilesCount` と境界付き `requiredProfilesPreview` として公開し、required impact lists を `requiredImpactCount` と境界付き `requiredImpactPreview` として公開し、expected impact lists を `expectedImpactCount` と境界付き `expectedImpactPreview` として公開しなければなりません。完全な `requiredProfiles`、`requiredImpact`、`expectedImpact` arrays を返してはなりません。
- `summary.evidence` は Maa blocked action evidence を `blockedActionCount` と最大 4 件の `blockedActionsPreview` として公開しなければなりません。blocked action preview の `path`、`type`、`reason` fields は短い values を保持し、長い values を `Length` と `Preview` fields に変換しなければなりません。完全な `blockedActions` arrays は `standard` と `debug` にのみ保持しなければなりません。
- `summary` と `summary.evidence` は side-effect lists を `sideEffectCount` と境界付き `sideEffectsPreview` として公開しなければなりません。完全な `sideEffects` arrays は、ネストされた `planSummary.sideEffects` と `policyClassification.sideEffects` を含めて、`standard` と `debug` にのみ保持しなければなりません。
- `summary.evidence` は object-shaped runtime evidence を raw selectors または provider payloads として返してはなりません。`query` と `providerEvidence` は `{ type, keyCount, keysPreview }` を返し、`requested` provider lists は count と境界付き preview fields を返し、`guardBounds` と `bounds` は `left`、`top`、`width`、`height` のみを返さなければなりません。
- `standard` は構造化 `data` と完全な evidence を返します。`debug` は完全な実行時詳細を保持し、summary も追加します。
- `tools/list` は各 visible tool に input schema、安定した `outputSchema`、MCP annotations、および `windows-control-mcp/*` metadata の `capability`、`provider`、`risk`、`defaultVisible`、任意の `enableEnv` を公開しなければなりません。
- MCP MCP annotations は read と observe tools を `readOnlyHint=true`、`destructiveHint=false`、`idempotentHint=true` として mark しなければなりません。その他の tools は `destructiveHint=true` を設定しなければなりません。
- `tools/call` は境界付き JSON `ToolResult` を text content と `structuredContent` の両方で返さなければなりません。`structuredContent` は parsed text payload と一致しなければならず、client がどちらの MCP response path を使用しても output-budget または evidence-level metadata を失ってはなりません。
- `check:smoke-contract` は `outputSchema`、annotations、`structuredContent` parity、`validation_failed` error-code evidence の stdio smoke coverage を保持しなければなりません。
- `automation.step` は `resolve`、任意の `action`、任意の `verify`、任意の `budget`、任意の `dryRun`、任意の `expectedPlanId`、任意の `idempotencyKey`、任意の `goal`、任意の `reason` を受け取ります。`planId`、`planAccepted`、`idempotencyKey`、`planSummary`、`planDiff`、`auditSummary`、`recoverySummary`、`executionSummary`、`resolvedTarget`、`actionResult`、`verification`、`verificationStatus`、`verificationChecks`、`stepResults`、`plannedStepResults`、`budget`、`plannedSteps`、`plannedScreenshots`、`auditRequired`、`policyClassification` を返します。
- 同じ runtime インスタンスで同じ `idempotencyKey` が同じ現在の `planId` と再利用された場合、`automation.step` は保存済みの完了結果を返し、`replay=true` を設定しなければなりません。
- 同じ `idempotencyKey` が異なる現在の `planId` と再利用された場合、`automation.step` は内部ステップを実行する前に `validation_failed` を返さなければなりません。
- 保存済み completed result に audit provenance がある場合、`automation.step` replay summary evidence は `sourceAuditId`、`auditSummary.state`、`recoverySummary.action=use-replay` を保持しなければなりません。
- 競合している保存済み completed result に audit provenance がある場合、`automation.step` idempotency changed-plan summary evidence は `previousPlanId`、`sourceAuditId`、`auditSummary.state`、`recoverySummary.nextInputPath=idempotencyKey` を保持しなければなりません。
- Idempotency replay records は内部 tool namespace を使用しなければなりません。`automation.step` と `workflow.run` は同じ外部 `idempotencyKey` value を使用でき、cross-tool replay、plan mismatch、cache eviction coupling を発生させてはなりません。Replay cache eviction は tool namespace ごとに独立して適用し、デフォルトで namespace ごとに最大 100 件の completed records を保持しなければなりません。
- `automation.step dryRun=true` は計画、コンパクトな `planSummary`、policy classification、side effects、budget を返し、ターゲット解決、アクション実行、スクリーンショット取得、監査ファイル書き込みを行ってはなりません。Summary evidence は現在の `planId`、`stepSummary.plannedTools`、`recoverySummary.nextInputValue` を保持し、呼び出し元が standard evidence を要求せずに accepted step plan を submit できるようにしなければなりません。
- `automation.step` の `expectedPlanId` が一致しない場合、target resolution または action execution の前に `validation_failed` を返し、`recoverySummary.action=refresh-plan` を設定し、`recoverySummary.nextInputPath=expectedPlanId` で現在の `planId` を公開しなければなりません。Summary evidence は現在の `planId` と `recoverySummary.nextInputValue` を保持し、呼び出し元が standard evidence を要求せずに再送信できるようにしなければなりません。
- `automation.step` dry-run、`expectedPlanId` mismatch、idempotency changed-plan conflict evidence はコンパクトな `planDiff` を含めなければなりません。`planDiff` status values は `baseline`、`matched`、`changed` です。`comparison`、`currentPlanId`、`expectedPlanId`、changed 時の `previousPlanId`、`expectedPlanRefreshRequired`、`idempotencyBindingAffected`、境界付き `plannedTools`、境界付き `planInputFields`、`responseControlArgsExcluded` を公開しなければなりません。Idempotency conflict は `comparison=idempotencyKey`、`nextInputPath=idempotencyKey`、`nextInputFeasible=false`、`expectedPlanRefreshRequired=false` を設定しなければなりません。`evidenceLevel` と `maxOutputTokens` は excluded response-control args として報告し、plan identity に参加してはなりません。
- `planSummary` は `status`、`readyToRun`、`willExecute`、`blockedReason`、`recommendedAction` を含めなければなりません。status 値は `ready`、`budget-blocked`、`plan-blocked`、`replay` です。recommended action 値は `execute`、`submit-plan`、`adjust-budget`、`refresh-plan`、`change-idempotency-key`、`use-replay` です。
- `verify.expected` が存在する場合、`planSummary` は `expectedCheckCount` と境界付き `expectedCheckNamesPreview` を含めなければなりません。summary に expected values または完全な expected check name arrays を含めてはなりません。
- `auditSummary` は `state`、`required`、`willWrite`、`written`、`reason` を含めなければなりません。state 値は `not-required`、`skipped-dry-run`、`skipped-budget`、`skipped-plan-blocked`、`replay-not-written`、`written` です。
- 監査記録が書き込まれた後、`auditSummary` は `outcome` と `auditId` を含めなければなりません。summary evidence は、呼び出し元が `auditPath` を調べなくても監査状態を判断できるように `auditSummary` を公開しなければなりません。
- 監査記録が書き込まれた場合、成功した `automation.step` と `workflow.run` の summary evidence は `auditSummary.auditId`、`auditSummary.outcome=success`、`recoverySummary.action=none`、`recoverySummary.nextRetryClass=none`、`executionSummary.state=completed` を保持しなければなりません。
- Failure audit record が書き込まれた場合、失敗した `automation.step` と `workflow.run` の summary evidence は `auditSummary.auditId`、`auditSummary.outcome=failure`、`recoverySummary.action`、`recoverySummary.failedStep`、`executionSummary.state=stopped`、`executionSummary.failedStep`、`executionSummary.errorCode` を保持しなければなりません。
- Replay responses は `auditSummary.state=replay-not-written` を設定し、新しい audit record を書き込んではなりません。保存済み completed record に audit id がある場合、`sourceAuditId` を公開しなければなりません。
- Idempotency changed-plan failures は `previousPlanId` を公開し、競合している保存済み completed record に audit id がある場合、`sourceAuditId` を公開しなければなりません。
- `summary.evidence` は完全な `auditPath` を返してはなりません。完全な audit path が存在する場合、`auditPathPresent=true` を公開しなければなりません。`standard` と `debug` は完全な audit paths を保持します。
- `recoverySummary` は `status`、`action`、`recoveryState`、`nextTool`、`nextEvidenceLevel`、`retryable`、`reason`、`nextPlanRequired` を含めなければなりません。action 値は `none`、`submit-plan`、`use-replay`、`adjust-budget`、`wait-and-retry`、`refresh-plan`、`change-idempotency-key`、`refine-target`、`refine-verification`、`inspect-step-results` です。Automation recovery states は stable machine labels を使用しなければなりません: `not-needed`、`ready-to-submit`、`use-replay`、`idempotency-conflict`、`inspect-step-results`、`refresh-plan-id`、`refresh-plan`、`adjust-budget`、`adjust-step-budget`、`adjust-screenshot-budget`、`wait-and-retry`、`wait-for-screenshot-throttle`、`provider-health`、`refine-target`、`refine-target-input`、`refine-action-target`、`refine-verification-input`、`refine-tool-input`。Workflow recovery states は stable machine labels を使用しなければなりません: `not-needed`、`ready-to-submit`、`use-replay`、`idempotency-conflict`、`inspect-step-results`、`refresh-plan-id`、`invalid-recovery-patch`、`refine-workflow-input`、`refresh-plan`。`automation.step` recovery summaries は recommended actions に `nextTool=automation.step`、`none` に `nextTool=null` を設定しなければなりません。`workflow.run` recovery summaries は recommended actions に `nextTool=workflow.run`、`none` に `nextTool=null` を設定しなければなりません。`inspect-step-results` の `nextEvidenceLevel` は `standard`、その他の actions は `summary` でなければなりません。
- `recoverySummary` は `nextInputPath`、`nextInputValue`、`nextInputFeasible` を含めなければなりません。Automatically fillable hints は安定した `automation.step` argument paths を使用しなければなりません: `budget.maxSteps`、`budget.maxScreenshots`、`expectedPlanId`。Caller が input を生成または refine しなければならない場合、`idempotencyKey`、`resolve.query`、`verify.expected` は `nextInputFeasible=false` としてよいです。Verification failures は failed `verify.expected.<check>` paths を公開できます。Target refinement failures は kind-specific の stable `nextInputPaths` を公開しなければなりません: DOM `resolve.query.selector`、`resolve.query.text`、`resolve.query.role`; UIA `resolve.query.name`、`resolve.query.automationId`、`resolve.query.controlType`、`resolve.query.className`; Maa text/image `resolve.query.text`、`resolve.query.templateRef`、`resolve.query.templatePath`; window-region `resolve.bounds`、`resolve.query.windowTitle`、`resolve.query.className`; さらに `resolve.kind` と `action.type` を含めます。
- `recoverySummary` は `nextRetryClass`、`retryDelayMs`、`retryBudgetHint` を含めなければなりません。retry classes は `none`、`budget-adjustment`、`wait`、`plan-refresh`、`idempotency-refresh`、`input-refinement`、`provider-health`、`inspect` です。`automation.step` 内の screenshot throttle failures は `action=wait-and-retry`、`nextRetryClass=wait`、計算済み `retryDelayMs`、`retryBudgetHint=screenshot.throttle` を使用しなければなりません。Provider failures は `nextRetryClass=provider-health` を使用し、境界付き target/action refinement `nextInputPaths` を公開できます。
- Recovery actions は安定した default `nextRetryClass` を派生しなければなりません: `adjust-budget=budget-adjustment`、`wait-and-retry=wait`、`submit-plan` と `refresh-plan=plan-refresh`、`change-idempotency-key=idempotency-refresh`、`refine-target` と `refine-verification=input-refinement`、`inspect-step-results=inspect`、`none` または `use-replay=none`。
- `provider_unavailable` failures は `inspect-step-results` の default retry class を上書きし、`nextRetryClass=provider-health` を設定しなければなりません。
- `provider_unavailable` の `recoverySummary` は `nextDiagnosticTool=provider.health` と `nextDiagnosticEvidenceLevel=summary` を含めなければなりません。Failing provider が provider.health filter に mapping できる場合、`nextDiagnosticInputPath=providers`、`nextDiagnosticInputFeasible=true`、境界付き `nextDiagnosticProvidersPreview` を含めなければなりません。Diagnostic provider が 1 件だけの場合、その provider 名を scalar `nextDiagnosticInputValue` に含めなければなりません。`standard` と `debug` は完全な `nextDiagnosticProviders` array を保持します。
- 内部ステップが失敗した場合、`recoverySummary` は `failedStep` を含めなければなりません。expected verification が失敗した場合は `failedCheckNameCount` と境界付き `failedCheckNamesPreview` を含めなければなりません。完全な step data、expected values、完全な failed check name arrays を含めてはなりません。
- `executionSummary` は `state`、`serial`、`plannedSteps`、`plannedScreenshots`、`stepsRun`、`stoppedAt` を含めなければなりません。state 値は `dry-run`、`blocked`、`replay`、`completed`、`stopped` です。
- 完了した実行では、`executionSummary` は `lastStep` を含めなければなりません。停止した実行では、`failedStep`、`failedTraceId`、`errorCode` を含めなければなりません。これは `stepResults` を置き換えてはならず、呼び出し元が最初に読むコンパクトな実行状態として使用します。
- `stepSummary` は `plannedCount`、`runCount`、`failedCount`、境界付き `plannedTools`、境界付き `runTools`、任意の境界付き `lastTool`、および `index`、境界付き `tool`、境界付き `errorCode` を持つ failed step previews を含めなければなりません。
- `targetSummary` は安定した target routing と eligibility fields のみを含めなければなりません: `targetId`、`route`、`confidence`、`stalenessMs`、`actionEligible`、任意 reliability fields、境界付き `bounds`。
- `actionSummary` は action outcome fields のみを含めなければなりません: `type`、`provider`、`route`、`targetId`、任意 scroll values、semantic input `valueLength`、reliability fields、`pointerMoved`、`pointerClicked`、`foregroundChanged` などの pointer/foreground side-effect flags、境界付き `bounds`。
- `automation.step` は内部ステップを実行する前に、一致しない `expectedPlanId` を拒否しなければなりません。
- `automation.step` はターゲット解決前に `budget.maxSteps` を強制しなければなりません。デフォルトの `maxSteps` は 4、許容範囲は 1-4 です。
- `automation.step` はターゲット解決前に `budget.maxScreenshots` を強制しなければなりません。デフォルトの `maxScreenshots` は 1、許容範囲は 0-1 です。
- `verify.expected` は計画済み内部 `automation.verify` ステップ 1 件として数えなければならず、target、action、preview、screenshot ステップと同様に `budget.maxSteps` でブロックされます。
- `automation.step` は既存の resolve、action、preview、screenshot evidence に対して `verify.expected` を評価しなければなりません。対応する check は `route`、`actionEligible`、`minConfidence`、`maxStalenessMs`、`previewCaptureReliable`、`screenshotCaptureReliable`、`actionType`、`actionProvider`、`pointerMoved`、`pointerClicked`、`foregroundChanged`、`valueLength` です。expected check が 1 つでも失敗した場合、`idempotencyKey` をキャッシュする前に `verification_failed` を返します。
- 解決済みターゲットが `actionEligible=false` を持つ場合、`automation.step` は click、scroll、setValue、select 実行前に停止し、`actionPreflight=actionEligibility` を含む `intrusive_fallback_required` を返さなければなりません。
- `policyClassification.level` は `observe-only`、`verification-capture`、`low-impact-action` のいずれかでなければなりません。`summary` では `actionType`、`auditRequired`、side-effect summary fields、`verificationRequired` を含めなければなりません。`standard` と `debug` は完全な `sideEffects` を保持しなければなりません。
- ツール出力は、構造化された成功データまたは構造化された失敗データを返します。
- スクリーンショット出力は、`captureReliable` と `fallbackRequired` などの信頼性フィールドを含まなければなりません。
- スクリーンショット出力は、要求ターゲットと取得方法を識別しなければなりません。遮蔽ウィンドウを含み得る取得は `captureReliable=true` を返してはなりません。
- Provider が欠落、不対応、ブロック、タイムアウトした場合、Provider 出力は Provider 状態と観測可能なフォールバック状態を記録しなければなりません。

## 失敗時の動作

- ゲート未有効の状態で隠しツールを呼び出すと、`capability_disabled` を返します。
- 自動化 profile 以外で、確認なしにゲート付き intrusive、exec、admin、workflow ツールを呼び出すと、`intrusive_ack_required` を返します。
- Preflight `capability_disabled` と `intrusive_ack_required` failures は、ツール実行が始まる前にコンパクトな `planSummary`、`auditSummary`、`recoverySummary`、`executionSummary` evidence を含めなければなりません。これらの summary は `auditSummary.state=skipped-plan-blocked`、`executionSummary.state=blocked` を設定し、capability 有効化、acknowledgement 送信、reason 提供に必要な次の input path を公開しなければなりません。無効な hidden-tool evidence は `explicitEnvOnly`、`profileGateable`、`profileGateProfiles` を公開し、呼び出し元が env-only tool に profile escalation を試みないようにしなければなりません。無効な hidden-tool の `recoverySummary` も同じ `profileGateProfiles` を公開しなければなりません。Summary evidence は `profileGateProfileCount` と `profileGateProfilesPreview` を返し、完全な配列を返してはなりません。
- 低影響アクションがポインター、キーボード、前面化、復元フォールバックを必要とする場合、`intrusive_fallback_required` を返します。
- Provider 境界で拒否された場合、`permission_boundary` を返します。
- Visible MCP tool call の arguments が公開済み `inputSchema` と一致しない場合、runtime 実行前に構造化 `validation_failed` を返し、`inputPath`、`validationReason`、`expected`、`actual` を境界付き evidence として公開しなければなりません。
- 未知の MCP tool 呼び出しは、`error.capability=unknown`、`error.recoverable=false` を含む構造化 `validation_failed` を返し、`nextAction` で `capabilities.list` または `tools/list` の使用を指示しなければなりません。
- Provider が欠落、クラッシュ、タイムアウト、不対応、未設定の場合、`provider_unavailable` を返します。
- 捕捉されなかった MCP adapter または runtime 例外は、構造化された `internal_error` を返し、`server.onerror` で例外を報告しなければなりません。非構造化 protocol failure として公開してはなりません。
- 最小化ウィンドウまたは信頼できないスクリーンショット経路は、`captureReliable=false` と `fallbackRequired=true` を返します。
- `automation.step` は最初に失敗した内部ステップで停止し、監査が必要な場合は `stoppedAt`、`stepResults`、`failedTraceId`、存在する場合の `actionPreflight`、監査証跡を記録しなければなりません。
- `automation.step` の停止 failure は、`state=stopped` のコンパクトな `executionSummary` evidence を含み、`stepsRun`、`stoppedAt`、`failedStep`、`failedTraceId`、`errorCode` を含めなければなりません。
- expected verification の失敗は、`verificationStatus=failed`、`verificationCheckCount`、`verificationFailedCount`、`verificationFailedCheckNameCount`、境界付き `verificationFailedCheckNamesPreview`、境界付き `verificationChecks`、コンパクトな監査 evidence を記録しなければなりません。
- 観測セッションが欠落している場合、またはターゲットキャッシュが古い場合、`target_not_found` または `stale_target` を返します。
- 予算またはスロットル違反は、`budget_exceeded` を返します。
- `automation.step` の budget failure は、呼び出し元が完全な runtime data を調べずに plan を修正できるように、コンパクトな `planSummary` evidence を含めなければなりません。
- `automation.step` の budget failure は、監査が本来必要な場合、`state=skipped-budget` のコンパクトな `auditSummary` evidence を含めなければなりません。
- `automation.step` の failure は、呼び出し元が完全な runtime data を調べずに次の自動化アクションを選択できるように、コンパクトな `recoverySummary` evidence を含めなければなりません。
- `plannedSteps` が `budget.maxSteps` を超える場合、`automation.step` は内部ステップを実行せずに `budget_exceeded` を返さなければなりません。
- `plannedScreenshots` が `budget.maxScreenshots` を超える場合、`automation.step` は内部ステップを実行せずに `budget_exceeded` を返さなければなりません。

## リスク制御

- デフォルト実行は、ポインター移動、ウィンドウフォーカス、最小化ウィンドウ復元、キーボード入力、ローカルコマンド実行、昇格要求を実行してはなりません。
- `automation.step` は既存のターゲット、アクション、スクリーンショット、Provider ゲートを再利用しなければなりません。低影響、intrusive、exec、admin、workflow、DOM、Maa、スクリーンショット制御を迂回する別経路を追加してはなりません。
- 自動化 profile は信頼済みローカルクライアントのみに設定しなければなりません。
- `desktop-auto` はデスクトップのセマンティック操作とウィンドウフォールバックの自動化を許可します。`input-auto` はポインターとキーボードフォールバックも許可します。`system-auto` は exec、管理者要求記録、workflow、Maa pipeline ツールを許可します。`dev-auto` はローカル開発向けにすべての隠しツールを公開します。
- `window.focus` と `window.restore` は Go Win32 in-process provider を使用しなければなりません。Windows が前面化を拒否した場合、`window.focus` は `permission_boundary` を返します。最小化ウィンドウの focus は `intrusive_fallback_required` を返し、`restoreRecommended=true` と `restoreApplied=false` を含みます。`window.restore` は `restoreRecommended`、`restoreApplied`、`foregroundChanged`、`boundsChanged` を返します。
- `pointer.move` と `pointer.click` は Go Win32 in-process Provider を使用しなければなりません。これらは intrusive input fallback のままでなければなりません。Automation profile 外では、`pointer.move` は `pointerMoved` expected impact を要求し、`pointer.click` は `pointerClicked` expected impact を要求します。両方とも `hostTransport=in-process` を含む pointer side-effect evidence を返します。
- `input.type` と `input.key` は Go Win32 in-process Provider を使用しなければなりません。これらは intrusive input fallback のままでなければなりません。Automation profile 外では、両方とも `keyboardInput` expected impact を要求し、`hostTransport=in-process` を含む keyboard side-effect evidence を返します。
- `target.resolve kind=uia` は Go Win32 in-process UIA-compatible resolver を使用し、`provider=windows-go` を返さなければなりません。これは bounded selector fields により HWND-backed windows と controls を解決し、query が明示的な `windowHandleHash` を含む場合だけ `captureReliable=true` を返します。
- Exec、admin、workflow、Maa pipeline 呼び出しは、実行時ディレクトリに監査記録を書き込まなければなりません。
- `workflow.run` allowlist はデスクトップ復旧操作 `window.focus` と `window.restore` を含みます。Inner step の capability/profile gates と intrusive-impact preflight は引き続き適用しなければなりません。
- `workflow.run` は任意の `recoveryPatches` を受け取り、最大 8 件の `{ path, value }` entries を許可します。Paths は `steps.<index>.arguments...` を対象にし、values は JSON scalars でなければなりません。`env.*`、`external.*`、`automationProfile`、provider filters などの unsupported paths は、step 実行または audit record 書き込みの前に拒否しなければなりません。Patch が存在する場合、requested、applied、unapplied patch counts、`recoveryPatchState`、`recoveryPatchComplete`、rejected index、境界付き patch paths を `planSummary`、top-level evidence、returned data に公開しなければなりません。`recoveryPatchState` values は `complete`、`partial`、`rejected` です。`partial` は、少なくとも 1 件の patch が適用された後で後続 patch が拒否され、workflow が step 実行と audit 書き込みの前にブロックされた状態を表します。Rejected または partial patch set の summary evidence は `recoveryPatchRejectedIndex` と `recoverySummary.nextInputPath=recoveryPatches` を保持し、呼び出し元が standard evidence を要求せずに patch set を再生成できるようにしなければなりません。Generated patch provenance fields such as `sourceStepIndex`、`sourceInputPath`、and `recoveryPatchSourceAuditId` can link the patch set to the failure audit and inner recovery hint that produced it. This provenance must be exposed in evidence, data, and audit summaries when applicable and must not participate in `planId`, replay, or idempotency binding.
- `workflow.run dryRun=true` は allowlist と profile boundary を検証し、`planId`、コンパクトな `planSummary`、`auditSummary`、`recoverySummary`、`executionSummary` を返し、`auditSummary.state=skipped-dry-run` と `recoverySummary.action=submit-plan` を設定し、steps を実行せず audit record を書き込んではなりません。Summary evidence は現在の `planId`、`stepSummary.plannedTools`、`recoverySummary.nextInputValue` を保持し、呼び出し元が standard evidence を要求せずに accepted plan を submit できるようにしなければなりません。
- `workflow.run` allowlist と automation-profile preflight failures は、workflow step を実行する前にコンパクトな `planSummary`、`auditSummary`、`recoverySummary`、`executionSummary` を返さなければなりません。許可されない workflow tool は `blockedReason=workflowAllowlist` を設定し、`recoverySummary.nextInputPath=steps.<index>.tool` を公開しなければなりません。system-tool profile mismatch は `blockedReason=automationProfile` を設定し、`recoverySummary.nextInputPath=automationProfile` を公開し、`system-auto` または `dev-auto` を要求しなければなりません。physical-input profile mismatch は `blockedReason=automationProfile` を設定し、`recoverySummary.nextInputPath=automationProfile` を公開し、required profiles `input-auto` と `dev-auto` を公開し、`recoverySummary.nextInputValue=dev-auto` を返さなければなりません。
- Workflow plan-blocked summary evidence は、特定 step がブロック原因の場合、`failedStepIndex` と境界付き `stepTool` を公開しなければなりません。
- `workflow.run` の `expectedPlanId` が一致しない場合、steps 実行前に `validation_failed` を返し、`auditSummary.state=skipped-plan-blocked` と `recoverySummary.action=refresh-plan` を設定し、`recoverySummary.nextInputPath=expectedPlanId` で現在の `planId` を公開しなければなりません。Summary evidence は現在の `planId` と `recoverySummary.nextInputValue` を保持し、呼び出し元が standard evidence を要求せずに再送信できるようにしなければなりません。
- `workflow.run` dry-run、`expectedPlanId` mismatch、idempotency changed-plan conflict evidence は、`automation.step` と同じ response-control exclusion、plan refresh、idempotency impact、planned tool、plan input field semantics を持つコンパクトな `planDiff` を含めなければなりません。
- `workflow.run` は同じ `idempotencyKey` と現在の `planId` が再利用された場合、保存済みの完了結果を `replay=true` として返し、`auditSummary.state=replay-not-written` を設定し、steps を実行せず追加の audit record を書き込んではなりません。Replay responses の summary evidence は `sourceAuditId`、`auditSummary.state`、`recoverySummary.action=use-replay` を保持し、呼び出し元が standard evidence を要求せずに stored outcome を信頼できるようにしなければなりません。Completed recovery-patch runs の replay は、replay request が provenance を省略した場合でも、保存済み patch counts、`recoveryPatchState`、`recoveryPatchComplete`、境界付き patch paths、`recoveryPatchSourceAuditId` を保持しなければなりません。同じ `idempotencyKey` が異なる現在の `planId` と再利用された場合、steps 実行前に `validation_failed` を返し、`recoverySummary.action=change-idempotency-key` を設定しなければなりません。Summary evidence は `previousPlanId`、`sourceAuditId`、`auditSummary.state=skipped-plan-blocked`、`recoverySummary.nextInputPath=idempotencyKey` を保持しなければなりません。Stored record または current request が recovery patches を含む場合、conflict evidence は stored `recoveryPatch*` fields と current `currentRecoveryPatch*` fields を、`currentRecoveryPatchState`、`currentRecoveryPatchUnappliedCount`、`currentRecoveryPatchComplete`、境界付き path previews 付きで公開しなければなりません。
- `workflow.run` は serial execution 開始後、コンパクトな `planSummary`、`auditSummary`、`recoverySummary`、`executionSummary` evidence を返さなければなりません。開始済み workflow failures は failure audit record を書き込み、`recoverySummary.action=inspect-step-results`、`recoverySummary.nextTool=workflow.run`、`recoverySummary.nextEvidenceLevel=standard` を設定し、`summary` では境界付き `stepSummary` を公開し、完全な `stepResults` を返してはなりません。失敗した inner step が独自の `recoverySummary` を返す場合、workflow failure evidence は outer `recoverySummary` 内に境界付き `innerRecovery*` hints を公開し、`innerRecoveryState` を含めなければなりません。Inner tool argument input hints は `steps.<index>.arguments...` を使用する workflow-scoped patch paths も `innerRecoveryWorkflowInputPath` または境界付き `innerRecoveryWorkflowInputPathsPreview` として公開しなければなりません。Workflow-scoped patch path が存在する場合、`innerRecoveryWorkflowInputFeasible` は現在の result から値を自動入力できるかを反映しなければなりません。Scalar inner value は `innerRecoveryWorkflowInputValue` として公開しなければなりません。Mapped path と scalar value が auto-fillable の場合、standard/debug evidence は `innerRecoveryWorkflowInputPatchReady=true` と `innerRecoveryWorkflowInputPatches` を公開し、summary evidence は `innerRecoveryWorkflowInputPatchReady=true` と境界付き `innerRecoveryWorkflowInputPatchesPreview` を公開しなければなりません。Generated patch entries は bounded provenance fields `sourceStepIndex` と `sourceInputPath` を含めなければなりません。`workflow.run` recovery patch input validation は引き続き `path` と `value` のみを実行しなければなりません。`env.*`、`external.*`、`automationProfile`、provider filters などの external configuration inputs は workflow argument patch paths にマップしてはなりません。
- `automation.step` は click、scroll、setValue、select、expected verification、またはスクリーンショット検証を試行する場合、コンパクトな監査記録を書き込まなければなりません。preview-only 呼び出しは `auditRequired=false` を設定し、監査ファイルを書き込んではなりません。
- `automation.step` の監査記録は、呼び出し元へ返すものと同じ `planId`、`planAccepted`、`policyClassification`、`auditSummary`、`recoverySummary`、`executionSummary`、アクション preflight 状態、verification status、verification counts、失敗した verification check names を含めなければなりません。
- 管理者昇格は保留中の要求記録として表現しなければなりません。MCP サーバーは自分自身を昇格してはなりません。
- Maa pipeline 実行は、実行前に pipeline をスキャンし、高リスクまたは未対応の操作をブロックしなければなりません。
- 公開リポジトリの内容には、ローカル証跡、クライアント設定バックアップ、マシン固有パス、シークレット、project-agent 指示を含めてはなりません。

## 要件

- Windows 10 または Windows 11。
- Node.js `>=22 <25`。
- Corepack。
- Claude Desktop または他の stdio MCP クライアント。

## インストール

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

Go installer は現在のマシン用の JSON `mcpServers` クライアントエントリを書き込みます。対象マシンの Go executable を解決し、`native/go/cmd/windows-control-mcp-native/main.go` を native Go stdio entrypoint として検証し、解決済み executable を `command` に、`-C <nativeGoDir> run ./cmd/windows-control-mcp-native` を `args` に書き込み、dry-run と apply output に `serverEntry` と `nativeGoDir` evidence を返し、`mcpServers` JSON config path の `clientTarget` evidence を返し、既定では Claude Desktop config path を対象にし、custom `--config-path` targets を `custom-mcpServers-json` として記録し、既に実行中の AI/agent session は client configuration を reload するまで server を利用できないため `sessionReloadRequired=true` を設定します。ローカルクライアント向けに `desktop-auto` を有効化します。より広い自動化 profile をインストールする場合は `--profile input-auto`、`--profile system-auto`、`--profile dev-auto` を使用します。`windows-control-dev install-client` は Codex `config.toml` に書き込んではなりません。Codex は `[mcp_servers.windows-control-mcp]` TOML config を使用します。

`check-client-config` は Go `windows-control-dev client-config-check` CLI 経由で実行され、machine-readable な `configStatus`、`issues`、`nextActions`、`clientTarget`、`serverEntry`、`expectedEntry`、`observedEntry` fields を返します。`clientTarget` は `client`、`configFormat`、`serverName`、`defaultConfigPath`、`defaultConfigPathKind`、`configPath`、`sessionReloadRequired`、`currentSessionInspected=false` を返します。これは config file target を診断し、現在実行中の AI/agent session が既に server を読み込んだとは主張しません。既定の対象は Claude Desktop JSON です。`--client codex` は `$HOME\.codex\config.toml` を対象にし、`client=codex` と `configFormat=codex-toml` を返し、`[mcp_servers.windows-control-mcp]` とその `.env` table を読み取ります。`check:codex-config` は現在のマシンで Codex TOML diagnostic を実行します。Go command、native Go entrypoint shape、client config、command、Go module args、または automation profile が期待される local installation state と一致しない場合、`--strict`/`-Strict` は non-zero で終了しなければなりません。`WINDOWS_CONTROL_MCP_PROFILE=full-auto` または `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` を含む旧 client entry は、observed `automationProfile=dev-auto` と `trustedFullAuto=true` に正規化されます。`configStatus` values は `configured`、`go-command-unresolved`、`server-missing`、`server-entry-invalid`、`missing-config`、`parse-error`、`missing-entry`、`entry-invalid` です。`go-command-unresolved` は `go_command_unresolved` を記録し、`fix-go-path` を返します。`server-missing` は `server_missing` を記録し、`restore-go-entrypoint` を返します。`server-entry-invalid` は native Go `main.go` entrypoint に required stdio server markers がない場合に `server_entry_invalid` を記録し、`restore-go-entrypoint` を返します。`entry-invalid` は `old_client_source_path`、`command_mismatch`、`server_path_mismatch`、`profile_invalid`、`profile_mismatch` を対象にします。旧 path diagnostics は `clientConfigHasOldOpenClawPath`、`activeFileOldOpenClawPathCount`、`activeFileOldOpenClawPathLocations` を公開します。

`check:agent-session` は client config diagnostic と現在のマシンの runtime process evidence を返します。Client-surface evidence が渡されない場合、`currentSession.sessionReadinessStatus`、`sessionReadinessSummary`、`clientSurfaceVerificationRequired`、`runtimeProcessStatus`、`runtimeProcessCount`、bounded `runtimeProcesses`、`launcherProcessCount`、bounded `launcherProcesses`、`processPreviewLimit`、`runtimeProcessListTruncated`、`launcherProcessListTruncated`、`duplicateRuntimeProcessRisk`、`sessionReloadRequired`、`warningCount`、`warnings`、`currentSessionToolListInspected=false` を報告します。Duplicate runtime process evidence と missing runtime evidence は既定では success blocker ではなく warnings として報告されます。この script は config files と OS processes を検査できますが、現在実行中の AI/agent conversation の tool list が MCP server を既に含むとは主張してはなりません。Client restart 後、active tool namespace は client surface で検証しなければなりません。Caller が `--client-tool-list-json <path>` を指定すると、script は caller-supplied tool-list evidence を検査し、`client-surface-required-tools-observed`、`currentSessionToolListRequiredTools`、`currentSessionToolListMissingTools`、`currentSessionToolListNamespaceObserved`、`client_surface_required_tools_missing` で必須 entry tool の有無を報告します。

Windows live process evidence は Go/Win32 `win32-native-process-snapshot` backend を使用しなければなりません。PowerShell を呼び出してはならず、access できない process も bounded PID、parent PID、executable-name evidence を保持しなければなりません。

別マシンの `claude_desktop_config.json` をコピーすることはサポートされません。各対象マシンでローカルインストールを実行しなければなりません。

## クライアント設定

```json
{
  "command": "C:\\Path\\To\\Go\\bin\\go.exe",
  "args": ["-C", "C:\\Path\\To\\windows-control-mcp\\native\\go", "run", "./cmd/windows-control-mcp-native"],
  "env": {
    "WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"
  }
}
```

Codex クライアントは TOML を使用します。

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "C:\\Path\\To\\Go\\bin\\go.exe"
args = ["-C", "C:\\Path\\To\\windows-control-mcp\\native\\go", "run", "./cmd/windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "dev-auto"
```

## 設定項目

- `WINDOWS_CONTROL_MCP_PROFILE=desktop-auto` はデスクトップのセマンティック自動化とウィンドウフォールバックツールを有効化します。
- `WINDOWS_CONTROL_MCP_PROFILE=input-auto` はポインターとキーボードフォールバックツールも有効化します。
- `WINDOWS_CONTROL_MCP_PROFILE=system-auto` は exec、管理者要求、workflow、Maa pipeline ツールを有効化します。
- `WINDOWS_CONTROL_MCP_PROFILE=dev-auto` はローカル開発向けにすべての隠しツールを有効化します。
- `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` と `WINDOWS_CONTROL_MCP_PROFILE=full-auto` は、`dev-auto` の旧式 alias として残ります。
- 標準 Go stdio client entry は host transport override を設定してはなりません。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR` は実行時成果物ディレクトリを上書きします。
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` は、`WINDOWS_CONTROL_MCP_CDP_ENDPOINT` が到達可能な場合に任意 DOM/CDP Provider を有効化します。
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1` はコンパクトな local audit query を明示的な env-gated capability として有効化します。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1` は、live Maa controller profile がない状態で mock Maa 検証を有効化します。
- `evidenceLevel=summary` はデフォルトの呼び出しごとの MCP 出力詳細です。完全なトラブルシューティング出力には `evidenceLevel=debug` を使用します。

## 受け入れ基準

基線検証：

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

`check:validation-matrix` は long-term execution tracks、summary counts、validation phases、aggregate validation entrypoints、phase-reachable commands、package script coverage、phase script mapping、schema uniqueness diagnostics、resource-state read attempts、matrix issues を返します。存在する package scripts のみを参照し、track ids、phase ids、phase scripts が unique であり、各 phase 内の commands も unique であることを検証し、すべての track acceptance command が validation phase から到達可能であることを検証し、resource self-state JSON の一時的な parse failure は `readError` を返す前に retry し、medium/high `resource_state_missing` issues に `readAttempts`/`readError` を含め、phase entrypoint package scripts が宣言された matrix phase と resource allowance を実行すること、aggregate entrypoint package scripts が宣言された matrix mode と resource allowance を実行することを検証し、workspace filter が project に一致しない commands を phase failure として扱い、lightweight checks と Provider release validation を分離しなければなりません。`check:validation-self-test` は matrix describe and summary contract、schema duplicate detection、resource gates、run-all resource gates、run-all phase/run mode conflict detection、BOM-tolerant self-state parsing、invalid self-state retry evidence、invalid medium self-state issue evidence、missing package-script detection、unreachable acceptance-command detection、phase-script mismatch detection、aggregate-script mismatch detection、expected validation script-file detection、no-projects failure normalization を検証しなければなりません。`check:diff-whitespace` は `git diff --check` を実行し、whitespace errors と conflict markers を lightweight phase failure にしなければなりません。`check:workspace` は pinned pnpm package manager、root type=module、root Node engine、root lockfile boundary、workspace selector、root external Node dependencies の不在、Go-native root build/test aliases、`build:ts` の不在、TypeScript toolchain dependencies の不在、root TypeScript config files の不在、workspace package version consistency、archived metadata-only workspace package manifests、package scripts、dependencies、source directory、test directory、dist output、package tsconfig contracts の不在を検証しなければなりません。`check:workspace-self-test` は package-manager、root type=module、Node engine、root external dependency、lockfile、selector、Go-native build command、archived package metadata、forbidden TypeScript toolchain/build/config/source surfaces、package-version、package boundary failure paths を検証しなければなりません。`check:script-references` は package scripts が参照する local `scripts/*.mjs`、PowerShell script files、PowerShell-command local script files、filtered pnpm-exec local script files、pnpm -C/--dir cwd-selected local script files と、各 `pnpm` command が選択した root、workspace、package scope で呼び出された package scripts の存在を検証し、generated dist outputs と test globs は無視しなければなりません。`check:script-references-self-test` は missing Node、filtered pnpm-exec Node、pnpm -C/--dir exec Node、PowerShell-command Node、chained Node、chained PowerShell、workspace package Node、PowerShell、package-script、root-scope package-script、pnpm -C package-script、outside-root、outside-pnpm-dir failure paths を検証しなければなりません。`check:smoke-contract` は `native/go/internal/smoke/core.go` が default と dev/full-auto MCP stdio client coverage、ToolResult output schema checks、metadata checks、structuredContent parity、unknown-tool validation、argument validation、hidden-tool gating、full-auto exec coverage、agent lifecycle coverage を保持することを検証しなければなりません。`check:smoke-contract-self-test` は complete-contract、missing-source、missing-stdio-marker、missing-structuredContent-marker failure paths を検証しなければなりません。`check:workflow-recovery-contract` は `workflow.run` の `expectedPlanId`、`idempotencyKey`、`recoveryPatches`、`innerRecoveryWorkflowInputPatches` contract markers を保持し、plan identity、replay、audit provenance、recovery-patch handoff を検証しなければなりません。`check:provider-host-contract` は `provider.health`、`windows-host`、DOM、Maa、`captureReliable`、`fallbackRequired` contract markers が runtime、unit coverage、MCP summary coverage、provider smoke entrypoints に残っていることを検証しなければなりません。`check:readme-commands` は localized README の `corepack pnpm` command sets が同期され、validation-matrix aggregate entrypoints、phase entrypoints、track acceptance commands、matrix summary contract、matrix resource policy、Go-native workspace boundary、workflow recovery coverage、provider coverage、publication metadata contracts の required prose markers を含み、package scripts または許可済み pnpm builtins のみを参照することを検証しなければなりません。`check:readme-commands-self-test` は unknown-command、localized-mismatch、missing-required-command、missing required prose marker、missing matrix aggregate-entrypoint、missing matrix phase-entrypoint、missing matrix acceptance-command、missing matrix describe tracks、missing matrix describe summary、matrix describe summary mismatch、missing/mismatched matrix resource policy failure paths を検証しなければなりません。`check:client-config-self-test` は Go client-config checker の configured、legacy full-auto、invalid-entry、invalid-server-entry、Codex TOML、missing-config fixtures における status と evidence shape を検証しなければなりません。`check:lightweight` は lightweight phase を serial に実行し、より重い gates を開始する前に `check:validation-matrix`、`check:validation-self-test`、`check:diff-whitespace`、`check:workspace-self-test`、`check:workspace`、`check:script-references-self-test`、`check:script-references`、`check:smoke-contract-self-test`、`check:smoke-contract`、`check:workflow-recovery-contract-self-test`、`check:workflow-recovery-contract`、`check:provider-host-contract-self-test`、`check:provider-host-contract`、`check:readme-commands-self-test`、`check:readme-commands`、`check:client-config-self-test`、`check:publication-self-test`、`check:publication`、`check:client-config` を完了しなければなりません。`check:all` は `validation-matrix --run-all --allow-resource high` によりすべての validation phase を serial に実行し、high host/provider phase の前に `risk=ok` の resource preflight evidence を必要とします。

Validation phase commands は `executionMode=direct-process` で実行しなければなりません。空 command は失敗し、shell operators は `shell_operator_not_supported` を返し、runner は `cmd.exe` または `sh -c` を呼び出してはなりません。

`check:smoke-contract` は MCP catalog unit coverage により `internal_error` adapter failure coverage と `server.onerror` reporting も検証しなければなりません。Go `windows-control-dev smoke-contract-check` CLI 経由で実行し、削除済みの Node smoke-contract check scripts を復元してはなりません。

`check:workflow-recovery-contract` は `workflow.run` の `expectedPlanId`、`idempotencyKey`、`recoveryPatches`、`innerRecoveryWorkflowInputPatches` contract markers を保持し、plan identity、replay、audit provenance、recovery-patch handoff を検証しなければなりません。Go `windows-control-dev workflow-recovery-contract-check` CLI 経由で実行し、削除済みの Node workflow-recovery check scripts を復元してはなりません。

`check:provider-host-contract` は `provider.health`、`windows-host`、DOM、Maa、`captureReliable`、`fallbackRequired` contract markers が runtime、unit coverage、MCP summary coverage、provider smoke entrypoints に残っていることを検証しなければなりません。Go `windows-control-dev provider-host-contract-check` CLI 経由で実行し、削除済みの Node provider-host check scripts を復元してはなりません。

`check:agent-readiness` は agent integration readiness markers を検証し、agent decision stdio simulation、`capabilities.list`、`provider.health`、`evidenceLevel`、`maxOutputTokens`、`recoverySummary`、dry-run plan gates、`expectedPlanId`、`idempotencyKey`、dangerous tools hidden by default、risk annotations、summary evidence、real stdio-client smoke coverage、discovery recovery、provider diagnostics、accepted plan retries、`idempotencyKey` evidence を保持しなければなりません。`check:agent-readiness-self-test` は complete-contract、missing-file、missing response-control、missing discovery-hint、missing MCP output-budget、missing unit-recovery、missing smoke plan-marker、missing agent-decision smoke-marker failure paths を検証しなければなりません。Go `windows-control-dev agent-readiness-check` CLI 経由で実行し、削除済みの Node agent-readiness check scripts を復元してはなりません。

`check:script-references` は root、workspace、package、chained、PowerShell-command、filtered `pnpm exec`、`pnpm -C/--dir/--dir=` command surfaces からの local script-file references と package-script invocations を検証しなければなりません。Go `windows-control-dev script-reference-check` CLI 経由で実行し、削除済みの Node script-reference check scripts を復元してはなりません。

`check:validation-matrix --describe` は package script classification、unclassified package scripts、reachable validation coverage、sufficient resource coverage を返し、supporting/manual package scripts が matrix validation surface から外れないことを検証しなければなりません。さらに `expectedScriptFiles`、`packageCheckScriptFileReferences`、空の `untrackedCheckScriptFileReferences` を公開し、追跡されていない check-script file references は `untracked_check_script_file` として失敗しなければなりません。

`check:script-references` は cwd-selected pnpm syntax として `pnpm -C/--dir/--dir=` をすべて扱い、local file references と package scope invocations を選択された directory から解決しなければなりません。

`check:workspace` は Go-native workspace boundary も検証し、`build:ts` aliases、TypeScript toolchain dependencies、root TypeScript config files を拒否し、archived metadata-only package manifests に package scripts、dependencies、source directory content がないことを要求し、root external Node dependencies を拒否しなければなりません。Go `windows-control-dev workspace-check` CLI 経由で実行し、削除済みの Node workspace-check scripts を復元してはなりません。

`check:validation-matrix --describe` は runnable resource policy を公開しなければなりません。これには default low-resource allowance、serial execution、medium self-state requirement、600-second self-state max age、high `risk=ok` requirement、danger-risk による non-low phases の blocking を含めます。Self-state evidence が policy limit より古い場合、medium と high phases は commands を実行する前に `resource_state_stale` を返さなければなりません。`check:readme-commands` は、その describe resource policy が missing または mismatched の場合に失敗しなければなりません。

Phase entrypoints は `check:lightweight`、`check:go-unit`、`check:core-smoke`、`check:host-provider` です。Aggregate entrypoint は `check:all` です。Medium と high resource phases は、resource preflight が許可した後でのみ実行しなければなりません。

`smoke:install-rollback` は Go installer、rollback、Go client-config checker、configured-state diagnostics、`clientTarget` metadata、`sessionReloadRequired` diagnostics、`codex-toml` target diagnostics、runtime process diagnostics、`sessionReadinessStatus` diagnostics、`processPreviewLimit` diagnostics、`runtimeProcessListTruncated` diagnostics、`launcherProcessListTruncated` diagnostics、`warningCount` diagnostics、duplicate runtime process diagnostics、`currentSessionToolListInspected=false` boundary evidence、`--client-tool-list-json` client-surface diagnostics、`client-surface-required-tools-observed`、`currentSessionToolListRequiredTools`、`currentSessionToolListMissingTools`、`currentSessionToolListNamespaceObserved`、go-command-unresolved diagnostics、restore-go-entrypoint diagnostics、missing-config diagnostics、missing-entry diagnostics、parse-error diagnostics、stale path diagnostics、invalid profile diagnostics、expected profile mismatch diagnostics、server-missing diagnostics、server-entry-invalid diagnostics、strict-mode non-zero failure behavior を検証しなければなりません。`check:install-diagnostics-contract` は lightweight validation でこれらの diagnostics markers を保持しなければなりません。Go `windows-control-dev install-diagnostics-contract-check` CLI 経由で実行し、削除済みの Node install-diagnostics check scripts を復元してはなりません。

`check:lightweight` は README command guard の前に `check:workflow-recovery-contract-self-test` と `check:workflow-recovery-contract` を実行し、publication boundary checks の前に `check:install-diagnostics-contract-self-test` と `check:install-diagnostics-contract` を実行しなければなりません。

`check:provider-host-contract` は high-resource Provider smoke の前に、provider.health、windows-host status evidence、DOM/CDP Provider coverage、Maa Provider coverage、captureReliable/fallbackRequired reliability fields、minimized-window policy、provider smoke entrypoints の low-resource static coverage を保持しなければなりません。

Provider 別検証：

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

公開検証：

```powershell
go -C native\go run ./cmd/windows-control-dev task check:publication
go -C native\go run ./cmd/windows-control-dev task check:publication-self-test
```

`check:publication` は machine-readable な `trackedDocs`、`trackedInternalPaths`、`ignoredPaths`、`packageManifestBoundary`、`issues` を返します。追跡中の Markdown 文書として localized README ファイルのみを返し、`.env`、`.env.local`、`.codex/config.toml`、`.codex/agents/project-architect.toml`、`AGENTS.md`、`WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md`、`docs/evidence/client-config-backups/claude_desktop_config.example.json`、`docs/evidence/RECOVERY_EVIDENCE.md` を ignore 対象かつ untracked として示さなければなりません。Workspace root package は `private=true` を維持し、検証済み Node engine range と git repository metadata source を宣言しなければなりません。検出されたすべての `packages/*` archived private package manifest は `private=true` を明示し、package `scripts`、`dependencies`、`devDependencies`、`optionalDependencies`、`peerDependencies`、`files`、public entrypoints、publish metadata を宣言してはなりません。これには `main`、`types`、`exports`、`bin`、`publishConfig` が含まれます。`check:publication` は Go `windows-control-dev publication-check` CLI 経由で実行し、削除済みの Node publication-check scripts を復元してはなりません。`check:publication-self-test` は temporary git repositories で README-only allowlist success、unexpected tracked docs failure、unignored internal-path failure、unignored Codex context failure、tracked internal-path failure、root package privacy and metadata failures、package private flag failure、archived package forbidden metadata failure、archived private package manifests public-entrypoint failure、archived private package manifests privacy failure、dynamically discovered package failure を検証しなければなりません。

## コントリビューション境界

- コントリビューションは、隠しツールと侵入的ツールの能力ゲートを保持しなければなりません。
- runtime、host、Provider、installer の動作変更には、対象を絞った検証コマンドを含めなければなりません。
- ローカルクライアント設定バックアップ、受け入れ証跡ダンプ、マシン固有パス、シークレット、生成された実行時成果物をコミットしてはなりません。
- ユーザーに見える動作変更では、すべての本地化 README を更新しなければなりません。
