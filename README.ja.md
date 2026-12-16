# Windows Control MCP

[English](./README.md) · [简体中文](./README.zh-CN.md) · **日本語**

Windows Control MCP は、手元の PC で動くツールです。MCP 対応の AI アシスタントにつなぐと、指定したウィンドウの撮影、文字の読み取り、対応するボタンのクリック、結果の確認を頼めます。

たとえば、ブラウザーの後ろにエディターが隠れています。「エディターに『保存済み』と出ている？」と聞くと、ブラウザーを開いたままエディターの表示を確認できます。

最小化中に撮影を頼むと、既定では状態だけを報告します。復元を明示的に指定できます。バックグラウンドでは画面の更新を止めたり入力を受け付けなかったりするアプリがあります。

## セットアップ

Windows 10 または 11、Rust 2024 対応の Cargo、MSVC ビルドツール、stdio 対応の MCP クライアントが必要です。次のコマンドで本書に対応する開発ブランチをビルドします。

```powershell
git clone --branch codex/background-control-095 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
```

以下から設定を一つ選び、`command` を最後の行に表示された絶対パスに置き換え、クライアントを再起動します。JSON ではバックスラッシュを二つ重ねます。HTTP サービスの起動は不要です。

**Codex** · `config.toml`

```toml
[mcp_servers.windows-control-mcp]
command = 'C:\src\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
```

**Claude Desktop などの JSON 対応クライアント** · `mcpServers`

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

`windows-control-dev install-client` が書き込むのは JSON のみです。Codex の TOML は手動で設定し、`windows-control-dev client-config-check --client codex` で変更を加えずに確認できます。

## 最初のキャプチャ

まずは「開いているウィンドウを一覧にして。私が選んだウィンドウだけを撮影して。最小化されていたら、そのままにして教えて」と頼んでみてください。

1. `health` でバージョンとプロファイルを、`capabilities.list` で利用可能なツールを確認します。`data` を取得するには `evidenceLevel="standard"` を指定します。`summary` では省略されます。
2. `window.list` に `{"evidenceLevel":"standard"}` を渡します。対象を確認して `windowHandleHash` をコピーします。ウィンドウが作り直された場合は再選択します。
3. 以下の `WINDOW_HASH` を置き換え、`screenshot.capture` に渡します。この呼び出しはウィンドウの復元やキーボード、マウス入力を要求しません。

```json
{
  "windowHandleHash": "WINDOW_HASH",
  "minimizedStrategy": "report_only",
  "captureCursor": false,
  "includePixels": false,
  "evidenceLevel": "standard"
}
```

まず `structuredContent.ok`、`error`、`evidence` を確認します。`includePixels=false` でもローカルに PNG が生成される場合があります。`true` にすると `data.pngBase64` で画像を取得できます。Base64 に変換する前の PNG ファイルの上限は 16 MiB です。タイトル、画像、認識した文字には個人情報が含まれる場合があります。信頼できるデスクトップでのみ使用してください。

<details>
<summary>撮影に失敗した場合や代替画像が返った場合</summary>

`captureOutputCompleted=true` は PNG の保存が完了したことを示します。画像を応答に含める前に、サーバーはファイルサイズと、書き込み時と読み取り時の SHA-256 ハッシュを照合します。照合に失敗すると `captureOutputDelivered=false` を返し、画像を添付しません。

ネイティブと DOM のスクリーンショットで `includePixels=true` を指定すると、`foregroundPreserved` と `cursorPreserved` は取得開始前とインライン処理終了後のセッションを比較します。読み取りに失敗した場合も測定します。プロバイダーの観測結果が異なる場合は `providerObservation` に保持します。両区間で前面ウィンドウとカーソルが維持され、取得経路も安全な場合のみ `backgroundSafe=true` を返します。ウィンドウ状態の最終測定は画像取得の終了時です。

PNG の保存後にファイルのメタデータを読み取れない場合、`captureStage=output_metadata`、`captureOutputCompleted=true`、`captureOutputDelivered=false` を返します。取得済みの WGC ドライバー、ライフサイクル、枠線、カーソル設定、クリーンアップの情報を保持します。PrintWindow では元の寸法、再サンプリングの有無、記録済みの `wgcError` を保持します。

WGC が幅または高さが 0 以下のキャプチャ項目やフレームを拒否すると、`wgcError` に符号付きの幅と高さ（例 `0x0`）を含めます。ウィンドウの Z 順を下げた直後の読み取りで最小化が続いている場合、既存の具体的なエラーを優先し、なければその状態を `wakeError` に記録します。

- `inline_png_size_mismatch` はファイルが空か、サイズの一致を確認できなかったことを示します。`bytes` と `pngBytesRead` を比べてください。
- `inline_png_content_mismatch` はサイズが同じでも内容の一致を確認できなかったことを示します。照合の対象はファイルだけです。アプリが画面を再描画したか、操作を完了したかは確認できません。

別のウィンドウに覆われた対象も Win32 の可視性チェックを通過できます。対象の特定後、画像取得直前の確認に失敗すると、`window_not_visible` を返し、WGC と PrintWindow を呼び出しません。

PrintWindow に切り替える前に、元のウィンドウのスレッドとプロセスを再確認します。`visualTargetIdentityPhase=before_fallback` は、この段階で対象を確認できなかったことを示します。WGC の結果を残し、PrintWindow を使わずに停止します。操作前なら送信を中止します。操作後なら送信記録を残し、画面の変化は不明とします。

`worker_before_capture` は PrintWindow のワーカーが起動後、描画前に対象を見失ったことを示します。`printWindowFallbackAttempted=true` となり、新しい画像は取得できません。隔離デスクトップの `lastOperation` にもこの段階が記録されます。

PrintWindow の進捗通知または最終応答の識別情報が一致しない場合、`printWindowWorker.replyIdentityMismatch` に最初に不一致となったフィールド名を記録し、画像を返しません。`version` の場合は、キャプチャワーカーと呼び出し元のバージョンを確認してください。ローカルテストの前にデバッグ用の実行ファイルを再ビルドします。

PrintWindow がフレームを読み取った後、DPI コンテキストの復元や対象の再確認に失敗した場合、またはワーカーのデスクトップの後処理を確認できない場合は、画像を返しません。エラーには取得済みの `printWindowSourceDimensions` と `printWindowResampled` が残ります。`captureFrameReadbackCompleted=true` と `captureOutputDelivered=false` は両立します。

隔離キャプチャで `includePixels=true` を指定した場合、PNG エンコードに失敗すると `budget_exceeded` を返し、`pngBase64` を省略します。ワーカーの結果、外側の応答、`lastOperation` は `captureFrameReadbackCompleted=true`、`captureOutputDelivered=false`、`visualChangeObserved=null` を保持します。この対象の基準フレームだけを破棄し、次のキャプチャ成功時に再設定します。

`worker_after_readback` は、画素を読み取った後に元のウィンドウか確認できなかったことを示します。ワーカーは画像を破棄し、`captureFrameReadbackCompleted=true`、`captureOutputDelivered=false` とともにエラーを返します。

ウィンドウのキャプチャで `pngPlaceholder=true` の場合、ファイルには 1×1 の透明な代替画像だけが入っています。画像による検証からは除外してください。`pngDimensions` は PNG の実寸を示し、ウィンドウのサイズと異なる場合があります。代替画像の書き込みに失敗した場合、`pngPlaceholderReason` にフレームを取得できなかった理由が残ります。

画像の保存時にウィンドウのハンドル、スレッド、プロセスを照合します。対象を見失うと `target_not_found` を返します。`visualTargetIdentityPhase` を確認してください。`before_output` は書き込み前に停止したため、既存のファイルは変わりません。`after_capture` は最後の照合に失敗したことを示します。`captureOutputCompleted=true` ならファイルは保存済みです。画像は応答に含まれません。この画像は使わないでください。

