# Windows Control MCP

言語: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP は、Windows 11 優先のローカル stdio MCP サーバーで、ネイティブ Rust による Windows デスクトップ自動化を提供します。MCP クライアントと同一の Windows ユーザーアカウント上で動作し、35 個の制約付きツール（既定公開 19、Profile ゲート対象の非公開 14、環境変数明示有効化 2 の `audit.query` と `isolation.session`）により、対象ウィンドウのキャプチャ、アプリ互換性に依存するバックグラウンド入力/セマンティック制御、WinRT OCR・画像照合、増分観測・条件待機、仮想デスクトップ所属管理、専用デスクトップのプロセス管理と有界の原生キャプチャ/セマンティック操作、ループバック DOM/CDP、Maa 連携、制御されたローカル実行、直列ワークフローを扱います。

Cargo ワークスペースのバージョン: `0.10.41`。

本プロジェクトは信頼されたローカル Windows デスクトップ上の自動化のみを対象としており、リモート管理サービスとしての利用や Windows 権限境界のバイパスは許可されません。

## アーキテクチャ

- `native/rust/Cargo.toml` を唯一の Cargo Workspace 境界（Rust Edition 2024）とします。
- `crates/wcm-core`: 35 ツールカタログ、Profile ゲート、`evidenceLevel`（`summary` / `standard` / `debug`）および `outputBudget` 制御、`RwLock` 同期の `Runtime`、決定的な `planId` / `planDiff` / `idempotencyKey` / `recoveryPatches`、監査ログに加え、Windows 11 バックグラウンド優先のネイティブプロバイダーを実装します:
  - **キャプチャ & DPI**: `Windows.Graphics.Capture`（WGC）+ D3D11 を主経路、明示的に記録する `PrintWindow(PW_RENDERFULLCONTENT)` をフォールバックとし、画面コピー `BitBlt` は使用しません。呼び出し単位の Per-Monitor V2 物理ジオメトリ、DWM 拡張境界、明示指定の最小化復帰（`SW_SHOWNOACTIVATE` + `HWND_BOTTOM`）と状態/セッション観測を扱います。
  - **バックグラウンド入力 & セマンティック制御**: `action.interact`（`executionMode`: `auto` / `background` / `semantic` / `intrusive`）、アプリ依存のメッセージ入力プリミティブ（`bg_input`）、COM `IUIAutomation` パターン、ループバック CDP `Input.*`・DOM セレクター。Provider の応答は意図した結果の検証ではありません。
  - **視覚認識 & 増分観測**: WinRT OCR（`target.resolve(kind="text"|"ocr")`）、PNG 照合（`target.resolve(kind="image")`）、フレーム差分・条件待機（`observe.waitFor`、明示的な session ベースの UIA 信号起床）、有界のウィンドウ/フレーム比較と明示選択のネイティブ UIA 構造/プロパティ信号（`observe.start` / `observe.snapshot` / `observe.events`）。
  - **デスクトップ隔離 & 経路候補**: `window.isolation` は `IVirtualDesktopManager` 照会/移動と未検証のフレームワーク経路候補を返します。独立ゲートの `isolation.session` は非入力 Win32 デスクトップ、Job Object とプロセスの寿命を管理します。明示的に起動した原生 Worker は有界の対象キャプチャと UIA セマンティック操作を提供し、隔離システム入力やメッセージ fallback は提供しません。明示有効化した CDP 検出は設定/既定のループバックポートのみを調べ、プロセス単位の自動接続ではありません。
- `crates/wcm-mcp`（`windows-control-mcp-native`）: JSON-RPC 2.0 stdio MCP サーバー（`initialize`、`ping`、`tools/list`、`tools/call`、`inputSchema` 検証、`outputSchema`、`structuredContent`、`annotations`）を実装します。
- `crates/wcm-agent`（`windows-control-agent`）: `127.0.0.1:43127` のローカル HTTP Agent（`/health`、`/tools`、`/call` + Bearer 認証）および Win32 `OpenProcess` + `GetExitCodeProcess` による生存確認付きの `start` / `status` / `stop` / `serve` ライフサイクル管理を実装します。
- `crates/wcm-dev`（`windows-control-dev`）: JSON `mcpServers` クライアント設定のインストール、アンインストール、ロールバック、Codex TOML 読み取り専用検査、`workspace-check`、`publication-check`、`client-config-check`、`smoke-run` を実装します。
- `crates/wcm-smoke`（`windows-control-smoke`）: エンドツーエンドの stdio MCP スモーク検証（`core`、`install-rollback`）を実装します。

## 能力境界

- 既定の `tools/list` は 19 個のツール（ヘルス/能力/プロバイダー照会、増分観測と `observe.waitFor`、`automation.step`、`target.resolve` / `target.preview`、`action.click` / `action.scroll` / `action.interact`、`screenshot.capture`、`window.list` / `window.active` / `window.isolation`、`clipboard.get`）を公開します。
- `window.isolation` はツール数を維持し、能力識別子 `window.isolation` とリスク `low-impact` を使用します。明示的な `move_to_desktop` は配置を変更するため、照会/移動混合ツールの MCP `readOnlyHint` と `idempotentHint` はともに `false` です。
- `target.resolve`、`observe.waitFor`、`screenshot.capture` は任意の復帰処理でウィンドウ状態を変更できるため、MCP `readOnlyHint` と `idempotentHint` はともに `false` です。`ToolRisk` と `_meta` は変更せず、`destructiveHint` は既存のリスクマッピングを維持します。
- 侵入的操作（`executionMode="intrusive"`、`window.focus`、生 `SendInput`）は独立したゲート付き経路です。バックグラウンド経路は対象の自動アクティブ化やシステム入力注入を行ってはなりません。
- 遮蔽された対象は WGC または明示した互換フォールバックで対象ウィンドウ自体を取得します。画面領域のピクセルを遮蔽対象の証拠として扱ってはなりません。
- 最小化対象の既定は `report_only` で、新しいフレームを保証せず、暗黙に復帰しません。`background_wake` は非アクティブ復帰と安全な下位配置を明示的に試み、最小化状態を維持しません。復帰後の取得には、復元済みの観測、`wakeForegroundPreserved=true`、降順 API の成功応答、および `wakeZOrderAtBottom=true` または既知の `false` と `wakeZOrderAboveShell=true` を必要とします。ゲート失敗／不明時は取得／メッセージ送信を阻止し、取得試行数をゼロとし、`PrintWindow` フォールバックを禁止します。画面合成の安定待機は最大 50 ms とし、フレームの新鮮度を証明してはなりません。
- `action.interact` の `auto` / `semantic` は対応 UIA/DOM 対象を必要とします。セマンティック処理の失敗は Provider エラーを保持し、ウィンドウメッセージやシステム入力へ移行してはなりません。互換メッセージ処理は明示的な `executionMode="background"` を必要とし、独立確認前にアプリの受理を保証しません。
- フレームワーク分類はヒューリスティックです。`frameworkCapabilities.validationStatus="unvalidated"` と `bgMessageInputReliability="unvalidated"` は経路候補であり、実測互換性ではありません。`cdpAttachCandidate` は候補を表し、`cdpAttachSupported=null` はエンドポイントの存在を保証しません。
- 自動化プロファイルは `manual`、`desktop-auto`、`input-auto`、`system-auto`、`dev-auto` の 5 段階です。レガシー設定 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` および `WINDOWS_CONTROL_MCP_PROFILE=full-auto` は `dev-auto` にマッピングされます。
- `audit.query` は明示的な環境変数 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`（または `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`）が必要であり、自動化プロファイルのみでは有効化されません。
- `tools/list` はグローバル環境変数ではなく `Runtime` に注入された `RuntimeEnv` を常に参照します。
- MCP サーバーは `windows-control-agent` を自動起動しません。明示的な `start` / `status` / `stop` / `serve` コマンドで管理します。

## デフォルト動作

