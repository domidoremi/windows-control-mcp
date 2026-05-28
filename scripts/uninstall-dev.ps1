param(
  [switch]$Apply,
  [string]$ConfigPath = "$env:APPDATA\Claude\claude_desktop_config.json"
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$BackupDir = Join-Path $ProjectRoot "docs\evidence\client-config-backups"

if (-not (Test-Path -LiteralPath $ConfigPath)) {
  [ordered]@{
    ok = $true
    changed = $false
    message = "Config file does not exist."
    configPath = $ConfigPath
  } | ConvertTo-Json -Depth 8
  exit 0
}

$config = Get-Content -LiteralPath $ConfigPath -Raw | ConvertFrom-Json
$hasMcpServers = $config.PSObject.Properties.Name -contains "mcpServers"
$hasEntry = $hasMcpServers -and $null -ne $config.mcpServers -and ($config.mcpServers.PSObject.Properties.Name -contains "windows-control-mcp")

if (-not $Apply) {
  [ordered]@{
    ok = $true
    dryRun = $true
    wouldRemove = $hasEntry
    message = "No client config was modified. Re-run with -Apply to remove windows-control-mcp."
    configPath = $ConfigPath
  } | ConvertTo-Json -Depth 8
  exit 0
}

if ($hasEntry) {
  New-Item -ItemType Directory -Force -Path $BackupDir | Out-Null
  $timestamp = Get-Date -Format "yyyyMMdd-HHmmss"
  Copy-Item -LiteralPath $ConfigPath -Destination (Join-Path $BackupDir "claude_desktop_config.before-uninstall.$timestamp.json") -Force
  $config.mcpServers.PSObject.Properties.Remove("windows-control-mcp")
  $config | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $ConfigPath -Encoding UTF8
}

[ordered]@{
  ok = $true
  dryRun = $false
  changed = $hasEntry
  configPath = $ConfigPath
  backupDir = $BackupDir
} | ConvertTo-Json -Depth 8