</details>

## アプリと状態に応じた経路

| 対象 | 動作と制約 |
| --- | --- |
| 他のウィンドウの背後 | `screenshot.capture` は WGC と D3D11 を優先します。互換経路の `PrintWindow` は別プロセスで実行し、アプリ側の描画に依存します。画面の一部や前面のウィンドウで代用しません。 |
| 最小化中 | `report_only` は最小化を維持します。明示的に `background_wake` を指定すると、アクティブ化せずに復元し、Z オーダーの最下位に配置する処理を試みます。復元の結果と新しい描画の有無を確認します。 |
| ネイティブコントロール | `target.resolve` で対象を特定し、`action.interact` の `auto` または `semantic` で対応する UIA パターンを使います。書き込み後に値を読み取ります。 |
| セマンティック経路を利用できない場合 | 経路を選択できない場合は `semantic_route_unavailable`、UIA が操作に対応しない場合は `semantic_action_unsupported` を返します。いずれも `fallbackAttempted=false` で、ウィンドウメッセージやシステム入力は送信しません。 |
| ブラウザー | ループバックの CDP 接続先を設定して DOM 要素を指定します。ページの識別情報と操作後の状態を確認します。 |
| 独自描画のアプリやゲーム | WinRT OCR または PNG テンプレートで対象を探します。アプリと操作の組み合わせを検証した場合だけ `executionMode="background"` でウィンドウメッセージを送ります。信頼できない場合は停止し、専用 API や隔離デスクトップを検討します。 |

UIA 対象に対する `action.interact` の `click` は、`button` を省略するか `left` を指定した場合にのみコントロールの既定の操作を呼び出します。`auto` と `semantic` で `right` または `middle` を指定すると `semantic_action_unsupported` を返し、送信もフォールバックも行いません。

Win32 バックグラウンドメッセージと CDP では、`rightClick` の既定値は `right`、ボタンを使うその他のマウス操作の既定値は `left` です。明示した `button` が優先されます。プロバイダーの送信処理が失敗した場合も、予定した `button` が記録されます。送信の有無は `dispatched` で確認します。

`action.interact` に `targetId` を指定する場合、前後の空白を除いた ID が対象を識別できる必要があります。空文字列または空白のみの場合、`windowHandleHash` や座標を指定しても `$.targetId` で `validation_failed` を返し、復元、キャプチャ、送信は行いません。ウィンドウのみを指定する場合は `targetId` を省略します。

Win32 のバックグラウンドポインター操作で UIA、OCR、画像テンプレートの対象の中心点を使う場合、座標は画面上の物理ピクセルです。`coordSpace` を省略するか `coordSpace="screen"` を指定します。`coordSpace="client"` の場合はトップレベルウィンドウのクライアント領域を基準に `x` と `y` を指定します。両方を省略すると `$.coordSpace` で `validation_failed` を返し、復元、キャプチャ、送信は行いません。

Win32 バックグラウンドスクロールでは、`action.interact` は成功時も失敗時も解析済みの `deltaX` と `deltaY` を保持します。既定値は `(0, -120)` です。対象の検索失敗、最小化ポリシーによる拒否、画面の事前確認失敗でも予定値を保持します。予定値はホイールメッセージのキュー投入を示しません。試行数と確認数は `dispatchPrimitiveAttempts` と `dispatchPrimitiveAcknowledgements` に別々に記録します。

`action.interact` の UIA スクロールでは、非ゼロの軸は 1 つだけ指定できます。`deltaX` または `deltaY` の符号が方向を決め、`amount` は予定した小刻みな操作 3 回を示します。プロバイダーの失敗時にも元の増分、`direction`、`amount`、`timeoutMs` を保持します。応答を確認した回数は `dispatchPrimitiveAcknowledgements` に記録します。割合の変化だけでは全操作の完了や正確な移動距離を確認できません。

CDP スクロールの引数を解析した後は、失敗時も予定した `deltaX` と `deltaY` を記録します。正の `deltaY` は上方向を表し、CDP への送信時だけ符号を反転します。応答が失われると `dispatched=null` となり、送信結果は未確認です。再試行前にページのスクロール位置を確認します。CDP 入力呼び出しは、id が一致しエラーがなく `result` がオブジェクトである場合にだけ確認済みです。空のオブジェクトは有効です。result がない場合、null、または非オブジェクトの場合、入力とクリーンアップは未確認となり、未解放のボタンは `pendingReleaseCount` に記録されます。

オプションの旧 API `action.scroll` でも UIA プロバイダーの失敗時に要求した `direction`、`amount`、`timeoutMs` を保持します。予定回数と確認済みの回数 `dispatchPrimitiveAcknowledgements` は別々に記録します。

`SendInput` は現在のセッションに影響します。システム入力には `intrusive` 経路の明示的な許可が必要です。`intrusiveFallbackRequired` が返った場合は失敗の原因を確認し、自動的な権限拡大や再実行を避けます。

## 結果の読み方

たとえば「保存をクリックして」と頼みます。`dispatched=true` はクリックを送ったこと、`visualChangeObserved=true` は画面が変わったことを示します。保存できたかどうかは、エディターの保存状態を読み取って確認します。

<details>
<summary>操作、撮影、セッションの詳細項目</summary>

