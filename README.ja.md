# Windows Control MCP

言語：[English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP は、Windows デスクトップ自動化向けのローカル stdio MCP サーバーです。MCP クライアントと同じ Windows ユーザーアカウントで動作し、境界付きのデスクトップ観測、ターゲット解決、UI Automation 操作、スクリーンショット取得、任意の DOM/CDP 解決、任意の Maa 連携、制御されたローカル実行、直列ワークフローを提供します。

プロジェクトの範囲は、信頼済み Windows デスクトップ上のローカル自動化に限定されます。リモート管理サービスとして使用してはならず、Windows の権限境界を回避してはなりません。

## プロジェクト範囲

- MCP サーバーは stdio 経由でローカルに実行しなければなりません。
- Windows Host は MCP クライアントと同じマシン上で実行しなければなりません。
- デフォルト構成は、観測、メタデータ取得、低影響アクションルーティングを優先しなければなりません。
- 任意 Provider は機能を拡張しなければなりませんが、デフォルト実行時を DOM/CDP または Maa に依存させてはなりません。
- マシン固有のクライアント設定は、対象マシン上で生成しなければなりません。

## アーキテクチャ

- `packages/mcp` は stdio MCP アダプターを実装します。
- `packages/core` はツールカタログ、能力ゲート、結果モデル、Provider ルーティング、観測セッション、ターゲットキャッシュ、ワークフロー実行時を実装します。
- `packages/agent` は明示的な localhost HTTP agent ライフサイクルを実装します。
- `packages/maa-provider` は任意 Maa Provider 境界、mock/native ヘルスチェック、ターゲット解決、低影響アクションルーティング、pipeline スキャンを実装します。
- `host/WindowsControl.Host` は named-pipe 伝送、ウィンドウメタデータ、スクリーンショット、クリップボード、UIA 操作用の .NET Windows Host を実装します。
- `scripts` はインストール、ロールバック、クライアント設定、smoke 検証コマンドを実装します。

## 能力境界

- デフォルトの `tools/list` は、境界付きの読み取り、観測、ターゲットプレビュー、低影響アクションルーティング、スクリーンショット、ウィンドウ読み取り、クリップボード読み取りツールのみを公開しなければなりません。
- 隠しツールは、対応する能力ゲートまたは trusted full-auto 構成が有効になるまで利用不可でなければなりません。
- 隠しツールには、クリップボード書き込み、ウィンドウ前面化/復元フォールバック、ポインター/キーボードフォールバック、argv-only コマンド実行、管理者要求記録、Maa pipeline、DOM 検索、任意のセマンティック操作、直列ワークフローが含まれます。
- trusted full-auto は `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` または `WINDOWS_CONTROL_MCP_PROFILE=full-auto` を要求します。
- trusted full-auto は、ゲート付き操作に `trustedFullAuto=true` を記録しなければなりません。
- MCP アダプターは HTTP agent を自動起動してはなりません。Agent ライフサイクルは明示的な `start:agent`、`status:agent`、`stop:agent` コマンドを使用しなければなりません。

## デフォルト動作

- Host 伝送はデフォルトで `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=named-pipe` を使用します。
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=exec-probe` は診断用フォールバックとして残ります。
- 実行時成果物ディレクトリはデフォルトで `%LOCALAPPDATA%\WindowsControlMcp` を使用します。
- スクリーンショット取得は、最小 1000 ms 間隔でスロットリングされなければなりません。
- クライアントへ返すウィンドウハンドルは、マスクまたはハッシュ化されなければなりません。
- クリップボード読み取りは要求時に呼び出し元へテキストを返せますが、クリップボード本文を証跡として記録してはなりません。
- DOM/CDP と Maa Provider は任意機能であり、未設定時はデフォルトで無効です。

## 入力と出力の契約

- MCP 入力はツール引数と環境変数で受け取ります。
- ローカルコマンド実行は argv-only 入力だけを受け取り、shell 文字列を実行してはなりません。
- ツール出力は、構造化された成功データまたは構造化された失敗データを返します。
- スクリーンショット出力は、`captureReliable` と `fallbackRequired` などの信頼性フィールドを含まなければなりません。
- Provider が欠落、不対応、ブロック、タイムアウトした場合、Provider 出力は Provider 状態と観測可能なフォールバック状態を記録しなければなりません。

## 失敗時の動作

- ゲート未有効の状態で隠しツールを呼び出すと、`capability_disabled` を返します。
- trusted full-auto 以外で、確認なしにゲート付き intrusive、exec、admin、workflow ツールを呼び出すと、`intrusive_ack_required` を返します。
- 低影響アクションがポインター、キーボード、前面化、復元フォールバックを必要とする場合、`intrusive_fallback_required` を返します。
- Provider 境界で拒否された場合、`permission_boundary` を返します。
- Provider が欠落、クラッシュ、タイムアウト、不対応、未設定の場合、`provider_unavailable` を返します。
- 最小化ウィンドウまたは信頼できないスクリーンショット経路は、`captureReliable=false` と `fallbackRequired=true` を返します。
- 観測セッションが欠落している場合、またはターゲットキャッシュが古い場合、`target_not_found` または `stale_target` を返します。
- 予算またはスロットル違反は、`budget_exceeded` を返します。

## リスク制御

- デフォルト実行は、ポインター移動、ウィンドウフォーカス、最小化ウィンドウ復元、キーボード入力、ローカルコマンド実行、昇格要求を実行してはなりません。
- full-auto は信頼済みローカルクライアントのみに設定しなければなりません。
- named-pipe Host アクセスは、現在のローカルユーザー境界内に制限しなければなりません。
- 管理者昇格は保留中の要求記録として表現しなければなりません。MCP サーバーは自分自身を昇格してはなりません。
- Maa pipeline 実行は、実行前に pipeline をスキャンし、高リスクまたは未対応の操作をブロックしなければなりません。
- 公開リポジトリの内容には、ローカル証跡、クライアント設定バックアップ、マシン固有パス、シークレット、project-agent 指示を含めてはなりません。

## 要件

- Windows 10 または Windows 11。
- Node.js `>=22 <25`。
- Corepack。
- `net10.0-windows` に対応した .NET SDK または runtime。
- Claude Desktop または他の stdio MCP クライアント。

## インストール

```powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
corepack enable
corepack pnpm install
corepack pnpm build:ts
corepack pnpm build:host
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/install-dev.ps1 -Apply
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-client-config.ps1 -Strict
```

インストーラーは現在のマシン用のクライアントエントリを書き込みます。対象マシンの Node パスを解決し、ビルド済み MCP サーバーを指し、ローカルクライアント向け trusted full-auto を有効化し、named-pipe Host 伝送を選択します。

別マシンの `claude_desktop_config.json` をコピーすることはサポートされません。各対象マシンでローカルインストールを実行しなければなりません。

## クライアント設定

```json
{
  "command": "C:\\Path\\To\\node.exe",
  "args": ["C:\\Path\\To\\windows-control-mcp\\packages\\mcp\\dist\\src\\server.js"],
  "env": {
    "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO": "1",
    "WINDOWS_CONTROL_MCP_HOST_TRANSPORT": "named-pipe"
  }
}
```

## 設定項目

- `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` は trusted full-auto を有効化します。
- `WINDOWS_CONTROL_MCP_PROFILE=full-auto` は同じ trusted full-auto 構成を有効化します。
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=named-pipe` は native host named-pipe 伝送を選択します。
- `WINDOWS_CONTROL_MCP_HOST_TRANSPORT=exec-probe` は診断用 exec-probe 伝送を選択します。
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR` は実行時成果物ディレクトリを上書きします。
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` は、`WINDOWS_CONTROL_MCP_CDP_ENDPOINT` が到達可能な場合に任意 DOM/CDP Provider を有効化します。
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1` は、live Maa controller profile がない状態で mock Maa 検証を有効化します。

## 受け入れ基準

基線検証：

```powershell
corepack pnpm build:ts
corepack pnpm build:host
corepack pnpm test
corepack pnpm smoke
corepack pnpm smoke:host-named-pipe
corepack pnpm smoke:optional
corepack pnpm smoke:install-rollback
corepack pnpm check:client-config
```

Provider 別検証：

```powershell
corepack pnpm smoke:host-exec-probe
corepack pnpm smoke:uia-action
corepack pnpm smoke:minimized-window
corepack pnpm smoke:dom-provider
corepack pnpm smoke:maa-provider
corepack pnpm smoke:maa-native-health
corepack pnpm smoke:maa-native-win32
```

公開検証：

```powershell
git ls-files | Where-Object { $_ -match '(^docs/|\.md$)' }
git check-ignore -v AGENTS.md WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md docs/evidence/RECOVERY_EVIDENCE.md
```

公開検証は、追跡中の Markdown 文書として本地化 README ファイルのみを返し、内部文書が ignore 対象であることを示さなければなりません。

## コントリビューション境界

- コントリビューションは、隠しツールと侵入的ツールの能力ゲートを保持しなければなりません。
- runtime、host、Provider、installer の動作変更には、対象を絞った検証コマンドを含めなければなりません。
- ローカルクライアント設定バックアップ、受け入れ証跡ダンプ、マシン固有パス、シークレット、生成された実行時成果物をコミットしてはなりません。
- ユーザーに見える動作変更では、すべての本地化 README を更新しなければなりません。
