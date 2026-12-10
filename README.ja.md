# Windows Control MCP

言語: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP は、ネイティブ Rust で実装された Windows デスクトップ自動化向けのローカル stdio MCP サーバーです。MCP クライアントと同一の Windows ユーザーアカウント上で動作し、デスクトップ観測、単一ステップ閉ループ自動化、ターゲット解決、COM `IUIAutomation` 操作、スクリーンショット取得、オプションの DOM/CDP、オプションの Maa 連携、制御されたローカルコマンド実行、直列ワークフローのための 31 個のツールを提供します。

本プロジェクトは信頼されたローカル Windows デスクトップ上の自動化のみを対象としており、リモート管理サービスとしての利用や Windows 権限境界のバイパスは許可されません。

## アーキテクチャ

- `native/rust/Cargo.toml` を唯一の Cargo Workspace 境界（Rust Edition 2024）とします。
- `crates/wcm-core`: 31 ツールカタログ、Profile ゲート、`evidenceLevel`（`summary` / `standard` / `debug`）および `outputBudget` 制御、`RwLock` 同期の `Runtime`、決定的な `planId` / `planDiff` / `idempotencyKey` / `recoveryPatches`、監査ログ、Win32 プロバイダー（ウィンドウ、クリップボード、ポインター/キーボード入力、`PrintWindow` / `BitBlt` スクリーンショット）、COM `IUIAutomation` プロバイダー（`InvokePattern` / `ValuePattern` / `SelectionItemPattern` / `ScrollPattern` / `TogglePattern`）、ループバック DOM/CDP プロバイダー、Maa Mock / Win32 バックグラウンドウィンドウプロバイダーを実装します。
- `crates/wcm-mcp`（`windows-control-mcp-native`）: JSON-RPC 2.0 stdio MCP サーバー（`initialize`、`ping`、`tools/list`、`tools/call`、`inputSchema` 検証、`outputSchema`、`structuredContent`、`annotations`）を実装します。
- `crates/wcm-agent`（`windows-control-agent`）: `127.0.0.1:43127` のローカル HTTP Agent（`/health`、`/tools`、`/call` + Bearer 認証）および Win32 `OpenProcess` + `GetExitCodeProcess` による生存確認付きの `start` / `status` / `stop` / `serve` ライフサイクル管理を実装します。
- `crates/wcm-dev`（`windows-control-dev`）: JSON `mcpServers` クライアント設定のインストール、アンインストール、ロールバック、Codex TOML 読み取り専用検査、`workspace-check`、`publication-check`、`client-config-check`、`smoke-run` を実装します。
- `crates/wcm-smoke`（`windows-control-smoke`）: エンドツーエンドの stdio MCP スモーク検証（`core`、`install-rollback`）を実装します。

## 能力境界

- 既定の `tools/list` は、読み取り、観測、`automation.step`、ターゲットプレビュー、低影響アクションルーティング、スクリーンショット、ウィンドウ読み取り、クリップボード読み取りのみを公開します。
- 自動化プロファイルは `manual`、`desktop-auto`、`input-auto`、`system-auto`、`dev-auto` の 5 段階です。レガシー設定 `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` および `WINDOWS_CONTROL_MCP_PROFILE=full-auto` は `dev-auto` にマッピングされます。
- `audit.query` は明示的な環境変数 `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`（または `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`）が必要であり、自動化プロファイルのみでは有効化されません。
- `tools/list` はグローバル環境変数ではなく `Runtime` に注入された `RuntimeEnv` を常に参照します。
- MCP サーバーは `windows-control-agent` を自動起動しません。明示的な `start` / `status` / `stop` / `serve` コマンドで管理します。

## デフォルト動作

- ランタイム生成物は既定で `%LOCALAPPDATA%\WindowsControlMcp` に保存されます。
- スクリーンショット取得は最小 1000 ms 間隔でスロットリングされ、`targetId` または `windowHandleHash` が必須です。
- クライアントへ返却されるウィンドウハンドルはハッシュ化（`handleHash`）されます。
- クリップボード読み取りは既定でメタデータのみを返し、`includeText=true` 指定時のみテキストを返します（テキストは証跡ログに記録しません）。
- 各ツール呼び出しの既定は `evidenceLevel=summary` + `outputBudget` メタデータであり、完全なデータが必要な場合のみ `standard` または `debug` を指定します。
- `automation.step` および `workflow.run` は決定的な `planId`、`dryRun`、`expectedPlanId`、`idempotencyKey` リプレイ、名前空間単位の上限退避を強制します。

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
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR`: ランタイム生成物ディレクトリを上書き。
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` + `WINDOWS_CONTROL_MCP_CDP_ENDPOINT`: ループバック DOM/CDP プロバイダーを有効化。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1`: Maa Mock プロバイダー検証を有効化。

## 受け入れ基準

低並列・直列で以下の検証コマンドを実行します:

```console
cargo clippy --manifest-path native/rust/Cargo.toml --all-targets -j 2 -- -D warnings
cargo test --manifest-path native/rust/Cargo.toml -j 2 -- --test-threads=1
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
native\rust\target\debug\windows-control-dev.exe workspace-check
native\rust\target\debug\windows-control-dev.exe publication-check
native\rust\target\debug\windows-control-dev.exe smoke-run core
native\rust\target\debug\windows-control-dev.exe smoke-run install-rollback
```

## コントリビューション境界

- 非公開・高影響ツールの能力ゲートと、ランタイムコードでの `clippy::unwrap_used` / `clippy::expect_used` / `clippy::panic` 禁止を維持してください。
- `AGENTS.md`、ローカルクライアント設定バックアップ、証跡ダンプ、秘匿情報、`target/` ビルド成果物はステージング・コミットしないでください。
- ユーザー向けコマンドや契約を変更した場合は、`README.md`、`README.zh-CN.md`、`README.ja.md` を同期更新してください。