| フィールド | 確認できること |
| --- | --- |
| `route`、`captureRoute`、`captureReliable`、`degradedReason` | 実際の操作経路と取得経路、フレームの信頼性、機能が制限された理由。失敗時にも確認します。 |
| `evidence.provider` | `dom` が担当したブラウザーの画面取得や操作では、失敗時にも `dom` が残ります。画面取得の応答の最上位にある `provider=capture-router` は取得経路を選ぶツールを示します。 |
| `allBlackFrame` | 代替画像には判定対象のフレームがないため `allBlackFrame=null` です。黒画面の判定には RGB のみを使います。`print-window` が黒一色のフレームを返すと、取得経路を保持し `captureReliable=false` を記録します。黒一色でない場合も、対象ウィンドウと内容の更新を別途確認します。 |
| `dispatched=true` | プロバイダーが操作を送信しました。アプリ側の処理結果は別途確認します。 |
| `targetIdentityMatched=false` | メッセージの送信先が同じウィンドウまたはコントロールか確認できず、`backgroundSafe=false` を返します。メインウィンドウの最小化状態は別に記録します。 |
| `pendingReleaseCount` | ウィンドウメッセージまたは CDP で、キーやマウスボタンを離す操作の送信を確認できなかった件数です。1 件以上なら `backgroundSafe=false` を返します。再試行する前にアプリの状態を確認してください。 |
| `dispatchStage=before_dispatch` | 最小化ポリシーでバックグラウンド送信を止めた場合や復元後の確認に失敗した場合、送信試行は 0 回で `captureAttempted=false` です。すでに復元されている場合があるため `minimizedWakeApplied` を確認します。 |
| `verification.reason` | 基準フレームの取得後、バックグラウンド送信が `dispatched=null` の場合は比較を省略し、`action_dispatch_partial_or_unconfirmed` を返します。一部のメッセージがキューに入っている可能性があるため、再試行前に対象を確認します。 |
| `interactionPlan` | 解析済みの隔離操作では、応答と `lastOperation` に `operation` と `timeoutMs` を記録します。スクロールでは `direction` と予定回数 `units` も記録します。テキストとセレクターは含めません。確認済みの回数 `dispatchPrimitiveAcknowledgements` と独立した読み取り結果は別々に確認します。 |
| `dispatchStage`、`lastDispatchPrimitive` | 隔離環境の UIA 応答と `lastOperation` には、ワーカーが報告した送信段階と最後に試行したメソッドが残ります。`partial_or_unconfirmed` の場合は一部の操作が反映されている可能性があるため、再試行前に対象を確認します。 |
| `route`、`workerNativeRoute` | 隔離環境の応答と `lastOperation` は要求の経路とワーカーが報告した経路を分けて記録します。キューに入った撮影、検索、操作の要求に有効な応答がない場合、ワーカーの経路、送信、画面の変化は `null` となり、`backgroundSafe=false` を返します。再試行の前に対象を確認します。 |
| `workerRequestSubmitted` | 隔離環境での撮影、検索、操作の要求は最初に管理側が受け取ります。ワーカーへの送信キューに入れた場合は `true`、入れなかった場合は `false` です。管理側から応答がない場合は `null` です。キューに入っても操作が成功するとは限りません。 |
| `workerReady` | `startWorker` はプロセスの作成と Windows ジョブへの割り当てを記録します。両方に成功した後でも初期化に失敗することがあります。その場合は確認済みの回数を保持し、`workerReady=false` を返します。終了処理の結果は `workerCleanup` で確認できます。 |
| `cleanupAttempted`、`workerProcessHandleRetained` | 隔離セッションの終了に成功した後、最上位の `workerProcessHandleRetained=false` はセッションがワーカーオブジェクトを解放したことを示します。OS ハンドルの解放は別途検証していません。終了済みのセッションを照会したり再び閉じたりすると `cleanupAttempted=false` を返し、`workerCleanup` に前回の終了処理の観測結果を残します。前回の終了要求が未確認でも、照会と再度の終了要求では今回の送信試行回数はゼロで、`dispatched=false` と `partialDispatchPossible=false` を返します。 |
| `workerCleanup` | `workerExitObserved` はプロセスの終了を観測したかどうかを示します。`workerRequestThreadReleased` と `workerStderrThreadReleased` は要求処理と標準エラー読み取りの各スレッドのハンドルを解放したかどうかを示します。両方が真の場合にのみ `workerIoReleased=true` を返します。`workerRequestThreadPanicked` と `workerStderrThreadPanicked` は各スレッドの終了結果を取得するまで `null` です。両方のハンドルを解放しても、スレッドのパニックを初めて検出した終了処理は失敗します。再度閉じたときも `cleanupErrors` に失敗の記録を残します。 |
| `workerExitObservedBeforeJobCleanup` | 明示的に閉じるときは、準備済みのワーカーへの要求経路を切断し、ジョブの終了処理前に最大 250 ミリ秒待って終了を観測します。観測に失敗すると値は `null` になり、`workerPreCleanupWaitFailure` に原因を記録します。プロセスの終了処理後にスレッドの解放を確認します。 |
| `activeJobProcesses` | `activeJobProcessesBeforeClose` はワーカーの確認後に初めて取得したジョブの稼働プロセス数です。アプリを起動せず準備済みのワーカーの終了を観測した場合、残りの待機時間内にゼロ以外の値を再確認します。`activeJobProcessesBeforeTermination` に判定時の値を記録し、正の場合にジョブの終了を要求します。 |
| `workerCleanup` | `workerTerminationPreviouslyAcknowledged` は以前のワーカーへの直接終了要求が受理されたかを示します。受理済みなら再送せず、終了を引き続き確認します。`workerTerminationAttempted` と `workerTerminationAcknowledged` は今回の処理のみを示します。直接終了要求はプロセスとジョブの終了要求と合わせて `dispatchPrimitiveAttempts` と `dispatchPrimitiveAcknowledgements` に集計します。受理だけでは終了を確認できません。 |
| `owned-fixture-desktop-close` | テストの制御側は自身のデスクトップハンドルを閉じた結果を別途記録します。失敗時は `cleanup_retry` を最大 1 回実行し、最初のエラーを保持します。`desktopObjectDestroyed` は `null` のままです。 |
| `owned-capture-close` | `--capture-close-fixture` はテスト専用のネイティブウィンドウから基準画像を 1 枚だけ要求します。取得の信頼性を確認し、復号した PNG に赤いマーカーを検出した場合のみ `expectedMarkerVerified` が真になります。基準画像の `visualChangeObserved` は `null` のままです。`owned-session-close` は終了処理の結果を別途記録します。 |
| `wgcCleanup` | WGC は D3D デバイスプールの使用前に対象の寸法とフレームの上限を確認します。この段階で取得を拒否すると `primitiveAttempts` は 0、`apiAcknowledged` は `null` になります。隔離ワーカーは要求ストリームの終端でキャッシュした D3D 参照を解放します。プロセスの終了は `workerExitObserved` で別途確認します。 |
| `firstFailedCapture` | 画像の待機テストは、取得できた `wakeTargetIdentityPhase`、`zOrderLowered`、`wakeZOrderAboveShell`、`wakeZOrderBoundary`、`wakeSettledZOrder`、`wakeSettledMinimized`、`sessionObservationReason` を保持します。ウィンドウの復元や重なり順の確認だけでは、画像の取得やカーソル位置の維持を確認できません。 |
| `workerInitializationVerified` | 初回起動時の `workerRequestCompleted=true` は要求に対応する応答を受け取ったことを示します。初期化の確認に成功すると `true`、拒否または不一致なら `false`、有効な応答がなければ `null` です。`workerInitializationMismatch` に一致しなかった項目名が入ります。 |
| `uiaFailureStage`、`uiaSearchTiming` | 隔離環境の応答と `lastOperation` は検索の失敗段階と所要時間を保持します。`workerForegroundPreserved` と `workerCursorPreserved` はワーカーの観測結果をホストと分けて記録します。検索後にウィンドウの同一性を確認できない場合、応答から対象を除きます。 |
| `visualChangeObserved` | `true` は変化あり、`false` は変化を検出せず、`null` は比較不能です。アニメーションでも変化します。 |
| `observe.waitFor` | ウィンドウ ID は `windowHandleHash` または `query.windowHandleHash` に指定します。前後の空白を取り除いた後で ID が空の場合や、両方の ID が一致しない場合は、セッションの検索、画面の取得、ウィンドウの復元を行う前に停止します。 |
| `frame_changed` | `frame_changed` は各取得の前後にトップレベルウィンドウのハンドル、スレッド、プロセスを最初の対象と照合します。取得不能または不一致の場合は `target_not_found` で待機を終了し、`visualTargetIdentityPhase` に失敗した段階を記録します。`visualChangeObservedDuringWait` はそれまでの有効な比較結果を保持します。 |
| `older_wgc_composition` | `frame_changed` と指定ウィンドウの文字・画像の待機では、最新の有効な WGC 合成時刻を記録します。古い画像では認識を行わず、対象の有無も判定しません。それより古い画像は除外し、回数を `olderCompositionCount` に記録します。時刻が不明な場合や取得方法が変わった場合も記録は残ります。`frame_changed` では、取得経路が基準と異なり、合成時刻が記録済みの最新時刻より古い WGC フレームは `routeMismatchCount` と `olderCompositionCount` の両方に加算します。画素比較を省略し、理由を `capture_route_changed` と記録します。画素とサイズは最初の画像と比較します。操作後の画像が操作前より古い場合は送信結果を保持し、`visualChangeObserved=null` と `verified=false` を返します。 |
| `lastCompletedVisualObservation` | 文字や画像の確認で古いフレームを除外した場合や、確認に失敗した場合に、直近の完了した確認の要約があれば表示します。対象 ID、座標、認識した本文は含みません。待機の成功判定には使いません。その確認で取得した `printWindowSourceDimensions`、`printWindowResampled`、`wgcCleanup` も要約に含めます。 |
| `visualChangeObservedDuringWait` | `frame_changed` の待機中に一度でも有効な比較で変化を検出すると、画面が元に戻った場合やタイムアウト時も `true` です。有効な比較で変化が一度もなければ `false`、比較できなければ `null` です。期限内に条件を満たしたかは `conditionVerified` で確認します。 |
| `evidence.diff` | `frame_changed` は同じ経路・同じサイズのフレームで、いずれかの RGB チャンネルの差が `channelThreshold` 以上の画素を数えます。`changedRatio` が正なら変化を記録し、`minChangeRatio` 以上で比率条件を満たします。サイズ変更も条件を満たし、`resized=true`、`diff=null` を返します。 |
| `visualTargetIdentityPhase=after_wake` | `action.interact` は視覚確認が無効でも復元後、送信前にトップレベルウィンドウのハンドル、スレッド、プロセスを照合します。対象を確認できない場合は復元記録を残して `target_not_found` を返し、最終状態を不明として画像取得と送信を中止します。対象が一致しても、再び最小化された場合（`true`）または状態が不明な場合（`null`）は、`windowMinimizedAtWakeRecheck` を最終状態と分けて記録し、`minimized_wake_failed` を返して画像取得と送信を中止します。 |
| `visualTargetIdentityMatched`、`visualTargetIdentityPhase` | `verifyVisualChange` では各画像の取得前後にトップレベルウィンドウのハンドル、スレッド、プロセスを照合します。どちらの画像も確認済みのハンドルから直接取得します。取得中に対象を見失った場合は読み取りの進捗を残し、破棄した画像に `captureOutputDelivered=false` と `captureReliable=false` を記録します。基準画像の取得時に不一致や取得不能があれば送信を中止し、画像取得の診断を `evidence` に残します。送信後に対象を見失った場合は送信結果を保持し、`verification` に理由を記録して `visualChangeObserved=null` とします。同一スレッドでのハンドル再利用や確認後の変化は検出できません。 |
| `target_minimized_during_baseline`、`windowMinimizedAtBaselineRecheck` | `verifyVisualChange` が有効な場合、基準画像の取得で `minimized_no_frame` が返るか、取得終了時または対象ハンドルの再確認時に最小化を検出すると、Win32 バックグラウンドメッセージの送信を中止します。`verification` に基準画像の取得記録を残し、再度の復元は試みません。再確認後の状態変化は防げません。 |
| `message_coordinate_out_of_range` | 画面座標を使ったバックグラウンドスクロールでは、移動量がゼロでない場合、x と y はともに −32768 から 32767 の範囲に収めます。事前確認で範囲外と判定すると、復元、画像取得、メッセージ送信を行わず、`visualChangeObserved=null` と `verified=false` を返します。 |
| `message_wheel_delta_out_of_range` | Win32 のバックグラウンドホイール操作では、画面座標でもクライアント座標でも `deltaX` と `deltaY` はともに −32768 から 32767 の範囲に収めます。片方でも範囲外なら両軸の値を保持して `validation_failed` を返し、復元、画像取得、両軸の送信を行いません。UIA と CDP にはそれぞれのスクロール規則が適用されます。 |
| `windowHandleHash` | `target.resolve`、`automation.step` の `resolve`、`screenshot.capture`、`action.interact` は識別子を比較するときに ASCII の大文字と小文字の違いと前後の空白を無視します。指定先が異なる場合は復元、撮影、操作の送信前に停止します。DOM 要素を探す場合は `query` の内外ともにウィンドウ識別子を指定できません。ページの選択には `query.pageId`、`query.pageUrl` または `query.pageTitle` を使います。 |
| `enumerationComplete`、`searchComplete` | `observe.waitFor` でウィンドウの出現や消失を待つとき、全件を列挙できても検索に必要な項目を取得できない場合があります。他の条件で候補を除外できず、一致するウィンドウも確認できなければ、`provider_unavailable`、`searchComplete=false`、`conditionVerified=false` を返します。`degradedReason` は最初に取得できなかった項目を `window_title_unavailable`、`window_class_name_unavailable`、`window_process_name_unavailable` のいずれかで示します。 |
| `titleReadComplete`、`titleFilterComplete` | `window.list` はタイトルがバッファを満たすと 1 回だけ再取得します。読み取りに失敗した場合やタイトルが UTF-16 で 65,535 コード単位を超える場合は `titleReadComplete=false` になります。無題のウィンドウを除外する際、タイトルを取得できない候補を省くと `titleFilterComplete=false`、`observationCompleted=false` になります。差分観測ではこれを根拠にウィンドウが閉じたとは判定しません。 |
| `verification.observationCompleted` | `true` は操作前後の画像を比較できたことを示します。比較に失敗した場合や省略した場合は `false` です。メッセージを送ったかどうかは `dispatched` で確認します。 |
| `verification.changeRatioMet` | `action.interact` のバックグラウンドメッセージで `verifyVisualChange` を有効にすると、いずれかの RGB チャンネルの差が 16 以上の画素を数えます。比率が `verifyMinChangeRatio` 以上なら `true`、未満なら `false` です。サイズ変更時や比較不能時は比率を算出しません。しきい値に達しても操作結果は未検証です。 |
| `verified`、`valueVerified`、`conditionVerified` | 検証範囲はツールごとに異なります。読み戻した値の一致はその時点の値を確認します。保存の成否は別途確認します。 |
| `valueChangeObserved`、`expectedValueObserved` | オプションの `action.setValue` は、ウェブページへの入力前と同期イベント処理後に同じ入力欄を確認します。元の値が正しければ順に `false` と `true` です。対象はページ内に残り、`autocomplete` が空、`on`、`off` のテキスト欄と複数行の入力欄です。比較できない場合は両方が `null` で、`valueVerified=false` です。読み取った文字列は返しません。 |
| `selectionChangeObserved`、`selectionVerified` | 1 つ目は対象項目の選択状態が変わったか、2 つ目は読み戻した時点で選択を確認できたかを示します。すでに選択済みなら順に `false` と `true` になります。UIA は `SelectionItemPattern.Select` で選択を確認します。`InvokePattern` は変化のみを記録します。 |
| ウェブページの `action.select` | 有効な単一選択の HTML `select` を指定し、項目の `value` を正確に渡します。該当する項目がない場合、値が重複する場合、項目が無効な場合は元の選択を保ちます。ページが項目を置き換えると、`itemSelectedAfter` は `null`、`selectionVerified` は `false` になります。 |
| `expansionChangeObserved`、`expansionVerified` | UIA の `ExpandCollapsePattern` による呼び出しでは、葉ノードと状態不明の項目には操作を送りません。応答があり、展開後または折りたたみ後の状態が期待値と一致した場合のみ検証に成功します。 |
| `windowState` | Win32 の画像取得前の状態（`minimized`、`visible`、`hidden`）。要約と取得後のエラーにも記録し、未観測の場合は省略します。最終的な最小化状態は `windowMinimizedAfter` で確認します。 |
| `minimizedWakeAttempted`、`minimizedWakeApplied`、`windowStateChanged` | 復元の試行、実際の復元、前後の最小化状態の差をそれぞれ記録します。 |
| `wakeObservationScope` | 画面の変化、文字、画像の待機中は、それまでの復元の試行を記録します。直近の確認で復元を要求しなかった場合は `latest_wake_preflight`、復元を試みた場合は `latest_recorded_wake_attempt` です。通常の画像取得ではこの値を維持します。 |
| 画像取得を伴う待機中の `background_wake` | 画面の変化、文字、画像の待機中は、復元直前にウィンドウのスレッドとプロセスを画像取得の対象と照合します。どちらかが変わった場合や取得できない場合は、復元と最背面への移動を省略します。 |
| `windowStateChangeObserved` | 復元を確認した場合、または採取中に最小化を確認し、その採取の開始時か終了時に最小化されていなかった場合は、`minimizedWakeApplied` が `false` でも `true` になります。`windowStateChanged` は待機の最初と最後だけを比較し、同じなら `false`、どちらかが不明なら `null` です。 復元前の確認で同じ対象がすでに復元されており、その取得の開始時か終了時に最小化されていた場合、`windowStateChangeObserved` は `true` になります。その採取では `minimizedWakeAttempted=false` と `minimizedWakeApplied=false` を記録します。復元の原因は不明です。 |
| `postWakeWindowIdentityVerified` | 専用の非入力デスクトップでは、復元直前に元の対象のスレッドとプロセスを照合します。復元前と撮影前には、デスクトップの確認後にセッションの有効期限を再確認します。復元後かつ撮影前の対象確認の結果を撮影記録と `lastOperation` に残します。`null` は確認結果がないことを示します。前面ウィンドウやカーソルの観測値が欠ける場合、安全性は確認できません。 |
| `wakeZOrderBoundary`、`wakeSettledZOrder` | 前者は最背面への移動直後の位置を記録します。復元後、共有デスクトップと専用デスクトップは 50 ミリ秒待って再確認します。後者は再確認時の `atBottom`、`aboveShell`、`boundary` を記録します。どちらも最背面か、最背面の Shell ウィンドウのすぐ手前にあることが必要です。再び最小化された場合や位置を確認できない場合は画像取得と送信を中止します。専用デスクトップのセッションが期限切れになると撮影を中止します。 |
| `wakeSettledMinimized` | 50 ミリ秒後の再確認時に最小化されているかを、最終サンプルとは別に記録します。再確認時に対象の同一性を確認できない場合は `null` を返します。再確認を実行しなかった場合はこの項目を省略します。 |
| `wakeForegroundPreserved`、`wakeCursorPreserved` | 共有デスクトップでは復元後に前面ウィンドウと物理カーソルの位置を復元前の値と比較します。最初の確認に成功した場合は 50 ミリ秒後に同じ基準で再確認します。いずれかが `false` または `null` なら画像取得とメッセージ送信を中止します。変化の原因や観測間の一時的な変化は判定できません。 |
| `wakeTargetIdentityMatched`、`wakeTargetIdentityPhase` | 最小化を検出すると、復元直前にウィンドウの所有元を再確認します。ここで確認に失敗すると `before_wake` と `minimizedWakeAttempted=false` を返し、復元と最背面への移動を省略します。復元時に対象ウィンドウのスレッドとプロセスを照合し、最後の確認段階を記録します。不一致 (`false`) と取得不能 (`null`) は画像取得と送信を中止します。復元確認時に対象を見失うと `minimizedWakeApplied` は `null` になります。`after_settle` で見失った場合は確認済みの復元を記録し、最終状態は不明とします。同一スレッド内のハンドル再利用や確認後の変化は検出できません。 |
| `captureCursorRequested`、`wgcCursorSettingAcknowledged` | `captureCursor` は WGC 専用です。OCR、テンプレート照合、画面変化の待機ではカーソルの除外を要求します。設定 API が成功した場合は `true`、失敗した場合は `false` と `wgcCursorSettingError`、未呼び出しの場合は `null` を返します。最終経路と画像内のカーソルは別途確認します。 |
| `wgcFrameTiming.withinCaptureInterval` | WGC がフレームを受け取ると、`true` は今回の取得中に Windows が画面を合成したことを示します。`false` は合成時刻が取得期間外、`null` は判定不能です。理由は `reason` に記録します。`captureReliable=true` でもアプリの再描画は未確認です（`applicationRedrawVerified=false`）。PrintWindow に切り替えた場合、この時刻は先に受け取った WGC フレームだけに適用されます。 |
| `wgcCursorSettingFailureCount`、`lastWgcCursorSettingError` | 画面変化の待機と指定ウィンドウの OCR・テンプレート照合の待機では、`observe.waitFor` が設定の失敗回数と直近のエラーを保持します。未呼び出しは数えず、後で成功しても累計は変わりません。 |
| `wgcErrorCount`、`lastWgcError` | `frame_changed` と指定ウィンドウの OCR・テンプレート照合の待機では、`observe.waitFor` が `wgcError` に文字列を持つサンプルを数えます。PrintWindow への切り替えに成功した場合も含みます。後で成功しても累計と直近のエラーを保持し、現在のフレームの取得経路と信頼性は個別に報告します。 |
| `foregroundPreserved`、`cursorPreserved` | `observe.waitFor` の最上位フィールドは呼び出し前後の前面ウィンドウとカーソルを比較します。`foregroundChanged` と `pointerMoved` がある場合は同じ時点を比較し、片方でも観測値が欠けていれば `null` を返します。前後が一致しても途中の変化は否定できません。 |

