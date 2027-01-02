# Windows Control MCP

[English](./README.md) · [简体中文](./README.zh-CN.md) · **日本語**

バージョン [0.102.0](./native/rust/Cargo.toml) · [変更履歴](./CHANGELOG.md) · [ツールカタログ](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP はローカルで動作する stdio MCP サーバーです。Windows アプリの調査、指定ウィンドウの画像取得、コントロールの特定、対応する操作後のアプリ状態の読み取りを提供します。

## 機能境界

- ネイティブ実行には Windows 10 または 11 が必要です。仮想デスクトップの所属管理には Windows 11 API を使用します。
- `maa.run` の既定動作はパイプラインの検査のみです。ネイティブ実行は `provider_unavailable` を返し、模擬実行では `simulated=true` になります。検査と模擬実行では操作を送信しません（`pipelineExecuted=false`）。
- `workflow.run` はプレビューまたは実行の前に、`recoveryPatches` 適用後の各ステップの引数をツールの入力スキーマと照合します。ネストした `automation.step` では再実行オプション、期待するプラン ID、予算も検証します。スキーマと一致しない場合は `validation_failed` を返し、`evidence.inputPath` に該当箇所を示します。`stepsRun: 0` は今回の呼び出しでどのステップも実行されなかったことを示します。検証に成功しても、実行時にウィンドウやセッションが利用できるとは限りません。
- `target.preview` はキャッシュのみを読み取ります。空白だけではない `targetId` を指定し、`includeScreenshot` は省略するか `false` にします。スクリーンショットが必要な場合は `screenshot.capture` に `targetId` を渡してください。
- 応答を受け取れなかった場合は、同じプランと `idempotencyKey` で `automation.step` または `workflow.run` を再度呼び出し、`replayOnly: true` を指定して `dryRun` を省略します。ステップを実行せず、キャッシュのみを照会します。再起動やキャッシュ削除後の `idempotency_receipt_unavailable` は未実行を意味しません。
- ワークフロー失敗時は、有効な場合に audit.query で同じ idempotencyKey、action=workflow.run、includeSummary=true、evidenceLevel=standard を指定し、failedStepIndex（0 始まり）、failedStep、sideEffectObserved を確認します。記録がない場合やフラグが false の場合も再実行の安全性は保証されません。
- `exec.run` はタイムアウトせず終了コードが 0 の場合のみ成功します。非ゼロ終了（`process_failed`）とタイムアウト（`timeout`）でワークフローは停止します。プロセス起動後にそのステップまたは後続ステップが失敗すると、同じランタイムのキャッシュ内では同一の `idempotencyKey` による再実行を拒否します。再起動やキャッシュからの削除でこの保護は失われます。再試行前に実行済みの処理の影響を確認してください。
- 適用済みのウィンドウ更新、ネイティブイベントの取り出し、フレーム観測は副作用として扱います。キャッシュの参照だけでは失敗時にキーを消費しません。
- `workflow.run` は、前のステップで副作用が発生した場合、または送信の成否を確認できない試行があった場合に、有界な拒否レシートを記録します。このレコードがキャッシュに残る間は同じ `idempotencyKey` を再実行せず、復旧を開始する前に `evidence.priorFailure` を確認して新しいキーを使用してください。
- 他のウィンドウに遮られたウィンドウの画像取得、セマンティック操作、互換バックグラウンドメッセージは、アプリ、バージョン、操作ごとの検証が必要です。未対応のセマンティック操作は送信前に停止し、ウィンドウメッセージやシステム入力へフォールバックしません。
- 任意のアプリへの対応や、最小化中の前面相当操作は保証しません。

## ビルドと設定

Git、Rust 1.100 以降と Cargo、MSVC ビルドツール、stdio 対応 MCP クライアントが必要です。PowerShell で実行します。

~~~powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
~~~

表示された実行ファイルのパスをクライアント設定に入れます。HTTP サービスは不要です。

コア単体のネイティブ画像取得テスト前には、同じ CARGO_TARGET_DIR で wcm-mcp を再ビルドする必要があります。wcm-core 単体のテストは windows-control-mcp-native.exe を再ビルドしません。解析済み PrintWindow ヘッダーは、拒否されたバージョンを含め、printWindowWorker に replyVersionExpected と replyVersionReported を保持します。workerReplyHeaderParsed は、進捗ヘッダーと識別情報の検証で拒否されたヘッダーを含む、構文的に有効な JSON ヘッダーの解析完了を示します。workerReplyReceived は識別情報が検証された終端応答を示します。どちらもフレーム全体の読み取りや操作の成功を証明しません。これらの診断は不一致フレームを受け入れず、操作結果も検証しません。

`clipboard-station` 統合テストは既定でスキップします。名前付き window station の作成権限がある場合のみ、`cargo test --manifest-path native/rust/Cargo.toml -p wcm-core --test clipboard-station -- --ignored` で明示的に実行します。現在のユーザーだけを許可する DACL を持つ新規の非対話 station で実際のクリップボード provider を呼び出します。作成または分離の検証に失敗すると、クリップボードを呼び出す前に停止します。権限昇格やユーザーのクリップボードへのフォールバックは行いません。通常の PR/main CI はこのチェックを明示的に実行します。

通常の `owned-worker` 受け入れテストには、WPF 対応の PowerShell 7（PATH 上の `pwsh.exe`）が必要です。文書読み取り fixture は非入力のプライベートデスクトップ、15 秒の起動期限、1024 MiB の Job メモリ上限を使用します。サーバー自体に新たな実行時依存はありません。

Codex（config.toml）：

~~~toml
[mcp_servers.windows-control-mcp]
command = 'C:\path\to\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
~~~

Claude Desktop などの mcpServers クライアントは JSON で同じ実行ファイルのパスを指定します。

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

設定を変更したらクライアントを再起動します。

`<client-config-path>` をクライアントの TOML または JSON 設定ファイルのパスに置き換え、リポジトリのルートから PowerShell で読み取り専用のチェックを実行します。

~~~powershell
./native/rust/target/debug/windows-control-dev.exe client-config-check --config-path '<client-config-path>' --strict
~~~

`--client` は `auto`（既定）または `codex` のみを受け付け、ASCII の大文字と小文字を区別しません。不正な値は `--config-path` 指定時も設定を読む前に終了コード 2 を返します。明示した設定パスが優先され、既存の JSON/TOML 形式判定は変わりません。Rust 呼び出し側は `ClientConfigOptions.client` の文字列を `ConfigClient::Auto` または `ConfigClient::Codex` に移行する必要があります。

`--config-path` を省略した `--client codex` は、空でない `CODEX_HOME` があれば `CODEX_HOME/config.toml`、それ以外はユーザーディレクトリの `.codex/config.toml` を確認します。カスタムホームは既存のディレクトリである必要があります。相対パスはチェックの作業ディレクトリを基準に解決し、前後の空白は除去しません。不正なホームは `configStatus="path-error"` と `config_path_invalid` を返し（`--strict` では終了コード 1）、フォールバックもファイルへの書き込みも行いません。`CODEX_HOME` が不正でも明示的な `--config-path` は使用できます。既定の `auto` クライアントと `install-client` の動作は変わりません。Rust の `default_codex_config_path()` 呼び出し側は、新しい戻り値 `Result<PathBuf, String>` を処理する必要があります。

このチェックでは、プロジェクト内の `native/rust/target/debug` または `native/rust/target/release` にある `windows-control-mcp-native.exe` を自動認識します。別の場所にある場合は、`--entrypoint-path '<path-to-exe>'` を追加し、サーバーの実行ファイルのフルパスを指定します。`--strict` を指定すると、問題が見つかった場合に終了コード 1 を返します。

JSON/TOML の `env` は、カスタムキーを含め、すべて文字列である必要があります。カスタム値が文字列でない場合は `configStatus="entry-invalid"` を返し、診断にはキーと型のみを含め、値は含めません。空文字列や `"42"` などの文字列は有効です。チェックは設定を書き換えず、サーバーも起動しません。

`hasWindowsControlMcp=true` はコマンドと引数の一致のみを示し、起動可能な保証ではありません。Codex TOML の `enabled=false` は `configStatus="entry-disabled"`、真偽値以外は `entry-invalid` を返します。チェックは編集とクライアント再起動の手順だけを返し、設定の変更や有効化を行いません。有効な Cargo 設定でも Cargo を解決できない場合は `runtime-unavailable` を返します。クライアントの PATH から Cargo を利用可能にするか独立 EXE を設定し、クライアントを再起動してください。不正、無効、エントリーポイント欠落の状態を優先します。

有効なプロファイルを照合するには `--expected-profile input-auto` を追加します。大文字と小文字は区別せず、`full-auto` は `dev-auto` として扱います。省略時は特定のプロファイルとの一致を求めません。`expected_profile_invalid` が返されたら、クライアント設定を変更する前にオプションを修正してください。

Cargo 経由で起動する場合、`client-config-check` と `install-client` にはプロジェクトルートの `native/rust/Cargo.toml` ファイルが必要です。`cargo_workspace_missing` が表示されたら、`--root` を確認するか、`--entrypoint-path` で単体のサーバー実行ファイルを指定してください。

`install-client` は、そのプロセスの PATH から Cargo を解決できることも要求します。解決できない場合、プレビューと `--apply` はバックアップの作成やクライアント設定の変更前に `cargo_command_unresolved` で失敗します。クライアントから Cargo を利用可能にするか、`--entrypoint-path` で独立したサーバー EXE を指定してください。EXE のインストールに Cargo は不要です。PATH の解決は Cargo によるビルドやサービス起動の検証ではありません。

`install-client` は選択したサーバーの起動コマンドと引数のみを修復し、既存のクライアントフィールド、環境変数、カスタムフィールドの数値リテラルを保持します。`--profile` 省略時は既存のプロファイルとキーの未設定状態を保持し、新規エントリーは `manual` になります。明示時はその環境キーのみを更新し、優先する trusted full-auto オーバーライドも保持します。不正なエントリーや env 構造、文字列以外の環境値がある場合、プレビューと適用はバックアップや書き込み前に停止します。プレビューテンプレートは起動フィールドと明示指定または新規プロファイルのみを示し、保持するカスタムフィールドや環境値を表示しません。エントリー全体の置換には使用できません。既存ファイルの変更時はロールバック用バックアップを作成し、一致するエントリーは書き換えません。

JSON の修復ヒントは実行中の `windows-control-dev` と PowerShell のリテラル引用を使い、Cargo ソースのない独立インストールでも実行できます。`--expected-profile` がなければ既存プロファイルを変更しません。不正な保持対象の環境データや `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` との競合には、破壊的または無効な再インストールではなく明示的な環境確認を案内します。チェックは修復を適用せず、現在のクライアントセッションを検査しません。

### stdio 接続を検証する

ビルド後、クライアント設定とは別に実行ファイルを確認します。

~~~powershell
./native/rust/target/debug/windows-control-dev.exe smoke-run handshake --server-bin (Resolve-Path ./native/rust/target/debug/windows-control-mcp-native.exe).Path
~~~

ハンドシェイクにはビルド済みの `--server-bin` の明示指定が必要です。Cargo ビルドは実行しません。子プロセスを `manual` プロファイル、監査無効で起動し、`initialize`、`notifications/initialized`、`ping`、`tools/list` を確認してから stdin を閉じます。成功にはレポートの四ステップ成功、終了コード 0、強制終了なしが必要です。サーバーバージョン、ネゴシエートしたプロトコル、ツール数、クリーンアップ状態を報告します。各プロトコル要求の期限は五秒で、総実行時間が五秒という意味ではありません。

ツール呼び出し、ウィンドウ検査、観測セッション作成、クライアント設定変更は行いません。外部クライアントからの起動やアプリ操作の成功は検証しません。`windows-control-smoke.exe handshake --server-bin <path-to-exe>` でも直接実行できます。

stdio 要求の失敗や異常終了では、smoke 診断の serverStderr に今回の子プロセスの stderr の末尾 8 KiB、総受信・保持バイト数、切り詰めと読み取り完了状態を含めます。非 UTF-8 バイトは置換文字で表示します。専用スレッドで stderr を継続的に読み取り、stdout に混在させず、要求・終了処理の期限も延長しません。正常成功時はログを出力しません。core モードの Cargo フォールバックにも適用します。アプリの出力を含む場合があるため、失敗レポートを共有する前に機密情報を確認して除去してください。

core smoke では、応答が転送検証を通過しても内容検証に失敗した場合（サーバー識別情報の不一致やツールメタデータの欠落など）、子プロセスを終了し、クリーンアップ結果と stderr 診断を含めます。元の検証エラーを保持し、後続の検証を実行しません。

確認済みのクライアント設定から単独 EXE を選ぶ場合は、サーバーパスを再入力せず次を実行できます。

~~~powershell
./native/rust/target/debug/windows-control-dev.exe smoke-run client-handshake --config-path '<client-config-path>'
~~~

JSON/TOML 設定パスの明示指定が必要です。最初に client-config-check と同じ静的検証を実行し、無効・無効化済み・不一致のエントリではプローブを開始しません。プロジェクトの debug/release EXE は自動認識し、別の場所では --entrypoint-path が必要です。Cargo エントリは standalone_binary_required を返し、Cargo のビルドや起動を行いません。事前に smoke 実行ファイルをビルドしてください。他の smoke-run と同様、同じディレクトリにない場合は dev ラッパーが Cargo で smoke 自体をビルドする場合があります。

client.entrypoint は configurationValid、stdioProbeAttempted、stdioProbePassed を分けて報告します。有効な単独 EXE には同じ四段階のハンドシェイクを実行し、合計五ステップを報告します。子プロセスは manual とし、trusted full-auto 上書きと監査を無効にします。設定の環境値は適用も出力もしません。その他の環境は現在のプロセスから継承し、外部クライアントの環境・作業ディレクトリ・起動を再現しません。realClientVerified は常に false です。ツール呼び出し、設定変更、バックアップ作成は行いません。静的検証またはプローブの失敗は終了コード 1、CLI エラーは 2 です。既存の client-config-check は静的なままでプロセスを起動しません。

## 画像取得と観測

1. window.list に {"evidenceLevel":"standard"} を渡し、対象の windowHandleHash を保持します。アプリがウィンドウを作り直した場合は再取得します。
   window.list では、部分一致に {"titleContains":"報告"}（ASCII 英字の大文字・小文字を区別しない）、完全一致に {"titleExact":"報告"}（大文字・小文字と前後の空白を区別）を使います。両方の同時指定、空文字列、空白だけの文字列は無効です。絞り込み後に limit を適用します。titleFilterComplete=false の場合、完全に読み取れなかったタイトルは不一致とみなせず、結果が空でも不在は確定できません。
   {"className":"#32770"} で Win32 ウィンドウクラス名を完全一致で絞り込みます（大文字・小文字と空白を区別）。processId やいずれかのタイトル条件と併用でき、すべての条件に一致するものだけを limit に数えます。一致の可能性があるクラス名を取得できない場合は classNameFilterComplete=false、observationCompleted=false になります。
   アプリの再起動でプロセス ID が変わる場合は {"processName":"notepad"} で検索します。ウィンドウの processName 全体（.exe なし）を指定します。ASCII 英字の大文字・小文字のみ区別せず、空白は区別します。processId、className、タイトル条件 1 つと併用できます。一致する可能性があるプロセス名を取得できない場合はそのウィンドウを除外し、processNameFilterComplete=false、observationCompleted=false になります。
   既知のウィンドウを再確認するには、`window.list` に `{"windowHandleHash":"<windowHandleHash>","processId":42}` を渡します。ハッシュの前後の空白と ASCII 英字の大小は無視します。タイトルのない場合は `includeUntitled:true` を指定します。ハンドルは再利用されるため、所有プロセスやクラス名も照合してください。ハッシュで絞り込んだ一覧も `windowFromStep` の参照先にできます。
   ウィンドウが多い場合、まず `{"processId":42,"limit":10,"evidenceLevel":"standard"}` を指定します。`data.nextOffset` が 10 なら、同じ条件に `"offset":10` を追加します。`offset` の既定値は 0 で、一致を確認できたウィンドウだけを数えます。フィルターの判定が不完全な場合は `truncated=true` でも `nextOffset` を返しません。毎回ウィンドウを列挙するため、順序が変わることがあります。`windowFromStep` の一意な一致を判定できるのは最初のページだけです。
   いずれかの条件で絞り込み、検索が完了して一致が 1 件だけの場合は、既定の要約でも summary.windowHandleHash を返します。件数制限で 1 件だけ表示された場合は対象外です。プロセス終了後に Windows が ID を再利用することがあります。
   observe.waitFor で window_present または window_absent を待つ場合、query は titleExact、titleContains、processId、className、processName、windowHandleHash のみを受け付けます。未知の項目は validation_failed になります。ハンドル未指定時、タイトル、プロセス ID、プロセス名、クラス名のいずれかが明らかに一致しないウィンドウは候補の上限 200 件に含めません。タイトルを読み取れず、他の条件でも除外できない候補がある場合、不在は確定できません。
2. 識別子を screenshot.capture に渡し、通常は最初に minimizedStrategy: "report_only" を使用します。使用前に ok、error、フレームの信頼性を確認します。既定の要約では、保存した PNG のフルパスを summary.path に保持します。保存後にインライン読み取りが失敗した場合は、evidence.path と pngReadError を確認します。
   既定では同じランタイムのウィンドウと DOM の両方に、キャプチャ完了から 1 秒間の共通の待ち時間があります。budget_exceeded の場合は evidence.retryAfterMs ミリ秒以上待ってから、スクリーンショットだけを再試行します。evidence.degradedReason が screenshot_in_progress の場合、前の処理がまだ実行中のため残り時間は不明です。

画像対応の MCP クライアントでは、選択した `windowHandleHash` または `targetId` と `includeImage: true` を指定して `screenshot.capture` を直接呼び出します。既定の要約レベルでも成功時はテキストのメタデータに続いて `image/png` ブロックを 1 件返します。使用前に `summary.captureReliable` と `summary.pngPlaceholder` を確認してください。JSON の出力予算に画像は含まれません。既定では PNG はローカルにも保存されます。

インライン形式は 1 つだけ指定できます。JSON 内の Base64 が必要な場合は、代わりに `includePixels: true` と `evidenceLevel: "standard"` を指定します。いずれもエンコード前の PNG は最大 16 MiB です。両方を省略するとメタデータのみを返します。画像ブロックは MCP の直接呼び出し専用で、ワークフロー内では使用できません。

画像ファイルを残さず繰り返し画面を読む場合、直接呼び出しで `saveFile: false` と `includeImage: true` または `includePixels: true` を指定します。ネイティブウィンドウと DOM は、検証済み PNG を有界メモリから返し、スクリーンショットのディレクトリ、一時ファイル、保存パスを作成しません。`fileSaved=false`、`pngSource="memory"`、`pngInlinePrepared=true` を確認します。ファイルを読み戻さないため `pngReadAttempted` と `pngReadCompleted` は false のままです。信頼性、プレースホルダー、領域、クールダウン、復元の規則は変わりません。既定の `saveFile: true` は従来の保存動作を維持します。

インライン形式を指定しない `saveFile: false` はキャプチャ前に拒否されます。ワークフローのスクリーンショットは保存形式が必須で、recovery patches 適用後も検証します。`automation.step.verify` は `saveFile` を受け付けません。このオプションは過去の画像を削除せず、機密情報の除外も保証しません。

ネイティブウィンドウの一部を切り抜くには、`screenshot.capture` に `region` を指定します。例：`{"windowHandleHash":"<windowHandleHash>","region":{"left":20,"top":40,"width":320,"height":180}}`。実際に取得したフレームの左上を原点とし、物理ピクセル単位で指定します。オフセットは 0 以上の整数、幅と高さは正の整数です。DOM 対象には指定できません。実フレームを取得できない場合や矩形の一部でもフレーム外に出る場合は、呼び出しが失敗し、代替画像も全体画像も出力しません。

取得時の予算はフレーム全体に適用されます。保存またはインライン出力する PNG は切り抜いた領域のみです。`captureRegion` は相対オフセットとサイズ、結果の `left` と `top` は切り抜き領域の左上の画面座標を示します。`pngDimensions` は出力サイズ、`captureFrameDimensions` はフレーム全体のサイズです。切り抜いた画像が真っ黒な場合は信頼性なしと判定されます。切り抜きによって機密情報がすべて除外される保証はありません。

`automation.step` では、`verify.screenshot=true` に設定し、同じ矩形を `verify.region` に指定します（DOM 以外の対象のみ）。`point` と `window-region` には、`resolve.windowHandleHash` またはウィンドウに紐付いた `resolve.sessionId` が必要です。操作後に実際に取得したネイティブウィンドウのフレームの左上を原点とし、物理ピクセル単位で切り抜きます。画像取得に失敗しても操作は取り消されません。操作結果を確認し、画像取得だけを再試行してください。保存した領域は `savedScreenshot.captureRegion`、ワークフローでは `savedScreenshots[index].captureRegion` で確認できます。

検索語が分からない場合は、`ocr.read` に `{"windowHandleHash":"<windowHandleHash>","region":{"left":20,"top":40,"width":320,"height":180},"evidenceLevel":"standard"}` を直接渡します。ハッシュは `window.list` で取得します。`region` を省略するとフレーム全体を認識します。`language` でインストール済みの OCR 言語タグを指定できます。ウィンドウの復元、画像の保存、ターゲットの作成は行いません。既定の要約とワークフローの実行記録に認識した本文は含まれません。

`data.lines` の各行には 0 始まりの `index`、`text`（最大 512 Unicode スカラー値）、`textTruncated`、フレーム全体の座標 `frameBounds`、画面座標 `bounds` が含まれます。`totalLines` は認識した総行数、`count` はページ内の行数です。`limit` は 1～50（既定値 20）で、`nextOffset` があれば次の `offset` に指定します。毎回再取得するため、画面が変わると行が重複したり抜けたりする場合があります。認識結果が空でも文字がないとは限りません。

同じ行の単語を個別に位置付けるには、リクエストに `"granularity":"word"` を追加します。`data.lines` の代わりに `data.words` が返り、テキストと座標のフィールドは共通です。`index` は認識結果全体での単語番号、`lineIndex` は行番号、`wordIndex` は行内の単語番号で、いずれも 0 始まりです。`totalWords` は総単語数を示し、`count`、`offset`、`limit`、`nextOffset` は単語単位になります。次のページでも同じ粒度を指定します。単語の区切りは Windows OCR が決めるため、各単語が個別のコントロールに対応するとは限りません。

OCR の対象をウィンドウの一部に限定するには、`target.resolve` または `automation.step.resolve` で `kind` を `ocr` または `text` に設定し、`query.region` を指定します。`observe.waitFor` の `text_present` と `text_absent` でも指定できます。`target.resolve` の例：`{"kind":"ocr","query":{"windowHandleHash":"<windowHandleHash>","text":"Save","region":{"left":20,"top":40,"width":320,"height":180}},"evidenceLevel":"standard"}`。

実際に取得したウィンドウフレームの左上を原点とし、物理ピクセル単位で指定します。オフセットは 0 以上の整数、幅と高さは正の整数です。取得時の予算はフレーム全体に適用され、切り抜いた領域だけを OCR で認識します。フレーム外にはみ出す矩形は拒否され、真っ黒な領域は使用できません。どちらの場合も文字が存在しないとは判定できません。`occurrence` は領域内で 0 から始まり、`matchCount` は領域内の一致のみを数えます。`frameBounds` の原点は引き続きフレーム全体の左上で、`bounds` は画面座標です。`standard` レベルの証拠の `ocrRegion` で対象領域を確認できます。

OCR 検索が完了して指定した出現番号が見つからなかった場合、`totalLines` は認識した総行数、`matchCount` は候補数を示します。未検出時の診断には認識したテキストや検索語を含めません。`matchCount` が 0 より大きい場合はほかの候補が残っています。テキストを確認するには、同じウィンドウ、範囲、言語を指定して `ocr.read` を呼び出します。画像は再取得されます。

画像照合では `query.region` と取得フレームの重なる範囲を検索します。透明な縁を含む PNG テンプレート全体が収まる必要があります。例えば、23 × 24 の領域では 24 × 24 のテンプレートを比較できません。`image_template_does_not_fit` が返った場合は `evidence.templateDimensions` と `evidence.searchDimensions` を比較し、検索範囲を広げるか小さいテンプレートを指定します。比較できない場合、`image_absent` は画像の不在を確定しません。

進行状況バーの変化を待つには、`observe.waitFor` に `query.region` を指定します。例：`{"condition":"frame_changed","windowHandleHash":"<windowHandleHash>","query":{"region":{"left":20,"top":200,"width":100,"height":20}},"minChangeRatio":0.05,"evidenceLevel":"standard"}`。

この例では 100 × 20 の領域に 2,000 ピクセル（`diff.sampledPixels`）あり、`minChangeRatio: 0.05` では領域内の 100 ピクセル以上が変化すると条件を満たします。領域外の変化やサイズ変更だけでは条件を満たしません。取得したフレームの左上を原点とし、物理ピクセル単位でオフセットには 0 以上の整数、幅と高さには正の整数を指定します。`frameRegion` と `diff.changedBounds` も同じフレーム全体の座標系を使います。取得時の予算はフレーム全体に適用されます。領域全体が両フレームに収まらない場合は、領域を切り詰めずエラーを返します。`query.region` を省略するとフレーム全体を比較し、フレームのサイズ変更だけでも条件を満たします。

| タスク | 経路と既定の動作 |
| --- | --- |
| 遮蔽または最小化ウィンドウの画像取得 | screenshot.capture は WGC/D3D11 を使用し、アプリ依存の PrintWindow ワーカーにフォールバックします。report_only は最小化対象を起こしません。Win32 画像取得とフレームベースのテキスト/OCR/画像読み取りは、明示的な background_wake の場合に限り、非アクティブでの復元を試みます。ウィンドウ状態が変わる場合があり、新しいフレームは保証されません。UIA/DOM 読み取りは起こしません。対象ID、前景/カーソル、復元、画像取得の証拠を確認してください。 |
| ネイティブ、ブラウザー、互換バックグラウンド操作 | UIA 目標には target.resolve と action.interact、ブラウザー目標には設定済みのループバック CDP を使用します。互換 Win32 メッセージには executionMode="background" の明示と、アプリ/操作ごとの検証が必要です。background_wake は先に対象を復元する場合があります。必要な対象IDと前景/カーソルの確認後にのみ送信します。送信、観測された変化、検証結果を個別に確認してください。メッセージ受理や画面変化だけでは意図した結果を証明できません。 |
| 視覚検索と変化の観測 | WinRT OCR と PNG テンプレート照合は取得フレームを使用します。画像照合は入力を送信しません。observe.waitFor は条件を評価します。observe.start は初期スクリーンショット、OCR、完全な UIA スキャンを行わず、有効期間付きセッションを作成します。ネイティブ UIA シグナルは任意で有効化し、未検証で、変化がないことも証明しません。observe.snapshot は有効範囲内のウィンドウ/フレーム観測を読み取りまたは更新し、observe.events は差分イベントをページ単位で読み取ります。セッションを停止してください。ネイティブコールバックの終了が未確認の場合、有効期限後も同じ sessionId で observe.stop を再試行できます。 |

includeFrameDiff を有効にした observe.snapshot と隔離デスクトップの画像取得では、経路の切り替え時に画素の比較基準を再設定します。同一対象の PrintWindow と時刻情報のない WGC フレームは、直近の有効な WGC 合成時刻を保持します。それより古い WGC フレームは stale_observation と visualChangeObserved=null を返し、比較基準を変更しません。隔離環境では画像自体を返すことがあります。

action.interact で executionMode=background と verifyVisualChange=true を指定した場合、基準画像の取得時に前面ウィンドウとカーソルの両方が変わっていないことを確認します。変化がある場合や観測値が不完全な場合は送信せず、baseline_session_unconfirmed、dispatchStage=before_dispatch、dispatched=false を返します。画像取得の失敗だけでは送信を阻止しません。送信後の再確認に失敗した場合は送信記録を保持し、visualChangeObserved=null と verified=false を返します。

明示的に実行する文字コード表のスモークテストは、起動前に最大 5 秒間、500 ミリ秒にわたるサンプルの安定を待ちます。起動、操作、終了処理中に前面ウィンドウ、物理カーソル、最終入力時刻を確認します。チェック状態とレイアウトが一致しても、サンプルの変化や欠落でテストが失敗することがあります。アプリが前面に出る場合があります。サンプルは全期間の状態維持や変化の原因を証明せず、結果は選択したシナリオに限られます。

要求された対象を前面ウィンドウや画面領域で代用しません。送信、観測された変化、検証済みの結果は別々の証拠です。操作後はアプリ状態を読み取ってください。画面の変化だけでは成功を証明できません。引数、プロバイダーの有効化条件、失敗時の動作はカタログ native/rust/crates/wcm-core/src/catalog.rs に定義されています。ウィンドウ名、画像、認識文字列には個人情報が含まれる場合があります。

`target.resolve`、`automation.step.resolve`、`observe.waitFor` の UIA 検索では、`query.name` で部分一致を指定します（ASCII の大文字と小文字を区別しません）。例：`{"name":"保存","controlType":"Button"}`。「保存して閉じる」を除外するには `{"nameExact":"保存","controlType":"Button"}` を指定します。`nameExact` は大文字・小文字と前後の空白を区別し、セマンティック操作で対象を再検索するときも完全一致を要求します。`name` と `nameExact` は併用できません。ほかに `automationId`、`className`、`runtimeIdHash`、`windowHandleHash`、0 始まりの `index` が使えます。すべての条件が一致する必要があります。未使用の項目は省略してください。`nameContains` などの未知の項目や空白のみの文字列は `validation_failed` になります。ウィンドウハッシュだけを指定するとウィンドウ自体が一致する場合があります。

UIA クライアントはコントロールへのアクセス前に `AutoSetFocus` を無効化し、設定を確認します。作成や設定に失敗すると `provider_unavailable` を返し、暗黙にフォーカスするクライアントへは戻りません。UIA クライアント側の自動フォーカスを抑止する設定であり、アプリ自身の Pattern 実装によるフォーカス変更は保証しません。前景／カーソルの証拠と独立したアプリ状態の確認が必要です。

### 指定したウィンドウで UIA コントロールを探す

各ツールを順番に個別に呼び出します。`evidenceLevel: "standard"` で各行の詳細を取得し、前の呼び出しで得た値をプレースホルダーに入れます。

1. `window.list` — `{"evidenceLevel":"standard"}`。`data.windows` からウィンドウを選びます。
2. `target.list` — `{"windowHandleHash":"<windowHandleHash>","controlType":"Button","evidenceLevel":"standard"}`。`data.controls` からコントロールを選びます。
3. `target.resolve` — 選んだ行に `runtimeIdHash` があれば、同じウィンドウでその値を使って特定します：`{"kind":"uia","windowHandleHash":"<windowHandleHash>","query":{"runtimeIdHash":"<runtimeIdHash>"},"evidenceLevel":"standard"}`。

`runtimeIdHash` で検索し、`index` を省略するか `0` にすると、`target.resolve` は識別子を読み取れないコントロールを飛ばします。その後に指定の識別子が見つかると、標準モードの `evidence` に `searchComplete=false` と `providerReadError` が含まれます。見つからなくても対象が存在しないとは判定できません。`index` が 0 以外の場合、順序を守るため候補の識別子を読み取れない時点で検索を停止します。

`target.resolve` が `stale_target` と `uiaFailureStage="target_readback"` を返した場合、検索後の再取得時に指定条件の一致を確認できませんでした。`evidenceLevel="standard"` で `evidence.mismatchedSelector` を確認し、同じウィンドウで `target.list` を再実行して目的のコントロールを選び直してください。

`target.list` では、`window.list` の `windowHandleHash` またはウィンドウ内の UIA `target.resolve` で得た `rootTargetId` のどちらか一方を必ず指定します。ルート自身を除く子孫だけを列挙します。UIA の `Value` の読み取り、操作、ターゲットのキャッシュ、`targetId` の発行は行いません。省略可能な `controlType` は ASCII の大文字と小文字を区別せずに完全一致で照合します。`limit` は 1–50（既定値 20）、`timeoutMs` は 50–5000（既定値 1000）です。

`{"rootTargetId":"<containerTargetId>","controlType":"Button","evidenceLevel":"standard"}` で単一コンテナーを列挙します。各ページは元のウィンドウでキャッシュ済み runtime identity と条件（`nameExact` を含む）を再確認します。ルートの消失・変更時に同名の別要素やウィンドウ全体へ切り替えません。キャッシュと保持時刻は更新しません。ルート検索、子孫走査、前後のウィンドウ所属確認は一つの期限と合計 2,000 回のノード訪問枠を共有し、再訪問も数えます。ウィンドウ全体でのルート検索を省略せず、高速化を保証しません。残りの枠内で最終確認できない場合、行を返さず失敗します。次ページも同じ `rootTargetId` を指定し、毎回ライブツリーを再取得します。`windowFromStep` と `rootTargetId` は併用できません。`workflow.run` の `target.list` で `targetFromStep` を指定すると、先行するウィンドウ限定 UIA `target.resolve` の ID を `rootTargetId` として渡せます。明示的な `rootTargetId`、`targetId`、`windowHandleHash` と他のステップバインドは省略します。プレビューはパッチ適用後の計画を検証し、解決や走査は行いません。解決元に ID がない場合はそのステップで停止し、中間の操作も実行しません。初回結果は `data.controlLists`、リプレイは過去の `controlListSummaries` のみを返し、再解決・再列挙は行いません。

`{"windowHandleHash":"<windowHandleHash>","name":"save","controlType":"Button","evidenceLevel":"standard"}` は「Save」や「Save a copy」などのボタンに一致します。「Save」だけを探す場合は代わりに `"nameExact":"Save"` を指定します。`name` は検索語の前後の空白を除き、ASCII の大文字と小文字を区別せず部分一致で検索します。`nameExact` は大文字と小文字、前後の空白を区別します。両方は指定できません。ページ分割やプレビューの短縮前に、完全な UIA 名で照合します。

名前で絞り込む場合、保護されたコントロールは対象外です。保護状態や名前を取得できず、他の条件でも除外できない場合は、`truncationReason="name_unavailable"`、`searchComplete=false` でページを終了し、`nextOffset` は返しません。名前の条件を外すと取得可能な項目を確認できます。

安定した ID で調べるには `"automationId":"SaveCommand"` を指定します。`target.resolve` と同様に検索値の前後の空白を除き、ASCII の大文字と小文字を区別せず完全な AutomationId と照合します。名前、型、状態の条件と併用でき、すべての条件をページ分割前に適用します。`automationIdPreview` ではなく完全な ID を使い、保護されたコントロールは除外します。一致する可能性があるコントロールの保護状態や ID が取得できない場合、`truncationReason="automation_id_unavailable"`、`searchComplete=false` で終了し、`nextOffset` は返しません。この条件を外すと取得可能な項目を確認できます。複数条件では最初に判明した不明条件を返すため、`state_unknown` または `name_unavailable` が優先される場合があります。

アプリ固有の UIA クラスを絞り込むには、`target.list` に `"className":"Button"` を指定します。`target.resolve` と同様、検索値のみ前後の空白を除き、ASCII の大文字と小文字を区別せず完全一致させます。他の条件と組み合わせ、ページ分割前に適用します。クラス情報だけの条件では保護されたコントロールを除外せず、名前と AutomationId の保護チェックは維持します。一致する可能性のあるクラスが取得不能または未対応の場合、`truncationReason="class_name_unavailable"`、`searchComplete=false` で終了し、`nextOffset` は返しません。複数条件では最初の不明条件を優先します。この条件は出力行にクラス名を追加しません。

`target.list` の各行と `target.resolve` の UIA ターゲットで、`isEnabled`（有効）と `isOffscreen`（画面外）を確認できます。`null` は真偽値を取得できなかったことを示します。どちらも読み取り時点の状態で、`target.preview` はキャッシュ値を返します。有効になるまで待つには、`observe.waitFor` に `condition="uia_enabled"` を指定します。

`isEnabled` と `isOffscreen` は個別にも組み合わせても指定できます。例：`{"windowHandleHash":"<windowHandleHash>","controlType":"Button","isEnabled":true,"isOffscreen":false,"evidenceLevel":"standard"}` は UIA が有効かつ画面内と報告したボタンを列挙します。クリックできる保証はありません。状態が不明で一致を判定できない場合、そこでページを終了し、`data.truncationReason="state_unknown"` と `searchComplete=false` を返します。`nextOffset` はありません。`evidence.unknownState` が示す条件を外して `offset=0` から再取得します。

`offset`（0–1998、既定値 0）は、すべての条件で絞り込んだ後、一致するコントロールを幅優先順に指定件数だけスキップします。`data.truncationReason="result_limit"` の場合のみ、次の一致が確認され、`data.nextOffset` が返ります。値が 20 なら、同じウィンドウと絞り込み条件で次のページを取得します。例：`{"windowHandleHash":"<windowHandleHash>","controlType":"Button","offset":20,"evidenceLevel":"standard"}`。

呼び出しごとに現在の UIA ツリーを再走査するため、画面が変わるとページ間で重複や抜けが生じることがあります。スキップしたコントロールにも時間と走査件数の制限が適用されます。`data.searchComplete` は今回の走査が完了したかを示し、スキップした項目まで返したことを意味しません。`false` の場合、`nextOffset` がなくても、一覧にないコントロールが存在しないとは判断できません。

保護されたコントロールや保護状態が不明な場合は、`labelsOmitted` に `name` と `automationId` を省略した理由が入ります。128 文字を超えるラベルは `namePreview` または `automationIdPreview` として先頭部分だけを返すため、完全一致のセレクターには使えません。

`target.list` は選択操作をせず、`SelectionItem.IsSelected` の `isSelected` も返します。`{"windowHandleHash":"<windowHandleHash>","controlType":"TabItem","isSelected":true,"evidenceLevel":"standard"}` で選択済みタブを検索できます。`false` は未選択と確認できた項目のみを対象とし、未対応・取得不能は `null` のままです。選択・有効・画面外フィルターはページ分割前に適用され、必要な状態が不明な候補では `state_unknown` でページを終了し、継続位置を返しません。

## ウィンドウの位置とサイズを設定する

最大化ウィンドウを配置する前に、`WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE=1` で既定で非表示の intrusive ツールを有効にし、`window.restore` に `{"windowHandleHash":"<windowHandleHash>","restoreMaximized":true,"acknowledgeIntrusive":true,"expectedImpact":["windowMayRestore"],"reason":"選択ウィンドウを通常状態に戻して配置する"}` を渡します。省略または false は最小化のみ解除し、最大化を維持します。true は最大化から最小化した場合も通常状態を要求し、既に通常なら派発しません。`ShowWindow` は最大 1 回で、同じ HWND・スレッド・プロセスの状態を独立して再読します。戻り値は以前の可視性であり成功確認ではありません。`verified`、`windowIdentityMatched`、`restoreApplied`、`maximizedBefore`、`maximizedAfter` を確認します。true の成功には最小化・最大化が共に false である必要があります。前景と配置が変わる場合があり、同期呼び出しの強制キャンセルは保証しません。入力フォールバックや自動再試行は行いません。再読・同一性の失敗では派発証拠を保持し、別 owner に状態を帰属させません。ワークフローのリプレイは再度復元しません。`window.setBounds` は暗黙に復元しません。

`window.list` と `window.active` の各ライブ行は `monitor` を含みます。`monitor.available=true` の場合、`bounds` は最大交差領域または最も近いディスプレイの矩形、`workArea` はタスクバー等の予約領域を除く作業領域、`primary` はプライマリ表示を返します。座標は負の原点も許容する物理画面ピクセルです。`window.setBounds` の引数選択に利用できます。画面外では最寄りを、最小化中は最小化前の矩形で選択します。値はライブ標本であり、配置の予約やサイズ適合を保証しません。モニターまたは DPI 読み取り失敗では `available=false`、null の矩形と固定 `reason` を返し、主画面の寸法を推測しません。他の読み取り可能なウィンドウ情報は保持します。

`window.setBounds` は既定で公開され、現在表示中で最小化・最大化されていないトップレベルウィンドウを対象にします。`window.list` からハッシュを取得して呼び出します。

```json
{"windowHandleHash":"<windowHandleHash>","left":-100,"top":40,"width":800,"height":600,"evidenceLevel":"standard"}
```

4 つの幾何パラメーターは必須です。座標は `physical_screen` の物理ピクセルで、不可視のリサイズ境界を含む `GetWindowRect` 外枠を表します。`window.list` の DWM 可視 `bounds` や `clientBounds` とは異なります。負の原点を許可し、サイズは正の i32、右端・下端も i32 範囲内を要求します。切り詰め、中央配置、自動復元は行いません。

`NOACTIVATE | NOZORDER | NOOWNERZORDER` を指定した `SetWindowPos` を最大 1 回だけ呼び出します。入力や別のフォールバックは使いません。配置変更は可視のため `backgroundSafe=false` を保持します。アプリ自身のウィンドウプロシージャによるフォーカス変更は防げません。同期呼び出しのハードキャンセルは保証しません。

`boundsSetAcknowledged` は API 確認、`boundsMatched` は独立した正確な読み戻し一致です。`boundsVerified` は API 確認、有効な状態と同一性、DPI コンテキストの復元成功も要求します。初期一致でも再読し、安定した一致は `boundsAlreadyMatched=true`、`dispatched=false`、`boundsVerified=false` を返します。アプリのサイズ制約や非同期レイアウトでは送信後に `verification_failed` となる場合があります。`requestedBounds`、`boundsBefore`、`boundsAfter` を確認し、無条件に再試行しないでください。

PMV2 に入れない場合は送信しません。復元失敗は `dpiContextRestored=false` と実際の進行を保持します。HWND・スレッド・プロセス確認と送信は非原子的で、同一スレッド・プロセス内の HWND 再利用を完全には検知できません。ワークフローの事前検証、復旧引数検証、同一接続での冪等リプレイに対応します。`windowFromStep` で同じワークフローのフィルター付き `window.list` または `window_present` の完全かつ一意な結果を参照し、レイアウトステップの明示的ハッシュを省略します。未一致・複数一致・検索未完了は参照元で停止し、レイアウトしません。バインディングは復元・フォーカス変更・再試行の許可を追加しません。第三者アプリとモニター間 DPI 互換性は個別の受入検証が必要です。

同じプレビュー可能なワークフロー内で一意なウィンドウを検索し、レイアウトします。プロセス ID とタイトルを対象の検索条件に置き換えます。

```json
{"idempotencyKey":"layout-report","steps":[
  {"tool":"window.list","arguments":{"processId":42,"titleExact":"Report"}},
  {"tool":"window.setBounds","windowFromStep":0,"arguments":{"left":-100,"top":40,"width":800,"height":600}}
]}
```

## 解決済みの項目を表示範囲へスクロールする

ScrollItemPattern を公開する解決済み項目には、`action.interact` へ `{"action":"scrollIntoView","targetId":"<targetId>","executionMode":"semantic"}` を指定します。`auto` も対応します。項目自身の ScrollPattern は不要です。既存の `action.scroll` は引き続き方向と量でコンテナーをスクロールします。

`timeoutMs` は対象検索を制限しますが、COM provider 呼び出しの実行時間の上限ではありません。この操作は項目の選択、クリック、フォーカスを明示的に行わず、ウィンドウメッセージ、システム入力、仮想項目の実体化へフォールバックしません。外部 provider がフォーカスを変える可能性はあるため、前面/カーソルの観測を確認してください。`scrollIntoViewAcknowledged` は API の応答、`offscreenBefore/After` は IsOffscreen のサンプル、`targetInViewObserved` は読み取れた非オフスクリーン状態を示します。`visibilityChangeObserved` は状態変化と元から表示範囲内の項目を区別します。`scrollIntoViewVerified` は応答と同一性を確認した非オフスクリーンサンプルを必要としますが、完全な可視性、遮蔽の不在、クリック可能性は証明しません。全体の `verified` は false のままです。不明な値は null とし、同一性が失われた場合は送信記録を残してサンプルを破棄します。部分送信や応答未確認時は無条件に再実行しないでください。

解決済み DOM 対象にも同じ操作を auto/semantic モードで使用できます。保存した条件を元のページで再検索し、固定の instant/nearest オプションで一度だけスクリプトを呼び出します。複数の祖先コンテナーをスクロールする場合があります。CDP のマウス/キー入力、focus、click、ホイールへのフォールバックは行いませんが、ページのイベント処理は状態を変更できます。DOM では UIA IsOffscreen フィールドを使わず、null 許容の `viewportIntersectionBefore/After`、`viewportIntersectionChangeObserved`、`domTargetMatchedAfter` を確認します。矩形とページの表示領域の交差のみを示し、祖先によるクリッピング、遮蔽、クリック可能性を保証しません。全体の `verified` は false のままです。同一性喪失や読み取り失敗は後サンプルを破棄しますが、呼び出し応答は取り消しません。

DOM の `timeoutMs` は CDP 通信待機を制限します（50–5000 ms、有効上限 2500 ms）。ブラウザーが受信済みの JavaScript は中止しません。送信済みで応答未確認の操作は送信状態不明として保持し、無条件に再実行しないでください。スクロール後の座標入力前には対象を再解決してください。background/intrusive モードと他の対象種別は実行前に拒否し、フォールバックしません。

## 変更前にコントロールの状態を読む

`target.resolve` がウィンドウ範囲の UIA `targetId` を返した後、`target.read` に `{"targetId":"<targetId>"}` を渡すと、`isEnabled`、`isOffscreen`、`isReadOnly`、`isSelected`、`toggleState` を取得できます。未対応または読み取り不能な属性は `false` ではなく `null` です。これは現在の状態の読み取りです。`target.preview` は引き続きキャッシュのみを読みます。DOM は下記のフォーム状態の読み取りに対応します。座標、画像、OCR、デスクトップ全体の対象は非対応です。

入力値を読む場合は `{"targetId":"<targetId>","includeValue":true,"maxChars":4096,"evidenceLevel":"standard"}` を明示します。非パスワードと確認できた場合のみ ValuePattern の本文を `data.values[0].text` に返します。`valueObservation`、`valueLength`（Unicode スカラー数）、`valueTruncated` を確認してください。空文字の取得成功と値の取得不能は区別されます。既定の要約とワークフローのレシートは本文を含みません。`maxChars` は 1–16384、既定値は 4096 です。

対象を再検索し、読み取り前後にウィンドウと RuntimeId の同一性を確認します。同一性を確認できなくなった場合はサンプルを破棄します。キャッシュ更新、クリック、フォーカス、書き込み、復帰、画像取得、OCR・クリップボードへのフォールバックは行いません。`timeoutMs`（50–5000、既定値 1000）は対象検索の予算であり、COM 呼び出しの厳密な期限ではありません。後続操作時にも同じ状態であることは保証しません。

文書本文を読む場合は `{"targetId":"<targetId>","includeText":true,"maxChars":4096,"evidenceLevel":"standard"}` を明示します。`includeText` は既定で `false`、`includeValue` とは独立です。保護されていないと確認した後、TextPattern の `DocumentRange` のみを読み、`data.texts[0].text` に返します。`textObservation` は `not_requested`、`observed`、`unsupported_pattern`、`protected_control`、`protection_unknown`、`read_failed` を返します。`textReadAttempted` は DocumentRange 読み取りの開始を示します。未対応の場合、別の本文ソースにはフォールバックしません。

`textReturnedChars` は返された Unicode スカラー数、`textTruncated` は `maxChars` を超えるサンプルの検出を示します。取得できない場合は両方とも `null` です。有限 UTF-16 予算と追加スカラーのプローブを使用し、全文長は報告しません。空文書の取得成功は `""` を返します。本文は要約、evidence、ワークフロー・リプレイのレシートには入りません。DocumentRange はヘッダー、脚注、注釈などを含まない場合があります。

### 文書をページ単位で読み取る

UIA 文書では `{"targetId":"<targetId>","includeText":true,"textOffset":16384,"maxChars":16384,"evidenceLevel":"standard"}` を指定します。`textOffset` は既定 0、範囲 0–65536 の Unicode スカラー数で、UTF-16 単位や書記素クラスタ数ではありません。明示指定は 0 も含め `includeText=true` と document scope が必須です。DOM、selection、本文を要求しない読み取りでは拒否します。既存の DOM・選択範囲呼び出しでは省略します。

`data.textNextOffset` が非 null の場合だけ次ページに使用します。有界の接頭部を読み、範囲端点、選択、フォーカス、スクロールを変更しません。`textOffsetUnit=unicode_scalar`、`textConsistency=live_sequential_not_snapshot` は逐次ライブ読み取りを示し、ページ間の変更で重複・欠落が生じます。追加文字を検出し、次の開始点が 65536 以下の場合のみカーソルを返します。後続本文があっても上限を超える場合は `textTruncated=true`、`textContinuationLimitReached=true`、`textNextOffset=null` で、EOF ではありません。取得成功した空の末尾・EOF では両フラグが false です。読み取り前後の保護状態・同一性確認に失敗した場合は本文とカーソルを破棄します。カーソルは直接の standard/debug data のみに含め、要約、evidence、監査、ワークフロー・リプレイのレシートには含めません。他のレシートメタデータは過去の読み取りを表し、新しい観測ではありません。

### 文書の選択テキストを読み取る

ウィンドウ範囲で解決した UIA 文書に `target.read` を呼び出します：`{"targetId":"<targetId>","includeText":true,"textScope":"selection","maxChars":4096,"evidenceLevel":"standard"}`。`textScope` の省略または `document` は上記の DocumentRange 動作を維持します。`selection` は `includeText=true` が必須で、DOM ターゲットには対応しません。

`data.texts` は provider 順の `{rangeIndex,text}` 配列です。最大 16 範囲で Unicode スカラー数の `maxChars` 予算を共有し、区切り文字は追加しません。`selectionRangeCount` は provider の範囲数、`selectionRangesInspected` は確認済み範囲数、`selectionCollapsedRanges` は本文を読まないキャレット範囲数です。完全な空選択またはキャレットのみなら `texts=[]` を返します。`unsupported_selection` は選択がないことの確認ではありません。

`textTruncationReason` は null、`character_limit`、`range_limit`、`character_and_range_limit` のいずれかです。`textTruncated=true` は文字または範囲の取得が不完全であることを示し、省略長は報告しません。試行した範囲の読み取りに失敗すると全選択本文を破棄し `textObservation=read_failed` を返します。識別情報の不一致は全サンプルを破棄します。読み取りでは選択変更、フォーカス、スクロール、クリップボードの API を呼び出さず、OCR にもフォールバックしません。選択は呼び出し間で変化でき、原子的なスナップショットではありません。本文は要約、evidence、ワークフロー・リプレイのレシートには入りません。

### スクロールせずに位置を読み取る

ウィンドウ範囲の UIA ターゲットまたは解決済み DOM 要素に `target.read` を呼び出し、`{"targetId":"<targetId>","includeScroll":true,"evidenceLevel":"standard"}` を指定します。既定値は false です。スクロール、フォーカス、入力、キャプチャ API は呼び出しません。UIA は ScrollPattern と保護されていないことの明示的な確認が必要です。

UIA は `data.scrollValues[0]` に `horizontalScrollable`/`verticalScrollable`、位置の `horizontalPercent`/`verticalPercent`、表示割合の `horizontalViewSize`/`verticalViewSize` を返します。割合は 0–100 の有限値だけを受け付け、不明、無効値、NoScroll=-1 は null です。`horizontalAtStart`/`horizontalAtEnd` と縦軸の対応フィールドは、その軸が明示的にスクロール可能で割合が既知の場合だけ真偽値になります。スクロールできない軸を端点到達とは報告しません。

UIA の `scrollObservation` は `not_requested`、`unsupported_pattern`、`protected_control`、`protection_unknown`、`read_failed`、`observed` を区別します。一部のプロパティが失敗しても既知の値は保持し、すべて不明なら read_failed です。`scrollReadAttempted` はプロパティの読み取り開始を示します。順次サンプルであり、原子的な状態や今後コンテンツが増えないことは保証しません。サンプルは要約、証拠、ワークフロー/再生レシートに含めず、識別子の不一致で破棄します。

DOM の `data.scrollValues[0]` は代わりに、生の `scrollLeft`、`scrollTop`、`scrollWidth`、`scrollHeight`、`clientWidth`、`clientHeight` と `unit="css_px"`、`scope="resolved_element"` を返します。解決済み要素自体だけを読み取り、スクロール可能な祖先やビューポートを自動選択しません。負数と小数のオフセットを保持し、RTL／逆方向レイアウトでも割合、スクロール可否、開始／終了フラグを導出しません。`documentElement`、`body`、input/textarea/select/option/iframe、編集可能領域、非 HTMLElement は `scrollObservation=unsupported_control` を返します。レイアウトボックスがなければ `no_layout_box`、無効な指標なら `read_failed` とし、部分値やゼロの代入は返しません。六つの有限値は要求されたフォーム／本文状態と同じページ評価で採取し、直接の standard/debug `data.scrollValues` のみに含めます。evidence、要約、監査、ターゲットキャッシュ、ワークフロー／再生レシートには含めません。対象消失、読み取り失敗、期限超過では破棄し、スクロール、書き込み、フォーカス、フォールバックは行いません。

### DOM 候補の検出

`WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` または DOM を含む自動化プロファイルで provider を有効にし、ループバック CDP エンドポイントを設定します。似た要素が複数ある場合は、まず `dom.list` で候補を取得します。

```json
{"selector":"form input","pageId":"<pageId>","offset":0,"limit":20,"evidenceLevel":"standard"}
```

`data.candidates` から選んだ候補の `resolve` オブジェクトをそのまま `target.resolve` に渡し、返された `targetId` を `target.read` または `action.interact` で使用します。候補はゼロ始まりの絞り込み後 `index`、タグ/型、明示 role、有効/読み取り専用状態を返し、値や要素テキストは返しません。一覧取得はターゲットのキャッシュ、フォーカス、クリック、入力、撮影を行いません。候補ロケーターは直接の standard/debug data にのみ含まれ、要約、監査メタデータ、ワークフローレシートには残りません。

空白でない `selector`、`text`、`role` のいずれかが必要です。条件は `dom.find` と同じく、明示 role の一致と大文字小文字を区別しないテキスト部分一致を selector と組み合わせます。対象はトップレベル文書のみです。絞り込み後にページ分割し、`offset` は 0–1999、`limit` は 1–50 です。selector 候補を最大 2000 個確認します。追加の一致を確認した場合のみ `truncationReason="result_limit"` と `nextOffset` を返します。`scan_limit` は未確認の要素が残ることを示し、継続オフセットは返しません。`searchComplete=false` を完全な空検索と解釈してはなりません。

再利用可能なロケーターは最大 128 階層・4096 バイトの正確な構造 CSS パスです。生成できなければ `resolve=null` と `locatorUnavailableReason` を返します。パスは文書内の位置であり、ノードの同一性を保証しません。挿入、並べ替え、ナビゲーション後は再取得が必要です。HTTP 検出では実際の `pageId` を固定します。条件なしの直接 WebSocket は設定された接続先を使用し、仮の `direct` をページ条件に追加しません。ページ検索失敗時に別ページへフォールバックしません。

`timeoutMs` は 50–5000、既定値 1000 です。ページ選択と評価は `min(timeoutMs,2500)` ミリ秒のクライアント CDP I/O 予算を共有し、遅延結果は破棄します。ブラウザーの JavaScript を取り消すものではなく、CSS 評価の厳密な期限でもありません。

### DOM 状態と本文を読み取る

`target.resolve(kind="dom")` が返す `targetId` に対して、`target.read` は現在の `isEnabled`、`isReadOnly`、`isSelected`、`toggleState` を読み取ります。未対応属性は null、`isOffscreen` は常に null です。各読み取りはキャッシュされたページの WebSocket エンドポイントと selector/text/role を再検索します。`identitySemantics="locator_requery"` は呼び出し間で同じ DOM ノードが保持されたことを保証しません。対象消失、接続失敗、スクリプト例外では停止し、別ページやキャッシュ状態へフォールバックしません。

`expansionState` は同じライブページ評価内で採取します。ネイティブ `HTMLDetailsElement` は `open=true` を `expanded`、`open=false` を `collapsed` として返し、`aria-expanded` より優先します。他の HTMLElement は厳密に一致する `aria-expanded="true"` または `"false"` のみを受け付け、それぞれ `expanded`、`collapsed` を返します。属性なし、空値、大文字小文字の違い、前後の空白、その他のトークン、非 HTML 要素は null です。DOM は CSS や子孫の可視性から展開状態を推測せず、`leafNode` や `partiallyExpanded` を返しません。展開、折りたたみ、フォーカス、入力、別方式へのフォールバックは行いません。生の ARIA トークンではなく正規化したスカラーのみを返し、evidence、要約、初回実行のワークフローレシートに含む場合があります。再生ではページを読み直さず、展開状態の標本も返しません。

```json
{"targetId":"<domTargetId>","includeValue":true,"maxChars":4096,"evidenceLevel":"standard"}
```

値は明示的な要求時のみ読み取ります。対象は textarea または `input type="text"` で、いずれも `autocomplete` が空・`on`・`off` の場合に限定します。他の入力型や自動入力の意味を持つ項目から値を返しません。空文字の取得成功は有効です。Unicode スカラー数で制限した値は `data.values[0].text` のみに返し、evidence・要約・ワークフローのレシートには含めません。

記事領域や状態メッセージを読むには、解決済み DOM target ID に対して `target.read` を呼び出し、`includeText=true` と `evidenceLevel="standard"` を指定します。`textScope` は省略または `document` のみで、ページ全体ではなく解決済み HTMLElement の部分木を意味します。`data.texts[0].text` はフィルター済みテキストノードを DOM 順に返し、空でないノード間に改行を挿入して元の空白を保持します。ブラウザーのレイアウト、ビューポート内表示、非遮蔽の証明ではありません。iframe／shadow tree、HTML、属性、CSS 生成文字は読みません。

input/textarea/select/option、編集可能領域、script/style/template/noscript/iframe、および `hidden`、`display:none`、`visibility:hidden/collapse` の部分木を除外し、ルートの祖先も検査します。読めないルートは `unsupported_control` または `hidden_control` として本文なしで返します。フォーム値は読まず、`includeValue` は独立です。`maxChars` は挿入改行を含む Unicode スカラー数です。`textTruncated=true` は追加文字の検出を、`textScanComplete=false` は未走査部分の存在を示します。本文サンプラーは祖先を含む最大 2048 ノード、祖先と部分木それぞれ深さ 64 を上限とします。この上限は既存のロケーター照合やブラウザー全体の実行を制限しません。走査上限では `textObservation=incomplete` として部分本文を破棄します。完全な空サンプルは空文字を返します。`textObservation`、`textReturnedChars`、`textTruncated`、`textScanComplete` を確認してください。本文は evidence・要約・監査・ターゲットキャッシュ・ワークフロー／再生レシートに含みません。DOM は `textScope=selection` と `includeRangeValue=true` をページアクセス前に拒否します。`includeScroll` は上記の要素指標を独立に要求します。

`timeoutMs` は `min(timeoutMs,2500)` ミリ秒のクライアント CDP I/O 予算です。リモート JavaScript の停止やブラウザー実行の厳密な期限は保証しません。期限後のサンプルは破棄します。ワークフローの `targetFromStep` も同じ制約で DOM 解決元を受け付けます。リプレイは再検索せず、値本文を保持しない過去のレシートを返します。

### Web 要素・状態を待つ

`condition=dom_enabled` または `dom_disabled` でネイティブ HTML の有効状態を待機し、その後に別の明示的操作を実行します。`:enabled`/`:disabled` を読み取り、disabled な fieldset と最初の legend の例外を含みます。要素不在や通常の div など状態が適用されない要素では待機を続け、無効状態と判定しません。完了標本は `isEnabled` と `enabledObservation`（`observed`、`not_found`、`not_exposed`）を返します。`aria-disabled`、可視性、クリック可能性は推論しません。ページを固定してロケーターを再検索し、失敗・期限後の標本は一致しません。クリック、フォーカス、スクロール、画面取得、属性変更は行いません。workflow replay は履歴を返し、ページを再読しません。ネイティブセッション/ウィンドウのバインドと状態期待値の引数は拒否します。

```json
{"condition":"dom_enabled","query":{"selector":"#submit"},"timeoutMs":3000}
```

`condition=dom_expansion_state` と `expectedExpansionState=expanded` または `collapsed` で折り畳みパネルを待機します。各標本ではネイティブの `details.open` を優先し、その他の HTMLElement では厳密な `aria-expanded="true"/"false"` のみを読みます。要素不在、ARIA の欠落・無効値、非 HTML 要素では待機を続け、`collapsed` と判定しません。完了した標本は `expansionState` と `expansionStateObservation`（`observed`、`not_found`、`not_exposed`）を返し、失敗・期限後の読み取りは一致しません。展開・折り畳み操作、フォーカス、画面取得、CSS 推論は行いません。ページを固定し、ロケーターを再検索するため、置換ノードも一致できます。ネイティブセッション・ウィンドウのバインドと UIA 固有状態は拒否します。workflow replay は履歴のみを返し、ページを再確認しません。

```json
{"condition":"dom_expansion_state","expectedExpansionState":"expanded","query":{"selector":"#panel"},"timeoutMs":3000}
```

`condition="dom_value_equals"` と `expectedValue` で現在の `.value` property を待機します。例：`{"condition":"dom_value_equals","expectedValue":"Ready🦀","query":{"pageId":"<pageId>","selector":"#entry"}}`。autocomplete が空/on/off の textarea と text input のみを扱い、その他または保護された要素は直ちに失敗します。比較は大文字小文字、空白、Unicode を正規化せず保持し、空文字を含め最大 16384 Unicode scalar を受け付けます。要素不在または有効な不一致は再観測します。実際値と期待値の本文は結果、要約、監査、workflow/replay receipt に含めません。現在値の標本だけを確認し、value attribute や保存完了の証明にはしません。

DOM provider を有効にし、ループバック CDP を設定してから `observe.waitFor` を呼び出します：`{"condition":"dom_present","query":{"pageId":"<pageId>","selector":"#save-success"},"timeoutMs":5000}`。読み込み表示の消失には `dom_absent` を使います。`query` は `selector`、`text`、`role`、`pageId`、`pageUrl`、`pageTitle` のみを受け付け、指定値は空白以外を含む文字列とし、要素の条件を一つ以上指定します。ウィンドウハッシュとネイティブ観測 sessionId は受け付けません。

最初の読み取りでページが一意に一致する必要があります。pageId は完全一致、pageUrl/pageTitle は大文字小文字を区別する部分一致です。同じ endpoint と target ID を固定し、各読み取りの前後で確認します。ページが失われても別ページへ切り替えません。ロケーターを再検索する方式で、ノードや文書を固定せず、同じページ内のナビゲーションも防ぎません。トップレベル document のみを検査し、iframe 内や shadow tree は対象外です。存在は可視性、有効状態、クリック可能性、保存完了を証明しません。

出現・消失条件では、完全な Boolean サンプルだけが条件を満たせます。ページ終了、スクリプト・通信失敗、識別情報の不一致を消失とみなしません。各読み取りは待機の残り時間を共有し、CDP 通信は最大 2500ms です。遅延サンプルは成功せず、期限はリモート JavaScript を強制停止しません。結果は found、完全性、識別情報の診断のみで、本文、フォーム値、ターゲットオブジェクトを返しません。入力、フォーカス、キャプチャ、ターゲットキャッシュへの書き込みは行いません。`conditionVerified=true` はその条件サンプルのみを確認し、全体の `verified=false` を維持します。成功したワークフローを同じキーで再生しても、履歴の回収だけでページを再検索しません。

### スライダーや進捗表示を読み取る

解決済みでウィンドウに限定した UIA ターゲットに対し、`target.read` に `{"targetId":"<targetId>","includeRangeValue":true,"evidenceLevel":"standard"}` を渡すと RangeValuePattern の読み取りを独立して有効にします。値の設定やテキスト・OCR・入力へのフォールバックは行いません。利用可能な場合、`supportedPatterns` に `RangeValue` が含まれます。

サンプルは `data.rangeValues[0]` のみに返り、`value`、`minimum`、`maximum`、`smallChange`、`largeChange`、`isReadOnly` を含みます。失敗・非対応・非有限のプロパティは `null`、ゼロ・負数・小数は保持します。`GetCurrentPropertyValueEx(..., true)` と厳密な数値/真偽値型を使用し、UIA の既定値への置換を受け入れません。書き込み前の確認と読戻しにも同じ規則を適用し、境界不明なら setter を呼び出さず、後値が不明ならゼロ設定を確認できません。`rangeValueObservation=observed` は少なくとも 1 項目を読み取ったことだけを示し、全項目の取得や逐次読み取りの原子性を保証しません。全項目を取得できない場合は `read_failed`、パターンがない場合は `unsupported_pattern` です。

`includeRangeValue` の既定値は `false` です。`rangeValueReadAttempted` は最初の範囲プロパティ getter に入るまで false です。保護されたコントロールや保護状態が不明な場合は読み取りません。識別が失われた場合はサンプルを破棄し、試行フラグのみ保持します。evidence・既定の要約・ワークフローのレシートとリプレイに数値は含まれません。直接取得するには standard/debug を指定します。`includeValue` と `includeText` は独立したオプションのままです。

### スクロール位置を設定する

ScrollPattern を公開する解決済みのウィンドウ限定 UIA ターゲットに、action.interact と action=setScrollPercent、horizontalPercent または verticalPercent を指定します。各軸は 0（先頭）から 100（末尾）の有限 JSON 数値で、少なくとも一軸が必須です。省略軸は NoScroll=-1 で変更しません。auto/semantic のみ対応し、他のアクションは両フィールドを拒否します。ピクセル変換、丸め、反復スクロール、DOM・メッセージ・入力へのフォールバックはありません。

非保護状態を確認し、指定軸のスクロール可否と現在の百分率を UIA 既定値なしで厳密に読み取ります。初期位置が完全一致すれば変更を省略して独立に再読し、そうでなければ ScrollPattern.SetScrollPercent を最大一回呼びます。scrollPercentAlreadyMatched は前後の一致を要求します。scrollPercentSetAcknowledged は呼び出し確認を、scrollPercentVerified はその確認とウィンドウ／runtime 身元・指定軸の完全一致を要求します。全体の verified は false です。省略軸や不明な読取比較は null で、身元喪失時は比較を破棄して派発進捗を保持します。失敗した setter は一致した読取でも検証済みになりません。

量子化や非同期レイアウトにより呼び出し確認後も不一致になり得ます。位置は target.read(includeScroll=true) で別に取得します。検索タイムアウトは同期 COM 呼び出しの上限ではなく、順次読取と身元確認は非原子的で業務完了を証明しません。アクション／ワークフローのレシートは位置数値を含まず、再生で位置を再設定しません。

### スライダーの値を設定する

解決済みでウィンドウに限定した UIA ターゲットに、`action.interact` と `{"action":"setRangeValue","targetId":"<targetId>","rangeValue":25.5,"executionMode":"semantic"}` を使用します。`rangeValue` は有限 JSON 数値が必須です。auto/semantic のみ受け付けます。文字列の解析、クランプ、丸め、ステップへの量子化、ドラッグ・キー・メッセージ・ValuePattern へのフォールバックは行いません。他のアクションはこのフィールドを拒否します。

保護されていない書き込み可能なコントロール、有限で順序の正しい範囲、閉区間内の要求を確認してから RangeValuePattern.SetValue を一度呼び出します。分発前後にウィンドウと要素の識別を確認しますが、確認は非原子的で、同期 COM 呼び出しのハード期限はありません。読み取り専用・不明・範囲外・識別失敗の場合は停止し、自動再試行しません。

`rangeValueSetAcknowledged` は setter の応答確認、`expectedRangeValueObserved` は有限の後値と要求の厳密一致、`rangeValueChangeObserved` は前後値の比較です。`rangeValueVerified` は応答確認・識別一致・後値の厳密一致を要求します。全体の `verified=false` は業務操作の完了を証明しません。provider が量子化した異なる値は不一致です。読戻しが不明なら比較は null、識別失敗では比較を撤回し分発進捗を保持します。アクションのレシートには要求値・サンプル・上下限を含めません。実数値は明示的な `target.read(includeRangeValue=true)` で取得します。

同じ値の再設定にも副作用があり得ます。冪等な復旧には下記 workflow.run を使用します。リプレイは setter を再実行しません。

### チェックボックスやスイッチの状態を指定する

TogglePattern を公開する解決済みのウィンドウ限定 UIA ターゲット、またはネイティブ DOM チェックボックスに、`action.interact` と `{"action":"setToggleState","targetId":"<targetId>","toggleState":"on","executionMode":"semantic"}` を使用します。`toggleState` は必須で、`on`／`off` のみ受け付けます。他のアクションはこのフィールドを拒否します。auto/semantic のみ対応します。座標、OCR、画像ターゲットや background/intrusive は派発前に停止し、キー、メッセージ、システム入力へのフォールバックはありません。既存の `click` は引き続き状態を切り替えます。

DOM はネイティブ `input[type=checkbox]` のみ対応します。無効なコントロール（無効 fieldset 内を含み、最初の legend は例外）、indeterminate、ラジオボタン、ARIA／カスタムコントロールは派発前に拒否します。同じページ評価で再検索して現在の状態を確認し、必要な場合のみ `HTMLElement.click()` を最大 1 回呼び出します。一致時はクリックも input/change イベントも発生しません。同一ノードの即時読み取りで、クリック後の `toggleStateVerified` または無操作の `toggleAlreadySatisfied` を決定します。キャンセル、同期的な差し戻し、ノード置換では再クリックしません。評価前後の page 同一性チェックは、同一ページのナビゲーションや後続の変更を防ぎません。フォーカス、スクロール、画面キャプチャ、入力へのフォールバックは追加しません。全体の `verified` は false のままです。不確実な派発は再試行前に確認し、ワークフローのリプレイは再クリックしません。

UIA の既定値への置換を無効にした厳密な VT_I4 読み取りで、初期状態を on/off と確認する必要があります。不明または indeterminate では循環しません。初期状態が一致すれば Toggle を省略し、`noOp=true` と試行数 0 を返します。それ以外は最大 1 回だけ Toggle を試行し、三状態コントロールが indeterminate になっても繰り返しません。無操作時の `toggleAlreadySatisfied` は独立した再読み取りでの一致を要求します。`toggleStateVerified` は変更の応答確認、ウィンドウ／runtime 同一性、一致する事後状態を要求します。`toggleSetAcknowledged` は応答確認を別に記録し、全体の `verified` は false のままです。

Toggle の応答確認後に明確な反対状態を読んだ場合、10 ms 間隔で読み取りのみを再実行します。スケジューリング予算は 250 ms、事後サンプルは合計最大 26 回です。無操作、応答確認失敗、不明、indeterminate ではポーリングしません。追加の読み取り前後に同一性を確認し、Toggle は繰り返しません。`toggleReadbackSamples`、`toggleReadbackMaxSamples`、`toggleReadbackBudgetMs` で進捗を確認できます。

読み取りと同一性チェックは逐次実行で、アトミックではありません。同一性を失うと状態サンプルを破棄し、派発の進捗は保持します。事後状態が一致しても失敗した応答確認を成功に変更しません。検索タイムアウトと再読み取り予算は同期 COM 呼び出しを制限しません。派発が不確実な場合は状態を確認してから再試行してください。状態一致はアプリケーション処理の完了を証明しません。ワークフロー再実行は過去の結果を返し、Toggle を繰り返しません。

### コントロールを展開・折りたたみする

ウィンドウに限定した解決済み UIA ターゲットが ExpandCollapsePattern を公開する場合、`action.interact` に `{"action":"expand","targetId":"<targetId>","executionMode":"semantic"}` を指定します。折りたたみには `collapse` を使用します。auto/semantic のみ対応し、クリック・メッセージ・システム入力へフォールバックしません。既存の `click` は変更しません。`target.read` の `expansionState` は `collapsed`、`expanded`、`partiallyExpanded`、`leafNode`、取得不能時は null を返します。`target.read` の展開状態は UIA の既定値への置換を無効にして読み取り、厳密な VT_I4 を要求します。取得不能な状態を leafNode として報告しません。

初期状態が一致する場合は操作せず、`noOp=true`、`expansionAlreadySatisfied=true`、送信試行ゼロを返します。それ以外は Expand または Collapse を最大 1 回試行します。葉ノードや不明・取得不能な状態では送信前に停止します。前後の読み取りは原子的ではなく、no-op は初期一致を記録するだけで、その後の状態を保証しません。

`expansionSetAcknowledged` は API 応答を記録します。`expansionVerified` は応答、同一性、一致する後状態を必要とし、no-op では false のままです。全体の `verified` も false です。同一性が失われた場合は状態サンプルと比較を破棄し、応答と送信進捗を保持します。`timeoutMs` は検索を制限しますが、同期 COM 呼び出しの上限ではありません。不明な送信を再試行する前に状態を確認してください。アプリケーションの完了や外部 provider の副作用がないことは保証しません。

### ネイティブ DOM details の状態を設定する

DOM ターゲットがネイティブ `<details>` に一致する場合、auto/semantic の `expand` または `collapse` を使用します。`HTMLDetailsElement.open` の設定は最大 1 回で、既に一致する場合は無操作です。`<summary>` と ARIA のみのカスタムコントロールは拒否します。クリック、フォーカス、スクロール、入力、ARIA 書き換え、フォールバックを行いません。同じ name グループの他の details はブラウザー標準動作で閉じる場合があります。ページのイベントハンドラーを抑止せず、他のページ状態の不変性は保証しません。

キャッシュしたロケーターを再検索し、要求の前後でページ同一性を確認します。呼び出しをまたいだノード固定ではありません。同じ評価内の独立した事後読み取りは、接続された同一ノードに一致する必要があります。応答確認、観測した変化、一致状態は UIA と同じ展開証拠フィールドを使用し、全体の `verified` は false のままです。非同期 toggle ハンドラーなどで後から状態が変化できます。自動再試行や収束ループはありません。`timeoutMs` は最大 2500 ms の転送待機を制限し、受理済み JavaScript を取り消しません。不明な送信は確認してから再試行してください。workflow replay は履歴を返し、再度書き込みません。

### 展開状態を待つ

展開要求の後に `observe.waitFor` で独立して状態を待ち、操作を繰り返しません。

```json
{"condition":"uia_expansion_state","expectedExpansionState":"expanded","windowHandleHash":"<windowHandleHash>","query":{"automationId":"FolderNode"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

この条件だけが `expectedExpansionState` を必須として受け付けます。値は `collapsed`、`expanded`、`partiallyExpanded`、`leafNode` です。ウィンドウ範囲とコントロールセレクターが必要です。毎回 `GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)` の厳密な `VT_I4` を要求し、UIA の既定値への置換を拒否します。pattern 不在、不明な値、読み取り失敗、ウィンドウ同一性の喪失で停止します。完全な検索でコントロールが未検出の場合や、有効な状態が一致しない場合は待機を続けます。展開操作とは異なり、読み取り専用の待機では `leafNode` と照合できます。

一致時は `conditionVerified=true`、`verified=false`、`dispatched=false` を返し、先行操作との因果関係は検証しません。`expansionStateObservation` に診断を保持します。入力、画像取得、ウィンドウ復帰は行いません。任意のネイティブ UIA セッションでは展開属性通知で独立読み取りを起こし、定期再確認も行います。通知自体は状態を検証せず、イベントキューを消費しません。同期 COM が期限を超える場合も、遅れて一致した状態では成功しません。ワークフローのウィンドウ／セッション参照と `automation.step.verify.expected`（`query.windowHandleHash` が必要）にも対応します。再実行は過去の結果を返し、読み取りを繰り返しません。

### 数値の範囲を待つ

`observe.waitFor` で進捗コントロールの provider 値が 80 以上になるのを待ちます。

```json
{"condition":"uia_range_value","minimumRangeValue":80,"windowHandleHash":"<windowHandleHash>","query":{"automationId":"Progress"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

この条件だけが `minimumRangeValue` と `maximumRangeValue` を受け付けます。有限な境界を少なくとも一つ指定し、両端を含めて比較します。両方を指定する場合、下限は上限以下でなければなりません。値は provider の元の単位を使い、百分率への正規化や許容差は適用しません。各サンプルは厳密な `IsPassword=false`、RangeValuePattern、および `GetCurrentPropertyValueEx(RangeValue.Value, true)` からの有限な `VT_R8` を要求します。未対応または読み取り失敗で停止し、同一性の検証に失敗したサンプルは破棄します。完全な検索でコントロールが見つからない場合や、有効な値が範囲外の場合は待機を続けます。

結果に `rangeValue` と `rangeValueObservation` を返します。一致は `conditionVerified=true` のみを設定し、入力、ウィンドウ復帰、画像取得は行わず、操作や因果関係を検証しません。ネイティブセッションでの待機、ワークフローのウィンドウ／セッション参照、および `automation.step.verify.expected`（`query.windowHandleHash` が必要）に対応します。再実行は過去の観測結果を返します。

### コントロール値の完全一致を待つ

フォームが非同期に更新された後、`observe.waitFor` で ValuePattern のテキストを待機します。画像取得や OCR は不要です。

```json
{"condition":"uia_value_equals","expectedValue":"Ready","windowHandleHash":"<windowHandleHash>","query":{"automationId":"StatusEntry"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

この条件だけが `expectedValue` を受け付け、必須とします。最大 16384 Unicode スカラー値で、空文字列や空白だけの文字列も有効です。大文字小文字、空白、Unicode を正規化せず完全一致で比較します。各読み取りは確認済みの `IsPassword=false`、ValuePattern、および `GetCurrentPropertyValueEx(Value.Value, true)` からの厳密な `VT_BSTR` を要求します。失敗や未対応は空文字列ではなく、待機を停止します。完全な検索でコントロールがない場合や読み取れた値が異なる場合は待機を続けます。ウィンドウの同一性を失った結果は破棄し、期限後の一致は成功としません。

クライアントは UIA から受信した VARIANT だけを検証します。`VT_EMPTY`、`VT_NULL`、null BSTR ポインター、文字列以外の型、読み取り失敗は通常のテキストとして扱いません。UIA は provider の null BSTR を割り当て済みの空 BSTR に正規化する場合があります。クライアントはその結果と空文字列を区別できないため、`expectedValue=""` に一致する場合があります。条件が確認するのは受信した値だけで、provider の元の表現ではありません。

結果は `valueMatches`（`true`、`false`、`null`）と `valueObservation` 診断だけを返し、`rawState=null` です。応答、レシート、監査メタデータは実際の値と期待するテキストを含みませんが、`expectedValue` は plan ID に反映されます。一致は `conditionVerified=true` とし、`verified=false`、`dispatched=false` を維持し、先行操作との因果関係を証明しません。入力、フォーカス設定、画像取得、フォールバックは行いません。ネイティブセッションは値変更通知を起床の契機とし、定期的な独立読み取りも行います。ワークフローのウィンドウ／セッション参照と `automation.step.verify.expected`（`query.windowHandleHash` が必要、セッション不可）に対応します。再実行は過去の観測結果を返し、読み取りを繰り返しません。

### 同じワークフローで解決・操作・読み取りを行う

新規実行が全体として成功した場合、`evidenceLevel=standard` または `debug` の `data.targetReads["<stepIndex>"]` に各 `target.read` の結果を返します。本文・値・数値範囲・スクロールのサンプルには従来の `includeText`、`includeValue`、`includeRangeValue`、`includeScroll` の明示指定が必要です。省略時は採取しません。既定の summary、ステップレシート、監査はサンプルを含まず、ワークフロー失敗時も先行する読み取り内容を返しません。冪等リプレイは過去の `targetReadSummaries` と `readContentOmitted=true` のみを返し、サンプルや `textNextOffset` を保持せず、再読み取りもしません。現在の内容には新しい読み取りが必要で、最初の応答を失った場合も同じキーから本文を復元できません。新規応答の文書カーソルは従来どおり逐次ライブ読み取りであり、スナップショットではありません。出力予算超過は over-budget を報告し、内容を黙って切り詰めません。

`workflow.run` を有効にした後、`targetFromStep` で先行する `target.resolve` の ID を `target.read`、`target.preview`、`screenshot.capture`、`action.interact`、`action.setValue` または `action.select` に渡せます。次の例をプレビューし、実行時は `dryRun` を `false` にします。ウィンドウハッシュと AutomationId は実際の値に置き換えてください。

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

プレビューは `targetBindings: {"1":0,"2":0,"3":0}` を返し、コントロールの解決やキャッシュの読み取りを行いません。インデックスは 0 始まりで、待機や操作ではなく、前の `target.resolve` のみを参照できます。読み取り元は DOM またはウィンドウ範囲の UIA ターゲットとし、UIA は直接指定または既存のウィンドウ・セッションのステップ参照で範囲を指定します。DOM はフィルター済み document 本文と生の要素スクロール指標に対応し、実行前に `textScope=selection` と `includeRangeValue=true` を拒否します。操作には既存のルート・識別・権限チェックが適用され、参照による権限やフォールバックの追加はありません。後続の読み取りは独立した観測で、操作の成功を自動検証しません。

フォーム操作では `WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS=1` または対象操作を含むプロファイルを有効にします。`action.setValue` と `action.select` は DOM または UIA の解決元を参照する `targetFromStep` と文字列 `value` を受け付けます。setValue の空文字列は編集可能なコントロールを空にします。DOM は一意で完全一致する選択肢の値、UIA コンテナーは一意で完全一致する項目名を使います。無効／読み取り専用、識別確認、読み戻しの既存チェックは維持されます。未有効の操作やパッチ後の不正な引数は全ステップの実行前に計画を拒否します。

参照ステップでは `arguments.targetId`、`arguments.windowHandleHash`、`windowFromStep`、`sessionFromStep` を省略します。パッチ適用後の競合は最初のステップ前に拒否されます。解決が成功しても ID がない場合は `targetBindingSatisfied=false` として解決元で停止し、中間・後続ステップを実行しません。レシートは `targetFromStep` を記録し、値の読み取りを指定しても本文を含みません。冪等リプレイは再解決・再読み取り・操作の再実行を行わず、履歴のレシートのみを返します。ステップ間の状態変化は防ぎません。

## 観測セッション ID を確認する

`observe.list` に `{}` を渡すと、このサーバープロセスが保持するセッションを取得できます。既定の要約は `summary.sessions` のキーに完全な ID を保持します（`evidenceLevel: "standard"` では `data.sessions`）。ID を `observe.stop` に渡して解放するか、有効期限内であれば観測の読み取りに使用します。

各項目は `expiresAt`、`nativeSubscriptionRetained`、`state` を返します。`unexpired` と `expired` はキャッシュされたセッションの期限を示し、`cleanup_retained` はネイティブ後処理の再試行レコードを示します。購読の正常性を保証する状態ではありません。一覧取得はメタデータのみを読み、ウィンドウ列挙、タイトル・ヒント・イベント・画像の取得、イベント消費、TTL 延長、レコード削除、ネイティブ後処理を行いません。

既定は最大 20 件です。`limit`（1–64）を指定し、`nextOffset` を次ページの `offset`（0–128）に渡します。ID は辞書順で、各ページは新しいスナップショットです。同時変更でページ位置が変わる場合があります。保存前の開始要求や他プロセスのセッションは含みません。空の一覧は、すべてのネイティブ後処理の完了を証明しません。

## ワークフロー内で観測セッションを使う

`workflow.run` は実行前に、パッチ適用後の `target.resolve`、`automation.step.resolve`、`observe.waitFor` の画像クエリを検査します。空でない `templateBase64`（指定時に優先）または `templatePath` が必要です。`region` の `left`、`top`、`width`、`height` は符号なし 32 ビット整数で、幅と高さは正の値にします。プレビューではファイルの読み取り、PNG の内容、キャプチャ領域にテンプレートが収まるかは検査しません。

ワークフローは最初のステップの前に OCR クエリと `frame_changed` も検査します。`ocr` と `text` には空白だけではない `query.text` を指定します。`text` を省略した場合は `query.name` を使用できます。`matchMode` は `contains` または `exact`、`caseSensitive` は真偽値です。`language` を指定する場合、空文字や空白だけの値は使えません。画像・文字・画面変化の待機には、セッション ID ではなくトップレベルまたは `query` 内の `windowHandleHash` が必要です。プレビューは画面のキャプチャや OCR 言語のインストール状況の確認を行いません。

`workflow.run`（既定では無効）を有効にし、`sessionFromStep` に先行する `observe.start` のステップ番号（0 始まり）を指定します。次の例ではウィンドウを更新せずに新しいセッションのキャッシュを読み取り、セッションを解放します。再試行にはワークフローの `idempotencyKey` を使い、参照先の開始ステップでは `requestKey`、参照するステップでは `arguments.sessionId` を省略します。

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

ブール値 `alwaysRun`（既定は `false`）は `sessionFromStep` を指定した `observe.stop` ステップでのみ使用できます。`true` にすると `planId` が変わります。`dryRun: true` では、`data.sessionBindings` にすべてのセッション参照、`data.alwaysRunStops` に指定した停止ステップから開始ステップへのインデックスの対応（この例では `{"3":0}`）が表示されます。

途中で失敗した場合、今回の実行で開始に成功したセッションに限り、未実行の `alwaysRun: true` の停止ステップを各 1 回試みます。元の失敗は保持されます。この例でステップ 1 が失敗すると、ステップ 2 を飛ばしてステップ 3 を実行し、`stepsRun` は 3 になります。`evidence.stepReceipts` は元のインデックスと読み取りカーソル（`eventCursor` または `nextCursor`）を保持し、イベント一覧は含みません。

既存のセッションを読む場合は `sessionFromStep` の代わりに `arguments.sessionId` を指定します。要約と標準のどちらでも `evidence.stepReceipts` に同じカーソルが残ります。`observe.events` の続きは `nextCursor` を次回の `cursor` に指定して読み取ります。`missedEvents` が正の場合は、差分に依存する前にスナップショットを更新してください。

停止ステップのインデックスをキーとする `observationStops` は、成功時は `data`、失敗時は `evidence`、監査記録では `summary`、再試行を拒否された場合は `evidence.priorFailure` にあります。実行した対象ステップごとに `afterFailure` と停止結果が記録されます。`releasedBuffers` と、あれば `nativeHandlerRemovalAcknowledged` を確認し、解放が未確認なら開始ステップのインデックスで `observationSessionIds[source]` を取得して `observe.stop` だけを再試行してください。開始失敗時の `observationCleanupSessionId` は別途クリーンアップが必要です。冪等なリプレイではセッションの再作成も停止の再実行も行いません。

復旧パッチ適用後、最初のステップを実行する前に引数を検証します。`cachedOnly: true` は `refresh: true` または `includeFrameDiff: true` と併用できません。`sessionFromStep` でフレームを比較する場合、スナップショットまたは参照先の開始ステップに `windowHandleHash` を指定します（開始時は `hints.windowHandleHash` も使用可能）。開始ステップで `windowFromStep` を使うこともできます。`background_wake` はフレーム比較時のみ使用できます。

### ウィンドウを 1 件選択してから観測を開始する

固定のウィンドウハッシュの代わりに `windowFromStep` を使い、フレーム比較、UIA 待機、ターゲット解決の対象を指定します。`42` と `Report` を対象のプロセス ID とタイトルの一部に置き換えます。参照先の `window.list` では、`titleExact` を単独で使うことも、`titleContains` の代わりに `processId` や `className` と組み合わせることもできます。再起動後もワークフローを使うには、`"processId":42` を `"processName":"notepad"` に変更し、実際のプロセス名を指定します。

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

`dryRun: true` と `evidenceLevel: "standard"` を指定すると、ウィンドウを検索せずに `data.windowBindings` に `{"1":0}` が表示されます。実行時は完全な検索で 1 件だけ一致する必要があります。該当なし、複数一致、検索未完了の場合は `limit: 1` でも `window.list` で停止します。該当ステップのレシートで `windowsCount`、`windowBindingSatisfied`、`result.evidence` を確認します。開始時の `requestKey` と、開始ステップおよびセッションを参照するステップのウィンドウハッシュは省略します。検索結果は検索時点の状態のみを示します。

ウィンドウが後から開く場合は、最初のステップを次の待機に置き換えます。`window.list` を再実行せず、待機で検出したウィンドウをセッションに使います。

```json
{"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42,"titleContains":"Report"},"timeoutMs":10000}}
```

`window_present` 単独では確実な一致が 1 件あれば成功します。`windowFromStep` で参照した場合、複数一致または検索未完了なら待機ステップで停止し、1 件になるまでポーリングを続けません。待機レシートの `windowBindingSatisfied` と `result.evidence.searchComplete` を確認してください。`result.evidence.windowMatchCount` は検索完了時のみ返されます。

### 検出したウィンドウのコントロールを列挙する

`target.list` に `windowFromStep` を指定し、1 回の `workflow.run` でウィンドウとコントロールを検出します。プレビューでは検索しません。プロセス名を変更し、実行時に `dryRun` を `false` にします。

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

参照元は完全な検索で一意のウィンドウを確認する必要があります。フィルター付きの `window_present` 待機も参照できます。一覧ステップでは明示的なウィンドウハッシュ、`targetId`、セッション参照を省略します。初回成功の standard/debug 応答は `data.controlLists["1"]` に `windowHandleHash`、`controls`、`count`、ページ情報と検索状態を返します。行の `runtimeIdHash` とウィンドウハッシュを `target.resolve(kind="uia")` に渡します。行は現在のサンプルであり、キャッシュ済みターゲットではありません。各ページの `searchComplete` と `truncated` を確認し、次ページは新しい検出リクエストで取得します。

要約とステップレシートは行を含みません。レシートの `controlList` はページのメタデータのみ保持します。監査と冪等キャッシュに行は保存しません。リプレイは再列挙せず、`controlLists` の代わりに履歴の `controlListSummaries` と `controlsOmitted=true` を返します。オフセットも履歴です。初回応答を失った場合、現在の行は新しい読み取りリクエストで取得します。失敗したワークフローは先行一覧を返しません。入力、フォーカス変更、選択、値の読み取り、フォールバックは追加しません。

### 検出したウィンドウの文字を読む

`ocr.read` に `windowFromStep` を指定すると、同じワークフローで検出したウィンドウを読み取ります。プロセス条件を置き換え、`dryRun:false` で実行します。プレビューはフレームを取得しません。

```json
{"dryRun":true,"evidenceLevel":"standard","steps":[
  {"tool":"window.list","arguments":{"processName":"Editor"}},
  {"tool":"ocr.read","windowFromStep":0,"arguments":{"granularity":"line","limit":10}}
]}
```

参照先はフィルター付きの先頭ページの `window.list` または `window_present` 待機とし、検索完了かつ一致が 1 件の場合だけ進みます。OCR ステップの明示的ウィンドウハッシュ、target ID、セッション参照は省略します。全ステップ成功後、standard/debug 応答の `data.ocrReads["1"]` に直接呼び出しと同じ OCR ページを返します。`lines` または `words`、座標、ページ情報を含みます。`region` で認識前に切り抜き、`granularity:"word"` で単語を取得できます。新しいページ要求は再取得するため、固定スナップショットではありません。

要約に認識文字は含めません。レシートの `ocrRead` はメタデータと `textOmitted=true` のみ保持し、監査と冪等キャッシュは文字を保存しません。リプレイは再取得せず、`ocrReads` の代わりに履歴の `ocrReadSummaries` と `textOmitted=true` を返します。応答を失った場合は新しい読み取り要求で現在の文字を取得します。失敗したワークフローは先行 OCR ページを返しません。入力、フォーカス変更、復元、画像ファイル、target キャッシュは追加しません。実際の OCR には使用可能なフレームと Windows OCR 言語が必要です。

### セッションを作成せずにコントロールを特定する

「保存」ボタンを一度だけ特定する場合は、次の 2 ステップの `workflow.run` を使います。プロセス名とオートメーション ID を置き換えてください。プレビューは `windowBindings: {"1":0}` を返します。`dryRun` を `false` にして実行し、成功したら `data.targetIds["1"]` を同じサーバープロセスの `target.preview` に渡します。

```json
{
  "dryRun":true,
  "steps":[
    {"tool":"window.list","arguments":{"processName":"Editor"}},
    {"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia","query":{"automationId":"save"}}}
  ]
}
```

ステップ 0 では検索が完了し、一致するウィンドウが 1 つだけである必要があります。`window_present` を指定した `observe.waitFor` も参照できます。ウィンドウを直接指定する `target.resolve` では DOM は対象外です。`sessionFromStep`、`sessionId`、`windowHandleHash`、`query.windowHandleHash` は省略してください。

### セッションを作成せずにコントロールを待つ

次の `workflow.run` のプレビューで、最初のステップで見つけたウィンドウを次のステップがポーリングすることを確認できます。プロセス ID、タイトル、自動化 ID を置き換え、`dryRun` を `false` にすると「保存」ボタンが有効になるまで待ちます。

```json
{
  "dryRun": true, "evidenceLevel": "standard",
  "steps": [
    {"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42,"titleExact":"Report"}}},
    {"tool":"observe.waitFor","windowFromStep":0,"arguments":{"condition":"uia_enabled","query":{"automationId":"save"}}}
  ]
}
```

参照先にはオフセット 0 から始まるフィルター付きの `window.list` または `window_present` の待機を指定します。検索が完了し、一致が 1 件のときだけ次に進みます。ウィンドウを参照する `observe.waitFor` は UIA、テキスト、画像、`frame_changed` に対応します。`windowHandleHash`（`query` 内も含む）、`sessionId`、`sessionFromStep` は省略します。ネイティブイベント通知が必要な場合は上記のセッションを使用します。

### 一致したウィンドウをキャプチャする

スクリーンショットだけが必要な場合は、`screenshot.capture` から上記の一覧または待機ステップを直接参照します。観測セッションは不要です。キャプチャステップとその復旧パッチでは `targetId` と `windowHandleHash` を省略します。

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

フィルターを置き換え、`dryRun` を `false` にすると PNG が保存されます。ワークフローは画像を埋め込まず、ファイルの保存情報を返します。`data.savedScreenshots["1"].fileName`、`captureReliable`、`pngPlaceholder` を確認してください。既定の `report_only` は最小化したウィンドウを復元せず、代わりにプレースホルダーを保存する場合があります。

### セッションのウィンドウでコントロールを待つ

`<windowHandleHash>` を `window.list` が返した値に置き換え、実際のボタン名を指定します。待機ステップは UIA の購読を再利用します。シグナルを受け取るとイベントを消費せずにコントロールを再取得します。購読に失敗するとポーリングに切り替えず、ワークフローを停止します。

```json
{
  "steps": [
    {"tool":"observe.start","arguments":{"includeUiaEvents":true,"windowHandleHash":"<windowHandleHash>","includeWindowSummary":false}},
    {"tool":"observe.waitFor","sessionFromStep":0,"arguments":{"condition":"uia_present","query":{"name":"Save","controlType":"Button"},"timeoutMs":5000}},
    {"tool":"observe.stop","sessionFromStep":0,"alwaysRun":true}
  ]
}
```

この参照を利用できる条件は `uia_present`、`uia_absent`、`uia_toggle_state`、`uia_expansion_state`、`uia_range_value`、`uia_value_equals`、`uia_enabled`、`uia_disabled`、`uia_onscreen`、`uia_offscreen`、`uia_selected`、`uia_unselected` です。待機時のウィンドウハッシュは省略するか、開始時と同じ値を指定します。`eventFallbackMs` は `intervalMs` 以上に設定します。待機に失敗しても `alwaysRun: true` によりセッションの停止を試みます。結果は `evidence.observationStops` で確認できます。

「保存」ボタンが表示されてもまだ使えない場合は、待機ステップの `condition` を `uia_enabled` に変更します。無効になるまで待つ場合は `uia_disabled` を指定します。どちらもウィンドウまたはネイティブセッションと、`automationId` や `nameExact` などのコントロールセレクターが必要です。セッションがない場合、`observe.waitFor` は対象ウィンドウをポーリングします。コントロールが見つからない場合は待機を続け、プロパティを取得できない場合はエラーを返します。読み取り結果は `evidence.isEnabled` と `evidence.enabledObservation` に残ります。一致は取得時の状態だけを示し、クリックの実行や保存の成功は確認しません。

フォームをスクロールした後は、`uia_onscreen` で対象の `IsOffscreen=false` を、`uia_offscreen` で `true` を待ちます。ウィンドウとセレクターの指定方法は `uia_enabled` と同じです。結果は `evidence.isOffscreen` と `evidence.offscreenObservation` で確認できます。待機自体はスクロールしません。対象が見つからない場合は待機を続けます。画面内という判定は、他のウィンドウに隠れていないことやクリックできることを保証しません。

### 同じウィンドウ内でターゲットを特定する

上の 3 ステップが成功したら、`summary.targetIds["1"]`（標準モードでは `data.targetIds["1"]`）を同じサーバープロセスで `target.preview` に渡します。再検索せずに待機中に見つかったボタンを確認できます。`uia_absent` など、ターゲットを返さない待機には対応する項目がありません。

`uia_present` と `uia_absent` でウィンドウを明示するかセッションを使う場合、初回の読み取りでウィンドウハンドル、スレッド、プロセスを記録し、検索の前後に照合します。元のウィンドウを確認できなくなると、コントロールの存在も不在も確定せずに待機を終了します。標準の証跡で `uiaStateIdentityMatched` と `uiaStateIdentityPhase` を確認できます。

ボタンを再検索するには、待機と停止の間に次のステップを挿入します。特定だけが必要な場合は、待機をこのステップで置き換え、開始時の `includeUiaEvents` を省略できます。

```json
{"tool":"target.resolve","sessionFromStep":0,"arguments":{"kind":"uia","query":{"name":"Save","controlType":"Button"}}}
```

開始時に `windowHandleHash`、`hints.windowHandleHash` または `windowFromStep` を指定します。特定時のウィンドウハッシュは省略するか、同じ値を指定します。DOM ターゲットではこの参照は使えません。

4 ステップの例では、インデックス `"1"` は待機、`"2"` は再検索に対応します。観測を停止してもターゲットのキャッシュは消えません。再生時の ID は過去のものです。

プレビューはキャッシュだけを読みます（`cacheOnly: true`、`liveReadAttempted: false`）。`cacheAgeMs` は現在の項目を保存してからの経過時間（ミリ秒）です。同じ ID で置き換えるとリセットされますが、読み取りではリセットされません。0 でも UI が変わっていないとは限りません。`automation.step` の操作後のプレビューには操作前の座標が表示されることがあります。現在の属性を取得するには再度特定し、状態を確認するには `observe.waitFor` を使用します。

## 操作後のウィンドウまたはコントロールの状態を確認する

`automation.step` の `verify.expected` で、条件に合う可視トップレベルウィンドウの存在（`window_present`）または不在（`window_absent`）を確認できます。`query` に `titleExact`、`titleContains`、`className`、`processName`、`processId`、`windowHandleHash` のいずれかを指定します。指定したすべての項目が一致する必要があります。`window.list` と同様に、タイトル条件は 1 つだけ指定できます。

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

コントロールの状態を待つには、次のように `verify.expected` を設定し、ハッシュを `window.list` の戻り値に置き換えます。`resolve` とは別に確認対象を指定できます。

```json
{
  "condition": "uia_enabled",
  "query": { "windowHandleHash": "<windowHandleHash>", "automationId": "Save" }
}
```

一致するコントロールの出現を待つには `uia_present`、検索が完了して一致がないことを確認するには `uia_absent` を指定します。例えば、進捗バーの `automationId` と `uia_absent` を組み合わせると、バーが消えるまで待機できます。対象ウィンドウの消失やツリーの読み取り失敗は不在の証明になりません。

無効になるのを待つ場合は `uia_disabled`、トグル状態を待つ場合は `uia_toggle_state` と `expectedToggleState`（`on`、`off`、`indeterminate`）を指定します。`uia_onscreen`、`uia_offscreen`、`uia_selected`、`uia_unselected`、`uia_expansion_state` も指定でき、展開状態には `expectedExpansionState` が必要です。`uia_range_value` には前述の数値境界を指定でき、`uia_value_equals` には前述の `expectedValue` が必要です。`verify.expected` 内のすべての UIA 条件に `query.windowHandleHash` とコントロールセレクターが必要です。セッションを使わずにポーリングし、入力、画面取得、ウィンドウの復帰は行いません。見つからないコントロールを無効とは判定しません。

待機は最大 4 ステップのうち 1 ステップを使い、操作と任意のプレビューの後、任意の画面取得の前に実行されます。タイムアウトすると画面取得は行いません。`evidence.conditionResult` と `actionResult` は別々に確認してください。`conditionVerified: true` は観測時の状態を示し、操作との因果関係は証明しません。再生時は過去の結果を返します。操作が送信された可能性がある場合、同じ条件で `observe.waitFor` のみを再試行します。

### タブやリスト項目の選択状態を待つ

`observe.waitFor` の `condition` に `"uia_selected"` または `"uia_unselected"` を指定すると、選択操作を行わずに現在の選択状態を読み取ります。例：

```json
{"condition":"uia_selected","windowHandleHash":"<windowHandleHash>","query":{"automationId":"DetailsTab"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

どちらもウィンドウ範囲とコントロールセレクターが必要です。キャッシュではなく、新しく取得したブール型 `SelectionItem.IsSelected` と照合します。非対応、欠落、非ブール値は直ちに失敗し、未選択とは扱いません。コントロール未検出時は待機を続けられますが、どちらの状態も確認しません。`selectedObservation` に読み取り診断を保持します。一致時の `conditionVerified=true` は操作や因果関係の検証ではありません。入力、復元、画像取得は行いません。既存のネイティブセッションでは通常の通知と定期再確認を使用し、選択イベントの購読は追加しません。

`automation.step.verify.expected`（`query.windowHandleHash` が必要）や、既存のウィンドウ／セッション参照を使うワークフロー待機にも対応します。自動化の再実行は過去の結果を返し、読み取りを繰り返しません。

## automation.step の応答を受け取れなかった場合

初回の呼び出しで `recordAudit: true` と機密情報を含まない一意の `idempotencyKey`（前後の空白を除いて最大 256 文字）を指定します。既定では監査記録を作成しません。プレビュー操作やターゲットの解決失敗を含め、実行後にローカルに 1 件記録できます。ドライラン、事前検証での拒否、リプレイでは記録しません。`evidence.auditRecorded` と `auditId` を確認します。リプレイでは `evidence.sourceAuditId` から元の記録を参照できます。

`WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1` を設定し、同じランタイムディレクトリで `audit.query` を呼び出します。再起動後も照会できます。

```json
{"action":"automation.step","idempotencyKey":"preview-42","includeSummary":true,"evidenceLevel":"standard"}
```

`summary.failedStep`、`actionDispatched`（null は不明）、`windowEffectPossible`（ウィンドウの復帰や状態変更の可能性）を確認します。ターゲットや操作の引数は保存されません。メモリ上のリプレイキャッシュも復元されません。記録が見つからない場合や書き込みに失敗した場合も、再実行が安全とは限りません。

`audit.query` で特定の 1 時間を調べる例です。開始時刻 `since` を含み、終了時刻 `before` は含みません。どちらも単独で指定できます。

```json
{"since":"2026-05-30T09:00:00+08:00","before":"2026-05-30T10:00:00+08:00","evidenceLevel":"standard"}
```

`scanTruncated=true` の場合は、結果が空でも同じ時間範囲を指定し、`nextCursor` を `cursor` に渡して次のページを取得します。ワークフローの事前検証では時間範囲とカーソルの形式を確認し、ログとの照合はクエリ実行時に行います。

## クリップボードのテキストを読む

`clipboard.get` は既定でメタデータのみを返します。`summary.clipboard.textAvailable` が false なら Windows で Unicode テキスト形式を利用できません。true かつ `length=0` なら空文字列です。他の形式のデータが残っている場合があります。

本文を取得するには `{"includeText":true,"maxChars":2000,"evidenceLevel":"standard"}` を指定し、`data.clipboard.text` を参照します。全文の長さ（`length`）、上限（`maxChars`）、取得した長さ（`returnedLength`）の単位は UTF-16 コード単位です。サロゲートペアを分割しないため、上限が 2 の場合、`A😀B` からは `A` を返し、`returnedLength=1`、`truncated=true` になります。`truncated` は読み取り時の切り詰めのみを表し、既定の要約ではさらに `textPreview` に短縮されることがあります。

`summary.clipboard.sequenceNumber` は非ゼロの32ビット番号を返し、取得できない場合は `null` になります。テキストの読み取り・レンダリング後、クリップボードを開いたまま取得します。書き込みを明示的に有効にした場合、`clipboard.set` の `text` と一緒に、この値を `expectedSequenceNumber` に指定できます。番号の変化または不明を検出すると、消去前に書き込みを拒否します（`sequenceMatched=false`、`clipboardEmptied=false`、`wroteText=false`、`dispatched=false`）。新しい番号を選ぶ前に現在の内容を再取得して確認し、番号だけを自動更新して再試行しないでください。省略時は従来の無条件置換を維持します。

これは書き込み直前の一度のバージョン確認であり、継続するロックや内容比較ではありません。番号は周回する可能性があり、遅延レンダリングでは増加が遅れ、呼び出し後に他のアプリが更新する可能性もあります。条件付き書き込みの成功時は `expectedSequenceNumber`、`observedSequenceNumber`、`sequenceMatched=true` を返します。observed 値は置換**前**の確認結果であり、次の書き込み用の番号ではありません。

`clipboard.get` で既知の非ゼロ基準番号を取得し、明示的に承認された Copy 操作の後に `observe.waitFor({"condition":"clipboard_changed","sinceSequenceNumber":123,"timeoutMs":3000,"intervalMs":100})` を実行します。例の番号ではなく実際の基準値を指定してください。待機は番号だけを取得し、クリップボードを開かず、テキストの読み取り・レンダリング、コピー、書き込み、消去を行いません。期限前の異なる非ゼロ番号で `conditionVerified=true`、`sinceSequenceNumber`、`observedSequenceNumber`、`attempts` を返します。ゼロ／取得不可は失敗、変化なしはタイムアウトです。query、ウィンドウ／session 範囲、他の状態条件、画像設定を拒否し、他の condition では `sinceSequenceNumber` を拒否します。

番号の変化は発生元アプリ、Copy の成功、テキスト取得可能性を証明しません。その後に明示的な `clipboard.get` と状態確認が必要です。番号の周回と遅延レンダリングの制限は残ります。workflow の同じ key のリプレイは再取得せず、現在の状態を確認できません。新しい観測には新しい key を使います。`automation.step.verify.expected` はクリップボード待機に対応しません。

## 明示的に承認したキーボードショートカット

前面のシステム入力には `action.interact` で `{"action":"hotkey","executionMode":"intrusive","combo":"Ctrl+Shift+S","windowHandleHash":"<windowHandleHash>"}` を指定できます。既存の承認、reason、`keyboardInput` を含む `expectedImpact` が必要です。拒否後に承認を自動追加しないでください。auto/semantic はシステム入力へフォールバックしません。

`combo` と `keys` はどちらか一方のみです。2–5 キーで、異なる修飾キーファミリー（Ctrl、Alt、Shift、Win と対応する別名）を先に、対応する非修飾キーを最後に一つ指定します。順番に押して逆順に離します。`targetId` は拒否します。任意のウィンドウハッシュは送信直前の前面ウィンドウのみ照合し、アクティブ化や要素のフォーカス確認はしません。省略時は現在のフォーカスへ送信します。OEM 記号は現在のキーボード配列に依存します。

要求キーと全修飾キーをサンプリングし、押下を観測すると送信を停止します。`keyStateSampledCount` と `keysObservedDown` は非原子的な観測のみで、全体の状態を保証しません。ゼロはデスクトップへのアクセス不可も表し、`inputStateVerified` は常に false です。部分挿入は失敗のまま、全要求キーを逆順に離すバッチを一回だけ試みます。元の `inputEventsRequested`／`inputEventsInserted` と、クリーンアップの `cleanupInputEventsRequested`／`cleanupInputEventsInserted`、`cleanupDispatchAcknowledged`、`pendingReleaseCount` は別に保持します。挿入ゼロではクリーンアップしません。クリーンアップの確認は元の操作成功やキー解放を保証しません。自動再実行せず、続行前に対象とキーボード状態を確認してください。全挿入でも `verified=false` です。

## コマンドの子孫プロセスを管理する

`exec.run` の既定値は `processScope=direct_child` で、タイムアウト時には直接の子プロセスだけを終了します。呼び出し終了後にコマンドとその子孫を残さない場合は、Windows 専用の `owned_tree` を明示します。一時停止状態で作成したプロセスを専用 Job に割り当て、所属確認後にのみ再開します。割り当てに失敗しても管理なし実行には切り替えません。

```json
{"argv":["cmd.exe","/D","/C","echo ready"],"processScope":"owned_tree","timeoutMs":5000}
```

直接の子が終了するとコマンド本体は完了し、終了コードが 0 でも Job に残ったプロセスを終了します。タイムアウトや待機失敗でも同じクリーンアップを行います。`treeCleanupCompleted=true` には、空の Job（`remainingOwnedProcesses=0`）と直接の子の終了確認が必要で、終了 API の acknowledgement だけでは不十分です。コマンド終了後に最大 1500 ms 確認するため、合計時間は `timeoutMs` を超える場合があります。未確認のクリーンアップは成功にせず、元のタイムアウトや非ゼロ終了のエラーを優先して診断を保持します。要約 evidence と audit は構造化した状態のみを保持し、argv や出力は記録しません。プロセス作成後のワークフロー失敗は、同じキャッシュ済み冪等キーによる再起動を拒否します。

管理対象は今回の Job のメンバーのみで、既存アプリや外部ブローカー経由で開始したプロセスは含みません。サンドボックスやロールバックではありません。常駐アプリには既定の scope を使います。ビルドには Rust 1.100 以降が必要です。

## 実行時制御

- requestKey なしで observe.start の応答が届かない場合は、自動で再試行しないでください。成功するたびに別のセッションが作成され、上限に達すると既存のセッションが削除されることがあります。requestKey を指定した場合は、同じキーと同等のパラメーターでのみ再試行してください。キーは現在のランタイム内で有効で、セッションまたは追跡中のネイティブクリーンアップが残る間は固定されます。クリーンアップが未確認で再試行リースを保持できない場合、元の TTL が切れるまでキーを固定します。再起動後には引き継がれません。tools/list で observe.start、observe.snapshot、observe.events、observe.stop に付く destructiveHint=true は、ネイティブシグナルの取り出しを含む、セッションとその有限バッファの変更を示します。
- observe.events の missedEvents は指定カーソル（既定値 0）以降に失われたイベント数、droppedEvents はセッションのバッファから削除された累計数です。missedEvents が正の場合は差分に依存する前にスナップショットを更新し、nextCursor で読み取りを再開します。
- ネイティブイベントの取得に失敗した場合は、元のカーソルで cachedOnly=true、refresh=false を指定して observe.events を再実行します。保留中の信号を取り出さずに保存済みのイベントを読み取れます。生のイベントには standard を使用し、ページを読んでからカーソルを進めます。
- 保留中の UIA 信号を取り出さずに保存済みのウィンドウを確認するには、observe.snapshot に cachedOnly=true と evidenceLevel=standard を指定します。refresh と includeFrameDiff は省略するか、両方を false にします。knownWindows を使う前に stalenessMs と windowSummaryComplete を確認してください。既定では refresh=false だけでは信号の取り出しを防げません。
- `WINDOWS_CONTROL_MCP_PROFILE` の既定値は `manual` です。`capabilities.list` に `{"includeHidden":true}` を渡すと、`summary.optionalTools["workflow.run"]` などの項目で現在の表示状態（`enabled`）と環境変数名（`enableEnv`）を確認できます。この呼び出しでツールが有効になることはありません。
- ブラウザー DOM には WINDOWS_CONTROL_MCP_DOM_CDP_URL を指定します。システム入力には intrusive 経路への明示的な承認が必要で、失敗時に再送しません。
- dom.find と DOM の target.resolve は解決時に空でないページ条件をすべて確認します。pageId は完全一致、pageUrl と pageTitle は大文字と小文字を区別する部分一致です。ページの WebSocket に直接接続した場合、接続先だけを確認し、タブを切り替えません。不一致なら dom_page_not_found、Target.getTargetInfo で確認できなければ dom_page_info_unavailable を返し、どちらも要素を検索しません。後者の場合は /json/list をサポートするループバック HTTP 接続を使用できます。条件なしの直接接続で返る direct は仮の値で、絞り込み用のページ ID ではありません。
- target.resolve と automation.step.resolve は、有効な observe.start セッションの sessionId を任意で受け取れます。セッションには明示的な windowHandleHash ヒントが必要です。DOM 以外の解決ではそのヒントを使用し、指定されたハッシュが異なる場合はルーティングまたは保存前に拒否します。イベントは消費せず、セッション TTL も延長しません。DOM 対象は sessionId を拒否します。セッションがない、または期限切れの場合は target_not_found、ウィンドウヒントがない場合は validation_failed を返します。
- DOM の targetId は現在のランタイム内だけで有効です。ページの接続先、ページ ID、セレクター、テキスト、ロールを別々に扱うため、CSS やラベルのコロンで項目の区切りが変わることはありません。DOM スクリプトは固定ノードではなく、その時点で一致する要素を操作します。再起動やページ遷移後は再検索してください。
- UIA コンテナー内で選択する場合、action.select の value または isolation.session select の text には空白だけでない完全一致の名前が必要です。同名の選択可能な項目が複数あると ambiguous_target を返し、検索が完了しない場合も選択しません。対象の項目を直接指定すると名前で再検索せずに選択します。すでに展開されたコンテナーは状態を確認してください。
- DOM の action.setValue は編集可能なネイティブの input と textarea にのみ書き込みます。単一選択の select には action.select を使います。無効なコントロールは action.click も拒否します。これらの拒否では unsupported_target と dispatched=false を返し、domActionBlockedReason に disabled、read_only または unsupported_control を記録します。
- ネイティブの input には、ブラウザーがそのまま保持できる文字列を指定します（数値欄では 1,234 ではなく 1234）。値が空になるか変換される場合、action.setValue は validation_failed、domActionBlockedReason=value_would_change、dispatched=false を返します。元の値は変更せず、input/change イベントも発生しません。アプリ側の検証や保存の確認は行いません。
- Win32 バックグラウンドの typeText は CRLF、CR、LF ごとに復帰文字を 1 回送り、Enter キーのイベントは生成しません。キー操作には pressKey を使用します。Unicode ウィンドウにはサロゲートペアを含む UTF-16 の文字メッセージを順に送ります。キューの受付は入力結果を保証しません。途中で失敗したら、続行前に内容を確認してください。
- DOM スクリプト、UIA 操作、Win32 バックグラウンドメッセージが失敗し、送信済みまたは送信の可能性がある場合は error.recoverable=false を返します。操作を繰り返さず、対象の状態と未解放のキーやボタンを確認してください。automation.step で検証だけが失敗した場合は actionResult.evidence.dispatched を確認し、観測だけを再試行します。スクリーンショットの失敗でクリックが取り消されることはありません。
- x/y を省略した DOM ポインター操作では、action.interact は入力前と各押下前に、保存した中心点が現在の検索結果またはその子孫に当たるかを確認します。最後の確認は domHitTestPhase と domHitTestMatched に記録され、失敗時は以降の入力を止めます。dispatched=null なら移動や最初のクリックが済んでいる可能性があるため、再送せずページを確認してください。確認と入力は不可分ではなく、同一ノードの保証もありません。明示した x/y はビューポート座標で、この確認は行いません。
- action.interact で executionMode=intrusive を使う場合、影響を確認してから acknowledgeIntrusive=true、reason、expectedImpact 配列を指定してください。click には "pointerClicked"、typeText、pressKey と hotkey には "keyboardInput" が必要です。intrusive_ack_required が返った場合は既存の影響を上書きせずに見直し、承認の自動入力や自動再試行を避けてください。
- システムのキーボード入力は要素を指定できません。action.interact の intrusive typeText、pressKey と hotkey は targetId を拒否します。特定の要素には対応するセマンティック操作を使用してください。windowHandleHash を指定すると、SendInput の直前にフォーカスを移さず前面ウィンドウを確認します。keyboardForegroundMatched が false（不一致）または null（取得不可）の場合は送信しません。一致しても要素のフォーカスや入力の到達は保証されず、確認と送信の間に状態が変わることがあります。ウィンドウを指定しない場合は現在のフォーカスに送信します。
- action.interact の intrusive クリックは画面ピクセル座標での左クリックのみ対応します。DOM 対象には画面座標 x と y の明示が必要です。他のボタン、クライアント座標、DOM の境界のみの指定では、承認要求やカーソル移動の前に validation_failed を返します。
- intrusive クリックでは、明示または対象に紐づいた windowHandleHash があれば、移動前とボタン入力直前に物理画面座標の最上位ウィンドウを照合します。pointerWindowMatched が false（不一致）または null（取得不可）ならクリックしません。その場合、pointerWindowCheckPhase が before_move なら移動前、before_click ならカーソルが既に移動した可能性があります。自動再実行はしないでください。照合とクリックの間に状態が変わる可能性があり、一致しても特定のコントロールへの到達は保証されません。
- Win32 のシステム入力は移動後にカーソル位置を確認し、読み取り失敗時や座標不一致時はクリックを送りません。確認とクリックは原子的ではありません。inputEventsRequested と inputEventsInserted は文字数ではなく SendInput のイベント数です。一部のみ送信した場合は dispatched=null、送信完了後の読み取り失敗では dispatched=true を保持します。どちらもアプリでの結果を証明しません。再送せず、対象とキーやボタンの状態を確認してください。
- window.isolation は仮想デスクトップの所属を管理し、分離実行環境は作成しません。非表示の isolation.session ツールには WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1 が必要です。明示的な startWorker には exec の確認と理由も必要です。自分が所有する非入力デスクトップと終了時にプロセスを終了する Job で、アプリ依存の限定的な画像取得と UIA 操作を行います。デスクトップ切り替え、システム入力、メッセージフォールバック、任意アプリへの対応は提供せず、セキュリティ境界でもありません。自分の分離セッションを閉じ、観測セッションを停止してください。ネイティブコールバックの削除が未確認の場合は、清掃状況を確認し、同じ sessionId で observe.stop を再試行できます。有効期限後も再試行できます。TTL クリーンアップは ttlCleanup に分けて記録し、ディスパッチ確認と取得可能なフォアグラウンド/カーソル観測を保持します。lastOperation を置き換えず、呼び出し元のリクエストも作成しません。後続の inspect は cleanupAttempted=false を返し、TTL クリーンアップ成功後の重複 close も同じ値を返します。TTL クリーンアップの失敗は確認でき、明示的な close で再試行できます。すでに封印されたセッションが launch を拒否した場合は cleanupAttempted=false を返し、元の cleanupReason と ttlCleanup を保持します。再試行できる清掃は明示的な close だけです。
- window.isolation の move_to_desktop では、desktopId に 8-4-4-4-12 桁の 16 進 UUID を指定します。一対の波括弧で囲むこともできます。移動要求の送信後に失敗した場合や送信の有無が不明な場合は、自動で再実行せず、同じ windowHandleHash で action=inspect を実行して現在の所属先を確認してください。
- isolation.session で応答がない場合、送信済みまたは送信の可能性がある場合、ウィンドウ復元後にキャプチャが失敗した場合は error.recoverable=false を返します。自動再実行はしないでください。sessionId を指定して inspect を実行し、lastOperation.requestId を失敗した requestId と照合します。キューの期限切れは sessionId なしで inspect を実行し、expiredRequestReceipts で確認します。実行前の期限切れを示すのは requestExpiredBeforeExecution=true です。記録がなくても未実行とは限りません。
