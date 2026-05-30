param(
  [string]$ConfigPath = "$env:APPDATA\Claude\claude_desktop_config.json",
  [switch]$Strict
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$ServerPath = Join-Path $ProjectRoot "packages\mcp\dist\src\server.js"
$OldPath = @("G:", "dev", "workspaces", "openclaw") -join "\"
$NodeCommand = (Get-Command node -ErrorAction Stop).Source

if (-not (Test-Path -LiteralPath $ServerPath)) {
  throw "MCP server build output is missing: $ServerPath"
}

$result = [ordered]@{
  ok = $true
  projectRoot = [string]$ProjectRoot
  serverPath = $ServerPath
  command = $NodeCommand
  args = @($ServerPath)
  configPath = $ConfigPath
  configExists = Test-Path -LiteralPath $ConfigPath
  hasOldOpenClawPath = $false
  hasWindowsControlMcp = $false
  trustedFullAuto = $false
  automationProfile = $null
  hostTransport = $null
}

if ($result.configExists) {
  $text = Get-Content -LiteralPath $ConfigPath -Raw
  $result.hasOldOpenClawPath = $text.Contains($OldPath)
  $config = $text | ConvertFrom-Json
  $hasMcpServers = $config.PSObject.Properties.Name -contains "mcpServers"
  if ($hasMcpServers -and $null -ne $config.mcpServers -and ($config.mcpServers.PSObject.Properties.Name -contains "windows-control-mcp")) {
    $entry = $config.mcpServers."windows-control-mcp"
    $argsText = @($entry.args) -join "`n"
    $commandMatches = $entry.command -eq "node" -or $entry.command -eq $NodeCommand -or (Split-Path -Leaf $entry.command) -in @("node.exe", "node.cmd")
    $result.hasWindowsControlMcp = $commandMatches -and $argsText.Contains($ServerPath)
    if ($null -ne $entry.env) {
      $result.trustedFullAuto = $entry.env.WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO -eq "1"
      $result.automationProfile = if ($result.trustedFullAuto) { "dev-auto" } elseif ($null -ne $entry.env.WINDOWS_CONTROL_MCP_PROFILE) { $entry.env.WINDOWS_CONTROL_MCP_PROFILE } else { "manual" }
      $result.hostTransport = $entry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT
    }
  }
}

if ($Strict -and $result.hasOldOpenClawPath) {
  $result.ok = $false
  $result.error = "Client config references old OpenClaw path."
}

$result | ConvertTo-Json -Depth 8

if (-not $result.ok) {
  exit 1
}