UIA、画面変化、指定ウィンドウの OCR・テンプレートの待機では、各観測の結果も個別に集計します。UIA の `lastObservation` は該当する検索時の観測値を保持します。集計結果が呼び出し前後の比較と異なる場合は `providerObservation`（プロバイダーの記録がすでにある場合は `waitObservation`）を確認します。一度でも変化を観測すると `false`、変化が観測されず欠測があれば `null`、すべての観測で維持された場合のみ `true` を返します。

単一のスクリーンショットでは `dispatched=false`、`visualChangeObserved=null`、`verified=false` を返します。取得の試行は `captureAttempted`、最小化からの復元は `minimizedWakeApplied` で確認します。

</details>

### 条件の成立を待つ

`observe.waitFor` で文字、テンプレート、UIA 要素、ウィンドウに関する条件を待ちます。継続的な観測では `observe.start` でセッションを開始し、`observe.snapshot` で更新、`observe.events` で差分を取得し、最後に `observe.stop` を呼びます。`includeUiaEvents=true` で対象を購読した場合も通知後に状態を読み取ります。

`observe.events` は現在のページに含まれる過去のフレーム観測値を `evidence.frameReceipts` に返します。最上位の前面ウィンドウとカーソルの観測値は今回の読み取りに対応します。WGC の解放処理が失敗した場合、`summary` は `wgcCleanup` に `errorsCount` を保持し、`standard` は各リソース名と HRESULT を保持します。取得に失敗した場合も、入れ子の `frameObservation`、フレームイベントとその記録に `dispatched=false` と `verified=false` を記載します。明示的に要求した復元は別途記録します。