- 原生スクリーンショット／audit の生成物は既定で `std::env::temp_dir().join("windows-control-mcp")` を使用し、`WINDOWS_CONTROL_MCP_RUNTIME_DIR` がこのパスを上書きします。`audit.query` の可視性 gate は audit 書き込み試行を無効にしません。
- カーソル端点は呼び出し単位の PMv2 スレッドコンテキストで `GetPhysicalCursorPos` を読み、元のホストコンテキストを復元します。セッション採取はホストプロセスの既定 DPI awareness を設定してはなりません。開始、読み取り、明示的な復元の失敗は欠落サンプルを返し、未宣言の座標系へ切り替えません。unwind 時も復元を試みます。欠落サンプルはカーソル保持やバックグラウンド安全性を証明しません。
- ウィンドウ外枠/クライアント領域と物理スクリーン/クライアント座標の変換は、継承したホストスレッドではなく呼び出し単位の PMv2 で照会します。`geometryCoordinateSpace="physical_screen"` と `dpiAwareness="per_monitor_v2_scoped"` は照会経路を示し、対象アプリの DPI awareness を保証しません。欠落した矩形は省略し、`geometryComplete=false` / `geometryErrors` を返します。ゼロ境界を捏造してはなりません。`window.restore` は前後いずれかの境界を取得できない場合 `boundsChanged=null` を返します。ネイティブ実行ファイルは起動時にプロセス既定値を宣言し、埋め込み Provider はホストのプロセス既定値を変更してはなりません。
- 物理クライアント境界はスコープ付き `GetWindowInfo.rcClient` を使用し、ウィンドウ情報と Maa クリック境界検証で共有します。仮想化された `GetClientRect` の往復変換で最終行/列の物理ピクセルを切り捨ててはなりません。クライアントは物理入力座標に `dpiScale` を再適用してはなりません。
- `PrintWindow` フォールバックの PNG/メモリフレームの寸法と原点は、物理 `GetWindowRect` の完全な外枠を使用します。DWM 可視境界でウィンドウ全体の印刷を割り当てたり位置付けたりしてはなりません。ジオメトリ照会、ビットマップ選択、印刷、フラッシュ、クリーンアップは同じ呼び出し単位 PMv2 コンテキストで実行します。空/上限超過の外枠は割り当て前に `provider_unavailable`、`captureStage="geometry_validation"`、`captureBounds`、`captureDimensionLimit=16384` を返し、暗黙の縮小や切り取りを行いません。
- 対象のネイティブ外枠寸法は `PhysicalToLogicalPointForPerMonitorDPI` で求めます。Provider は完全なネイティブ寸法の DIB に印刷し、寸法が異なる場合は最近傍サンプリングで物理出力画素に明示的に正規化します。DC のマッピング設定のみを正規化の証明としてはなりません。生成したフレームは `printWindowSourceDimensions` と `printWindowResampled` を返し、クライアントは `dpiScale` を再適用してはなりません。ネイティブジオメトリの照会/検証失敗は `captureStage="native_geometry_query"` / `"native_geometry_validation"` を返します。無効なネイティブ寸法は物理 `captureBounds` と別の `printWindowNativeBounds` に保持し、同じ 16384 画素の上限を使用します。
- `PrintWindow` Provider エラーは実際の `print-window` 経路、`captureStage`、`dpiContextRestored`、元の WGC/Provider エラーを保持します。フレーム生成後の復元失敗もエラーであり、`printWindowFrameProduced=true`、`captureReliable=false`、`backgroundSafe=false` を返します。元の取得エラーは段階を保持し、追加の復元失敗は `dpiContextError` に残ります。外側のセッション端点保持で Provider の安全でない状態を上書きしてはなりません。視覚消費側もこれらのフィールドを保持し、画素生成はアプリ処理や期待操作を検証しません。
- `virtualDesktop.onCurrentDesktop` は `true`、`false`、不明時の `null` です。`queryErrors` は失敗操作と HRESULT を保持し、独立して成功したメタデータを残します。索引付き `queryErrorDetails` は要約証拠にも診断を保持します。COM manager 作成失敗は不明メタデータ、元の操作、HRESULT を返します。`queryComplete=true` は問い合わせがエラーを返さなかったことだけを表し、移動や分離実行を検証しません。メタデータの `verified=false` を維持します。
- `window.isolation(action="move_to_desktop")` は `route="windows-virtual-desktop"` と同じ COM manager で移動前後を照会します。`desktopId` は正規化した要求 ID、`virtualDesktopBefore` と `virtualDesktop` は実際のメタデータです。`desktopChanged` と互換フィールド `moved` は既知の二つの ID を比較し（`true` / `false` / `null`）、API が変化を起こしたとは断定しません。`expectedDesktopObserved` は最終 ID と要求 ID を比較し、この独立確認のみがトップレベル `verified=true` を設定できます。分離実行やアプリ操作を検証しません。
- API 応答とデスクトップ検証は別です。移動が確認されても読み出し不能/不一致なら失敗を返し、`dispatched=true` を保持します。API 失敗は元のエラー/HRESULT と `dispatched=null` を保持し、最終 ID が一致して `verified=true` になっても失敗を消しません。初期配置が一致する場合は移動を省略（`noOp=true`、`dispatched=false`、原語呼び出し数 0）し、最終読み出しは実施します。この経路は移動の再試行、対象のアクティブ化、デスクトップ切替、システム入力を行いません。照会/移動は実際のフォアグラウンド/カーソル端点比較から `backgroundSafe` を算出し、失敗時も最小化状態観測を保持します。
- WGC と OCR は呼び出し単位・スレッド固定の WinRT 初期化を使用し、非互換 apartment は Provider エラーを返します。取得済みフレームプール、セッション、フレーム、OCR ビットマップとライターは、後続の失敗時も apartment 解放前に `Close` を試行します。キャッシュはネイティブ D3D11 デバイス/コンテキストのみで、WinRT デバイスラッパーは呼び出し内に限定し、即時コンテキストには直列化とマルチスレッド保護を適用します。
- `wgcCleanup` と `ocrCleanup` は局所リソース guard の終了後に読み取り、close/イベント解除の試行数、API 応答、観測完全性とリソース名付き HRESULT エラーを保持します。`apiAcknowledged=null` は未試行または確認不能を示し、`resourceReleaseVerified=false` は固定です。成功応答は、原生コールバックの完全排出や独立した解放検証を証明してはなりません。
- WGC のクリーンアップ失敗または観測不能は、メモリフレーム/PNG の受渡しを禁止し、`PrintWindow` を試行しません。回読完了時は `captureFrameReadbackCompleted=true`、`captureProduced=true`、`captureOutputDelivered=false` を返し、元の取得/予算エラーと独立したクリーンアップ診断を保持します。通常の WGC 不可用/黒フレームは、クリーンアップ失敗がなければ明示的な互換 fallback を使用できます。OCR 認識後のクリーンアップ失敗は `ocrRecognitionCompleted=true`、`ocrResultDelivered=false` と未完了の対象観測を返し、成功 target やテキスト不在を確定してはなりません。視覚解決と待機は両クリーンアップ領域および元のウィンドウ/セッション証拠を保持します。
- WGC は System32 からのみ `GraphicsCapture.dll` を読み込み、そのモジュールを Server プロセスの寿命に一度だけ固定します。COM 解放後の遅延コールバックがアンロード済みコードを実行する、観測済みの競合を防ぎます。`wgcRuntimeLifetime="process_pinned_system_module"` で方針を記録します。フレーム、プール、セッション、ビットマップ、イベント購読は引き続き呼び出し単位で解放し、固定待機や追加の常駐プロセスは使用しません。このシステムモジュールはプロセス終了まで読み込まれます。
- WGC はシステムモジュールの絶対パスを取得し、PIN 前に読み込まれたモジュールのパスを検証します。`GetDeviceRemovedReason` の失敗はすべて D3D11 デバイスキャッシュを無効化します。フレーム読み出しは `ContentSize` のみをコピーし、内容がサーフェスを超える場合は切り取った画素や未定義画素ではなく `frame_content_size_exceeds_surface` を返します。既存の取得ルーターは互換フォールバックを記録します。
- スクリーンショット取得は最小 1000 ms 間隔で制限し、`targetId` または `windowHandleHash` が必須です。`minimizedStrategy` の既定は `report_only`（オプションで `background_wake`）です。`route`、`captureReliable`、`backgroundSafe`、`degradedReason`、`intrusiveFallbackRequired`、`foregroundPreserved`、`cursorPreserved`、`windowMinimizedBefore/After`、`windowStateChanged`、`wokeFromMinimized` を返します。メモリフレームとファイル取得は成功／失敗ともに、記録済みの復帰、ウィンドウ状態、クリーンアップ診断をすべて保持しなければなりません。操作全体の開始／最終の最小化端点で `windowStateChanged` を決定し、欠けたサンプルは `null` を返します。再最小化や最終サンプル取得不能で、履歴の `minimizedWakeApplied` と `wokeFromMinimized` を上書きしてはなりません。`windowState` は取得経路の状態であり、最終端点ではありません。ホスト端点保持で復帰/Provider の安全でない状態を上書きしてはなりません。
- `screenshot.capture(includePixels=false)` はインライン出力のために PNG を開きません。`includePixels=true` の DOM/Win32 経路は Base64 準備前に最大 16 MiB と一つの超過検出バイトを読みます。open/read 失敗は `provider_unavailable`、超過した前置部分は `budget_exceeded` を返し、取得を再実行しません。完了した出力の経路、信頼性、fallback、復帰、セッション証拠を保持します。`pngReadFailureReason` と `pngReadError` は元の `degradedReason` および WGC エラーと分離します。
- `captureOutputCompleted=true` はメタデータのみの代替画像を含む Provider の PNG ファイル出力完了を記録し、対象フレームの信頼性を証明しません。`pngReadAttempted`、`pngReadCompleted`、`pngBytesRead`、`pngByteBudget`、`pngInlinePrepared` はローカル準備を表します。完了には予算内の全体読取りを必要とし、超過時の `pngBytesRead` は読取り済みの前置部分で、ファイル全体のサイズではありません。`pngInlinePrepared=true` はクライアントへの配信やアプリの期待結果を検証しません。
- 原生 WGC/PrintWindow 取得は `captureAttempted`、`captureProduced`、`captureFrameReadbackCompleted`、`captureOutputDelivered`、`printWindowFallbackAttempted` を独立して保持します。生成/読み戻し済み RGBA フレームは完全な `captureFrameDimensions` と実際の `captureFrameByteCount` を返し、一致テンプレートの寸法や圧縮 PNG bytes に置き換えてはなりません。`captureOutputDelivered` はローカルなフレーム受渡しまたは実フレームの PNG 出力のみを表し、MCP クライアント配信、OCR/照合成功、新鮮度、資源解放、アプリの期待結果を証明しません。
- 既定の原生メモリフレームと PNG 取得は、OCR、画像解決、フレーム観測/待機の取得経路を含め、64 MiB の四バイト密詰め画素面予算を使用します。WGC はフレームプール作成前に item 寸法を、staging texture/RGBA 分配前に実際の `ContentSize` を検査し、`PrintWindow` は DIB/再サンプリング分配前に物理出力面と対象ネイティブ面を検査します。超過は `budget_exceeded` と `captureFrameByteBudget`、要求寸法/bytes、`overBudgetFrameAllocationAttempted=false` を返し、予算に合わせた切取り/縮小や PNG 出力を禁止します。型付き WGC 予算拒否は `PrintWindow` を試行してはなりません。原生成功/失敗は選択済み予算を保持し、このフィールドで分配、新鮮度、期待結果の検証を確定してはなりません。予算不明の合成フレームは `null` を返し、取得を省略した metadata-only 経路は検査済みフレーム寸法や予算を作ってはなりません。既定は 3840×2160 と正確な 4096×4096 RGBA 面を許可し、4096×4097 および 8K 面を拒否します。この上限は総プロセスメモリ、ドライバの行パディング、全 GPU 分配を制限せず、意味的/アプリ専用経路は独立です。
- 取得前の入力、対象、ジオメトリ、復帰の失敗とメタデータのみの経路は、上記五つの原生段階を `false` にします。代替 PNG の書込み成功は `captureOutputCompleted=true` を返しますが、対象フレームの生成や受渡しを表しません。取得後の書込み失敗は生成/読み戻し済みフレーム証拠と受渡し `false` を保持し、不明な生成/読み戻しは `null` のままです。元の失敗段階、予算、清理、復帰、false/不明なセッションサンプルを変更してはなりません。fallback 段階は以前に破棄した WGC フレームと後続の保持された互換結果を混在させてはなりません。
- 完全な `data.pngBase64` を保持するには `evidenceLevel=standard` または `debug` を使用します。要約形式は画素を省略またはプレビューにします。`maxOutputTokens` は出力推定のままで、standard データを切り詰めません。証拠は画素を重複せずインライン診断を保持します。共有の 16 MiB PNG 上限は自有 Worker の符号化にも適用し、Provider 取得/CDP 復号、プロセス総メモリ、シリアライズした MCP 応答の上限ではありません。
- DOM 取得の `captureStage` は `target_validation`、`cdp_capture`、`png_response`、`png_base64_decode`、`png_validation`、`output_directory`、`output_write`、`complete` です。`cdpRequestWriteAttempted` と `cdpCaptureAcknowledged` は別で、後者は一致する成功 CDP 応答を記録し、画像の有効性を証明しません。`pngDataReceived` は data 文字列の存在、`pngBase64Decoded` と `capturePngByteCount` は復号した圧縮 PNG bytes を表します。`pngValidationCompleted` には最初の RGBA8 フレームとストリーム終端の検査を必要とします（`pngValidationScope="first_frame_rgba8_and_stream_end"`）。空、無効、不完全な PNG はファイル出力前に失敗し、後続アニメーション、新鮮度、期待操作は未検証です（`verified=false`、`visualChangeObserved=null`）。
- PNG 復号は、復号出力バッファと最初の正規化 RGBA 面をそれぞれ 64 MiB に制限し、グレースケール/RGB の展開も含めます。超過面の割り当て前に `budget_exceeded` / `png_decoded_plane_budget_exceeded` を返します。`pngDecodeStage="decoded_buffer_budget"` は `pngDimensionsScope="canvas"`、`rgba_normalization_budget` は `first_frame` を使用します。`pngDimensions`、`pngDecodedBufferByteCount`、`pngRgbaByteCount`、`pngRgbaByteBudget` は寸法、要求割り当てサイズ、上限を保持します。フレーム復号前または検査付きサイズ演算のオーバーフロー時は RGBA bytes を `null` とし、実際に返す最初のフレームをキャンバス寸法で置き換えてはなりません。
- `target.resolve(kind="image")` は `query.templatePath` と `query.templateBase64` の圧縮 PNG データを 16 MiB に制限します。ファイル metadata は開いたハンドルを使用し、その後は予算と一つの超過検出バイトまで読みます。metadata を読み取り上限の代用にしてはなりません。Base64 の出力スライスも予算と一バイトまでに制限し、正確な境界と padding を保持します。Base64 を優先し、失敗後にファイルへ移行してはなりません。既定の stdio 行 4 MiB / HTTP body 2 MiB の上限は変えず、インライン入力を先に拒否する場合があります。テンプレート上限は通信制限を拡大せず、プロセス総メモリを制限しません。
- テンプレート失敗は `templatePngSource`、`templatePngStage`（`file_open`、`file_metadata`、`file_read`、`base64_size_check`、`base64_decode`、`png_validation`）、`templatePngByteBudget` を保持します。`templatePngFileBytesReported` は metadata のスナップショットで、超過時の `templatePngBytesRead` は有界の前置部分であり、ファイル全体のサイズではありません。ファイル進捗は `templatePngReadAttempted` / `templatePngReadCompleted`、Base64 は `templatePngEncodedByteCount`、`templatePngDecodeBufferByteCount`、`templatePngBytesDecoded`、`templatePngDecodeCompleted` を使用し、不明な復号量は `null` です。Base64 完了は PNG 画素を検証しません。`templatePngValidationAttempted` は入力拒否と PNG 検証を区別し、PNG エラーの元のコード、メッセージ、画素面予算を保持します。入力失敗は対象取得前（`captureAttempted=false`、`verified=false`）で、入力修復の案内を返し、取得の再実行や入力 fallback を行いません。
- PNG 復号平面の予算エラーは `pngFrameDecoded`、`pngStreamEndValidated` を保持し、`pngRgbaNormalizationCompleted=false`、`pngOverBudgetPlaneAllocationAttempted=false` を返します。RGBA 入力は復号バッファを再利用し、二つ目の面をコピーしません。上限はこれらの個別管理面だけに適用し、プロセス総メモリ、復号器内部、圧縮 CDP データ、GPU メモリ、後続アニメーションフレームを制限しません。DOM 取得は `captureStage="png_validation"` で元の予算コード、メッセージ、フィールドを保持し、ディレクトリ/ファイル出力、取得の再実行、入力 fallback を行いません。
- DOM 出力ディレクトリの作成失敗を無視してはなりません。`captureOutputDirectoryAttempted/Completed` と `captureOutputWriteAttempted` は API の進捗で、書込み完了だけが `captureOutputCompleted=true` とファイル `bytes` を設定します。失敗は元のコード/メッセージ、`captureError`、段階別 `degradedReason`、実際の `route="dom"`、復号した寸法/PNG bytes を保持し、`captureReliable=false` を返します。書込み失敗は残存ファイル bytes を証明しません。取得の再実行やウィンドウ/システム入力への切替を行わず、MCP 証拠は画素を重複せず取得/インライン段階を保持します。
- `action.interact` の `dispatched=true` は Provider 応答/メッセージ列の完了のみを表します。Provider エラーは `dispatched=null` と `partialDispatchPossible=true` を返す場合があり、再試行前に対象状態を確認します。現行の汎用経路は `verified=false` を返します。
- `action.click`、`action.scroll`、任意の `action.setValue` / `action.select` と UIA/DOM/CDP/Maa Provider は同じ送信/結果の区別を保持します。実際の操作経路は `uia-semantic`、`dom-script`、`cdp-input`、または `win32-bg-message`（旧互換アダプターは `adapter="maa"`）です。`dispatchStage` は `before_dispatch`、`not_dispatched`、`partial_or_unconfirmed`、`acknowledged` のいずれかです。`dispatchPrimitiveAttempts` はアダプター原語の呼び出し数、`dispatchPrimitiveAcknowledgements` は確認数を記録し、どちらも期待結果を検証しません。
- 変更 API 呼び出し前の失敗、最初の `PostMessageW` の拒否、DOM の変更前失敗応答は `dispatched=false` / `partialDispatchPossible=false` を返します。UIA 変更呼び出しの失敗、展開後の検索失敗、CDP コマンド書き込み試行後の失敗は `dispatched=null`、部分実行情報、元のエラーを保持します。`cdpRequestWriteAttempted=false` は CDP コマンド未書き込みを表し、JavaScript 例外は `providerScriptError` に残ります。`PostMessageW` 成功はキュー受理のみを確認します。旧互換/セマンティック Provider は最小化状態変化とセッション端点を観測しますが、復帰を要求しません（`minimizedWakeAttempted=false`）。
- 明示的バックグラウンドメッセージエンジンも元の原語試行/確認数とエラー時のセッション観測を保持します。最初の拒否は `dispatched=false`、後続の失敗は `dispatched=null` と元のエラーを返します。`win32Message` / `win32Error` はキュー拒否を識別し、アクセス拒否、無効対象、その他の Provider エラーを別のコードで報告します。null/ブロードキャスト対象は送信前に拒否します。
- Win32 バックグラウンド `action.interact` のスクリーン/トップレベルクライアント入力は物理ピクセルで、DOM/CDP はアプリ専用座標を維持します。バックグラウンド/ネイティブ Maa メッセージも物理ピクセルを符号化します（`messageCoordinateUnits="physical_pixels"`）。ポインターは実受信先のクライアント空間、ホイールは物理スクリーン空間を使用します。`clientPoint`、`fromClient`、`toClient` は送信側の物理座標で、独立に観測した受信側のネイティブ座標ではありません。元の送信と解放はスコープ付き PMv2 送信スレッドで行い、Win32 が対応するマウスメッセージを受信側 DPI 単位へ変換します。Provider は受信側の論理単位へ事前に縮尺変換してはなりません。
- メッセージスコープは `messageDpiAwareness`、`dpiContextRestored`、`messageSequenceCompleted` を返します。開始失敗は `provider_unavailable` / `message_dpi_context_unavailable` と `dpiContextRestored=null` を返し、元の送信も解放送信も行いません。完全な送信列の後で復元が失敗した場合はエラーを返しつつ、`messageSequenceCompleted=true`、`dispatched=true`、確認数、`backgroundSafe=false`、`verified=false` を保持します。送信列の失敗は元のエラーと解放証拠を保持し、追加の復元失敗を `dpiContextError` に記録します。復元処理は確認済み操作を破棄または再試行してはなりません。
- 要求された視覚比較は Provider エラー後に停止します。保持した基準フレームは `verification.status="not_performed"` を返し、送信確認済みの場合は `reason="provider_failed_after_dispatch"`、その他の送信失敗は `reason="action_dispatch_failed"` を使用します。後続フレーム、視覚変化、検証済み結果を捏造してはなりません。
- 符号化するメッセージ座標は符号付き 16 ビット（`-32768..32767`）に収まる必要があります。範囲外は `validation_failed` / `message_coordinate_out_of_range` と元の `messagePoint`、`messageCoordSpace`、`messageCoordinateUnits`、`messageCoordinateRange`、送信済み原語数 0 を返し、切り詰めやクランプを行いません。ドラッグ両端は開始受信先の物理座標で DOWN 前に検証します。非ゼロのスクリーン座標ホイールは復帰/取得前に拒否し、クライアント/子ウィンドウ変換が明示復帰後に失敗した場合は状態変化を保持します。ゼロ増分はメッセージを符号化しません。
- 元の送信と解放は受信先の初期スレッド/プロセスを照合します（`targetIdentityScope="thread_process"`）。識別不能/変更時は実送信を阻止し、`targetIdentityMatched=false`、`targetIdentityCheckPhase`（`prepare`、`dispatch`、`cleanup`）、`failedPrimitivePostAttempted=false` を返します。実送信後のキュー拒否は `true` です。原語試行数には照合で阻止された呼び出しを含みます。照合と PostMessage は非原子的で HWND 世代を証明しません。ネイティブ Maa はメッセージ列/解放機構を共有し、既存のトップレベル受信先と二メッセージクリックを保持します。
- メッセージ列が失敗すると、down 確認済みかつ up 未確認の入力に、逆順で最大一回の追加対象ウィンドウ解放を試行します。元の対象スレッド/プロセスを確認し、システム入力も対象のアクティブ化も行いません。`cleanupPrimitiveAttempts` / `cleanupPrimitiveAcknowledgements` は元の送信数と別です。未実施時は `cleanupDispatchAcknowledged=null`、`pendingReleaseCount` は未確認の解放数であり実測したアプリ入力状態ではありません。エラーは `cleanupErrors` に残り、解放成功で元の失敗を消去したり `inputStateVerified=true` / `verified=true` にしたりしてはなりません。スレッド/プロセス識別は HWND 世代を証明しません。
- ドラッグの終点が別の子ウィンドウ上でも座標は開始受信先のクライアント座標に統一します。失敗時は最後に確認されたマウス位置で解放します。通常の `WM_KEYDOWN` / `WM_KEYUP` の context ビットは Ctrl+Alt を含めて 0 です。互換性とアプリ受理はアプリ単位で検証します。
- ゼロ増分スクロールは成功した無操作として `noOp=true`、`noOpReason="zero_scroll_delta"`、`dispatched=false`、元の原語呼び出し数 0 を返します。最小化対象の復帰も検証フレーム取得も行いません。視覚チェック要求は `verification.status="not_performed"` / `reason="action_not_dispatched"` を返します。
- 明示的 Win32 バックグラウンド経路は `x`、`y`、`toX`、`toY`、`deltaX`、`deltaY`、`durationMs`、`steps`、`verifyDelayMs` の整数値 JSON 数字を保持し、ホイール増分 `0.0` も同じゼロ値として扱います。省略した任意設定だけが既定値を使います。小数、null、型違い、範囲外は復帰/送信/取得前に `validation_failed` を返し、座標/時間の schema 範囲は維持します。符号付き 16 ビットのメッセージ座標検査と Provider の時間制限は独立して維持します。入力値の保持はアプリ受理を検証しません。
- `action.interact` の MCP schema 拒否は `inputPath`、原語試行/確認 0、`dispatched=false`、`captureAttempted=false`、`captureProduced=false`、`visualChangeObserved=null`、`verified=false` を保持します。Runtime のバックグラウンド入力拒否も未送信/未取得の段階を保持し、観測不能な対象状態を捏造しません。
- `verifyVisualChange=true` は成功した明示的バックグラウンドメッセージ処理でのみ前後フレームを観測します。`verifyDelayMs`（20–1000、既定 80）と `verifyMinChangeRatio`（0.0001–1、既定 0.001）が比較を制御します。`visualChangeObserved` と `verification.method="frame-diff-observation"` は `verified=true` を設定してはなりません。アニメーションやサイズ変更は要求した操作とは独立して発生し、取得エラーとフォールバック経路を `verification` に保持します。
- `foregroundPreserved` と `cursorPreserved` は端点比較です（`true` / `false` / 取得不能時 `null`）。キャプチャ/操作の `backgroundSafe=true` には許可されたバックグラウンド経路と両比較の `true` が必要です。変化は `sessionObservationReason` に記録し、端点変化のみからユーザー/Provider のどちらが原因かを断定しません。
- `action.interact` の Provider 観測区間と外側ルーターの端点比較が異なる場合、`providerObservation` は元のセッション/ウィンドウ状態を保持します。外側の端点維持によって内部で観測した変化を消去してはなりません。
- `target.resolve(kind="text"|"ocr"|"image")`、`automation.step.resolve.query`、および `observe.waitFor` のネイティブ text/image 条件または `frame_changed` の query は、任意の `query.minimizedStrategy` を受け付けます。値は `report_only` または `background_wake` のみ、既定は `report_only` です。必須の対象フィールドを検証した後、取得前に解析し、image 経路ではテンプレート読取り／復号より先に解析します。不正値は `validation_failed` を返し、取得試行もテンプレート読取り／復号も行いません。UIA/DOM 経路はこの query オプションでウィンドウを復帰してはなりません。`observe.snapshot` と既定予算の取得は `report_only` を維持します。
- 原生 UIA の `query.index` は一致要素の零基 index で、省略時だけ既定値 0 を使用します。`1` と `1.0` は同じ index を選択し、明示値は host `usize` で表せる非負整数でなければなりません。不正値は COM 初期化/window 検索前に `validation_failed` を返し、`inputPath="$.query.index"`、`requestedIndexType`、`uiaInitializationAttempted=false`、`uiaSearchAttempted=false`、`targetResolved=false`、訪問 node 0、未取得/送信/検証証拠を保持します。standard は元 `requestedIndex` を保持し、summary は型を保持して配列を既存規則の `requestedIndexCount` に変換します。正規化 `requestedIndex` は成功と初期化/検索失敗で保持し、`target.resolve(kind="uia")` は成功値を data/evidence にコピーします。共通 query schema は開いたままで、他 route に index 意味は追加せず、既存の探索上限を維持します。index 保持は app 結果を検証しません。
- `observe.waitFor.timeoutMs`、`intervalMs`、`eventFallbackMs`、`channelThreshold` は整数 schema を使い、既存の範囲/既定値を維持します。`100.0` のように数値が整数の JSON は元の値を保持し、省略時だけ既定値を使います。非整数値、null、型違い、範囲外は待機/取得前に `validation_failed` を返し、切捨て、範囲内への補正や既定値への置換を禁止します。原生 `eventFallbackMs` は引き続き `intervalMs` 以上とし、`minChangeRatio` は小数比率を維持します。
- `observe.start.ttlMs` は整数 schema、範囲 1000–1800000 ms、省略時だけ既定値 300000 ms を使用します。`1000.0` のような整数値 JSON は要求寿命を保持しなければなりません。小数、型違い、範囲外は window 列挙、native 購読、session 保存前に `validation_failed` を返し、`inputPath`、`sessionStored=false`、`windowEnumerationAttempted=false`、`nativeUiaSubscriptionAttempted=false` と未取得/送信/検証段階を保持します。
- `window.list.limit` は整数 schema、範囲 1–200、省略時だけ既定値 50 を使用します。`1.0` のような整数値 JSON は要求列挙予算を保持します。不正な明示値は列挙前に `validation_failed` を返し、`inputPath="$.limit"`、`route="none"`、`windowEnumerationAttempted=false`、`observationCompleted=false`、未取得/送信/検証段階と `visualChangeObserved=null` を保持します。成功結果は原生 `route`、`truncated`、`observationCompleted`、`enumerationScope` を data/evidence にコピーし、summary もこれらの scalar を保持します。列挙完了は app 結果の検証ではなく、`dispatched=false` と `verified=false` を維持します。列挙失敗/打ち切りは window 不在の根拠にしてはなりません。
- `observe.events.cursor` と `limit` は整数 schema を使用します。cursor の下限/既定は 0、limit は 1–100/既定 25 です。`1.0` のような整数値 JSON は要求した位置/ページ数を保持し、省略時だけ既定値を使います。負数/表現不能 cursor、小数、型違い、範囲外 limit は session 検索、window 更新、native event drain 前に `validation_failed` を返します。
- ページ拒否は `inputPath`、`windowRefreshApplied=false`、`nativeEventBufferDrained=false`、取得 attempt/production false、`verified=false` を保持します。符号なし整数 cursor は浮動小数へ変換せず検証し、整数値 float は native sequence index に収まる必要があります。有効 cursor は保持 buffer に合わせて補正し、未来の位置は現在末尾の空ページを返します。cached event のページ読み取りはイベントを消費せず、アプリ結果も検証しません。
- OCR、画像照合、UIA 検索、`observe.waitFor` はキャプチャ経路、信頼性、フォールバックエラー、ウィンドウ状態、セッション観測を保持します。OCR/image の外側処理は内外の foreground/cursor サンプルを保守的に統合し、既知の `false` を優先し、それ以外の `null` は不明のまま保持します。外側の `true` で内側の不明／変化サンプルや Provider の安全でない状態を昇格してはなりません。内容の不在には `observationCompleted=true` と `observationStatus="not_found"` が必要です。対象ウィンドウの欠落、取得／復帰／認識エラー、プロパティ読み取り失敗、検索の打ち切りは不在の根拠になりません。条件一致は `conditionVerified=true`、`verified=false` を返し、原因や先行操作を検証しません。タイムアウトは `lastObservation` を保持します。同期ネイティブ Provider 呼び出しは復帰後に期限を確認し、`timeoutMs` で強制中断できません。
- `observe.snapshot(includeFrameDiff=true)` は明示的なウィンドウハッシュまたはセッションヒントを要求します。取得とハッシュ計算は Runtime 状態の書き込みロック外で実行します。初回フレームや対象変更は基準を再設定し、取得失敗は基準を消去して `frame_capture_failed` を記録します。要求したフレーム取得の失敗はエラーを返し、更新済みのウィンドウ情報、`frameObservation`、`deltaEvents` を保持します。キャッシュ読み取りは再取得しません。失敗を含む全取得試行を `screenshotsStarted` に加算します。基準とフレーム変化は `verified=false` のままです。サイズ変更は `diff=null` を返し、画素差分を捏造しません。
- ウィンドウ要約は `windowSummaryComplete` を返し、可視かつタイトル付きのトップレベルウィンドウに限定します。列挙失敗は以前の要約とイベントを保持します。不完全な列挙は `window_closed` の根拠になりません。以前の要約が不完全な場合、新しい項目は `window_opened` ではなく `window_observed` です。これらは列挙範囲内の所属変化であり、実際の作成や破棄を確認しません。不明な前面サンプルは取得不能/新規観測として報告し、確認済みの `active_window_changed` にしません。後続のフレーム取得はウィンドウ観測の時刻を更新しません。
- ウィンドウ要約は各ウィンドウのジオメトリ可用性とエラーを保持します。`window_bounds_changed` は二つの既知矩形を必要とし、欠落/復帰は `window_bounds_unavailable` / `window_bounds_observed` と `verified=false` を使用します。メンバー列挙の完全性はジオメトリ完全性を証明せず、欠落/復帰をウィンドウ移動として報告してはなりません。
- `observe.start(includeUiaEvents=true)` は `windowHandleHash` または `hints.windowHandleHash` で対象を指定し、直接引数を優先します。購読は対象 UIA サブツリーのみで、デスクトップ root へのフォールバック、ウィンドウ復帰、システム入力を行いません。既定の `includeUiaEvents=false` はイベントスレッドを作りません。登録失敗は元のエラー、実経路 `route="uia-native-events"`、セッション/最小化状態観測を返し、暗黙に切り替えません。
- ネイティブ UIA 登録は必要時に作るプロセス共有の単一 MTA スレッドを使い、全 Add/Remove を同じスレッドで実行します。保持対象と保留コマンドは各 64 件、起動/コマンド確認期限は 2 秒で、COM 呼び出しを強制中断しません。起動失敗をプロセス内で保持し、health 照会は代替スレッドを作りません。最後の購読を閉じた後もスレッドはプロセス終了まで残ります。`provider.health` は登録/清理状態、`inFlightCommand`、停止済みスレッド状態を返し、`heavyProvidersAutoStarted=false` と常駐スレッドの起動状態を分けて報告します。
- ネイティブ購読の TTL は Worker 初期化と登録の前から計測し、確認によって更新してはなりません。取消確認は `eventStage` に `before_registration`、`before_structure_handler`、`after_structure_handler`、`after_registration`、`registration_reply` を返します。期限切れ/取消済みの確認は失敗とし、購読成功を報告しません。失敗は最後の lease を解放してから清理診断を取得し、元のエラーと登録/削除回数を保持します。清理の予約失敗も観測可能にし、予約成功を handler 削除の証明にしません。登録の再実行、ウィンドウ復帰、入力 fallback は行いません。
- `nativeUiaEvents.cancellationReason` は最初に観測した取消要因を記録します：`session_ttl_expired`、`subscription_cancelled`、`explicit_close`、`lease_released`、`registration_failed`、`registration_queue_failed`、`registration_outcome_unconfirmed`、`registration_reply_abandoned`、`worker_stopped`、`handler_cleanup`。取消前は `null` です。後続の期限切れ、失敗、清理で上書きしてはなりません。`ttlExpired` と `ttlRemainingMs` は要因とは独立した取得時点の期限状態です。これらの項目はセッション端点の変化を Provider/ユーザーに帰属させず、期待結果や handler 削除を検証しません。
- ネイティブ callback は最大 256 件の信号を格納するだけで、UIA ツリー、送信者プロパティ、値、runtime ID を読みません。イベントは `uia_structure_changed` / `uia_property_changed`、対象プロパティは Name、IsEnabled、IsOffscreen、ValueValue、`eventSource="uia-native"`、時刻はローカル callback 受信時刻、`verified=false` です。`nativeEventsComplete=false` と `propertyValuesCaptured=false` を維持します。受信は状態変化を証明せず、未受信も無変化や内容不在を証明しません。超過は `eventsDropped` に加算します。
- `observe.snapshot` / `observe.events` は `refresh=false` でも共通連番、`nativeEventRoute`、前面/カーソル端点観測付きでネイティブ信号を統合し、追加の UIA ツリー走査、画像取得、OCR を開始しません。信号の統合だけで以前のウィンドウサンプルの `lastRefreshedAt` を更新してはなりません。
- `observe.waitFor(window_present/window_absent)` にウィンドウハッシュを指定すると `route="win32-window-query"` を使い、ハンドルを絞ってからメタデータを読み、追加セレクターも維持します。`count` はハッシュ一致候補の数で、全ウィンドウ数ではありません。ハッシュなしは `win32-window-list` を維持します。両経路は可視トップレベルウィンドウに限定し、列挙失敗や打ち切りを不在の根拠にしません。
- `observe.waitFor(sessionId=...)` は有効な `observe.start(includeUiaEvents=true)` 購読を明示的に再利用し、`uia_present` / `uia_absent` のみをサポートします。検索対象は session のウィンドウです。異なる対象、未対応条件、不在 session、ネイティブ購読なしはエラーで、フォールバックしません。`sessionId` なしは間隔ポーリングを保持します。信号は独立した UIA 条件読み取りを起床させるだけで、受信自体は条件を満たしません。
- ネイティブ UIA 信号待機は前回の読み取り完了から最低 `intervalMs`（既定 200 ms、範囲 50–2000）まで信号をまとめます。信号がなくても `eventFallbackMs`（既定 2000 ms、範囲 50–10000、`intervalMs` 以上）で定期的に再確認します。`intervalMs` は UIA 走査の予算ではありません。各走査は固定 `min(timeoutMs, 800)` ms、provider の最低予算 50 ms とします。不完全な走査は失敗を返し、不在の証拠にしません。同期読み取り後に全体の期限を確認し、期限後の一致は条件を満たしません。新規購読、ウィンドウ復帰、session のイベント消費は行いません（`nativeEventsConsumed=false`）。受信カーソルは Runtime ページング連番と別です。stop、TTL、追い出しは `observation_cancelled` で待機を取り消します。バッファ失敗は元のエラーを保持し、同期 UIA 呼び出しは強制中断できません。
- 並行 stop は同じ Runtime または HTTP Agent インスタンスへの呼び出しが必要です。stdio サーバーは直列に処理するため、同じ接続の待ち行列にある stop は実行中の待機を中断しません。TTL 取消は要求処理から独立しています。MCP エラー Schema は `observation_cancelled` と `timeout` を含みます。
- 待機結果は `waitRoute`、`nativeEventWakeups`、`periodicRechecks`、`lastWakeReason`、ネイティブ登録状態、最小化状態、前面/カーソル端点を返します。`uia-native-events-with-periodic-recheck` と `interval-polling` を区別します。後続状態でネイティブ失敗時点を上書きせず、変更は `nativeUiaEventsAfterWait` に保持します。狭い Provider 区間は `providerObservation`、異なるネイティブ待機区間は `waitObservation` に保持します。起床と条件一致は先行操作やその原因を検証しません。
- `observe.stop` は callback を取り消し、二つの handler を個別に削除確認してから Runtime バッファを消します。失敗時は有効な session を保持し、明示的 stop 再試行を可能にします。TTL、追い出し、最後の lease 解放も遅延 callback を取り消して清理を予約します。`callbacksCancelled=true` は handler 解放を証明しません。`cleanupAttempts` / `cleanupAcknowledgements`、`pendingHandlerCount`、有界診断、`cleanupPendingTargets` を保持します。削除失敗の登録は容量を占有し続けます。有効な session のない保留清理や起動失敗はプロセス再起動で復旧し、プロセス全体の `RemoveAllEventHandlers` は使いません。
- Runtime ストレージ失敗は `sessionStored=false` を返し、session 作成成功を報告しません。作成済みネイティブ購読は状態書き込みロック外で清理し、結果を保持します。容量超過の追い出しでは、既存より TTL が短くても新しい session を保持します。
- 並行呼び出しで遅れて届いた古い観測は、新しいフレーム基準やウィンドウ要約を上書きしません。`frame_observation_discarded` / `window_observation_discarded` を記録し、`windowRefreshApplied=false` で適用されなかった更新を示します。破棄したフレーム試行も取得予算に加算します。
- クライアントへ返却されるウィンドウハンドルはハッシュ化（`handleHash` および `windowHandleHash`）され、`className`、`dpi`、`dpiScale`、`uiFramework`、`frameworkCapabilities`、`virtualDesktop` メタデータを含みます。
- クリップボード読み取りは既定でメタデータのみを返し、`includeText=true` 指定時のみテキストを返します（テキストは証跡ログに記録しません）。
- 各ツール呼び出しの既定は `evidenceLevel=summary` + `outputBudget` メタデータであり、完全なデータが必要な場合のみ `standard` または `debug` を指定します。
- `automation.step` および `workflow.run` は決定的な `planId`、`dryRun`、`expectedPlanId`、`idempotencyKey` リプレイ、名前空間単位の上限退避を強制します。
- `automation.step` は実際の resolve ごとに完全な結果を `evidence.resolveResult`、実際の action ごとに完全な結果を `evidence.actionResult` に保持します。段階別の route、wake、cleanup、前景／カーソル、安全項目は分けて保持し、平坦化して上書きしてはなりません。resolve 失敗は `actionAttempted=false`、`dispatched=false` を返しますが、適用済み復帰を保持できます。段階の成功や API 確認で全工程の `verified=true` を設定してはなりません。`summary` は既存のオブジェクト／長文字列の再帰的簡略化を維持し、配列項目は `<field>Count` と適用可能な文字列プレビューを生成します。`standard`／`debug` は元の結果を保持します。リプレイは観測を追加せず、リプレイロジックは未変更です。
- `workflow.run` は呼び出した各ステップの `index`、`tool`、`result` を索引オブジェクト `evidence.stepReceipts.<index>` に保持します。結果はトップレベルの `data` だけを除外し、元のエラー、trace ID、送出、復帰、清理、セッション証拠をステップ別に保持します。`summary` でも構造を維持します。`evidence.stepsRun` は失敗した呼び出しを含み、失敗後のステップを実行してはなりません。ワークフローの `verified=false` は各ステップの検証状態を上書きしません。失敗を全工程の `dispatched=false` としてはならず、再試行や復旧パッチは先行送出の受領記録を確認する必要があります。成功時の `data.steps` と冪等キャッシュのデータは未変更です。リプレイは保存済み成功データだけを返し、新しい呼び出しや受領記録を生成しません。

