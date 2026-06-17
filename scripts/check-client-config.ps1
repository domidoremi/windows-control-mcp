param(
  [ValidateSet("auto", "claude-desktop", "custom-mcpServers-json", "codex")]
  [string]$Client = "auto",
  [string]$ConfigPath,
  [switch]$Strict,
  [string]$ExpectedProfile,
  [string]$ExpectedHostTransport,
  [string]$ServerPath
)

$ErrorActionPreference = "Stop"
$ProjectRoot = [string](Resolve-Path (Join-Path $PSScriptRoot ".."))
$DefaultNativeLauncherPath = Join-Path $ProjectRoot "scripts\windows-control-mcp-native.cmd"
if ([string]::IsNullOrWhiteSpace($ServerPath)) {
  $ServerPath = $DefaultNativeLauncherPath
} else {
  $ServerPath = [System.IO.Path]::GetFullPath($ServerPath)
}
$OldPath = @("G:", "dev", "workspaces", "openclaw") -join "\"
$DefaultClaudeConfigPath = "$env:APPDATA\Claude\claude_desktop_config.json"
$DefaultCodexConfigPath = Join-Path $HOME ".codex\config.toml"
if ([string]::IsNullOrWhiteSpace($ConfigPath)) {
  $ConfigPath = if ($Client -eq "codex") { $DefaultCodexConfigPath } else { $DefaultClaudeConfigPath }
}
$GoCommandLookupError = $null
$GoCommandCandidates = @()
try {
  $GoCommandCandidates = @(Get-Command go -All -ErrorAction Stop | ForEach-Object { [string]$_.Source } | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
  $GoCommand = if ($GoCommandCandidates.Count -gt 0) { $GoCommandCandidates[0] } else { "go" }
  if ($GoCommandCandidates.Count -eq 0) {
    $GoCommandLookupError = "Go command did not return executable candidates."
  }
} catch {
  $GoCommand = "go"
  $GoCommandLookupError = $_.Exception.Message
}
$AllowedProfiles = @("desktop-auto", "input-auto", "system-auto", "dev-auto")
$AllowedHostTransports = @("named-pipe", "exec-probe")
$RequiredServerEntryMarkers = @(
  [ordered]@{ key = "nativeGoDirectory"; pattern = "..\native\go" },
  [ordered]@{ key = "nativeGoEntrypoint"; pattern = "cmd\windows-control-mcp-native\main.go" }
)
$AlternateServerEntryMarkers = @(
  [ordered]@{ key = "goRunEntrypoint"; pattern = "go run ./cmd/windows-control-mcp-native" },
  [ordered]@{ key = "goCommandLauncher"; pattern = "GO_COMMAND" },
  [ordered]@{ key = "goRunLauncher"; pattern = "run ./cmd/windows-control-mcp-native" }
)
$Issues = [System.Collections.ArrayList]::new()
$NextActions = [System.Collections.ArrayList]::new()
$ActiveFileOldOpenClawPathLocations = [System.Collections.ArrayList]::new()

function Add-Issue {
  param(
    [string]$Code,
    [string]$Message,
    [hashtable]$Details = @{}
  )

  $issue = [ordered]@{
    code = $Code
    message = $Message
  }
  foreach ($key in $Details.Keys) {
    $issue[$key] = $Details[$key]
  }
  [void]$Issues.Add($issue)
}

function Add-NextAction {
  param(
    [string]$Action,
    [string]$Command,
    [string]$Reason
  )

  foreach ($item in $NextActions) {
    if ($item.action -eq $Action) {
      return
    }
  }
  [void]$NextActions.Add([ordered]@{
    action = $Action
    command = $Command
    reason = $Reason
  })
}

function Quote-PowerShellArgument {
  param([string]$Value)
  return "'" + $Value.Replace("'", "''") + "'"
}

function Get-InstallClientConfigCommand {
  $clientTarget = Get-ClientTarget $ConfigPath
  if ($clientTarget.configFormat -eq "codex-toml") {
    return "Update $ConfigPath with [mcp_servers.windows-control-mcp], then restart Codex or start a new Codex session."
  }

  $profile = if ([string]::IsNullOrWhiteSpace($ExpectedProfile)) { "desktop-auto" } else { $ExpectedProfile }
  $hostTransport = if ([string]::IsNullOrWhiteSpace($ExpectedHostTransport)) { "named-pipe" } else { $ExpectedHostTransport }
  return @(
    "powershell",
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    "scripts/install-dev.ps1",
    "-Apply",
    "-ConfigPath",
    (Quote-PowerShellArgument $ConfigPath),
    "-Profile",
    (Quote-PowerShellArgument $profile),
    "-HostTransport",
    (Quote-PowerShellArgument $hostTransport)
  ) -join " "
}

function Normalize-PathText {
  param([object]$Value)
  return ([string]$Value).Replace("\", "/").ToLowerInvariant()
}

function Get-ClientTarget {
  param([string]$Path)

  $normalizedPath = Normalize-PathText $Path
  $defaultClaudeSelected = $normalizedPath -eq (Normalize-PathText $DefaultClaudeConfigPath)
  $defaultCodexSelected = $normalizedPath -eq (Normalize-PathText $DefaultCodexConfigPath)
  $codexSelected = $Client -eq "codex" -or ($Client -eq "auto" -and $defaultCodexSelected)
  $defaultConfigPathSelected = if ($codexSelected) { $defaultCodexSelected } else { $defaultClaudeSelected }
  return [ordered]@{
    client = if ($codexSelected) { "codex" } elseif ($defaultClaudeSelected) { "claude-desktop" } else { "custom-mcpServers-json" }
    configFormat = if ($codexSelected) { "codex-toml" } else { "mcpServers-json" }
    serverName = "windows-control-mcp"
    defaultConfigPath = $defaultConfigPathSelected
    defaultConfigPathKind = if ($codexSelected) { "codex-config-toml" } else { "claude-desktop-config-json" }
    configPath = $Path
    sessionReloadRequired = $true
    currentSessionInspected = $false
  }
}

function Test-ValueContainsPath {
  param(
    [object]$Value,
    [string]$ExpectedPath
  )

  $expected = Normalize-PathText $ExpectedPath
  if ($null -eq $Value) {
    return $false
  }
  if ($Value -is [string]) {
    return (Normalize-PathText $Value).Contains($expected)
  }
  if ($Value -is [System.Collections.IDictionary]) {
    foreach ($item in $Value.Values) {
      if (Test-ValueContainsPath $item $ExpectedPath) {
        return $true
      }
    }
    return $false
  }
  if ($Value -is [System.Collections.IEnumerable] -and -not ($Value -is [string])) {
    foreach ($item in $Value) {
      if (Test-ValueContainsPath $item $ExpectedPath) {
        return $true
      }
    }
    return $false
  }
  if ($Value.PSObject -and $Value.PSObject.Properties) {
    foreach ($property in $Value.PSObject.Properties) {
      if (Test-ValueContainsPath $property.Value $ExpectedPath) {
        return $true
      }
    }
  }
  return $false
}

function Test-NativeLauncherCommandMatch {
  param([object]$Command)

  return (Normalize-PathText $Command) -eq (Normalize-PathText $ServerPath)
}

function Resolve-AutomationProfileFromEntryEnv {
  param([object]$EntryEnv)

  $rawProfile = "manual"
  if ($null -ne $EntryEnv -and $null -ne $EntryEnv.WINDOWS_CONTROL_MCP_PROFILE) {
    $rawProfile = ([string]$EntryEnv.WINDOWS_CONTROL_MCP_PROFILE).ToLowerInvariant()
  }

  $legacyFullAuto = $rawProfile -eq "full-auto"
  $trustedFullAuto = ($null -ne $EntryEnv -and $EntryEnv.WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO -eq "1") -or $legacyFullAuto
  $automationProfile = if ($trustedFullAuto) { "dev-auto" } else { $rawProfile }

  return [ordered]@{
    trustedFullAuto = $trustedFullAuto
    automationProfile = $automationProfile
  }
}

function Remove-TomlComment {
  param([string]$Line)

  $quote = $null
  for ($index = 0; $index -lt $Line.Length; $index++) {
    $char = $Line[$index]
    if ($null -ne $quote) {
      if ($char -eq $quote -and -not ($quote -eq '"' -and $index -gt 0 -and $Line[$index - 1] -eq "\")) {
        $quote = $null
      }
      continue
    }
    if ($char -eq "'" -or $char -eq '"') {
      $quote = $char
      continue
    }
    if ($char -eq "#") {
      return $Line.Substring(0, $index)
    }
  }
  return $Line
}

function ConvertFrom-TomlString {
  param([string]$Value)

  $text = $Value.Trim()
  if (($text.StartsWith("'") -and $text.EndsWith("'")) -or ($text.StartsWith('"') -and $text.EndsWith('"'))) {
    $body = $text.Substring(1, $text.Length - 2)
    if ($text.StartsWith("'")) {
      return $body
    }
    return $body.Replace('\"', '"')
  }
  return $text
}

function Split-TomlList {
  param([string]$Value)

  $items = [System.Collections.ArrayList]::new()
  $current = [System.Text.StringBuilder]::new()
  $quote = $null
  for ($index = 0; $index -lt $Value.Length; $index++) {
    $char = $Value[$index]
    if ($null -ne $quote) {
      [void]$current.Append($char)
      if ($char -eq $quote -and -not ($quote -eq '"' -and $index -gt 0 -and $Value[$index - 1] -eq "\")) {
        $quote = $null
      }
      continue
    }
    if ($char -eq "'" -or $char -eq '"') {
      $quote = $char
      [void]$current.Append($char)
      continue
    }
    if ($char -eq ",") {
      $item = $current.ToString().Trim()
      if (-not [string]::IsNullOrWhiteSpace($item)) {
        [void]$items.Add($item)
      }
      [void]$current.Clear()
      continue
    }
    [void]$current.Append($char)
  }
  if ($null -ne $quote) {
    throw "Unterminated TOML string in array value."
  }
  $last = $current.ToString().Trim()
  if (-not [string]::IsNullOrWhiteSpace($last)) {
    [void]$items.Add($last)
  }
  if ($items.Count -eq 0) {
    return @()
  }
  return @($items.ToArray())
}

function ConvertFrom-TomlValue {
  param([string]$Value)

  $text = (Remove-TomlComment $Value).Trim()
  if ($text.StartsWith("[") -and $text.EndsWith("]")) {
    $body = $text.Substring(1, $text.Length - 2)
    if ([string]::IsNullOrWhiteSpace($body)) {
      return @()
    }
    return @(Split-TomlList $body | ForEach-Object { ConvertFrom-TomlValue $_ })
  }
  if ($text -eq "true") {
    return $true
  }
  if ($text -eq "false") {
    return $false
  }
  return ConvertFrom-TomlString $text
}

function Get-CodexTomlWindowsControlEntry {
  param([string]$Path)

  $entry = [pscustomobject]@{ env = [pscustomobject]@{} }
  $hasEntry = $false
  $current = $null
  $lineNo = 0
  foreach ($rawLine in Get-Content -LiteralPath $Path) {
    $lineNo++
    $line = (Remove-TomlComment $rawLine).Trim()
    if ([string]::IsNullOrWhiteSpace($line)) {
      continue
    }
    if ($line -match '^\[(.+)\]$') {
      $section = $Matches[1]
      if ($section -match '^mcp_servers\.("windows-control-mcp"|windows-control-mcp)$') {
        $current = $entry
        $hasEntry = $true
      } elseif ($section -match '^mcp_servers\.("windows-control-mcp"|windows-control-mcp)\.env$') {
        $current = $entry.env
        $hasEntry = $true
      } else {
        $current = $null
      }
      continue
    }
    if ($null -eq $current) {
      continue
    }
    if ($line -notmatch '^([A-Za-z0-9_-]+)\s*=\s*(.+)$') {
      throw "Unsupported TOML assignment at line $lineNo."
    }
    $key = $Matches[1]
    $value = ConvertFrom-TomlValue $Matches[2]
    $current | Add-Member -MemberType NoteProperty -Name $key -Value $value -Force
  }
  if ($hasEntry) {
    return $entry
  }
  return $null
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
    goCommand = $GoCommand
    goCommandCandidates = @($GoCommandCandidates)
    goCommandResolvedFromPath = [string]::IsNullOrWhiteSpace($GoCommandLookupError)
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

function Add-ActiveFileOldPathLocation {
  param([string]$Location)

  if (-not $ActiveFileOldOpenClawPathLocations.Contains($Location)) {
    [void]$ActiveFileOldOpenClawPathLocations.Add($Location)
  }
}

function Convert-ToProjectRelativePath {
  param([string]$Path)

  $fullPath = [System.IO.Path]::GetFullPath($Path)
  $rootPath = [System.IO.Path]::GetFullPath($ProjectRoot).TrimEnd("\", "/")
  if ($fullPath.StartsWith($rootPath + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
    return $fullPath.Substring($rootPath.Length + 1)
  }
  return $fullPath
}

function Test-ActiveFileForOldPath {
  param([string]$Path)

  if (-not (Test-Path -LiteralPath $Path)) {
    return
  }
  $text = Get-Content -LiteralPath $Path -Raw
  if ($text.Contains($OldPath)) {
    Add-ActiveFileOldPathLocation (Convert-ToProjectRelativePath $Path)
  }
}

if (-not [string]::IsNullOrWhiteSpace($GoCommandLookupError)) {
  Add-Issue "go_command_unresolved" "Go command could not be resolved from PATH." @{ fallback = $GoCommand; error = $GoCommandLookupError }
  Add-NextAction "fix-go-path" "go version" "go_command_unresolved"
}

foreach ($file in @("package.json", "pnpm-workspace.yaml", "tsconfig.base.json")) {
  Test-ActiveFileForOldPath (Join-Path $ProjectRoot $file)
}

foreach ($dir in @("packages", "scripts")) {
  $rootDir = Join-Path $ProjectRoot $dir
  if (-not (Test-Path -LiteralPath $rootDir)) {
    continue
  }
  $stack = [System.Collections.Generic.Stack[string]]::new()
  $stack.Push($rootDir)
  while ($stack.Count -gt 0) {
    $current = $stack.Pop()
    foreach ($item in Get-ChildItem -LiteralPath $current -Force) {
      if ($item.PSIsContainer) {
        if ($item.Name -notin @("dist", "node_modules")) {
          $stack.Push($item.FullName)
        }
        continue
      }
      if ($item.Name -match "\.(json|js|mjs|ts|ps1|yaml|yml)$") {
        Test-ActiveFileForOldPath $item.FullName
      }
    }
  }
}

if ($ActiveFileOldOpenClawPathLocations.Count -gt 0) {
  Add-Issue "old_source_path" "Active project files reference the old OpenClaw source path." @{ locations = @($ActiveFileOldOpenClawPathLocations) }
}

$ServerEntry = Get-ServerEntryStatus $ServerPath
if (-not $ServerEntry.exists) {
  Add-Issue "server_missing" "Native Go MCP launcher is missing." @{ path = $ServerPath }
  Add-NextAction "restore-native-launcher" "git restore -- scripts/windows-control-mcp-native.cmd" "server_missing"
} elseif (-not $ServerEntry.valid) {
  Add-Issue "server_entry_invalid" "Native Go MCP launcher is not a runnable stdio server entry." @{
    path = $ServerPath
    isFile = $ServerEntry.isFile
    sizeBytes = $ServerEntry.sizeBytes
    missingMarkers = @($ServerEntry.missingMarkers)
    readError = $ServerEntry.readError
  }
  Add-NextAction "restore-native-launcher" "git restore -- scripts/windows-control-mcp-native.cmd" "server_entry_invalid"
}

$ConfigExists = Test-Path -LiteralPath $ConfigPath
$ClientTarget = Get-ClientTarget $ConfigPath
$ClientConfigHasOldOpenClawPath = $false
$ConfigParseError = $null
$Config = $null
$Entry = $null
$ObservedEntry = $null
$HasWindowsControlMcp = $false
$TrustedFullAuto = $false
$AutomationProfile = $null
$HostTransport = $null

if (-not $ConfigExists) {
  Add-Issue "config_missing" "Client config file is missing." @{ path = $ConfigPath }
  Add-NextAction "install-client-config" (Get-InstallClientConfigCommand) "config_missing"
} else {
  $text = Get-Content -LiteralPath $ConfigPath -Raw
  try {
    if ($ClientTarget.configFormat -eq "codex-toml") {
      $Entry = Get-CodexTomlWindowsControlEntry $ConfigPath
    } else {
      $Config = $text | ConvertFrom-Json
    }
  } catch {
    $ConfigParseError = $_.Exception.Message
    Add-Issue "config_parse_failed" "Client config could not be parsed." @{
      path = $ConfigPath
      configFormat = $ClientTarget.configFormat
      error = $ConfigParseError
    }
  }
}

if ($ClientTarget.configFormat -eq "codex-toml" -and $null -eq $ConfigParseError -and $null -eq $Entry) {
  Add-Issue "entry_missing" "Client config does not contain mcp_servers.windows-control-mcp." @{ path = "mcp_servers.windows-control-mcp" }
  Add-NextAction "install-client-config" (Get-InstallClientConfigCommand) "entry_missing"
}

if ($null -ne $Config) {
  $hasMcpServers = $Config.PSObject.Properties.Name -contains "mcpServers"
  if ($hasMcpServers -and $null -ne $Config.mcpServers -and ($Config.mcpServers.PSObject.Properties.Name -contains "windows-control-mcp")) {
    $Entry = $Config.mcpServers."windows-control-mcp"
  } else {
    Add-Issue "entry_missing" "Client config does not contain mcpServers.windows-control-mcp." @{ path = "mcpServers.windows-control-mcp" }
    Add-NextAction "install-client-config" (Get-InstallClientConfigCommand) "entry_missing"
  }
}

if ($null -ne $Entry) {
  $ClientConfigHasOldOpenClawPath = Test-ValueContainsPath $Entry $OldPath
  if ($ClientConfigHasOldOpenClawPath) {
    Add-Issue "old_client_source_path" "Client config references the old OpenClaw source path." @{ path = $ConfigPath }
    Add-NextAction "reinstall-client-config" (Get-InstallClientConfigCommand) "old_client_source_path"
  }
  [string[]]$EntryArgs = @()
  if ($null -ne $Entry.args) {
    $EntryArgs = @($Entry.args | ForEach-Object { [string]$_ })
  }
  $argsMatch = $EntryArgs.Count -eq 0

  $entryEnv = $Entry.env
  $normalizedProfile = Resolve-AutomationProfileFromEntryEnv $entryEnv
  $TrustedFullAuto = [bool]$normalizedProfile.trustedFullAuto
  $AutomationProfile = [string]$normalizedProfile.automationProfile
  $HostTransport = if ($null -ne $entryEnv -and $null -ne $entryEnv.WINDOWS_CONTROL_MCP_HOST_TRANSPORT) { [string]$entryEnv.WINDOWS_CONTROL_MCP_HOST_TRANSPORT } else { $null }

  $commandMatches = Test-NativeLauncherCommandMatch $Entry.command
  $HasWindowsControlMcp = $commandMatches -and $argsMatch
  $ObservedEntry = [ordered]@{
    command = if ($null -ne $Entry.command) { [string]$Entry.command } else { $null }
    args = @($EntryArgs)
    automationProfile = $AutomationProfile
    trustedFullAuto = $TrustedFullAuto
    hostTransport = $HostTransport
  }

  if (-not $commandMatches) {
    Add-Issue "command_mismatch" "Client command does not point to the native Go launcher." @{ expected = $ServerPath; actual = $Entry.command }
  }
  if (-not $argsMatch) {
    Add-Issue "server_path_mismatch" "Client args must be empty when command points to the native Go launcher." @{ expected = @(); actual = $EntryArgs }
  }
  if ($AutomationProfile -notin $AllowedProfiles) {
    Add-Issue "profile_invalid" "Client automation profile is missing or invalid." @{ actual = $AutomationProfile }
  }
  if (-not [string]::IsNullOrWhiteSpace($ExpectedProfile) -and $AutomationProfile -ne $ExpectedProfile) {
    Add-Issue "profile_mismatch" "Client automation profile does not match the expected profile." @{ expected = $ExpectedProfile; actual = $AutomationProfile }
  }
  if ([string]::IsNullOrWhiteSpace($HostTransport) -or $HostTransport -notin $AllowedHostTransports) {
    Add-Issue "host_transport_invalid" "Client host transport is missing or invalid." @{ actual = $HostTransport }
  }
  if (-not [string]::IsNullOrWhiteSpace($ExpectedHostTransport) -and $HostTransport -ne $ExpectedHostTransport) {
    Add-Issue "host_transport_mismatch" "Client host transport does not match the expected transport." @{ expected = $ExpectedHostTransport; actual = $HostTransport }
  }
}

$invalidEntryCodes = @("old_client_source_path", "command_mismatch", "server_path_mismatch", "profile_invalid", "profile_mismatch", "host_transport_invalid", "host_transport_mismatch")
$hasInvalidEntry = $false
foreach ($issue in $Issues) {
  if ($issue.code -in $invalidEntryCodes) {
    $hasInvalidEntry = $true
    break
  }
}
$hasServerMissing = $false
foreach ($issue in $Issues) {
  if ($issue.code -eq "server_missing") {
    $hasServerMissing = $true
    break
  }
}
$hasServerEntryInvalid = $false
foreach ($issue in $Issues) {
  if ($issue.code -eq "server_entry_invalid") {
    $hasServerEntryInvalid = $true
    break
  }
}
$hasGoCommandUnresolved = $false
foreach ($issue in $Issues) {
  if ($issue.code -eq "go_command_unresolved") {
    $hasGoCommandUnresolved = $true
    break
  }
}

$ConfigStatus = if (-not $ConfigExists) {
  "missing-config"
} elseif ($null -ne $ConfigParseError) {
  "parse-error"
} elseif ($null -eq $Entry) {
  "missing-entry"
} elseif ($hasInvalidEntry) {
  "entry-invalid"
} elseif ($hasServerMissing) {
  "server-missing"
} elseif ($hasServerEntryInvalid) {
  "server-entry-invalid"
} elseif ($hasGoCommandUnresolved) {
  "go-command-unresolved"
} else {
  "configured"
}

if ($hasInvalidEntry) {
  Add-NextAction "reinstall-client-config" (Get-InstallClientConfigCommand) "entry-invalid"
}

$ExpectedEntry = [ordered]@{
  runtime = "native-go"
  command = $ServerPath
  goCommand = $GoCommand
  goCommandCandidates = @($GoCommandCandidates)
  goCommandResolvedFromPath = [string]::IsNullOrWhiteSpace($GoCommandLookupError)
  args = @()
  env = [ordered]@{
    WINDOWS_CONTROL_MCP_PROFILE = if ([string]::IsNullOrWhiteSpace($ExpectedProfile)) { "desktop-auto" } else { $ExpectedProfile }
    WINDOWS_CONTROL_MCP_HOST_TRANSPORT = if ([string]::IsNullOrWhiteSpace($ExpectedHostTransport)) { "named-pipe" } else { $ExpectedHostTransport }
  }
}

$result = [ordered]@{
  ok = $Issues.Count -eq 0
  strict = [bool]$Strict
  projectRoot = $ProjectRoot
  serverPath = $ServerPath
  entryPath = $ServerPath
  runtime = "native-go"
  command = $ServerPath
  args = @()
  goCommand = $GoCommand
  configPath = $ConfigPath
  clientTarget = $ClientTarget
  serverEntry = $ServerEntry
  configExists = $ConfigExists
  configStatus = $ConfigStatus
  hasOldOpenClawPath = $ActiveFileOldOpenClawPathLocations.Count -gt 0 -or $ClientConfigHasOldOpenClawPath
  clientConfigHasOldOpenClawPath = $ClientConfigHasOldOpenClawPath
  activeFileOldOpenClawPathCount = $ActiveFileOldOpenClawPathLocations.Count
  activeFileOldOpenClawPathLocations = @($ActiveFileOldOpenClawPathLocations)
  hasWindowsControlMcp = $HasWindowsControlMcp
  trustedFullAuto = $TrustedFullAuto
  automationProfile = $AutomationProfile
  hostTransport = $HostTransport
  issueCount = $Issues.Count
  issues = @($Issues)
  nextActionCount = $NextActions.Count
  nextActions = @($NextActions)
  expectedEntry = $ExpectedEntry
  observedEntry = $ObservedEntry
  templates = $ExpectedEntry
}

$result | ConvertTo-Json -Depth 12

if ($Strict -and -not $result.ok) {
  exit 1
}