`observe.events` は要求されたページのウィンドウおよび前面ウィンドウのイベントオブジェクトも、イベントの `seq` をキーとして `evidence.windowReceipts` に返します。対象は前面ウィンドウの変更、観測、取得不能の記録、ウィンドウの出現、観測、終了、タイトル、最小化状態、境界の変更、境界の観測と取得不能の記録、および破棄されたウィンドウ観測です。ネイティブイベントの読み取りに失敗した場合、エラーはキャッシュにある要求ページのウィンドウ記録とカーソル境界を保持します。`summary` はスカラー値と入れ子のオブジェクトを保持し、長い文字列と配列には共通のプレビューと件数の規則を適用します。

`observe.snapshot` は今回の差分に含まれるウィンドウイベントを同じフィールドに保持し、画面取得やその後のネイティブイベントの読み取りに失敗した場合も保持します。差分のないキャッシュ済みスナップショットとウィンドウイベントのないページでは `windowReceipts` を省略します。各イベントは `verified=false` を保持します。最上位の前面ウィンドウとカーソルの観測値は今回の読み取りを表し、過去の `active_window_changed` イベントやアプリケーションの期待結果を検証した記録として解釈してはなりません。

<details>
<summary>待機条件、タイムアウト、後処理</summary>

UIA 検索は `captureRoute=none`、`minimizedWakeAttempted=false`、`dispatched=false`、`visualChangeObserved=null`、`verified=false` を返します。検索時に記録された `requestedIndex` と `uiaSearchTiming` は `observe.waitFor` の結果にも含まれます。

`condition="uia_toggle_state"` では `expectedToggleState="off"`、`"on"`、`"indeterminate"` のいずれかを必須とし、他の条件ではこの引数を拒否します。対象ウィンドウは `windowHandleHash`、`query.windowHandleHash` またはネイティブセッションから指定します。状態を読むたびに新しい UIA automation を作成し、検索で要素を特定し直して `CurrentToggleState` を読みます。復元、画面取得、入力送信は行いません。既定は一定間隔のポーリングです。明示的な `sessionId` はネイティブ UIA イベントによる起床と定期的な再確認を再利用し、通知だけでは条件は成立しません。

