import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { basename, join, resolve } from "node:path";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const requestedClient = readOption("--client") ?? readOption("-Client") ?? "auto";
const explicitConfigPath = readOption("--config-path") ?? readOption("-ConfigPath");
const defaultClaudeConfigPath = join(process.env.APPDATA ?? "", "Claude", "claude_desktop_config.json");
const defaultCodexConfigPath = join(process.env.USERPROFILE ?? process.env.HOME ?? "", ".codex", "config.toml");
const defaultNativeLauncherPath = join(root, "scripts", "windows-control-mcp-native.cmd");
const serverPath = readOption("--server-path")
  ?? readOption("-ServerPath")
  ?? defaultNativeLauncherPath;
const oldOpenClawPath = ["G:", "dev", "workspaces", "openclaw"].join("\\");
const strict = argv.includes("--strict") || argv.includes("-Strict");
const configPath = explicitConfigPath
  ?? (requestedClient === "codex" ? defaultCodexConfigPath : defaultClaudeConfigPath);
const expectedProfile = readOption("--expected-profile") ?? readOption("-ExpectedProfile");
const expectedHostTransport = readOption("--expected-host-transport") ?? readOption("-ExpectedHostTransport");
const goCommandResolution = resolveGoCommand(readGoCommandCandidates());
const goCommandCandidates = goCommandResolution.candidates;
const goCommand = goCommandResolution.command;
const goCommandLookupError = goCommandResolution.error;

function readOption(name) {
  const index = argv.indexOf(name);
  if (index !== -1) {
    return argv[index + 1] ?? null;
  }
  const prefix = `${name}=`;
  const inline = argv.find((item) => item.startsWith(prefix));
  return inline ? inline.slice(prefix.length) : null;
}

function readGoCommandCandidates() {
  try {
    return {
      candidates: execFileSync(process.platform === "win32" ? "where.exe" : "which", ["go"], { encoding: "utf8" })
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean),
      error: null
    };
  } catch (error) {
    return {
      candidates: [],
      error: error instanceof Error ? error.message : String(error)
    };
  }
}

function resolveGoCommand(lookup) {
  const candidates = lookup.candidates;
  if (process.platform === "win32") {
    return {
      candidates,
      command: candidates.find((candidate) => basename(candidate).toLowerCase() === "go.exe")
      ?? candidates.find((candidate) => basename(candidate).toLowerCase() === "go")
      ?? candidates.find(Boolean)
      ?? "go",
      error: lookup.error
    };
  }
  return {
    candidates,
    command: candidates.find(Boolean) ?? "go",
    error: lookup.error
  };
}

const allowedProfiles = new Set(["desktop-auto", "input-auto", "system-auto", "dev-auto"]);
const allowedHostTransports = new Set(["named-pipe", "exec-probe"]);
const requiredServerEntryMarkers = [
  { key: "nativeGoDirectory", pattern: "..\\native\\go" },
  { key: "nativeGoEntrypoint", pattern: "cmd\\windows-control-mcp-native\\main.go" }
];
const alternateServerEntryMarkers = [
  { key: "goRunEntrypoint", pattern: "go run ./cmd/windows-control-mcp-native" },
  { key: "goCommandLauncher", pattern: "GO_COMMAND" },
  { key: "goRunLauncher", pattern: "run ./cmd/windows-control-mcp-native" }
];
const issues = [];
const nextActions = [];

if (goCommandLookupError) {
  addIssue("go_command_unresolved", "Go command could not be resolved from PATH.", {
    fallback: goCommand,
    error: goCommandLookupError
  });
  addNextAction("fix-go-path", "go version", "go_command_unresolved");
}

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

function addNextAction(action, command, reason) {
  if (!nextActions.some((item) => item.action === action)) {
    nextActions.push({ action, command, reason });
  }
}

function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function installCommand() {
  if (clientTarget.configFormat === "codex-toml") {
    return `Update ${configPath} with [mcp_servers.windows-control-mcp], then restart Codex or start a new Codex session.`;
  }
  return [
    "powershell",
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    "scripts/install-dev.ps1",
    "-Apply",
    "-ConfigPath",
    psQuote(configPath),
    "-Profile",
    psQuote(expectedProfile ?? "desktop-auto"),
    "-HostTransport",
    psQuote(expectedHostTransport ?? "named-pipe")
  ].join(" ");
}