## 専用デスクトップのライフサイクルと原生 Worker

- `isolation.session` のリスクは `exec` で、`WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` が必須です。自動化 Profile だけでは有効化しません。アクションは `create`、`launch`、`inspect`、`close`、`startWorker`、`capture`、`find`、`interact` です。`sessionId` のない `inspect` は管理状態だけを返し、管理スレッドを起動しません。`launch` と `startWorker` は既存 exec の事前検査を再利用し、`acknowledgeIntrusive=true` と空でない `reason` を要求します。キャプチャ/セマンティック操作は Worker を暗黙に起動してはなりません。
- `create` の既定値は `ttlMs=60000`（1000–600000）、`memoryLimitMiB=512`（128–1024）です。稼働/清理待ちセッションは二つ、Job の活動プロセスは十六、セッションの起動回数は八、閉鎖済み受領記録は八に制限します。受入れには予算に 2 GiB を加えた空き物理メモリが必要です。単一のオンデマンド管理スレッドが原生処理を直列化し、キューは四件、完了待機は最大十秒です。
- デスクトップ作成は短命の補助スレッドで行い、呼出元スレッドでは実行しません。管理/呼出元スレッドは自身のスレッドデスクトップを変更せず、全経路で `SwitchDesktop` とシステム入力を呼びません。アプリ起動は絶対ローカル `.exe`、最大 64 個の文字列引数と任意の絶対ローカル `cwd` のみを受け、Shell/PATH 検索を自動実行しません。`STARTUPINFO.lpDesktop` は専用デスクトップを要求します。プロセスは停止状態で作成し、再開前に Job 所属、保持した作成ハンドルの PID/作成時刻、実行ファイルを読み戻します。`processAdmissionScope="retained-process-identity-and-owned-job"` は主スレッドのデスクトップを検証しません（`processDesktopVerified=null`）。アプリ起動は親ハンドルを継承せず、Job は breakaway を許可せず kill-on-close を使用します。
- `startWorker` はセッションごとに最大一つの Worker プロセスを同じ専用 Job に受け入れ、プロセス/メモリ制限に含めます。`WINDOWS_CONTROL_MCP_ISOLATED_WORKER_BIN` は絶対ローカル `.exe` を受けます。既定は現在の原生 MCP 実行ファイル、Agent 宿主では同じディレクトリの原生 MCP 実行ファイルです。PATH を検索しません。Worker は自動化前に親の初期化 packet を待ちます。新規 Worker スレッドだけが `SetThreadDesktop` を呼び、非入力デスクトップ、プロセス識別、Job 所属、サーバーバージョンを独立確認します。
- 私有の長さ前置 stdio IPC はネットワーク listener を作成せず、要求は 32 KiB、応答は 24 MiB、I/O キューは一件に制限します。完了待機は五秒または残り TTL までで、待機中は 25 ms ごとに閉鎖/TTL を観測します。stderr はバイト数、最大 4096 raw preview bytes、読取り失敗を保持します。タイムアウト、取消、通信失敗ではアプリ送出を不明、原語回数を `null` のまま保持し、Worker を停止して再生しません。起動失敗は作成ハンドルと清理証拠を保持し、セッション閉鎖前の再起動を阻止します。
- `route="win32-owned-desktop"` は `requestSubmitted`、原語の試行/応答、`processCreationSucceeded`、`processResumeAcknowledged`、`processAdmissionVerified` を区別します。起動は GUI ウィンドウを待たず、`expectedDesktopObserved=null` を返します。`inspect` は保持したデスクトップハンドルで `EnumDesktopWindows` を呼び、各ウィンドウのプロセス/スレッドを読み、専用 Job 所属を独立確認します。`expectedDesktopObserved=true` の範囲は `enumerated-owned-windows` であり、ウィンドウ未観測時は不明のままです。ウィンドウハッシュは `windowHandleScope="owned-desktop-session-only"` を持ち、通常のデスクトップツールに取り込みません。
- `capture`、`find`、`interact` は同じセッションの inspect が返す十六桁ウィンドウハッシュを要求します。親は専用デスクトップ/Job を確認し、Worker は原生操作前後に PID、スレッド ID、プロセス作成時刻、Job 所属を確認します。操作後の識別検査失敗は完了した送出と復帰証拠を保持し、PNG pixels を削除し、既存キャプチャを不確実にして最終ウィンドウ状態を不明にします。`route="win32-owned-desktop-worker"`、`workerRequestSubmitted`、`workerRequestCompleted`、`workerNativeRoute`、任意の `captureRoute`、完全な `workerResult` は代理完了と原生処理を区別します。既定の `report_only` は `workerRequestCompleted=true` でも `captureAttempted=false` を返せます。要求完了はネイティブ WGC／PrintWindow の試行や取得出力を証明しません。アプリ結果は `verified=false` のままで、原語送出やフレーム変化は期待結果を検証しません。
- `capture` は対象 WGC + D3D11 と明示的 `PrintWindow` fallback を再利用し、既定の `minimizedStrategy=report_only` または明示的 `background_wake` を受けます。既定方針は最小化状態を変更してはなりません。各四バイト密詰め画素面は 64 MiB、PNG encoding は 16 MiB に制限します。既定は `includePixels=false`、有効時は `workerResult.pngBase64` を返し、要約証拠に画像を重複しません。幅、高さ、RGBA bytes が `frameHash` を構成し、最初のフレームは `visualChangeObserved=null` です。Worker の寿命内で最大十六の対象/プロセス/スレッド識別ごとに前のハッシュを保持します。変化したハッシュは観測フレーム変化であり、新鮮度/期待結果の検証ではありません。
- 明示的 Worker 復帰は非アクティブの `SW_SHOWNOACTIVATE` と `SetWindowPos(HWND_BOTTOM)` を要求します。取得は復元済み状態、降順 API の成功応答（`zOrderLowered`）、Worker 前景の既知の保持、さらに `wakeZOrderAtBottom=true`、または `wakeZOrderAtBottom=false` と `wakeZOrderAboveShell=true` の両方を要求します。`GetWindow(GW_HWNDLAST)` と `WINDOWINFO` は非最前面トップレベル窓の絶対最下位サンプルを保持します。第二経路は末尾ハンドルが実際の `GetShellWindow()` ハンドルで、対象の次の窓がその Shell、Shell の前の窓が対象であることも要求します。クラス名による配置推定、任意の窓の無視、Shell の移動を行ってはなりません。`wakeZOrderBoundary` は `absolute_bottom`、`immediate_shell_predecessor` または `unconfirmed`、`wakeZOrderObservationScope=non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot` は端点トポロジーを示し、連続した Z オーダー安定性を証明しません。絶対サンプル不明時は第二経路を許可しません。呼出し失敗、配置未確認、前景不明/変化の場合、復元適用済みでも `minimized_wake_failed` で取得を阻止します。通常の対象取得と背景メッセージも同じ復帰ゲートを使用します。Worker 復帰/取得前に lease を検査し、合成待機は 50 ms と残り TTL に制限し、復帰後・取得前に識別を再確認します。成功/失敗は `minimizedWakeAttempted/Applied`、`wokeFromMinimized`、`zOrderLowered`、両方の Z オーダーサンプルと境界/範囲、`wakeForegroundPreserved`、任意の `wakeError`、最終 `windowMinimizedBefore/After` / `windowStateChanged` を保持し、サンプルがなければ `null` を返します。capture の入力送出数はゼロで、復帰項目がウィンドウ状態操作を別に報告します。自動再最小化、アクティブ化、デスクトップ切替、再生は行いません。完了した Worker 回答は失敗を含む復帰/状態/取得観測を `lastOperation` に保持します。後続 lease、降順、PNG、識別の失敗でも適用済み復元を保持しなければなりません。
- Worker はフレーム予算を原生取得に渡します。WGC はフレームプール作成前に item 寸法を検査し、staging texture/RGBA 分配前に実際の `ContentSize` を検査します。`PrintWindow` は DIB/再サンプリング分配前に物理出力と対象ネイティブ寸法を別々に検査します。型付き WGC 予算拒否は `budget_exceeded` を返し、`PrintWindow` を試行してはなりません。失敗は `captureStage`、`captureFrameDimensions`、`captureFrameByteCount`、`captureFrameByteBudget`、`overBudgetFrameAllocationAttempted=false` とセッション/ウィンドウ観測を保持します。WGC 予算拒否は `printWindowFallbackAttempted=false` を返します。Worker 取得成功は実際の RGBA バイト数と予算を報告します。密詰め画素面上限は総プロセスメモリ、ドライバの行パディング、全 GPU 分配の上限ではありません。
- 増分観測は、信頼できる取得、要求された PNG encoding、操作後の識別検査がすべて成功してから対象ハッシュを確定しなければなりません。取得失敗は該当対象/プロセス/スレッドの基準だけを消去し（`baselineReset`）、`observationCompleted=false`、`observationStatus="unavailable"`、`visualChangeObserved=null` を返します。復旧は比較せず `baseline_established` を返し、後続取得は `change_observed` または `no_change_observed` を返します。PNG 失敗は原生取得証拠と `pngEncodingCompleted=false` を保持し、基準を進めてはなりません。他の対象や識別が有効なセマンティック失敗は基準を保持します。操作前後の識別失敗はセマンティック操作でも該当基準を消去します。`preDispatchWindowIdentityVerified` と `postDispatchWindowIdentityVerified` は実際の検査を保持します。観測は期待アプリ結果の検証ではありません。
- `evidenceLevel=standard` または `debug` の成功原生 payload は `data.workerResult`、失敗 payload は `evidence.workerResult` に保持します。完全な PNG データにはいずれかの応答レベルを指定し、既定の要約レベルは簡潔な診断を保持します。
- 親の data/evidence と `lastOperation` は、原生取得段階、寸法、byte 数/予算、WGC 清理、DPI/fallback 診断、適用済み復帰/状態変化を失敗時も保持しなければなりません。`lastOperation` はピクセルと完全な `workerResult` を保存しません。Worker 通信失敗の `workerCaptureObservationStage` は、既知の未投入要求/原生段階ゼロを `not_submitted`、投入済みで有効な返信なしを `reply_unavailable`、明示的に投入不明を `request_submission_unknown` とします。後二者の欠けた原生取得/受渡し、寸法/予算、復帰/状態サンプルは `null` を保持し、既知の部分証拠を上書きしません。Worker 終了/I/O 清理は原生 WinRT/GDI 清理と別に記録し、原生取消や期待結果検証を証明しません。親のセッションサンプルは Worker 原生サンプルを置換してはならず、`verified=false` を維持します。
- 投入、返信待機と manager 実行准入は同じ十秒期限を使用します。准入時に期限切れの要求は原生処理に入らず、`timeout`、`requestSubmitted=true`、`requestCompleted=true`、`requestExecutionStarted=false`、`requestExpiredBeforeExecution=true`、送出数ゼロ、`partialDispatchPossible=false`、`degradedReason="isolation_request_expired_before_execution"` を返さなければなりません。取得は Worker 投入/完了 `false`、`workerCaptureObservationStage="not_submitted"`、原生取得/復帰段階ゼロ、`captureReliable=false` を返し、フレーム寸法、ウィンドウ状態サンプルや清理証拠を生成してはなりません。拒否記録は返信送信前に保存し、返信喪失時も既存の生存/閉鎖セッションの `lastOperation` と、`sessionId` なし `inspect` の `requestId` ごと最大八件の `expiredRequestReceipts` から確認可能でなければなりません。この上限はセッション/閉鎖記録の容量と独立します。准入済み処理の `requestExecutionStarted=true` は原生送出や期待アプリ効果を証明せず、期限は准入済み呼出しを取り消しません。
- 投入済み manager 要求に有効な manager 返信がない場合、親前景/カーソル端点が保持されても `requestSubmitted=true`、`requestCompleted=false`、`requestExecutionStarted=null`、`requestExpiredBeforeExecution=null`、`backgroundSafe=false` を保持します。取得はさらに `workerRequestSubmitted=null`、`workerRequestCompleted=false`、`workerCaptureObservationStage="request_submission_unknown"`、`captureReliable=false` を返し、欠けた原生段階、寸法/予算、復帰/状態サンプルは `null` を保持します。型検証済みの最小化方針を保持します。完了フラグは有効な記録を表し、原生呼出しの実行有無ではありません。キュー期限切れ拒否や Worker/原生清理の推定、要求再生、取消の主張を行ってはなりません。
- `find` と `interact` は専用セッションのウィンドウ範囲を強制し、有界文字列 selector `name`、`automationId`、`controlType`、`className`、`runtimeIdHash` のみを受けます。セマンティック操作は `invoke`、`setValue`、`scroll`、`select`、`executionMode=semantic`、`timeoutMs` は 0–2000 です。隔離メッセージ/システム入力、DOM/CDP、OCR、条件待機、イベント観測は未実装です。
- 隔離 `setValue` は明示的 `text` を要求し、`""` を空値設定要求として受け付けます。`select` は空でない文字列を要求します。両操作は省略/null、NUL 文字、16,384 UTF-8 バイトを超える入力を拒否します。UIA 値設定は空文字列にも非 null ポインタの BSTR を割り当てなければなりません。割り当て失敗は送出前に返り、fallback を実行しません。API 応答は `verified=false` を維持し、コントロールの最終値を証明しません。
- UIA コンテナの `select` は要求値と子孫の完全な Name を、大文字小文字を区別し空白を保持して一致判定しなければなりません（`selectionMatchMode="container-exact-name"`、`selectionSearchScope="descendants"`）。コンテナ自体が同名でも検索対象から除外し、走査予算には root を含めます。一般 UIA `find` は subtree 範囲と `name` の ASCII 大文字小文字を区別しない部分文字列照合を維持します。直接選択可能な対象は `selectionMatchMode="direct-target"` と `selectionSearchScope="element"` で再解決した要素自体を選び、このモードでは text による子項検索を行いません。隔離呼出しはこれらの項目を `workerResult` に保持し、完全一致検索と `SelectionItemPattern` の失敗も同じ項目を保持します。検索失敗は走査診断と先行する展開応答を保持し、接頭辞一致の項目選択、再試行、fallback を実行しません。照合モードと検索範囲は最終選択結果を検証しません。
- ウィンドウ列挙の失敗/切り詰めは資源情報を保持し、`windowDiscoveryComplete=false`、`windowEnumerationSucceeded`、索引化した `windowReadErrorDetails` を返します。原生エラーのない `FALSE` も未完了であり、不在を証明しません。タイトル読取り失敗/プロセス・スレッド変更は診断を保持します。解放済みデスクトップを null ハンドルにして呼出元デスクトップを列挙してはなりません。
- プロセス受入れは継続稼働やアプリ成功を証明しません。起動/スナップショットは `processAlive`/`alive` を保持し、終了を独立観測した後に保持プロセスハンドルから `processExitCode`/`exitCode` を読みます。後続観測エラーは完了した受入れと資源情報を保持し、受入れ済みプロセスを自動再生/再封鎖しません。
- 前景、物理カーソル、呼出元デスクトップの端点観測は不明/失敗を保持し、`continuousSessionSafetyVerified=false` とします。Worker 原生観測は `workerResult`、`workerBackgroundSafe`、`workerSessionObservationReason` で親のサンプルと区別します。最上位 `backgroundSafe` は原生の安全状態と親/呼出元端点保持の両方を要求し、既知の親保持が原生 `false` を置き換えてはなりません。Worker 観測が不明な場合、親の `foregroundPreserved`、`cursorPreserved` が `true` でも `backgroundSafe=false` になります。Windows の `isolatedInteractionImplemented=true` と `isolatedCaptureImplemented=true` は有界 Worker 能力であり、Worker の準備完了/アプリ受入れを示しません。`securityBoundary=false` であり、同一ユーザーの実行面はファイル、ネットワーク、資格情報、権限のサンドボックスではありません。ブローカー経由のプロセスや通常の `CreateProcess` Job 継承契約に従わないアプリの受入れ/操作は保証しません。
- TTL、明示閉鎖、Runtime 解放は専用 Job と保持した作成ハンドルだけを清理し、PID を再度開いて終了させません。閉鎖は Job 活動プロセス数ゼロと保持プロセスの終了を独立観測してからハンドルを解放します。`desktopHandleClosed` はオブジェクト破棄を証明しません（`desktopObjectDestroyed=null`）。失敗はセッションを封鎖して保持し、`cleanupPending`、原始/索引診断、`cleanupReport` を返します。プロセス受入れ失敗は先に受け入れたプロセスを含むセッション全体を閉鎖します。清理待ちも容量を消費します。
- 通常の Worker 閉鎖は私有入力を閉じ、正常終了を最大 250 ms 待ちます。異常閉鎖はこの猶予を持ちません。プロセス終了、I/O スレッド解放、stderr スレッド解放を独立観測します。後続読戻しで終了を観測しても、終了 API の失敗を保持します。
- Worker 清理失敗は部分的な `workerCleanup` と `workerCleanupFailure` を保持し、独立した専用 Job/プロセス清理を阻止してはなりません。Job 活動プロセスがゼロで保持プロセスが終了していれば `processCleanupVerified=true` としますが、セッションは `closed=false`、`cleanupPending=true` を返します。Worker 清理が明示的閉鎖再試行で成功するまでデスクトップハンドルを保持し、成功後も最初の診断を残します。
- 完了タイムアウトは変化後に発生する場合があります。既知の `sessionId`、`requestCompleted=false`、不明の送出回数を返し、再試行前に `lastOperation` を検査しなければなりません。起動を自動再生しません。既定のプロセス内 WGC/PrintWindow 取得には原生ハード取消を実装しておらず、TTL/解放清理が同期呼出し完了を待つ場合があります。自有 Worker の終了と観測済み exit/I/O 解放を原生 API 取消や WinRT/GDI 資源解放検証として報告してはなりません。閉鎖記録には容量上限があり、Runtime をまたいで保持しません。
- 作成/識別読戻しの後、`ResumeThread` 前に TTL と Runtime 閉鎖状態を再観測します。変化した寿命は `observation_cancelled` を返し、作成/Job の完了応答を保持して再開を阻止します。清理理由は `ttl_expired_during_admission` または `runtime_stopping_during_admission` です。この検査は先行する同期原生呼出しを強制キャンセルしません。