`toggleState` の一致は `conditionVerified=true` だけを確定し、`verified=false`、`dispatched=false`、`visualChangeObserved=null` を保持します。先行するクリックの検証、原因の確定、即時応答の変更は行いません。`toggleStateObservation` は `method`、`readAttempted`、`readCompleted`、`rawState`、`hresult`、`error`、`elapsedMs` を保持します。待機全体を元のトップレベルウィンドウのハンドル、スレッド、プロセスに固定し、各状態読み取りの前後で照合して `uiaStateIdentityScope`、`uiaStateIdentityPhase`、`uiaStateIdentityMatched` を保持します。

読み取り失敗、未知の状態、`TogglePattern` の欠落、識別情報の変更は、再試行やフォールバックなしで直ちに待機を終了します。検索が完了して要素が見つからない場合と、有効な状態が期待値と異なる場合は待機を続けられます。同期 COM は全体の期限を超える場合があり、期限後の一致は成功にできません。

`uiaSearchTiming.windowLookupMs` はウィンドウの検索時間、`elementFromHandleMs` はハンドルから UIA 要素を取得する時間を記録します。実行しなかった処理には `null` を返します。両方の処理に同じ検索期限を適用し、ウィンドウ検索で期限に達した場合は UIA 要素の取得を省略します。すでに開始した同期呼び出しは期限を過ぎてから戻る場合があります。`traversalDeadlineOperation` は処理前後の観測時刻が期限をまたいだプロパティの読み取り操作またはツリーの移動操作を記録します。該当する観測がなければ `null` を返します。

`uiaFailureStage` はルート解決、ウォーカー初期化、走査、対象の読み取りのどの段階で失敗したかを示します。検索期限に達すると `timeout` を返し、要素の有無は確定しません。検索時間には COM 初期化と対象の読み取りを含めません。実行中の同期呼び出しは中断できません。

ネイティブ UIA の購読が期限切れまたはキャンセルになると、待機は `observation_cancelled` と `conditionVerified=false` を返します。中断前の `lastObservation` から中断後の不在は確定できません。

`uia_present` の待機に成功すると、返された `targetId` を `action.interact` の `auto` または `semantic` モードで使用できます。UIA が無効な ID を返した場合、待機または `target.resolve` は `uia_target_id_missing` を報告し、対象を保存しません。

単発の文字認識と画像検索では、撮影前後にウィンドウのハンドル、スレッド、プロセスを照合します。対象が変わった場合や確認できない場合は画像を破棄し、`target_not_found` を返します。`visualTargetIdentityPhase` は照合に失敗した段階を示します。待機中も撮影のたびに照合します。対象を見失うと `conditionVerified=false` を返し、`text_absent` や `image_absent` も成立しません。

OCR の `ocrRecognitionAttempted` は `RecognizeAsync` の呼び出し、`ocrRecognitionCompleted` は認識結果の読み取り完了、`ocrResultDelivered` は照合処理への引き渡しを示します。画像取得に失敗すると 3 項目とも `false` です。ネイティブリソースの解放に失敗すると、読み取り済みの結果も引き渡しません。

パスを確認したシステム OCR モジュールはプロセス終了まで保持します。ビットマップとデータライターは呼び出しごとに閉じます。幅または高さが `ocrMaxImageDimension` を超えると、画素変換前に `ocr_image_dimension_exceeded` と実寸 `ocrImageDimensions` を返します。自動縮小や切り抜きは行いません。

OCR の単語範囲は元の小数矩形を外側に丸めます。左・上の端を切り下げ、右・下の端を切り上げてから幅と高さを求めます。行範囲は各単語範囲を囲みます。`frameBounds` はフレーム画素、`bounds` はキャプチャ原点を加えた画面画素です。この範囲は入力操作の結果を検証しません。

OCR は候補を一致度順に並べ、`query.occurrence` で選択します。既定値 `0` は先頭です。単語と、その単語だけを含む同じ文字列・同じ範囲の行は 1 件として数えます。より広い行は別の候補になります。`text_absent` は指定した順位を調べます。`matchCount=1` でも 2 件目（`occurrence=1`）は存在しません。一致が 0 件であることを確認する場合は `0` を指定します。

`target.resolve` が文字または画像を見つけると、`data` と `evidence` に検索・キャプチャ経路、`dispatched=false`、`visualChangeObserved=null`、`verified=false` を返します。対象 ID がない場合は `visual_target_id_missing` を返し、対象を保存しません。

画像の待機では PNG を一度だけデコードします。待機中に `templatePath` のファイルを置き換えたり削除したりしても、同じ画像で比較を続けます。テンプレートを変更するには、新たに待機を開始します。テンプレートの読み込みやデコードに失敗すると `minimizedWakeAttempted=false`、`captureAttempted=false`、`conditionVerified=false` を返します。

`observe.start` の有効期間 `ttlMs` は最初のウィンドウ一覧を取得する前から数えます。UIA の登録中やセッションの保存時に期限が切れると `timeout` と `sessionStored=false` を返します。`registrationOutcomeUnconfirmed=true` は登録結果の応答が届いていないことを示します。再試行する前に `nativeUiaEvents` で解除状況を確認してください。コールバックの停止後も Windows がハンドラーを削除中の場合があります。

最初のハンドラー追加を試みる前に登録が失敗した場合、キュー内の終了要求を後で処理しても `registrationState` は `failed` のままです。`pendingHandlerCount` と `cleanupAttempts` はゼロです。登録結果が未確認の場合は引き続き解除を要求します。追加を試みた後は、全件の解除を確認すると `closed`、未解除のハンドラーが残ると `cleanup_failed` を返します。

ウィンドウ一覧の取得に失敗した場合、`windowEnumerationAttempted=true` は取得を試みたことを示します。`observe.start` はセッションの作成も UIA の購読も行いません。`observe.snapshot` と `observe.events` はキャッシュの更新、イベントの取り出し、ウィンドウの復元、画像取得を省きます。`captureRoute=none` は画像取得が始まっていないことを示します。

`refresh=false` でも両方の読み取りで購読中の UIA 通知を取得します。`uia_property_changed.property` は `name`、`enabled`、`offscreen`、`value`、`toggleState` のいずれかを報告し、条件の確認には独立した状態の読み取りを必要とします。取得に失敗した場合は、`windowRefreshApplied` でウィンドウ概要の更新有無、`nativeEventBufferDrained` で今回のキューの読み取り有無を確認します。セッションが無効な場合は作り直します。

`observe.snapshot` の `includeFrameDiff=true` は同じウィンドウと取得経路のフレームを比較します。取得前後にハンドル、スレッド、プロセスを照合し、対象を確認できない場合は取得に失敗した段階を `visualTargetIdentityPhase` に記録します。初回、経路変更時、並行処理による基準対象の変更時には基準を設定し、`visualChangeObserved=null` を返します。

復元は必要な回ごとに明示します。ウィンドウの一覧を取得した後、セッションを再確認します。この時点で停止済みまたは期限切れなら、復元と画像取得を省きます。確認後にセッションを停止しても、許可済みの取得は完了する場合があります。`observation_session_unavailable` が返ったら、`evidence.frameObservation` で実行済みの取得や復元を確認してください。

新しいフレームが先に反映された場合、古いサンプルは `stale_observation` と `baselineUnchanged=true` を返します。取得に失敗した場合は元のエラーも返します。別の対象への取得失敗では現在の対象の基準を維持し、`baselineReset=false` とサンプルの順序時刻を更新します。現在の対象を再取得すると引き続きフレームの変化を検出できます。ウィンドウ一覧の更新は `windowRefreshApplied` で確認します。