function normalizePath(value) {
  return String(value ?? "").replace(/\\/g, "/").toLowerCase();
}

function clientTargetForPath(path) {
  const normalizedPath = normalizePath(path);
  const defaultClaudeSelected = normalizedPath === normalizePath(defaultClaudeConfigPath);
  const defaultCodexSelected = normalizedPath === normalizePath(defaultCodexConfigPath);
  const codexSelected = requestedClient === "codex" || (requestedClient === "auto" && defaultCodexSelected);
  const defaultConfigPathSelected = codexSelected ? defaultCodexSelected : defaultClaudeSelected;
  return {
    client: codexSelected
      ? "codex"
      : (defaultClaudeSelected ? "claude-desktop" : "custom-mcpServers-json"),
    configFormat: codexSelected ? "codex-toml" : "mcpServers-json",
    serverName: "windows-control-mcp",
    defaultConfigPath: defaultConfigPathSelected,
    defaultConfigPathKind: codexSelected ? "codex-config-toml" : "claude-desktop-config-json",
    configPath: path,
    sessionReloadRequired: true,
    currentSessionInspected: false
  };
}

function valueIncludesPath(value, expectedPath) {
  const normalizedExpectedPath = normalizePath(expectedPath);
  if (typeof value === "string") {
    return normalizePath(value).includes(normalizedExpectedPath);
  }
  if (Array.isArray(value)) {
    return value.some((item) => valueIncludesPath(item, expectedPath));
  }
  if (value && typeof value === "object") {
    return Object.values(value).some((item) => valueIncludesPath(item, expectedPath));
  }
  return false;
}

function commandMatches(command) {
  return normalizePath(command) === normalizePath(serverPath);
}

function normalizeAutomationProfile(entryEnv) {
  const rawProfile = typeof entryEnv.WINDOWS_CONTROL_MCP_PROFILE === "string"
    ? entryEnv.WINDOWS_CONTROL_MCP_PROFILE.toLowerCase()
    : "manual";
  const legacyFullAuto = rawProfile === "full-auto";
  const trustedFullAuto = entryEnv.WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO === "1" || legacyFullAuto;
  return {
    trustedFullAuto,
    automationProfile: trustedFullAuto ? "dev-auto" : rawProfile
  };
}

function stripTomlComment(line) {
  let quote = null;
  for (let index = 0; index < line.length; index += 1) {
    const char = line[index];
    if (quote) {
      if (char === quote && !(quote === "\"" && line[index - 1] === "\\")) {
        quote = null;
      }
      continue;
    }
    if (char === "'" || char === "\"") {
      quote = char;
      continue;
    }
    if (char === "#") {
      return line.slice(0, index);
    }
  }
  return line;
}

