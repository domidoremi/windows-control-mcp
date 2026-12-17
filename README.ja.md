# Windows Control MCP

[English](./README.md) · [简体中文](./README.zh-CN.md) · **日本語**

バージョン [0.10.243](./native/rust/Cargo.toml) · [変更履歴](./CHANGELOG.md) · [ツールカタログ](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP はローカルで動作する stdio MCP サーバーです。Windows アプリの調査、指定ウィンドウの画像取得、コントロールの特定、対応する操作後のアプリ状態の読み取りを提供します。

## プラットフォームと機能境界

- ネイティブ実行には Windows 10 または 11 が必要です。仮想デスクトップの所属管理には Windows 11 API を使用します。
- 隠れたウィンドウの画像取得、セマンティック操作、互換バックグラウンドメッセージは、アプリ、バージョン、操作ごとの検証を必要とします。
- 任意のアプリへの対応や、最小化したまま前面と同等に操作できることは保証しません。

## ソースからビルド

Git、Rust 2024 に対応した Cargo、MSVC ビルドツール、stdio 対応の MCP クライアントが必要です。PowerShell で実行します。

```powershell
git clone --branch v0.10.243 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
```

最後のコマンドが実行ファイルのパスを返します。以下の汎用例 `C:\src` をその出力で置き換えます。HTTP サービスは不要です。

## MCP 設定

Codex は `config.toml` を使用します。

```toml
[mcp_servers.windows-control-mcp]
command = 'C:\src\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
```

Claude Desktop などの `mcpServers` JSON クライアントは次の設定を使用します。

```json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "C:\\src\\windows-control-mcp\\native\\rust\\target\\debug\\windows-control-mcp-native.exe",
      "args": [],
      "env": { "WINDOWS_CONTROL_MCP_PROFILE": "manual" }
    }
  }
}
```

設定変更後はクライアントを再起動します。JSON のパスではバックスラッシュのエスケープが必要です。

既定の Claude Desktop JSON 設定では、ビルド済みの補助ツールが変更をプレビューし、`--apply` の指定時に書き込みます。

```powershell
.\native\rust\target\debug\windows-control-dev.exe install-client --root . --profile manual
.\native\rust\target\debug\windows-control-dev.exe install-client --root . --profile manual --apply
```

補助ツールは JSON のみ書き込みます。Codex TOML は手動で設定し、補助ツールの `client-config-check --client codex` で読み取り専用の確認ができます。

## 最初のウィンドウ画像取得

1. `health` と `capabilities.list` で実行中のバージョン、プロファイル、利用可能なツールを確認します。
2. `window.list` に `{"evidenceLevel":"standard"}` を渡し、対象の `windowHandleHash` を選びます。アプリがウィンドウを作り直した場合は再取得します。
3. 選んだ識別子を `screenshot.capture` に渡します。

```json
{
  "windowHandleHash": "WINDOW_HASH",
  "minimizedStrategy": "report_only",
  "captureCursor": false,
  "includePixels": false,
  "evidenceLevel": "standard"
}
```

結果を使用する前に `structuredContent.ok`、`error`、`evidence` を確認します。`standard` は `data` を保持し、`summary` は省略します。`includePixels=false` でもローカル PNG を生成でき、`true` は `data.pngBase64` を要求します。

画像で判定する前にフレームの信頼性とプレースホルダーの有無を確認します。ウィンドウ名、画像、認識した文字には個人情報が含まれる場合があります。

## 機能の経路

| タスク | 経路と既定の動作 |
| --- | --- |
| 隠れたウィンドウの画像取得 | `screenshot.capture` は WGC/D3D11 を使用し、互換経路では別ワーカーの `PrintWindow` に切り替えます。アプリの対応が必要です。前面ウィンドウや画面領域で対象を代用しません。 |
| 最小化ウィンドウの処理 | `report_only` は最小化を維持します。明示的な `background_wake` は非アクティブな復元と Z 順の引き下げを試みます。復元、画像取得、セッションの観測結果は個別に確認します。 |
| ネイティブコントロールの操作 | UIA の `target.resolve` と `auto` または `semantic` の `action.interact` を使用します。非対応のセマンティック操作をウィンドウメッセージやシステム入力に自動で切り替えません。 |
| 互換バックグラウンド入力 | 検証済みのアプリと操作に明示的な `executionMode="background"` を指定し、Win32 メッセージを使用します。受理はアプリでの完了を検証しません。 |
| ブラウザページの操作 | DOM 対象には設定済みのループバック CDP エンドポイントを使用します。ページの識別情報と期待する状態を読み取ります。 |
| 画像内の対象特定 | WinRT OCR と PNG テンプレート照合を使用します。画像の新しさとアプリの再描画は別途評価します。 |
| 変化の観測 | `observe.waitFor` は条件を確認します。差分セッションは `observe.start`、`observe.snapshot`、`observe.events`、`observe.stop` を使用します。 |

引数、プロバイダーの有効化条件、失敗時の動作は[カタログ](./native/rust/crates/wcm-core/src/catalog.rs)に定義します。

## 結果の契約

| 結果 | 範囲 |
| --- | --- |
| 送信／API の応答 | 提出または応答を確認した内容を記録します。部分的な送信や不明な結果も保持します。 |
| `visualChangeObserved` | 比較可能なフレームの差分を記録します。アニメーションでも画素は変化します。 |
| 期待結果の検証 | 保存状態やコントロール値など、アプリ状態の独立した読み取りを必要とします。 |

画像の変化だけではバックグラウンド操作の `verified=false` を維持します。独立した結果が一致しても失敗とセッションの変化は保持します。`printWindowWorker.workerReportedError` は後続のライフサイクル失敗とともにワーカーの元のエラーを保持し、画像の受け渡しや操作の完了を検証しません。前面ウィンドウと物理カーソルの開始・終了時のサンプルでは、連続した維持は確認できません。

バックグラウンドメッセージの準備と送信は、選択したトップレベル HWND、スレッド、プロセスの識別情報を保持します。照合に失敗したメッセージは送信せず、以前の送信結果は保持します。サンプル検査では、同一スレッド内のハンドル再利用や確認後の変化を除外できません。

ネイティブイベントの読み取りが失敗した場合、要求したキャッシュページの過去のフレーム／ウィンドウ記録とカーソル境界を保持し、新しいイベントの取得とは扱いません。今回の読み取り結果は過去の操作を再検証しません。詳細は[カタログ](./native/rust/crates/wcm-core/src/catalog.rs)に定義します。

## 権限と分離

- `WINDOWS_CONTROL_MCP_PROFILE` の既定値は `manual` です。`capabilities.list` に `includeHidden=true` を指定すると追加グループと有効化条件を確認できます。
- DOM のループバック先は `WINDOWS_CONTROL_MCP_DOM_CDP_URL` で指定します。任意機能の `dom.find` はカタログに記載された有効化条件も必要です。
- システム入力には `intrusive` 経路への明示的な承認が必要です。失敗時に自動で権限を拡大したり操作を再送したりしてはなりません。
- `window.isolation` は仮想デスクトップの所属を確認・変更します。明示的な `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` は、別の非入力デスクトップで限定的な画像取得と UIA 操作を行う `isolation.session` を有効にします。
- 仮想デスクトップの所属と分離実行はセキュリティ境界ではありません。分離したシステム入力とメッセージへの切り替えは非対応です。終了時には観測セッションを停止し、作成した分離セッションを閉じます。

## 参照

- [バージョンとワークスペース](./native/rust/Cargo.toml)
- [ツール定義、既定値、制限](./native/rust/crates/wcm-core/src/catalog.rs)
- [開発補助コマンド](./native/rust/crates/wcm-dev/src/main.rs)
- [変更履歴](./CHANGELOG.md)