同じウィンドウハッシュに基準画像がある場合、識別情報が欠けているか現在の基準と異なる失敗サンプルを破棄し、`observationStatus=stale_observation`、`discardedReason=frame_identity_does_not_match_baseline`、`baselineUnchanged=true` を返します。基準のハッシュ、取得経路、識別情報、WGC 合成時刻、サンプルの順序時刻は変更しません。予算の集計には引き続き要求と試行の状態を記録します。応答は失敗のまま、元のエラーと前面ウィンドウ、カーソル、`backgroundSafe` の観測を保持し、`visualChangeObserved=null` と `verified=false` を返します。現在の基準と同じ識別情報を持つ古くない失敗サンプルは、引き続きその基準をリセットします。

同じウィンドウを WGC で連続して取得すると、スナップショットと隔離環境での画像取得は直近の有効な合成時刻を記録します。時刻のない画像でも比較用の画素は更新できます。それより古い画像が後から届いた場合は基準画像を維持し、`discardedReason=older_wgc_composition` と `visualChangeObserved=null` を返します。取得方法の切り替えや基準画像の再設定で時刻の記録をリセットします。

`isolation.session` は確認済みのウィンドウハンドルを使って画像を取得します。ワーカーはバックグラウンドでの復元後と操作の終了時に、ハンドルとウィンドウの所属を再確認します。確認に失敗すると画像を返さず、そのウィンドウの基準画像を消去します。

古い画像が後から届いた場合は基準画像を維持し、画像の返却を指定していればその画像を返します。応答と `lastOperation` には `observationStatus=stale_observation`、`baselineUnchanged=true`、`discardedReason=older_wgc_composition`、`visualChangeObserved=null` を記録します。

`budgetUsage.screenshotsStarted` は事前確認の失敗や遅れて届いた結果も含め、セッションに記録したフレーム要求を数えます。`captureAttempts` は失敗も含めて `captureAttempted=true` のサンプルを数えます。代替経路を使っても同じ要求は一度だけ数えます。`captureAttemptsUnknown` は試行の有無を確認できなかったサンプル数です。

UIA の待機に有効なセッションまたは購読がない場合、`attempts=0` と `conditionVerified=false` を返します。`degradedReason` はそれぞれ `observation_session_unavailable` または `native_uia_subscription_unavailable` です。自動でポーリングに切り替えません。

`observe.stop` は今回セッションを削除した場合のみ `releasedBuffers=true` を返します。削除時に期限切れなら `sessionExpired=true` です。UIA ハンドラーの削除は `nativeHandlerRemovalAcknowledged` で確認します。確認が取れない場合はセッションが残っている間に再試行してください。購読が終了し、未削除のハンドラーがなければ、記録済みの結果を使います。

</details>

## 権限と隔離

- `WINDOWS_CONTROL_MCP_PROFILE` の既定値は `manual` で、19 個のツールを公開します。`desktop-auto`、`input-auto`、`system-auto`、`dev-auto` は用途別にツールを追加します。`capabilities.list` に `includeHidden=true` を渡して必要な権限だけを有効にします。
- `WINDOWS_CONTROL_MCP_DOM_CDP_URL` でループバック接続先を、`WINDOWS_CONTROL_MCP_RUNTIME_DIR` で実行時のディレクトリを指定します。`WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1` で `audit.query` を個別に有効にします。
- `window.isolation` は仮想デスクトップへの所属を管理します。`WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` で `isolation.session` を有効にし、入力を受けない専用デスクトップとプロセスを管理します。明示的に起動したワーカーは限定的なキャプチャと UIA 操作に対応します。隔離されたシステム入力やメッセージへの切り替えには対応しません。

## 検証と資料

リポジトリのルートで次のローカル検査を実行します。パッケージ作成や公開は行いません。

```powershell
cargo clippy --manifest-path native/rust/Cargo.toml --workspace --all-targets --locked -j 1 -- -D warnings
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
cargo test --manifest-path native/rust/Cargo.toml --workspace --locked -j 1 -- --test-threads=1
.\native\rust\target\debug\windows-control-dev.exe workspace-check
.\native\rust\target\debug\windows-control-dev.exe publication-check
```

実機では内容を識別できるテストウィンドウを用意し、遮蔽と最小化を別々に検証します。取得対象、復元後の新しい描画、期待したコントロールの状態、前面ウィンドウ、物理カーソルを確認します。アプリと操作ごとに失敗や未検証の項目を記録します。静的検査だけでは互換性を判断できません。

ネイティブ Toggle 状態待機のテストは、各待機の完全な応答、前面ウィンドウ、物理カーソル、最終入力時刻、プロバイダーの書き込み回数をアサーション前に記録します。アサーション失敗後も作成済みの観測セッションを明示的に停止し、テストスレッドを回収してウィンドウの不存在を独立に確認します。`UIA toggle wait cleanup` はハンドラーの削除、スレッド回収、ウィンドウ状態、終了処理前後のセッション測定を個別に記録します。終了処理後は元のアサーションを再送出し、終了処理の失敗で元の失敗を置き換えたり、検証を成功に変えたりしてはなりません。端点の測定は継続的なセッション安全性を証明しません。

`charmap` 検証スイートは明示的な実行とビルド済みサーバーを必要とします。システムの「文字コード表」を新しいプロセスで起動し、そのプロセス識別情報を保持して、そのインスタンスだけを操作します。起動時は元の合計 5 秒の期限内で読み取り専用の `BM_GETCHECK` だけを再試行し、読み取り失敗を保持して入力を再送しません。既定のテストでは実行しません。

```powershell
.\native\rust\target\debug\windows-control-smoke.exe charmap --root . --server-bin .\native\rust\target\debug\windows-control-mcp-native.exe
```

`--scenario` の既定値は `full` で、元の操作順序を維持し、最初の操作失敗後に停止します。`capture-wake` は遮蔽、最小化状態の報告のみの取得、明示的な復元を検証し、操作は送信しません。`semantic` と `background` はそれぞれ遮蔽と選択した経路でのチェックボックス操作だけを検証します。呼び出しごとに新しいアプリを作成し、選択したシナリオ、予定の操作、実際の失敗を記録します。個別のレポートは別のスイート名と `fullSuiteAcceptancePerformed=false` を使用し、その成功で失敗した、または未実行の完全な検証を置き換えてはなりません。すべてのシナリオで元のセッション確認、独立した結果の読み取り、終了処理を要求します。

- アプリの操作は UIA automation ID `119` で詳細表示のチェックボックスを特定し、セマンティックなクリックに `TogglePattern` を要求します。明示的なバックグラウンドクリックは独立して取得した物理画面座標を使い、`resolvedChildHash` がそのチェックボックスと一致することを要求します。どちらもシステム入力の送信やクリップボード操作は行いません。
- 遮蔽の検証はアクティブ化しない専用ウィンドウを作成し、矩形の包含と Z オーダーの隣接を確認してから、対象の画像を基準画像と比較します。取得経路と寸法の一致を要求し、内容の確認で空白の基準画像とマゼンタの遮蔽画像を除外します。`applicationRedrawVerified=false` を保持します。内容の一致だけではアプリの新しい再描画を確認できません。
- 最小化は別の段階で検証します。`report_only` はネイティブウィンドウの最小化を維持し、復元の試行や信頼できるフレームの生成を行わないことを要求します。明示的な `background_wake` では復元の応答と独立して観測した復元状態を確認し、対象画像を最小化の直前に取得した基準画像と比較します。初期の基準画像との差分は `observationOnly=true`、`causeEstablished=false` として別に記録し、未確認の原因には帰属させません。後続の操作は復元後だけに行い、`interactionWhileMinimizedVerified=false` を保持します。
- スイートは元のクリックの即時 UIA Toggle 応答を保持し、プロバイダーが返した `verified=false` も保持します。`BM_GETCHECK` と `IsWindowVisible` を最大 3 秒間独立してポーリングし、期待したチェック状態とレイアウトを確認してから、別の条件確認として `uia_toggle_state` を実行します。一致した読み取りは `conditionVerified=true` だけを確定し、クリックの応答を書き換えず、原因も確定しません。送信、`visualChangeObserved`、プロバイダーの `verified`/`providerVerified`、`expectedResultVerified` は個別に記録します。操作要求の失敗やセッションの観測値の変化後も、読み取り専用でネイティブの結果を確認し、失敗を保持して、そのクリックを再送しません。
- 操作の前後とネイティブの読み戻し中に前面ウィンドウと物理カーソルを採取します。端点の採取では連続したセッションの安全性を確認できません（`strictSessionAcceptancePerformed=false`）。終了処理は MCP コンシューマーの停止、遮蔽ウィンドウの終了、アプリのチェック状態の初期値への復元とプロセス終了の確認の順に実行し、成功後だけ実行時の出力を削除します。互換性の範囲は記録したアプリのバージョン、コントロール、操作に限定し、任意のアプリとの互換性は未検証のままです。