function parseTomlString(value) {
  const text = String(value ?? "").trim();
  if ((text.startsWith("'") && text.endsWith("'")) || (text.startsWith("\"") && text.endsWith("\""))) {
    const body = text.slice(1, -1);
    return text.startsWith("'")
      ? body
      : body.replace(/\\(["\\])/g, "$1");
  }
  return text;
}

function splitTomlList(value) {
  const items = [];
  let current = "";
  let quote = null;
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (quote) {
      current += char;
      if (char === quote && !(quote === "\"" && value[index - 1] === "\\")) {
        quote = null;
      }
      continue;
    }
    if (char === "'" || char === "\"") {
      quote = char;
      current += char;
      continue;
    }
    if (char === ",") {
      if (current.trim()) {
        items.push(current.trim());
      }
      current = "";
      continue;
    }
    current += char;
  }
  if (quote) {
    throw new Error("Unterminated TOML string in array value.");
  }
  if (current.trim()) {
    items.push(current.trim());
  }
  return items;
}

function parseTomlValue(value) {
  const text = stripTomlComment(value).trim();
  if (text.startsWith("[") && text.endsWith("]")) {
    return splitTomlList(text.slice(1, -1)).map((item) => parseTomlValue(item));
  }
  if (text === "true") {
    return true;
  }
  if (text === "false") {
    return false;
  }
  return parseTomlString(text);
}

function parseTomlPath(value) {
  return splitTomlList(String(value ?? "").replace(/\./g, ","))
    .map((part) => parseTomlString(part))
    .filter(Boolean);
}

function parseTomlTablePath(value) {
  const parts = [];
  let current = "";
  let quote = null;
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (quote) {
      current += char;
      if (char === quote && !(quote === "\"" && value[index - 1] === "\\")) {
        quote = null;
      }
      continue;
    }
    if (char === "'" || char === "\"") {
      quote = char;
      current += char;
      continue;
    }
    if (char === ".") {
      if (current.trim()) {
        parts.push(parseTomlString(current.trim()));
      }
      current = "";
      continue;
    }
    current += char;
  }
  if (quote) {
    throw new Error("Unterminated TOML table path string.");
  }
  if (current.trim()) {
    parts.push(parseTomlString(current.trim()));
  }
  return parts;
}

function parseCodexTomlConfig(text) {
  const config = { mcpServers: {} };
  let current = null;
  for (const [lineIndex, rawLine] of text.replace(/^\uFEFF/, "").split(/\r?\n/).entries()) {
    const line = stripTomlComment(rawLine).trim();
    if (!line) {
      continue;
    }
    const tableMatch = /^\[([^\]]+)\]$/.exec(line);
    if (tableMatch) {
      const parts = parseTomlTablePath(tableMatch[1]);
      current = null;
      if (parts[0] === "mcp_servers" && parts[1]) {
        const serverName = parts[1];
        config.mcpServers[serverName] ??= {};
        if (parts.length === 2) {
          current = config.mcpServers[serverName];
        } else if (parts.length === 3 && parts[2] === "env") {
          config.mcpServers[serverName].env ??= {};
          current = config.mcpServers[serverName].env;
        }
      }
      continue;
    }
    if (!current) {
      continue;
    }
    const assignmentMatch = /^([A-Za-z0-9_-]+)\s*=\s*(.+)$/.exec(line);
    if (!assignmentMatch) {
      throw new Error(`Unsupported TOML assignment at line ${lineIndex + 1}.`);
    }
    current[assignmentMatch[1]] = parseTomlValue(assignmentMatch[2]);
  }
  return config;
}

function inspectServerEntry(path) {
  const status = {
    path,
    runtime: "native-go-launcher",
    exists: false,
    isFile: false,
    sizeBytes: null,
    valid: false,
    missingMarkers: requiredServerEntryMarkers.map((marker) => marker.key).concat("launcherCommand"),
    goCommand,
    goCommandCandidates,
    goCommandResolvedFromPath: !goCommandLookupError
  };
  if (!existsSync(path)) {
    return status;
  }
  status.exists = true;
  const stat = statSync(path);
  status.isFile = stat.isFile();
  status.sizeBytes = status.isFile ? stat.size : null;
  if (!status.isFile || stat.size <= 0) {
    return status;
  }
  try {
    const text = readFileSync(path, "utf8").replace(/^\uFEFF/, "");
    const missingMarkers = requiredServerEntryMarkers
      .filter((marker) => !text.includes(marker.pattern))
      .map((marker) => marker.key);
    const hasLauncherMarker = alternateServerEntryMarkers.some((marker) => text.includes(marker.pattern));
    if (!hasLauncherMarker) {
      missingMarkers.push("launcherCommand");
    }
    status.missingMarkers = missingMarkers;
    status.valid = status.missingMarkers.length === 0;
  } catch (error) {
    status.readError = error instanceof Error ? error.message : String(error);
  }
  return status;
}

const filesToScan = [
  "package.json",
  "pnpm-workspace.yaml",
  "tsconfig.base.json"
];

const activeFileOffenders = [];
for (const file of filesToScan) {
  const path = join(root, file);
  if (!existsSync(path)) {
    continue;
  }
  const text = readFileSync(path, "utf8");
  if (text.includes(oldOpenClawPath) && file !== "README.md" && file !== "docs/evidence/RECOVERY_EVIDENCE.md") {
    activeFileOffenders.push(file);
  }
}