## 要件

- Windows 10 または Windows 11。
- Rust Edition 2024 対応ツールチェーン（`rustc` / `cargo`）および MSVC ビルドツール。
- Claude Desktop、Codex、またはその他の stdio 対応 MCP クライアント。

## インストール

```console
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- install-client --apply --profile desktop-auto
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- client-config-check --strict
```

`windows-control-dev install-client` は JSON `mcpServers` 設定のみを書き込み、`.toml` / Codex `config.toml` への書き込みを明示的に拒否します。Codex TOML の `[mcp_servers.windows-control-mcp]` 検査には `client-config-check --client codex` を使用してください。

## クライアント設定

JSON `mcpServers`（例: Claude Desktop）:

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

Codex TOML（`~/.codex/config.toml`）:

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "cargo"
args = ["run", "--quiet", "--manifest-path", "C:\\Path\\To\\windows-control-mcp\\native\\rust\\Cargo.toml", "--bin", "windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "desktop-auto"
```

ビルド済みの `windows-control-mcp-native.exe` を直接 `command` に指定し、`args = []` とすることも可能です。

## 設定項目

- `WINDOWS_CONTROL_MCP_PROFILE`: `manual`（既定）、`desktop-auto`、`input-auto`、`system-auto`、`dev-auto`。
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`: `audit.query` を明示的に有効化。
- `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1`: `isolation.session` を明示有効化します。`WINDOWS_CONTROL_MCP_ISOLATED_WORKER_BIN` は絶対原生 Worker 実行ファイルを任意指定します。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR`: ランタイム生成物ディレクトリを上書き。
- `WINDOWS_CONTROL_MCP_DOM_CDP_URL`（または `WINDOWS_CONTROL_MCP_CDP_URL`）: ループバック DOM/CDP エンドポイント（`http://127.0.0.1:...`）を指定。`WINDOWS_CONTROL_MCP_CDP_AUTO_DISCOVER=1` でループバック自動検出を有効化。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1`: Maa Mock プロバイダー検証を有効化。

## 受け入れ基準

2026-12-12（Asia/Tokyo）の 0.10.41 受け入れ記録。直列検証と明示的 debug バイナリを使用しました：

- Workspace/all-targets Clippy（`-D warnings`）と debug workspace build は `-j 1` で合格しました。`workspace-check` と `publication-check` は `issueCount=0`、lockfile は五 workspace package のバージョンだけを変更しました。パッケージ化/公開は行っていません。
- 修正前の core 二回帰と MCP 拒否一回帰は exit 101：`query.index:1.0` は 0 を選択し、null は検索に到達して `validation_failed` でなく `target_not_found` を返しました。修正後は focused core `2/2` と MCP `2/2`、完全実行の新 smoke 保持回帰が合格しました。整数/整数値 float、host-size 境界、拒否証拠を検査し、production 取得、物理カーソル sample、元の厳密 session assertion は未変更です。
- 完全直列 workspace run は exit 101：core `329/333`（原生失敗四件）、MCP `28/28`、agent `8/8`、dev `4/4`、smoke `19/19`。Owned-worker IPC の最終カーソル assertion も失敗し、制御 MCP stdio lifecycle 六件は合格しました。合格化のための原生再試行や assertion 緩和はありません。
- 背景 action case は `bg_input.rs:2233` の最初の click assertion で失敗しました。message 三試行/確認と完了 sequence は `dispatched=true`、`cursorPreserved=false`、`backgroundSafe=false`、前景保持、`verified=false`、`visualChangeObserved=null` を保持しました。この payload に正確なカーソル端点はなく、後続 action 段階は未到達です。遮蔽/最小化 matrix は `bg_input.rs:2602`、対象 pixel 復号前に失敗し、カーソル `(1129,715)` から `(1129,716)`、前景 `10617728` 保持、last-input ticks `278915796` から `278916671` を記録しました。最小化段階は未到達です。
- 所有 desktop 原生 probe は期待 title と赤/緑 marker 各 12,599 pixels を独立検証し、清理は closed、Job 活動 process 0、native/cleanup failure null を記録しました。最終 `control_tests.rs:289` 厳密カーソル assertion は `(1130,715)` から `(1130,716)` で失敗し、前景は保持しました。原生 UIA property event/Name 読戻しと native-wait は今回合格しましたが、過去失敗の帰属や修復を証明しません。
- OCR は `text="H ELLO"`、一一致、言語 `zh-Hans-CN`、`344×152` WGC/209,152 RGBA bytes、recognition/result 完了を観測しました。`ocr.rs:1004` assertion は `cursorPreserved=false`、`backgroundSafe=false` と前景保持を記録し、正確なカーソル端点はありません。OCR 清理は二試行/確認、WGC は五、`resourceReleaseVerified=false` です。後続 bounds assertion は未到達で、認識観測を厳密 OCR 受入れ合格としてはなりません。
- 元 IPC 安定 PNG は両方 `450×275`/495,000 RGBA bytes、hash `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7` です。RGBA 一致、RGB 閾値 1/alpha 差異 0、変更 bounds/最初の pixel null、原生不変 flag は一致しました。親カーソル保持は前 false/後 true、Worker 安全は未知で `backgroundSafe=false` です。最終 `owned_worker.rs:1334` カーソル assertion は `(1129,715)` から `(1129,716)`、前景 `10617728` 保持で失敗しました。title/赤緑 marker 各 12,599 pixels と Worker exit/I/O release は独立観測しました。
- IPC read-only 拒否は零送信、値/ListBox `[2,2]` 保持、RGBA/hash `ed4ed0a35bed88419aa22678853c3d923641d8ca616c5d76c35bb1dd2dc15462` 一致、RGB 差異 0、null bounds と親端点保持を記録し、未知 Worker 安全を昇格しません。Scroll は二試行/確認と期待 ListBox `0→2` 方向を独立検証し、Provider `verified=false` です。隔離 wake は復元と absolute bottom を独立確認しましたが、`wakeForegroundPreserved=null` で取得を阻止し、attempt/production false と `windowStateChanged=true` を保持しました。意図的な非 bottom は失敗読戻し/状態変化を保持し、別の後続取得は新 baseline を設定しました。`systemInputDispatched=false`、`desktopSwitchAttempted=false` と厳密 session/実 app/新鮮度受入れ false を維持しなければなりません。
- Core smoke `11/11` は明示 debug `--server-bin`、実バージョン 0.10.41 で合格し、`limit:5.0` 予算/count 5、未完了列挙/invalid limit 証拠を保持しました。Win32 smoke `13/13` の機能検査は実バージョン 0.10.41 で合格：対象限定 WGC 二枚は各 `432×266`/459,648 RGBA bytes、予算 67,108,864 bytes、marker 寸法と各 frame の共有 data/evidence 全 35 項目は独立一致しました。UIA 二検索は data/evidence `requestedIndex=0`、訪問 node 3、完了/found を保持しました。非零 index の実 window 選択は個別に実測していません。
- UIA Invoke は一試行/確認、`dispatched=true`、production `verified=false`、`visualChangeObserved=null` を保持し、新 `Name="Smoke Invoked"` と青から緑への 5,329 pixels は合成期待結果を独立検証しました。両 smoke 取得は `cursorPreserved=false`、`backgroundSafe=false`、`sessionObservationReason="user_session_changed_during_operation"`、前景保持、window 状態変化なしを記録しました。検索/Invoke の端点保持で unsafe 取得を上書きしてはなりません。PrintWindow fallback false、各清理は五試行/確認、`resourceReleaseVerified=false` です。機能 smoke 合格は厳密な非干渉受入れ合格ではありません。
- Core/Win32 MCP PID 14060/60128 は自然 exit 0、fixture PID 55192 は終了後 exit 1 を観測し、exit/I/O release を観測しました。三 PID、PNG 二枚、所有 temporary runtime は独立確認で不存在です。空きメモリは全 tests 後/debug build 前 8.41 GiB、Win32 smoke 前 9.2 GiB、最終確認 9.4 GiB、project 検証 process は 0 でした。導入済み MCP service は更新/終了していません。

2026-12-12（Asia/Tokyo）の 0.10.40 過去受入れ記録は以下に保持します。原生カーソル失敗三件は後続の合格 sample で上書きしてはなりません：

- Workspace/all-targets Clippy（`-D warnings`）と debug workspace build は `-j 1` で合格しました。`workspace-check` と `publication-check` は `issueCount=0`、Cargo は五 package の lockfile バージョンを同期しました。パッケージ化/公開は行っていません。
- 読取り専用カーソル/host DPI 対照を追加しました。先の focused run は `1/1` 合格：16 三点組、32 正規化端点、異なる正規化点 `(1130,715)`/`(1129,716)` の二点、隣接端点列の変化は一回です。各三点内のカーソル変化は 0、前景保持は全 16 組、last-input ticks 変化は 0 でした。この ticks 比較は各三点内だけを対象とし、列全体の入力不在を証明しません。raw host 座標は全 16 組で正規化座標と異なり、raw 例 `(904,572)` を物理ピクセルとして扱ってはなりません。context 読戻し/復元は合格し、入力送信、window 操作、取得、UIA 呼出しはありません。元の厳密な session assertion と production 取得は未変更で、診断合格は原因や修復を確定しません。
- 完全直列 workspace run は exit 101：core `328/331`（原生失敗三件）、MCP `26/26`、agent `8/8`、dev `4/4`、smoke `18/18`。Owned-worker IPC は今回最終受入れ記録まで到達し、制御 MCP stdio lifecycle 六件は合格しました。合格化のための原生再試行や元 assertion の緩和は行っていません。
- 背景 message case は後続取得に到達し、`bg_input.rs:2336` の session assertion で失敗しました。カーソルは前 `(1130,716)`、後 `(1130,715)`、last-input ticks は `277366609` から `277367234` です。遮蔽/最小化 matrix は `bg_input.rs:2602`、対象ピクセル復号前に失敗しました。前 `(1130,715)`、後 `(1130,716)`、ticks `277367234` から `277367531` です。両方で前景 `10617728` は保持され、matrix は最小化段階に到達していません。message/API 確認や取得返却を期待結果、厳密 session、最小化新フレーム受入れとして扱ってはなりません。
- 所有 desktop 原生 probe は `PrintWindow` と確認済み UIA Invoke で期待タイトルと赤/緑 marker 各 12,599 pixels を独立検証し、Provider `verified=false`、清理は closed/Job 活動 process 0 を記録しました。最終 `control_tests.rs:289` カーソル assertion は前 `(1130,716)`、後 `(1129,715)` で失敗し、前景は保持されました。原生 UIA property event/Name 読戻しと native-wait は今回合格しましたが、以前の失敗の原因/修復や原生 hard cancel を証明しません。
- IPC 安定フレームの原始 PNG 二枚は `450×275`/495,000 RGBA bytes、hash は共に `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7` です。raw bytes は一致し、RGB 閾値 1 と alpha 差異は 0、変更 bounds/最初の pixel は null、原生 unchanged-frame flag は一致しました。両 `PrintWindow` の親前景/カーソル比較は true ですが、Worker sample は未知で `workerBackgroundSafe=false`、`backgroundSafe=false`、Provider `verified=false` を保持しました。新鮮度や過去 hash 変化の原因は検証しません。
- Owned-worker IPC の最終親端点は両方 `(1130,715)`、前景は両方 `10617728` で、期待タイトルと赤/緑 marker は独立検証し、Worker exit/I/O release は観測しました。read-only 拒否は零送信、値/ListBox `[2,2]` 保持、RGBA 一致、前後 hash `ed4ed0a35bed88419aa22678853c3d923641d8ca616c5d76c35bb1dd2dc15462`、RGB 差異 0、null bounds を保持しました。semantic scroll は二試行/確認と ListBox `0→2` の期待方向を独立検証し、production `verified=false` です。未知 Worker 安全性は引き続き `backgroundSafe=true` を禁止します。`systemInputDispatched=false`、`desktopSwitchAttempted=false`、厳密 session/実 app 受入れ false を保持しなければなりません。
- 隔離 wake は今回対象を復元し absolute bottom を独立確認しましたが、`wakeForegroundPreserved=null` は引き続き取得を阻止しました。`captureAttempted=false`、`captureProduced=false`、`windowStateChanged=true` です。意図的な非 bottom 配置は降序確認、bottom 読戻し失敗、状態変化を保持しました。後続独立取得は新 baseline を設定し marker を検証しましたが、対象が最小化を維持した新フレームを証明しません。
- Core smoke `11/11` は明示 debug `--server-bin`、実バージョン 0.10.40 で合格し、`limit:5.0` の予算/count 5、切詰め/未完了列挙、invalid limit の未列挙/取得/送信/検証証拠を保持しました。
- Win32 smoke `13/13` の機能検査は実バージョン 0.10.40 で合格しました。対象限定 WGC 二フレームは `432×266`、各 459,648 RGBA bytes/67,108,864-byte 予算で、独立復号 marker 寸法は frame metadata と一致し、前後各 33 共有 data/evidence 項目は独立一致しました。UIA Invoke は一試行/確認、`dispatched=true`、production `verified=false`、`visualChangeObserved=null` を保持し、新 Name `Smoke Invoked` と 5,329-pixel の青から緑への変化は合成期待結果を独立検証しました。今回両取得/Invoke の前景/カーソル/安全比較は true、window 状態変化はありませんが、端点合格は連続保持、実 app 互換、0.10.39 の unsafe 後取得の修復を証明しません。PrintWindow fallback は false、各清理は五試行/確認、`resourceReleaseVerified=false` です。
- Core MCP は自然 exit 0、Win32 MCP は termination 試行/確認と exit 0、fixture は termination 確認と exit 1 を観測しました。各 exit/I/O release は観測し、PID 52684、18004、2824、PNG 二枚と所有 runtime の不在を独立確認しました。全 tests 後/debug build 前の空きメモリは 12.41 GiB、Win32 smoke 前は 10.05 GiB、両確認の本プロジェクト検証 process は 0 です。導入済み MCP service は更新/終了していません。

2026-12-12（Asia/Tokyo）の 0.10.39 過去受入れ記録は以下に保持します。core カーソル失敗五件、IPC 最終カーソル失敗、unsafe 後取得は未帰属で、今回の合格 sample による上書きを禁止します：

- Workspace/all-targets Clippy（`-D warnings`）と debug workspace build は `-j 1` で合格しました。`workspace-check` と `publication-check` は `issueCount=0`、Cargo は五 package の lockfile バージョンを同期しました。パッケージ化/公開は行っていません。
- 修正前の core 三件と MCP 二件の回帰は exit 101 でした。`limit:1.0` は 50 に変化、不正な明示 limit は列挙に到達し、原生 route/完了証拠は破棄され、schema 拒否には未列挙証拠がありませんでした。修正後は五回帰が合格し、整数/整数値 float の境界、省略既定値、Provider callback 前の拒否、data/evidence コピーと summary 保持を検証しました。production 取得 code と元の原生 session assertion は未変更です。
- 完全な直列 workspace run は exit 101、core `325/330`（原生五件失敗）、MCP `26/26`、agent `8/8`、dev `4/4`、smoke `18/18` です。独立 owned-worker IPC target も失敗、制御 MCP stdio lifecycle は合格しました。原生 test の再試行や元 assertion の緩和は行っていません。
- 範囲外 click case は `bg_input.rs:1904` で失敗、送信試行/確認 0、`dispatched=false`、`verified=false`、`visualChangeObserved=null`、Provider `cursorPreserved=false`、`backgroundSafe=false` を保持しました。物理カーソルは `(1130,715)` から `(1130,716)`、前景 `10617728` は同一です。遮蔽/最小化 matrix は `bg_input.rs:2602`、対象 pixel 復号前に失敗し、カーソル `(1130,716)` から `(1130,715)`、last-input ticks `275316671` から `275317453` でした。この run の対象 pixel は未検証、最小化段階は未到達です。今回と以前の 0.10.36/0.10.38 カーソル失敗は未帰属です。
- 専用 desktop 原生 probe は `PrintWindow` と確認済み UIA Invoke（Provider `verified=false`）で期待 title と赤/緑 marker 各 12,599 pixels を独立検証しました。清理は閉鎖状態と Job のアクティブ process 0 を記録しましたが、元カーソル assertion は `control_tests.rs:289`、`(1129,716)` から `(1129,715)` で失敗、前景は保持しました。原生 UIA property event/name 読戻しと native-wait は handler 除去に到達しました。wait は一致 wakeup 1、周期再検査 1、無関係 wakeup 1、明示 stop/TTL 取消を記録しました。最終カーソル assertion は `uia_events_live_tests.rs:859` と `:687`、それぞれ `(1130,716)` から `(1130,715)`、`(1130,715)` から `(1129,716)` で失敗、前景は保持しました。これらの中間結果は厳密な session 受入れや原生ハード取消を証明しません。
- 安定フレーム一致と元の不変フレーム assertion は合格しました。両元 PNG は `450×275` / 495,000 RGBA bytes、同一 hash `da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7` です。寸法/元 byte は一致、RGB threshold 1 と alpha 差異は 0、変更 bounds/最初の pixel は null でした。両取得は `PrintWindow`、親カーソル保持は前 false、後 true ですが、原生 Worker サンプルは不明、`workerBackgroundSafe=false`、`backgroundSafe=false`、Provider `verified=false` です。最終 IPC 証拠は `stableFrameComparison` と安全でないサンプルを保持しました。
- Owned-worker IPC は title/marker、semantic、読取り専用拒否、最小化回復/復帰、清理記録に到達した後、`owned_worker.rs:1334`、全区間カーソル `(1129,715)` から `(1130,715)` で失敗、前景 `10617728` は保持しました。期待 title/赤緑 marker は独立検証済み、Worker 終了/I/O 解放は観測済みです。読取り専用拒否は送信ゼロ、値/ListBox `[2,2]` 保持、RGBA/hash 一致、RGB 差異 0、null bounds、親 `cursorPreserved=true` を保持しました。scroll は別に `cursorPreserved=false` を記録し、不明 Worker 安全を上書きしていません。`systemInputDispatched=false` と `desktopSwitchAttempted=false` は明示的です。
- 分離復帰は対象を復元し、絶対底部を独立確認しましたが、`wakeForegroundPreserved=null` は取得を阻止し、attempt/production false と `windowStateChanged=true` を保持しました。意図的な非底部配置は降順確認、失敗した読戻し、状態変化を保持しました。別の後続 capture は新 baseline と marker の独立検証を行いました。対象が最小化したままの新鮮フレームを証明するものではありません。
- Core smoke `11/11` は明示 debug `--server-bin`、実バージョン 0.10.39 で合格しました。実 `limit:5.0` は予算/count 5、`route="win32-window-list"`、`truncated=true`、`observationCompleted=false`、`enumerationScope="visible_titled_top_level"` を保持し、四原生項目は data/evidence で一致しました。文字列 limit 拒否は `inputPath="$.limit"`、`route="none"`、未列挙/取得/送信/検証証拠を保持しました。列挙は `dispatched=false`、`verified=false`、`visualChangeObserved=null` を維持し、選択予算だけを検証し、完全発見や app 結果を証明しません。
- Win32 smoke `13/13` の機能検査は実バージョン 0.10.39 で合格しました。対象限定 WGC 二フレームは `432×266`、各 459,648 RGBA bytes、67,108,864-byte 予算、独立復号 marker 寸法一致です。前の共有 data/evidence 全 33 項目と後の全 35 項目は一致しました。PrintWindow fallback は false、各取得の清理は五試行/確認、`resourceReleaseVerified=false` です。UIA Invoke は一試行/確認、`dispatched=true`、Provider `verified=false`、`visualChangeObserved=null`、新 `Name="Smoke Invoked"` と 5,329-pixel の青から緑への変化は合成期待結果だけを独立検証しました。前取得/Invoke の前景/カーソル/安全比較は true ですが、後取得は `cursorPreserved=false`、`backgroundSafe=false`、`sessionObservationReason="user_session_changed_during_operation"`、前景保持と最小化状態変化なしを記録しました。機能 smoke 合格を非干渉受入れ合格として報告してはなりません。
- Core と Win32 MCP は自然終了 0、明示的 fixture 終了は 1、終了/I/O 解放を観測しました。記録 PID 62908、19320、52588 と両 PNG/owned runtime は独立検査で不存在でした。完全 tests 後/debug build 前の空きメモリは約 10.75 GiB、project 検証 process は 0 でした。インストール済み MCP service は更新/終了していません。

以前の 0.10.37 安定フレーム hash 変化（`da5f3d224052c0f5b8e51019cf5cbcb30e4a45a57bf67a2909891844ab0f51a7` / `5ef68c4d04f2492019b1e09f403670f4b6d7354616ee31581e11647e3cf7102a`）は今回未再現で、未帰属のままです。今回の元 pixel 一致は原因や修復を証明しません。

以前の 0.10.36 drag/遮蔽取得カーソル失敗は未帰属のままです。今回の session 端点変化と別の 0.10.37 安定フレーム hash 変化は、以前の原因や修復を証明しません。

以前の 0.10.33 読取り専用拒否後の断続的なフレーム変化報告は、未再現/未帰属のままです。今回の pixel 一致は原因や修復を証明せず、別の 0.10.37 安定フレーム不一致を読取り専用拒否 case の再現として扱ってはなりません。

安定フレーム受入れは、これらの取得済み寸法/byte の一致と原生変化フラグの一致だけを独立検証し、app 処理や新鮮度は検証しません。診断 `stableFrameComparison` は production `verified=true` を設定してはなりません。全テスト合格、カーソル/session/frame 失敗の修復、原生ハード取消や厳密な session/実アプリ受け入れとして報告してはなりません。`strictSessionAcceptancePerformed=false`、`realApplicationAcceptancePerformed=false`、`frameFreshnessVerified=false` を明記します。

独立した物理カーソル受け入れは、一時的な Per-Monitor V2 スレッド context 内で `GetPhysicalCursorPos` により両端点を読み、host context を復元しなければなりません。context 未正規化の `GetCursorPos` サンプルを物理ピクセルと表示してはなりません。owned-worker IPC は `cursorCoordinateUnits="physical_pixels"`、`cursorSampleDpiAwareness="per_monitor_v2"`、`cursorSamplingApi="GetPhysicalCursorPos"` を記録し、初期前景サンプルが取得できない場合は拒否します。API 名、同じ last-input ticks や単一の受動サンプルは座標正規化、連続保持や原因帰属を証明しません。production `SessionSnapshot` は既に Per-Monitor V2 物理カーソル scope を所有し、未変更です。

テスト専用 `passive-cursor-dpi-probe` は既存 production DPI scope を使い、正規化前/unaware host/正規化後の有界三点を 16 組記録します。両カーソル API 座標、前景サンプル、last-input ticks、context 読戻し/host 復元と正確な正規化端点/列の変化を保持します。raw host 座標は `hostRawCoordinateUnits="unverified_context_dependent_api_coordinates"` とし、物理ピクセルとして扱ってはなりません。test はカーソル読取りと DPI 進入/読戻し/復元の成功を要求しますが、カーソルや前景端点の静止は要求しません。入力送信、window 操作、取得、UIA 呼出しは行いません。Provider/ユーザーへの原因帰属、他 process 活動の除外、以前の修復宣言、厳密な session/app/新鮮度受入れ true を禁止します。元の厳密な session assertion と production カーソル取得は未変更です。

背景復帰回帰は絶対最下位の不一致と不明サンプルを保持し、既知の絶対最下位または実際の Shell の正確な隣接トポロジーだけを許可します。小さい非アクティブ原生窓で復元と末尾/次/前のハンドルを独立確認し、`Progman` クラス名を Shell 身元の代替にしてはなりません。両方の配置経路が未確認、降順失敗、前景不明/変化の場合、取得を引き続き阻止します。通常の MCP 証拠と自有 Worker 回答は両サンプルと選択境界を、後続失敗でも保持します。連続した Z オーダー安定性、最小化時の新鮮フレーム、実アプリ受入れを証明しません。

DOM-PNG 回帰は有界ループバックと小ファイルで、対象検証、要求書込み前/後の通信失敗、欠落データ、無効 Base64、無効/切断 PNG、ディレクトリ/ファイル書込み失敗を区別します。有効な最初のフレーム/ファイル往復と Runtime 証拠コピーは CDP 応答と別に確認します。PNG 復号は最初のフレームを読めても完全なストリームを必要とし、共有テンプレート復号も同じ要求を保持します。失敗は元のエラー、既知の復号フレーム情報、不明な原生ウィンドウ状態、セッションサンプルを保持し、再実行しません。実ブラウザー互換性、最小化時の新規フレーム、厳密なセッション安全を証明しません。

インライン PNG 回帰は小さい有効ファイルと小さい予算で、上限一致の Base64 往復、無効要求時の非 open、欠落ファイル、部分 read 失敗、一つの超過検出バイトを検査します。ローカル read 失敗でも DOM/Win32 取得、復帰、fallback、セッション証拠を保持し、取得出力が完了していても MCP 結果は失敗です。standard は出力推定超過でも全データを保持し、要約は準備診断を保持します。クライアント配信、実アプリ取得互換性、連続セッション安全を証明しません。

低並列・直列で以下の検証コマンドを実行します:

```console
cargo clippy --manifest-path native/rust/Cargo.toml --workspace --all-targets -j 1 -- -D warnings
cargo test --manifest-path native/rust/Cargo.toml --workspace --no-fail-fast -j 1 -- --test-threads=1
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 1
native\rust\target\debug\windows-control-dev.exe workspace-check
native\rust\target\debug\windows-control-dev.exe publication-check
native\rust\target\debug\windows-control-dev.exe smoke-run core
native\rust\target\debug\windows-control-dev.exe smoke-run install-rollback
```

Smoke の `--server-bin` は指定ファイルだけを使用しなければなりません。不在、読取り不能、ファイル以外のパスは MCP/フィクスチャ起動前に元の検査エラーを返し、他のバイナリ探索や Cargo へ切り替えません。省略時は自動探索を保持し、Cargo fallback は `-j 1` を使います。`core` と `win32-fixture` は初期化の `detail.serverVersion` に実際の `serverInfo.version` を記録し、クライアント/Workspace の版で代用してはなりません。Win32 フィクスチャはサーバー初期化成功後に作成し、`initialize` ステップを追加します。`stepCount` は実ステップ数を維持します。これらのプロトコル/ファイル検査は実アプリの取得、入力、セッション安全を証明しません。

各 smoke MCP クライアントは短命の I/O スレッドを一つ、1 スロットのコマンドキューを一つ保持します。要求書込みと応答待機の既定期限は 120000 ms です。応答行は存在する区切りを含め 16 MiB までとし、行バッファには追加の番兵 1 バイトまで読みます。timeout、EOF、読取り、JSON、ID の失敗は transport を停止し、後続要求を拒否して再送しません。エラーは method/ID、`requestQueued`、`requestWrittenAtFailure`、清掃後の `requestWritten`、`responseReceived`、`requestOutcomeUnknown` と清掃証拠を保持します。完全な要求書込みはアプリ処理や期待結果を証明しません。

通常の MCP 清掃はキューを切断し、自然終了に 250 ms の猶予を与えます。異常終了に猶予はありません。保持する子プロセスの終了要求/実終了と I/O スレッド解放は、共通の 5 秒観測予算を使い、保持した `processId` を報告します。終了要求の応答、終了照会/終了要求の失敗、スレッド panic は別に保持します。`core` と `win32-fixture` は明示的な `mcp.shutdown` ステップを含み、清掃完了を観測できなければ失敗します。成功経路のステップ数は 11 と 13 です。証拠は保持した子プロセスのみを対象とし、Cargo の子孫の終了を証明しません。GUI を使わない制御された stdio 回帰は、連続する 2 応答、無応答/部分行 timeout、EOF、不正 JSON、不一致 ID を確認します。アプリの効果や前景/カーソル保持は検証しません。

`win32-fixture` はサーバー初期化後に自有の非アクティブ対象とその owned 遮蔽ウィンドウを作成し、owner 関係、矩形包含、直上の Z 順序隣接ウィンドウ、対象プロセス/ハンドル識別を独立に確認します。前後の取得は信頼できる対象限定の WGC または明示的な PrintWindow 経路を使い、寸法の一致する復号可能なインライン PNG と期待するマーカー色遷移を必要とします。UIA 呼び出し確認、ボタン処理の受領通知、新たな期待 Button Name 読取り、期待画素遷移は別のステップです。後続の観測だけが合成フィクスチャの期待結果を検証します。PNG を重複せず、経路、送信、最小化状態、前景/カーソル、降格情報を報告に保持します。`verificationScope="synthetic-win32-button-name-and-marker"`、`realApplicationAcceptancePerformed=false`、`strictSessionAcceptancePerformed=false` を明記し、合格を厳密なセッション保持や任意アプリの互換性の証明としてはなりません。

フィクスチャは stdout 読取りスレッドを一つ、4 スロットの信号キューを保持し、信号行は 4096 bytes、待機期限は 5 秒です。清掃はキュー切断後に共通の有界プロセス/スレッド清掃を使います。初期化後の失敗は完了済みステップと失敗の `win32.failure` を保持し、`ok=false` の報告は終了コード 1 を返します。フィクスチャを生存させたまま MCP 清掃を先に試み、その後にフィクスチャを独立に停止します。MCP 清掃失敗でもフィクスチャ清掃を阻止してはなりません。Runtime 清掃はディレクトリ準備成功とプロセス清掃の観測を必要とし、通常の自有 `screenshots/shot_*.png` だけを事前検査して再帰削除しません。不明な項目は保持して失敗します。プロセス清掃未完了の場合、空 Runtime も保持結果を記録し、後続の `Drop` で削除してはなりません。準備失敗は `runtimePrepared=false`、`cleanupAttempted=false`、`runtimeRemoved=false`、`cleanupReason="runtime_not_prepared"` を返し、既存ディレクトリを削除または削除済みと報告してはなりません。

実機 Win32 フィクスチャは対象ピクセル、メッセージによる状態変化、子ウィンドウ間ドラッグの受信座標、ポインター/ホイール範囲外の送信前拒否、Ctrl+Alt の context、最小化中の無操作、最小化ポリシー、復帰失敗情報、フォアグラウンド/カーソル端点の厳密な保持を検証します。制御された回帰は符号付き座標境界、ドラッグ補間、最初/後続の拒否、実送信器を呼ばない識別変更、解放阻止、逆順解放、解放エラー、unwind、独立した送信/解放数を確認し、実アプリ受理を証明しません。セッション保持の検証には同時入力のないデスクトップ時間帯が必要です。失敗したアサーションは失敗として保持し、アイドル対照での入力観測のみから Provider が移動させたと断定してはなりません。部分チェックを全テスト成功として報告してはなりません。

所有する非表示 Win32 DPI フィクスチャは PMv2/DPI unaware のホストと対象、物理外枠/クライアント領域、Maa の最終クライアント行、子ウィンドウのヒットテスト、ポインター/ドラッグ/ホイール送信、ホストコンテキスト復元を確認します。受信側はネイティブ座標を独立に物理スクリーン座標へ投影します。制御された失敗テストは模擬復元失敗後も完全な送信と元の送信/解放エラーを保持し、完了メタデータが型付き送信進捗を上書きしてはなりません。これらを実アプリ互換性や厳密なフォアグラウンド/カーソル保持の合格証拠として扱ってはなりません。

所有する非アクティブ `PrintWindow` フィクスチャは制御された WGC 失敗と実際の対象描画を組み合わせます。メモリ側は PMv2/unaware のホストと対象、独立照会したネイティブ寸法、物理クライアントマーカー投影、完全な外枠、端の画素、元寸法/リサンプリング情報、ホスト復元を確認します。PNG 側は unaware ホストで両方の対象 awareness、出力寸法、投影したマーカー画素を別に検証します。純粋なリサンプリング検査はチャンネル順、不透明 alpha、恒等/拡大/縮小、最後の出力画素を確認します。`fixtureSessionObservation` は端点サンプルと比較を保持し、`strictSessionAcceptancePerformed=false` として厳密な実機セッション検証を代替しません。制御テストは空/上限超過の外枠を拒否し、取得/復元エラーと Provider の安全でない状態を保持します。実アプリ互換性、最小化復帰後の新規フレーム、分離実行を証明しません。

PNG 結果回帰は適用済み復帰後の最終復元、再最小化、サンプル取得不能を制御値でモデル化し、成功と後続失敗を検査します。過去の復帰項目を保持し、最終 `windowStateChanged` は端点サンプルから true、false、`null` を返します。実際の未知窓 Provider 呼出しは最小化状態を不明とし、未変更を捏造しません。ホスト端点保持で原生の安全でない状態や未知の復帰前景を上書きしてはなりません。MCP 取得証拠は最小化サンプル、方針、Z オーダー読戻しを保持し、PNG 画素を重複しません。結果テストは実アプリの再最小化挙動、復帰後の新規フレーム、連続セッション安全を証明しません。

ネイティブ UIA フィクスチャは完全な `IRawElementProviderSimple` と `WM_GETOBJECT` で自有の非アクティブウィンドウを公開し、実際のプロパティ変化と構造無効化の信号を発行します。消費側イベント、独立した期待 Name の読み取り、MCP 連番/ページング、重複登録の所有権、明示的削除、TTL を別々に確認します。ネイティブ待機は信号後の独立した期待状態読み取り、イベントを発行しない変更の定期再確認、無関係信号のタイムアウト、ページング信号の保持、stop/TTL 取消を確認します。host provider は `HostRawElementProvider` にのみ使用し、イベント発行の完全 provider として使いません。制御回帰は null 送信者/値の非格納、遅延 callback 取消、バッファの poison、容量、削除失敗/タイムアウト、最後の lease 解放、観測 clone が残る場合の取消、リアルタイム清理 health、受信/待機競合、信号の合流、受信なしの通知を検証します。MCP 信号は常に未検証であり、合成フィクスチャから WPF、WinUI、その他の実アプリのイベント網羅性を推定しません。

制御された配置回帰は API 応答、最終 ID の不変/不一致/不明、無操作時の読み出し競合、API 失敗後の観測変化を区別しなければなりません。要約証拠は照会 HRESULT とセッション情報を保持します。これらの回帰は実ユーザーのウィンドウを移動せず、実機のデスクトップ間移動対応を証明しません。

専用デスクトップの Win32 回帰は非入力デスクトップ受入れ、保持プロセスの識別/Job 読戻し、独立列挙したフィクスチャタイトル、容量、追加要求のない TTL、Runtime 解放、非ゼロ終了コードを検証します。ウィンドウのない補助スレッドが専用デスクトップを占有する場合、閉鎖は `0x800700AA`、`cleanupPending=true`、完了したプロセス清理を保持し、明示的再試行成功後も最初の失敗を残さなければなりません。解放済みハンドルは呼出元デスクトップを列挙しません。寿命フィクスチャは前景/カーソル端点と `strictSessionAcceptancePerformed=false`、`appInteractionPerformed=false` を記録し、アプリ操作や実アプリ互換性を証明しません。

専用デスクトップ原生 probe と独立 Worker IPC test は制御 Win32 の赤い marker を取得し、UIA `Invoke` を送出して、期待した変更タイトルを独立読戻しし、緑の marker を取得します。production IPC test は exec gate、Worker デスクトップ/Job/バージョン読戻し、外部対象拒否、PNG decoding、増分ハッシュ、Worker/I/O 清理も検証します。実際の取得経路は `PrintWindow` で、WGC の `GraphicsCaptureItem reported non-positive dimensions` を明示 fallback 証拠として保持します。期待結果は制御フィクスチャの範囲だけで検証し、Provider の `verified=false`、`realApplicationAcceptancePerformed=false`、`strictSessionAcceptancePerformed=false` を維持します。回帰は text 省略の IPC serialization と厳密な null 検査、起動失敗の非再生、同じ RGBA bytes で異なるフレーム寸法を検証します。非入力デスクトップの WGC 描画、最小化フレームの新鮮度、連続セッション安全、任意アプリ対応は証明しません。

不変フレーム IPC 検査は同じ原生取得から元 PNG を要求し、再取得や追加待機を行いません。`owned-stable-frame-comparison` は独立復号の寸法/RGBA byte 数、正確な byte 変化、RGB threshold 1 の差異、alpha 差異、最初の変更 pixel、route/最小化状態、別々の親/Worker session 観測を記録します。寸法が異なる場合、RGB/alpha 比較指標は null です。原生 frame 変化は復号した寸法または byte の変化と一致しなければならず、その後に元の不変フレーム assertion を実行します。両 assertion は緩和しません。最終 IPC 受入れに到達した場合は対照を保持します。この診断は frame 変化の原因、新鮮度や app 結果を証明しません。

IPC フィクスチャは標準 Win32 Edit、ListBox、読取り専用 Edit も提供し、初期化後に独立観測した可視状態を待たなければなりません。テスト専用コントローラは所有 PID/ウィンドウハッシュを照合し、同じ非入力デスクトップで有界 timeout の `WM_GETTEXT`、`LB_GETCURSEL`、`LB_GETTOPINDEX` を読み戻します。Unicode 書込み、空値設定、選択索引 `-1` から `2`、下方向スクロール位置の増加を、送出応答とフレーム変化から分離して検査します。読取り専用の拒否は送出原語ゼロ、元の値、直前フレーム基準を保持しなければなりません。各段階は親の前景/カーソル端点、Worker 原生の不明セッション観測、ウィンドウ/識別証拠を保持します。システム入力、デスクトップ切替、自動再試行は行いません。

読取り専用拒否回帰は、この制御 fixture の前後 PNG を独立復号し、寸法/完全 RGBA と Worker の変化フラグを比較します。元の無変化 assertion 前に `readOnlyFrameComparison` のハッシュ、経路、復号寸法/bytes、チャネル閾値 1 の RGB 差異と bounds、ListBox 状態、拒否送出と session 証拠を記録します。PNG データの重複、元の assertion の置換、一致画素を原因/修復証明と扱うことを禁止します。

ListBox フィクスチャは完全一致の `Item 02` より前に `Item 02 suffix` を配置します。隣接する標準 Static ラベルでコンテナ自身にも同じ `Item 02` Name を与え、一般 UIA `find` で独立に読み戻します。コンテナ選択は子孫を検索して索引 `2` を独立に読み戻し、コンテナ自身と先行する接頭辞一致項目を除外しなければなりません。完全一致項目のない `Item 0` は `target_not_found`、子孫範囲の診断、原語呼出しゼロを返し、選択/スクロール位置とフレーム基準を保持しなければなりません。`Item 03` の直接解決/選択は element 範囲と独立読戻しの索引 `3` を要求し、後続取得は画素変化を要求せず観測完了を確認します。述語回帰は一般部分文字列 selector の維持、厳密な大文字小文字、空白、Unicode 照合を別々に検査します。実アプリのリスト仮想化や選択互換性は証明しません。

制御された清理回帰はタスク所有の Worker I/O スレッドを保持し、有界停止をタイムアウトさせます。最初の閉鎖でも独立観測したフィクスチャプロセスを終了し、専用 Job 活動プロセス数ゼロを読み戻し、Worker 失敗とデスクトップ清理待ちを保持し、明示再試行後に閉鎖を完了しなければなりません。保持スレッドは合成フィクスチャであり、任意アプリの pipe 動作やアプリ操作を証明しません。

フレーム予算回帰は小さい上限を使い、メモリ負荷試験を行いません。境界一致、算術 overflow、実際の WGC item のプール作成前拒否、拡大した D3D11 フレームの回読前拒否、PrintWindow の両画素面、型付き WGC 拒否後の互換 fallback 禁止を検証します。制御された非アクティブ PrintWindow フィクスチャは分配を拒否して描画せず、WGC 失敗、復元済み DPI 範囲、前景/カーソル/ウィンドウ端点証拠を保持します。総メモリ上限や実アプリ受入れを証明しません。

制御された原生クリーンアップ回帰は、局所参照解放前の close、close 拒否、観測の poison、未試行時の未確認応答を検査します。合成 WGC フレームは、回読完了後のメモリ/PNG 受渡し禁止と互換 fallback 禁止、原生/予算エラーの元診断保持を検査します。合成 OCR 結果は認識完了と close 失敗後の受渡しを分離します。視覚/待機 consumer はクリーンアップ記録を保持し、未確認/変化済みセッション観測を安全成功や操作検証へ昇格させてはなりません。実アプリの解放、原生コールバック排出や厳密なセッション受入れを証明しません。

増分 Worker 回帰は有効な合成 32 MiB 画素面で実際の 16 MiB PNG 上限に達し、操作後識別失敗、Provider 取得失敗、無関係なセマンティック失敗、プロセス識別、十六項の保持上限を検証します。取得/識別失敗は元の診断と部分取得証拠を保持し、該当基準を消去し、復旧後に新しい基準を確立しなければなりません。実 IPC test の専用フィクスチャ制御は所有する非入力デスクトップを開き、PID/ハッシュを照合して最小化し、`report_only` 取得拒否と最小化維持を独立観測後、`SW_SHOWNOACTIVATE` で復元します。独立 inspect/タイトルと緑 marker の decoding は、復旧の `baseline_established`/`null` および後続フレーム不変とともに検証します。この制御側の状態変更だけでは Worker 復帰や最小化維持中の実時間描画を証明しません。

二度目の最小化 IPC 段階は Worker `background_wake` を明示的に要求します。独立読戻しは復元と非最前面トップレベル窓の最下位を確認し、`zOrderLowered=true` の API 応答と区別します。`wakeZOrderAtBottom=true` は原生サンプルを記録します。`wakeForegroundPreserved=null` は引き続き取得を阻止し、`minimized_wake_failed`、`captureAttempted=false`、`captureProduced=false`、`backgroundSafe=false` を `windowStateChanged=true` とともに保持します。親の前景/カーソル端点は保持され、`lastOperation` は状態と失敗を残します。別の既定 capture は `PrintWindow` で新しい基準を確立し、緑 marker を独立検証します。自有非入力デスクトップの可視・非アクティブ参照窓を使い、追加フィクスチャは `WM_WINDOWPOSCHANGING` で降順を無視します。呼出しは成功しますが、原生と後続の独立読戻しは最下位でないことを確認します。IPC は `zOrderLowered=true`、`wakeZOrderAtBottom=false`、適用済み復元、取得試行ゼロ、無効化基準、失敗回答を保持し、別の取得が新しい基準を確立します。自有デスクトップ原生回帰は両方の配置結果と清理を検査し、厳密なユーザーセッション受入れを主張しません。制御回帰は lease/降順/PNG/識別失敗後の適用済み復帰と、親観測による原生の安全でない状態の上書き禁止も検証します。隔離復帰と取得の同時成功、非入力デスクトップ WGC の新鮮度、連続セッション安全、実アプリ互換性は証明しません。

ワークフロー回帰は後続失敗までの呼び出し済み前置部分、元の Native／Budget エラー、失敗前に完了した送出、清理、false／不明のセッションサンプルを保持しなければなりません。二十個の数字受領記録キーは、ステップのトップレベル data を重複せず summary に残します。制御された MCP テストは standard／summary の失敗と成功リプレイを検証し、各テストは runtime ディレクトリを独占して自身の audit ファイルと空のディレクトリだけを削除します。アプリ効果やセッション保護を証明しません。

最小化画像解決フィクスチャは既知の赤い `12×12` PNG テンプレートを独立 encoding し、実際の `Runtime::run_tool("target.resolve")` を呼びます。既定方針は取得試行ゼロを返し、最小化維持を独立確認します。明示的復帰は data、evidence、target に取得／復帰／清理の証拠を保持し、フィクスチャは完全一致 score と client オフセット `(32,64)` の物理 bounds を独立確認します。実際の false／不明のセッションサンプルは変更しません。合成一致は Provider の `verified=true` を設定せず、厳密なセッション、実アプリ、フレーム新鮮度の受入れは未実施です。

| アプリ分類 | 遮蔽キャプチャ | 最小化対象 | 操作と検証の境界 |
| --- | --- | --- | --- |
| 合成 Win32 フィクスチャ | WGC 対象ピクセル回帰 | `report_only`、明示的 `background_wake`、ゼロ増分無操作 | メッセージ、子ウィンドウ間座標、クリック回数、再描画を確認。実機セッション検証には制御された入力環境が必要 |
| 専用非入力デスクトップのフィクスチャ | 制御対象は `PrintWindow` で取得。WGC 寸法は拒否 | 既定 `report_only` は最小化を維持。明示 Worker 復元を観測し、復帰時取得は原生前景不明で阻止 | 実 IPC/UIA Invoke、独立タイトル/marker/状態読戻し、識別/Job/デスクトップ確認、有界清理。復帰取得成功、実アプリ/連続安全は未検証 |
| WPF/WinUI を含む UIA アプリ | 対象 WGC 取得はアプリ単位で検証 | 復帰後の新フレームはアプリ単位で検証 | 公開 UIA パターンのみ。個別アプリの受入れは未検証 |
| ブラウザー/Electron/WebView2 | 選択ページの CDP または対象 WGC | ページ/ウィンドウの描画方針を検証 | 公開ループバック CDP エンドポイントが必要。実アプリ互換性は未検証 |
| 自己描画/DirectX アプリ | 対象取得はアプリ単位で検証 | 最小化維持中の新フレームは保証しない | アプリ API。明示 gate の専用 Worker は有界対象キャプチャ/UIA のみ。汎用私有入力は未実装、アプリ互換性は未検証 |

## コントリビューション境界

- 非公開・高影響ツールの能力ゲートと、ランタイムコードでの `clippy::unwrap_used` / `clippy::expect_used` / `clippy::panic` 禁止を維持してください。
- `AGENTS.md`、ローカルクライアント設定バックアップ、証跡ダンプ、秘匿情報、`target/` ビルド成果物はステージング・コミットしないでください。
- ユーザー向けコマンドや契約を変更した場合は、`README.md`、`README.zh-CN.md`、`README.ja.md` を同期更新してください。
