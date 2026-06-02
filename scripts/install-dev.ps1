param(
  [switch]$Apply,
  [ValidateSet("desktop-auto", "input-auto", "system-auto", "dev-auto")]
  [string]$Profile = "desktop-auto",
  [ValidateSet("named-pipe", "exec-probe")]
  [string]$HostTransport = "named-pipe",
  [string]$ConfigPath = "$env:APPDATA\Claude\claude_desktop_config.json"
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$ServerPath = Join-Path $ProjectRoot "packages\mcp\dist\src\server.js"
$BackupDir = Join-Path $ProjectRoot "docs\evidence\client-config-backups"
$NodeCommand = (Get-Command node -ErrorAction Stop).Source

if (-not (Test-Path -LiteralPath $ServerPath)) {
  throw "MCP server build output is missing. Run: corepack pnpm build:ts"
}

$entry = [ordered]@{
  command = $NodeCommand
  args = @($ServerPath)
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
    message = "No client config was modified. Re-run with -Apply to write Claude Desktop config."
    configPath = $ConfigPath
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
  serverPath = $ServerPath
  profile = $Profile
  hostTransport = $HostTransport
  backupDir = $BackupDir
} | ConvertTo-Json -Depth 10