for (const dir of ["packages", "scripts"]) {
  const rootDir = join(root, dir);
  if (!existsSync(rootDir)) {
    continue;
  }
  const stack = [rootDir];
  while (stack.length > 0) {
    const current = stack.pop();
    for (const entry of readdirSync(current)) {
      const path = join(current, entry);
      const stat = statSync(path);
      if (stat.isDirectory()) {
        if (entry !== "dist" && entry !== "node_modules") {
          stack.push(path);
        }
        continue;
      }
      if (!/\.(json|js|mjs|ts|ps1|yaml|yml)$/i.test(entry)) {
        continue;
      }
      const text = readFileSync(path, "utf8");
      if (text.includes(oldOpenClawPath)) {
        activeFileOffenders.push(path.slice(root.length + 1));
      }
    }
  }
}

const serverEntry = inspectServerEntry(serverPath);
const clientTarget = clientTargetForPath(configPath);
if (!serverEntry.exists) {
  addIssue("server_missing", "Native Go MCP launcher is missing.", { path: serverPath });
  addNextAction("restore-native-launcher", "git restore -- scripts/windows-control-mcp-native.cmd", "server_missing");
} else if (!serverEntry.valid) {
  addIssue("server_entry_invalid", "Native Go MCP launcher is not a runnable stdio server entry.", {
    path: serverPath,
    isFile: serverEntry.isFile,
    sizeBytes: serverEntry.sizeBytes,
    missingMarkers: serverEntry.missingMarkers,
    readError: serverEntry.readError ?? null
  });
  addNextAction("restore-native-launcher", "git restore -- scripts/windows-control-mcp-native.cmd", "server_entry_invalid");
}

if (activeFileOffenders.length > 0) {
  addIssue("old_source_path", "Active project files reference the old OpenClaw source path.", { locations: activeFileOffenders });
}

let config = null;
let configParseError = null;
let clientConfigHasOldOpenClawPath = false;
const configExists = existsSync(configPath);
if (!configExists) {
  addIssue("config_missing", "Client config file is missing.", { path: configPath });
  addNextAction("install-client-config", installCommand(), "config_missing");
} else {
  try {
    const configText = readFileSync(configPath, "utf8").replace(/^\uFEFF/, "");
    config = clientTarget.configFormat === "codex-toml"
      ? parseCodexTomlConfig(configText)
      : JSON.parse(configText);
  } catch (error) {
    configParseError = error instanceof Error ? error.message : String(error);
    addIssue("config_parse_failed", "Client config could not be parsed.", {
      path: configPath,
      configFormat: clientTarget.configFormat,
      error: configParseError
    });
  }
}

const entry = config?.mcpServers?.["windows-control-mcp"] ?? null;
let observedEntry = null;
let hasWindowsControlMcp = false;
let trustedFullAuto = false;
let automationProfile = null;
let hostTransport = null;

if (config && !entry) {
  addIssue("entry_missing", "Client config does not contain windows-control-mcp.", {
    path: clientTarget.configFormat === "codex-toml" ? "mcp_servers.windows-control-mcp" : "mcpServers.windows-control-mcp"
  });
  addNextAction("install-client-config", installCommand(), "entry_missing");
}

