# Windows Control MCP

[English](./README.md) · [简体中文](./README.zh-CN.md) · **日本語**

バージョン [0.10.245](./native/rust/Cargo.toml) · [変更履歴](./CHANGELOG.md) · [ツールカタログ](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP はローカルで動作する stdio MCP サーバーです。Windows アプリの調査、指定ウィンドウの画像取得、コントロールの特定、対応する操作後のアプリ状態の読み取りを提供します。

## 機能境界

- ネイティブ実行には Windows 10 または 11 が必要です。仮想デスクトップの所属管理には Windows 11 API を使用します。
- 他のウィンドウに遮られたウィンドウの画像取得、セマンティック操作、互換バックグラウンドメッセージは、アプリ、バージョン、操作ごとの検証が必要です。
- 任意のアプリへの対応や、最小化中の前面相当操作は保証しません。

## ビルドと設定

Git、Rust 2024 対応 Cargo、MSVC ビルドツール、stdio 対応 MCP クライアントが必要です。PowerShell で実行します。

~~~powershell
git clone --branch v0.10.245 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
~~~

表示された実行ファイルのパスをクライアント設定に入れます。HTTP サービスは不要です。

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

## 画像取得と観測

1. window.list に {"evidenceLevel":"standard"} を渡し、対象の windowHandleHash を保持します。アプリがウィンドウを作り直した場合は再取得します。
2. 識別子を screenshot.capture に渡し、通常は最初に minimizedStrategy: "report_only" を使用します。使用前に ok、error、フレームの信頼性を確認します。

| タスク | 経路と既定の動作 |
| --- | --- |
| 遮蔽または最小化ウィンドウの画像取得 | screenshot.capture は WGC/D3D11 を使用し、アプリ依存の PrintWindow ワーカーへ切り替えます。report_only は最小化を維持し、明示的な background_wake は復元、画像取得、セッション観測を個別に報告します。 |
| ネイティブ、ブラウザー、互換バックグラウンド操作 | UIA 目標には target.resolve と action.interact を使用します。未対応のセマンティック操作は自動で別経路に切り替えません。ブラウザー目標は設定済みのループバック CDP を使用します。executionMode="background" は検証済みのアプリと操作に限定され、メッセージ受理は完了を確認しません。 |
| 視覚検索と変化の観測 | WinRT OCR と PNG テンプレートは取得フレームを使用します。observe.waitFor は条件を確認し、差分セッションは observe.start、observe.snapshot、observe.events、observe.stop を使用します。 |

要求された対象を前面ウィンドウや画面領域で代用しません。操作後はアプリ状態を読み取ります。画面の変化だけでは成功を証明できません。引数、プロバイダーの有効化条件、失敗時の動作はカタログ native/rust/crates/wcm-core/src/catalog.rs に定義されています。ウィンドウ名、画像、認識文字列には個人情報が含まれる場合があります。

## 実行時制御

- WINDOWS_CONTROL_MCP_PROFILE の既定値は manual です。capabilities.list に includeHidden=true を指定すると追加の有効化条件を確認できます。
- ブラウザー DOM には WINDOWS_CONTROL_MCP_DOM_CDP_URL を指定します。システム入力には intrusive 経路への明示的な承認が必要で、失敗時に再送しません。
- window.isolation は仮想デスクトップの所属を管理します。WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1 は別の非入力デスクトップで限定的な画像取得と UIA 操作を有効にします。これはセキュリティ境界ではありません。終了時には観測セッションを停止し、自分で作成した分離セッションを閉じます。ネイティブ後処理が未確認の場合は、有効期限後も同じ sessionId で observe.stop を再試行できます。
