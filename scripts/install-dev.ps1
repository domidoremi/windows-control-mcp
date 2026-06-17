param(
  [switch]$Apply,
  [ValidateSet("desktop-auto", "input-auto", "system-auto", "dev-auto")]
  [string]$Profile = "desktop-auto",
  [ValidateSet("named-pipe", "exec-probe")]
  [string]$HostTransport = "named-pipe",
  [string]$ConfigPath = "$env:APPDATA\Claude\claude_desktop_config.json",
  [string]$ServerPath
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$DefaultConfigPath = "$env:APPDATA\Claude\claude_desktop_config.json"
$DefaultCodexConfigPath = Join-Path $HOME ".codex\config.toml"
$DefaultNativeLauncherPath = Join-Path $ProjectRoot "scripts\windows-control-mcp-native.cmd"
if ([string]::IsNullOrWhiteSpace($ServerPath)) {
  $ServerPath = $DefaultNativeLauncherPath
} else {
  $ServerPath = [System.IO.Path]::GetFullPath($ServerPath)
}
$BackupDir = Join-Path $ProjectRoot "docs\evidence\client-config-backups"
$GoCommand = (Get-Command go -ErrorAction Stop).Source
$RequiredServerEntryMarkers = @(
  [ordered]@{ key = "nativeGoDirectory"; pattern = "..\native\go" },
  [ordered]@{ key = "nativeGoEntrypoint"; pattern = "cmd\windows-control-mcp-native\main.go" }
)
$AlternateServerEntryMarkers = @(
  [ordered]@{ key = "goRunEntrypoint"; pattern = "go run ./cmd/windows-control-mcp-native" },
  [ordered]@{ key = "goCommandLauncher"; pattern = "GO_COMMAND" },
  [ordered]@{ key = "goRunLauncher"; pattern = "run ./cmd/windows-control-mcp-native" }
)

function Normalize-PathText {
  param([object]$Value)
  return ([string]$Value).Replace("\", "/").ToLowerInvariant()
}

function Get-ClientTarget {
  param([string]$Path)

  $defaultConfigPathSelected = (Normalize-PathText $Path) -eq (Normalize-PathText $DefaultConfigPath)
  $codexConfigPathSelected = (Normalize-PathText $Path) -eq (Normalize-PathText $DefaultCodexConfigPath) -or [System.IO.Path]::GetExtension($Path).ToLowerInvariant() -eq ".toml"
  return [ordered]@{
    client = if ($codexConfigPathSelected) { "codex" } elseif ($defaultConfigPathSelected) { "claude-desktop" } else { "custom-mcpServers-json" }
    configFormat = if ($codexConfigPathSelected) { "codex-toml" } else { "mcpServers-json" }
    serverName = "windows-control-mcp"
    defaultConfigPath = if ($codexConfigPathSelected) { (Normalize-PathText $Path) -eq (Normalize-PathText $DefaultCodexConfigPath) } else { $defaultConfigPathSelected }
    defaultConfigPathKind = if ($codexConfigPathSelected) { "codex-config-toml" } else { "claude-desktop-config-json" }
    configPath = $Path
    sessionReloadRequired = $true
    currentSessionInspected = $false
  }
}

function Get-ServerEntryStatus {
  param([string]$Path)

  $status = [ordered]@{
    path = $Path
    runtime = "native-go-launcher"
    exists = $false
    isFile = $false
    sizeBytes = $null
    valid = $false
    missingMarkers = @($RequiredServerEntryMarkers | ForEach-Object { [string]$_.key }) + @("launcherCommand")
    readError = $null
    goCommand = $GoCommand
    goCommandResolvedFromPath = $true
  }
  if (-not (Test-Path -LiteralPath $Path)) {
    return $status
  }
  $item = Get-Item -LiteralPath $Path
  $status.exists = $true
  $status.isFile = -not $item.PSIsContainer
  if ($status.isFile) {
    $status.sizeBytes = [int64]$item.Length
  }
  if (-not $status.isFile -or $item.Length -le 0) {
    return $status
  }
  try {
    $text = Get-Content -LiteralPath $Path -Raw -ErrorAction Stop
    $missingMarkers = [System.Collections.ArrayList]::new()
    foreach ($marker in $RequiredServerEntryMarkers) {
      if (-not $text.Contains([string]$marker.pattern)) {
        [void]$missingMarkers.Add([string]$marker.key)
      }
    }
    $hasLauncherMarker = $false
    foreach ($marker in $AlternateServerEntryMarkers) {
      if ($text.Contains([string]$marker.pattern)) {
        $hasLauncherMarker = $true
        break
      }
    }
    if (-not $hasLauncherMarker) {
      [void]$missingMarkers.Add("launcherCommand")
    }
    $status.missingMarkers = @($missingMarkers)
    $status.valid = $missingMarkers.Count -eq 0
  } catch {
    $status.readError = $_.Exception.Message
  }
  return $status
}

$ServerEntry = Get-ServerEntryStatus $ServerPath
$ClientTarget = Get-ClientTarget $ConfigPath
if ($ClientTarget.configFormat -ne "mcpServers-json") {
  throw "install-dev.ps1 writes mcpServers JSON only. Codex uses TOML at $ConfigPath; update [mcp_servers.windows-control-mcp] to command=$ServerPath and args=[] manually, then restart Codex or start a new Codex session."
}
if (-not $ServerEntry.exists) {
  throw "Native Go MCP launcher is missing. Restore: scripts\windows-control-mcp-native.cmd"
}
if (-not $ServerEntry.valid) {
  $missingMarkers = if ($ServerEntry.missingMarkers.Count -gt 0) { $ServerEntry.missingMarkers -join ", " } else { "none" }
  throw "Native Go MCP launcher is not a runnable stdio server entry. Missing markers: $missingMarkers. Restore: scripts\windows-control-mcp-native.cmd"
}

$entry = [ordered]@{
  command = $ServerPath
  args = @()
  env = [ordered]@{
    WINDOWS_CONTROL_MCP_PROFILE = $Profile
    WINDOWS_CONTROL_MCP_HOST_TRANSPORT = $HostTransport
  }
}

$template = [ordered]@{
  mcpServers = [ordered]@{
    "windows-control-mcp" = $entry
  }
}

if (-not $Apply) {
  [ordered]@{
    ok = $true
    dryRun = $true
    message = "No client config was modified. Re-run with -Apply to write the mcpServers JSON client config."
    configPath = $ConfigPath
    clientTarget = $ClientTarget
    serverPath = $ServerPath
    entryPath = $ServerPath
    serverEntry = $ServerEntry
    runtime = "native-go"
    command = $ServerPath
    args = @()
    goCommand = $GoCommand
    profile = $Profile
    hostTransport = $HostTransport
    template = $template
  } | ConvertTo-Json -Depth 10
  exit 0
}

New-Item -ItemType Directory -Force -Path (Split-Path -Parent $ConfigPath) | Out-Null
New-Item -ItemType Directory -Force -Path $BackupDir | Out-Null

if (Test-Path -LiteralPath $ConfigPath) {
  $timestamp = Get-Date -Format "yyyyMMdd-HHmmss"
  Copy-Item -LiteralPath $ConfigPath -Destination (Join-Path $BackupDir "claude_desktop_config.$timestamp.json") -Force
  $config = Get-Content -LiteralPath $ConfigPath -Raw | ConvertFrom-Json
} else {
  $config = [pscustomobject]@{}
}

if (-not ($config.PSObject.Properties.Name -contains "mcpServers") -or $null -eq $config.mcpServers) {
  $config | Add-Member -MemberType NoteProperty -Name "mcpServers" -Value ([pscustomobject]@{}) -Force
}

$config.mcpServers | Add-Member -MemberType NoteProperty -Name "windows-control-mcp" -Value $entry -Force
$config | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $ConfigPath -Encoding UTF8

[ordered]@{
  ok = $true
  dryRun = $false
  configPath = $ConfigPath
  clientTarget = $ClientTarget
  serverPath = $ServerPath
  entryPath = $ServerPath
  serverEntry = $ServerEntry
  runtime = "native-go"
  command = $ServerPath
  args = @()
  goCommand = $GoCommand
  profile = $Profile
  hostTransport = $HostTransport
  backupDir = $BackupDir
} | ConvertTo-Json -Depth 10