if (entry) {
  clientConfigHasOldOpenClawPath = valueIncludesPath(entry, oldOpenClawPath);
  if (clientConfigHasOldOpenClawPath) {
    addIssue("old_client_source_path", "Client config references the old OpenClaw source path.", { path: configPath });
    addNextAction("reinstall-client-config", installCommand(), "old_client_source_path");
  }
  const entryArgs = Array.isArray(entry.args) ? entry.args.map((item) => String(item)) : [];
  const argsMatch = entryArgs.length === 0;
  const entryEnv = entry.env && typeof entry.env === "object" ? entry.env : {};
  const normalizedProfile = normalizeAutomationProfile(entryEnv);
  trustedFullAuto = normalizedProfile.trustedFullAuto;
  automationProfile = normalizedProfile.automationProfile;
  hostTransport = typeof entryEnv.WINDOWS_CONTROL_MCP_HOST_TRANSPORT === "string"
    ? entryEnv.WINDOWS_CONTROL_MCP_HOST_TRANSPORT
    : null;
  hasWindowsControlMcp = commandMatches(entry.command) && argsMatch;
  observedEntry = {
    command: entry.command ?? null,
    args: entryArgs,
    automationProfile,
    trustedFullAuto,
    hostTransport
  };

  if (!commandMatches(entry.command)) {
    addIssue("command_mismatch", "Client command does not point to the native Go launcher.", { expected: serverPath, actual: entry.command ?? null });
  }
  if (!argsMatch) {
    addIssue("server_path_mismatch", "Client args must be empty when command points to the native Go launcher.", { expected: [], actual: entryArgs });
  }
  if (!allowedProfiles.has(automationProfile)) {
    addIssue("profile_invalid", "Client automation profile is missing or invalid.", { actual: automationProfile });
  }
  if (expectedProfile && automationProfile !== expectedProfile) {
    addIssue("profile_mismatch", "Client automation profile does not match the expected profile.", { expected: expectedProfile, actual: automationProfile });
  }
  if (!hostTransport || !allowedHostTransports.has(hostTransport)) {
    addIssue("host_transport_invalid", "Client host transport is missing or invalid.", { actual: hostTransport });
  }
  if (expectedHostTransport && hostTransport !== expectedHostTransport) {
    addIssue("host_transport_mismatch", "Client host transport does not match the expected transport.", { expected: expectedHostTransport, actual: hostTransport });
  }
}

const invalidEntryCodes = ["old_client_source_path", "command_mismatch", "server_path_mismatch", "profile_invalid", "profile_mismatch", "host_transport_invalid", "host_transport_mismatch"];
const hasInvalidEntry = issues.some((issue) => invalidEntryCodes.includes(issue.code));
const hasServerMissing = issues.some((issue) => issue.code === "server_missing");
const hasServerEntryInvalid = issues.some((issue) => issue.code === "server_entry_invalid");
const hasGoCommandUnresolved = issues.some((issue) => issue.code === "go_command_unresolved");

const configStatus = !configExists
  ? "missing-config"
  : configParseError
    ? "parse-error"
    : !entry
      ? "missing-entry"
      : hasInvalidEntry
        ? "entry-invalid"
        : hasServerMissing
          ? "server-missing"
          : hasServerEntryInvalid
            ? "server-entry-invalid"
            : hasGoCommandUnresolved
              ? "go-command-unresolved"
              : "configured";

if (hasInvalidEntry) {
  addNextAction("reinstall-client-config", installCommand(), "entry-invalid");
}

const expectedEntry = {
  runtime: "native-go",
  command: serverPath,
  goCommand,
  goCommandCandidates,
  goCommandResolvedFromPath: !goCommandLookupError,
  args: [],
  env: {
    WINDOWS_CONTROL_MCP_PROFILE: expectedProfile ?? "desktop-auto",
    WINDOWS_CONTROL_MCP_HOST_TRANSPORT: expectedHostTransport ?? "named-pipe"
  }
};

const result = {
  ok: issues.length === 0,
  strict,
  projectRoot: root,
  serverPath,
  entryPath: serverPath,
  runtime: "native-go",
  command: serverPath,
  args: [],
  goCommand,
  configPath,
  clientTarget,
  serverEntry,
  configExists,
  configStatus,
  hasOldOpenClawPath: activeFileOffenders.length > 0 || clientConfigHasOldOpenClawPath,
  clientConfigHasOldOpenClawPath,
  activeFileOldOpenClawPathCount: activeFileOffenders.length,
  activeFileOldOpenClawPathLocations: activeFileOffenders,
  hasWindowsControlMcp,
  trustedFullAuto,
  automationProfile,
  hostTransport,
  issueCount: issues.length,
  issues,
  nextActionCount: nextActions.length,
  nextActions,
  expectedEntry,
  observedEntry,
  templates: expectedEntry
};

console.log(JSON.stringify(result));

if (strict && !result.ok) {
  process.exit(1);
}