`win32-fixture` では、特定したボタンへの UIA `Invoke` が 1 回だけ成功し、フォールバックを試みていないことを確認します。RGB の変化を `visualChangeObserved`、元のマーカー位置での期待どおりの色変化を `markerTransitionVerified` に記録します。取得経路または画像サイズが変わった場合はそれぞれ `null` と `false` を返します。`comparisonSkippedReason` には `capture_route_changed` または `frame_dimensions_changed` を記録します。マーカーの色変化、ボタンのイベント処理の応答、独立して再取得したボタン名がすべて期待どおりの場合にのみ `expectedResultVerified=true` を返します。

UIA 検索の既定値は 1 回につき 50 ミリ秒です。比較用の別実行では `--uia-search-ms` に 50 から 5000 までの整数を指定できます。`data` と `evidence` の `timeoutMs` はどちらも要求値と一致する必要があります。検索は幅優先順を保ち、次の兄弟要素を取得する前に現在の候補を調べます。`query.index` は一致した要素を 0 から数えます。構造化された失敗応答を受け取ると、検索の詳細と独立した `.session` チェックを記録します。`win32.failure` は確認済みの送信状態を保持し、`expectedResultVerified=false` を返します。クリックは再送しません。

MCP サーバーと隔離ワーカーは要求ループの正常終了時とエラー終了時にキャッシュした D3D 参照を解放します。`mcp.shutdown` は失敗時も `serverExitGraceMs` と `serverExitObservedBeforeTermination` を記録します。終了要求前の照会に失敗すると、その観測値は `null` になります。`serverTerminationAcknowledged` は終了要求への応答を示します。終了の確認には `serverExitObserved` を使用します。

終了時にプロセスの終了または I/O スレッドの回収を確認できなかった場合、`mcp.shutdown.recheck` または `fixture.shutdown.recheck` が保持中のハンドルを使って 1 回だけ再確認します。各プロセスと対応するスレッドで 1 秒の制限時間を共有します。再確認では要求も終了シグナルも送りません。初回の失敗により検証全体は失敗します。`runtime.cleanup` は両プロセスの終了とスレッドの回収を確認し、スレッドの異常終了が記録されていない場合に限りディレクトリを削除します。

`.session` は欠落した項目を `missingEndpointFields` に、返された値が真でない項目を `unconfirmedEndpointFields` に記録します。どちらかが空でなければ検証は失敗します。`evidence` だけを返す失敗応答には `data` の観測値がありません。欠落だけでは前面ウィンドウやカーソルが変化したと判断できません。

構造化されたキャプチャ応答の検証に失敗した場合、失敗したステップは抽出済みの `detail.capture` と `detail.validationError` を保持し、別の `.session` ステップを記録します。送信確認後に 2 枚目のフレームを比較できない場合は `dispatched=true`、`visualChangeObserved=null`、`expectedResultVerified=false` を保持します。

テストが変更を要求する前に終了した場合、`visual_wait_failure.phase` はキャプチャの失敗があれば `capture_before_mutation`、なければ `wait_before_mutation` です。コマンドの送信や実行に失敗した場合、または応答がない場合は `fixture_mutation` です。

視覚待機のテストは `fixtureCommand.stage`、`sent`、`executionAcknowledged` を記録します。送信後に応答がタイムアウトするか切断された場合、実行確認は `null` です。実行を確認できない場合、`visual_wait_failure` に待機とキャプチャの観測結果を記録します。実行確認だけでは期待した結果を検証できません。隔離テストはセッション ID の取得時点から起動失敗時の終了処理を有効にします。起動失敗の記録にはセッション ID、ウィンドウタイトル、画素を含めません。スタックが巻き戻されると、制御側で開いたデスクトップハンドルを解放してからセッションの終了を試み、`owned-session-close` に `fixtureUnwinding=true` を記録します。終了に失敗し、セッションが一致して `cleanupPending=true` の場合のみ `cleanup_retry` を 1 回許可し、最初の失敗を保持します。

隔離テストの起動失敗記録には `requestExecutionStarted` と `requestExpiredBeforeExecution` を保持します。メモリ不足で作成を拒否した場合は利用可能な物理メモリ `availablePhysicalBytes`（バイト）と予算 `memoryLimitMiB`（MiB）も記録します。欠落した値は `null` のままです。

隔離テストは各段階で `owned-invoke-receipt`、`owned-invoke-title`、`owned-invoke-capture`、`owned-invoke-marker` を出力します。`verified` はプロバイダーの検証結果を示します。後続のキャプチャは `visualChangeObserved` を報告します。タイトルとピクセルマーカーの独立した確認結果 `expectedTitleObserved` と `expectedMarkerResultVerified` は、それぞれの結果が得られるまで `null` です。

隔離テストではリストの選択を確認し、存在しない項目の検索前に `owned-selection-preflight-frame-comparison` で連続する 2 フレームを比較します。この組と検索前後の組の両方で全ピクセルの一致を要求します。`beforeListPixels` と `afterListPixels` はフレームに投影したリストのクライアント領域の色別ピクセル数を記録します。選択項目はネイティブのインデックスを読み戻して確認します。フレーム差分だけでは原因を特定できません。

スクロール後、テストはリストだけの再描画を要求します（`postScrollRedrawTarget` は `listWindow`）。`owned-read-only-preflight-frame-comparison` は `fixtureRegions.regions.listLabel` にラベル領域の差分を個別に記録します。読み取り専用の検査前に両フレームの全ピクセルの一致を要求します。

各スクリーンショット、UIA 検索、クリックの前後で前面ウィンドウとカーソルを確認します。各 `.session` ステップでは `data`、`evidence`、および存在する場合は `providerObservation` の `foregroundPreserved`、`cursorPreserved`、`backgroundSafe` がすべて `true` であることを求めます。クリック前の確認に失敗すると入力を省略します。クリック後の確認に失敗するとテスト全体は失敗し、ボタンと画像の検証結果は個別に残ります。測定の間の一時的な変化は検出できない場合があります（`strictSessionAcceptancePerformed=false`）。

`win32.failure` の `failureStage` は失敗した手順を示します。クリック要求を開始する前は `clickRequestAttempted` と `dispatched` がともに `false` です。開始後は応答の両方の欄で真偽値が一致した場合に限り `dispatched` が確定し、それ以外は `null` です。応答がない場合はすぐに再試行しないでください。2 枚の画像を比較できない場合、`visualChangeObserved` は `null` です。画像が変わっただけでは `expectedResultVerified` は `false` のままです。

[ツール定義と引数](./native/rust/crates/wcm-core/src/catalog.rs) · [詳細仕様と 0.10.107 までの検証記録](https://github.com/domidoremi/windows-control-mcp/blob/0670d197c8539e95685b4f37c6fc73edf23889c3/README.ja.md)
