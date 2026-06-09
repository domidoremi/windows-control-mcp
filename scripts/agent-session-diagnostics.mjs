import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const client = readOption("--client") ?? "codex";
const configPath = readOption("--config-path");
const defaultNativeLauncherPath = join(root, "scripts", "windows-control-mcp-native.cmd");
const serverPath = readOption("--server-path")
  ?? defaultNativeLauncherPath;
const checkerOutputPath = readOption("--checker-output-json");
const processListPath = readOption("--process-list-json");
const clientToolListPath = readOption("--client-tool-list-json");
const processPreviewLimit = parseProcessPreviewLimit(readOption("--process-preview-limit"));
const strict = argv.includes("--strict");
const requireRunning = argv.includes("--require-running");
const issues = [];
const warnings = [];
const nextActions = [];
const requiredClientSurfaceTools = ["health", "capabilities.list", "provider.health"];

function readOption(name) {
  const index = argv.indexOf(name);
  if (index !== -1) {
    return argv[index + 1] ?? null;
  }
  const prefix = `${name}=`;
  const inline = argv.find((item) => item.startsWith(prefix));
  return inline ? inline.slice(prefix.length) : null;
}

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

function addWarning(code, message, details = {}) {
  warnings.push({ code, message, ...details });
}

function addNextAction(action, command, reason) {
  if (!nextActions.some((item) => item.action === action)) {
    nextActions.push({ action, command, reason });
  }
}

function parseProcessPreviewLimit(value) {
  if (value === null || value === undefined) {
    return 8;
  }
  const parsed = Number(value);
  if (!Number.isInteger(parsed) || parsed < 1) {
    return 8;
  }
  return Math.min(parsed, 50);
}

function uniqueStrings(values) {
  return [...new Set(values.filter((value) => typeof value === "string" && value.length > 0))];
}

function normalizePath(value) {
  return String(value ?? "").replace(/\\/g, "/").toLowerCase();
}

function normalizeToolToken(value) {
  return String(value ?? "").trim().toLowerCase();
}

function hasWindowsControlNamespace(value) {
  return /windows[-_]control[-_]mcp/.test(normalizeToolToken(value));
}

function requiredToolVariants(toolName) {
  return uniqueStrings([
    toolName,
    toolName.replace(/\./g, "_"),
    toolName.replace(/\./g, "-")
  ]).map(normalizeToolToken);
}

function observedNameMatchesRequiredTool(observedName, requiredToolName) {
  const observed = normalizeToolToken(observedName);
  if (!observed) {
    return false;
  }
  const variants = requiredToolVariants(requiredToolName);
  if (variants.includes(observed)) {
    return true;
  }
  if (!hasWindowsControlNamespace(observed)) {
    return false;
  }
  return variants.some((variant) => [
    `__${variant}`,
    `.${variant}`,
    `/${variant}`,
    `:${variant}`,
    `_${variant}`
  ].some((suffix) => observed.endsWith(suffix)));
}

function collectClientToolNames(value, names = [], depth = 0) {
  if (depth > 5 || value === null || value === undefined) {
    return names;
  }
  if (typeof value === "string") {
    names.push(value);
    return names;
  }
  if (Array.isArray(value)) {
    for (const item of value) {
      collectClientToolNames(item, names, depth + 1);
    }
    return names;
  }
  if (typeof value !== "object") {
    return names;
  }
  for (const key of ["name", "tool", "toolName", "tool_name"]) {
    if (typeof value[key] === "string") {
      names.push(value[key]);
    }
  }
  for (const key of ["tools", "toolNames", "tool_names", "availableTools", "functions", "result", "data"]) {
    if (key in value) {
      collectClientToolNames(value[key], names, depth + 1);
    }
  }
  return names;
}

function inspectClientToolList() {
  if (!clientToolListPath) {
    return {
      inspected: false,
      source: null,
      status: "not-provided",
      requiredTools: requiredClientSurfaceTools,
      requiredToolsPresent: false,
      matchedTools: [],
      missingTools: requiredClientSurfaceTools,
      observedToolCount: 0,
      observedToolsPreview: [],
      namespaceObserved: false,
      parseError: null
    };
  }
  try {
    const parsed = JSON.parse(readFileSync(clientToolListPath, "utf8").replace(/^\uFEFF/, ""));
    const observedTools = uniqueStrings(collectClientToolNames(parsed).map((name) => String(name).trim()))
      .sort((left, right) => left.localeCompare(right));
    const matchedTools = requiredClientSurfaceTools.filter((toolName) =>
      observedTools.some((observedName) => observedNameMatchesRequiredTool(observedName, toolName))
    );
    const missingTools = requiredClientSurfaceTools.filter((toolName) => !matchedTools.includes(toolName));
    return {
      inspected: true,
      source: clientToolListPath,
      status: missingTools.length === 0 ? "required-tools-observed" : "required-tools-missing",
      requiredTools: requiredClientSurfaceTools,
      requiredToolsPresent: missingTools.length === 0,
      matchedTools,
      missingTools,
      observedToolCount: observedTools.length,
      observedToolsPreview: observedTools.slice(0, 20),
      observedToolsTruncated: observedTools.length > 20,
      namespaceObserved: observedTools.some(hasWindowsControlNamespace),
      parseError: null
    };
  } catch (error) {
    return {
      inspected: true,
      source: clientToolListPath,
      status: "invalid-json",
      requiredTools: requiredClientSurfaceTools,
      requiredToolsPresent: false,
      matchedTools: [],
      missingTools: requiredClientSurfaceTools,
      observedToolCount: 0,
      observedToolsPreview: [],
      observedToolsTruncated: false,
      namespaceObserved: false,
      parseError: error instanceof Error ? error.message : String(error)
    };
  }
}

function preview(value, maxLength = 240) {
  const text = String(value ?? "").replace(/\s+/g, " ").trim();
  return text.length > maxLength ? `${text.slice(0, maxLength)}...` : text;
}

function runClientConfigCheck() {
  if (checkerOutputPath) {
    return JSON.parse(readFileSync(checkerOutputPath, "utf8").replace(/^\uFEFF/, ""));
  }
  const args = [
    join(root, "scripts", "check-client-config.mjs"),
    "--client", client,
    "--server-path", serverPath
  ];
  if (configPath) {
    args.push("--config-path", configPath);
  }
  if (strict) {
    args.push("--strict");
  }
  try {
    const stdout = execFileSync(process.execPath, args, {
      cwd: root,
      encoding: "utf8",
      windowsHide: true,
      maxBuffer: 1024 * 1024
    });
    return JSON.parse(stdout.trim());
  } catch (error) {
    if (typeof error.stdout === "string" && error.stdout.trim().startsWith("{")) {
      return JSON.parse(error.stdout.trim());
    }
    throw error;
  }
}

function readProcessList() {
  if (processListPath) {
    return {
      inspected: true,
      source: processListPath,
      processes: JSON.parse(readFileSync(processListPath, "utf8").replace(/^\uFEFF/, ""))
    };
  }
  if (process.platform !== "win32") {
    return {
      inspected: false,
      source: null,
      error: "process_inspection_unsupported_on_non_windows",
      processes: []
    };
  }
  const command = [
    "$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::UTF8;",
    "Get-CimInstance Win32_Process |",
    "Select-Object ProcessId,ParentProcessId,ExecutablePath,CommandLine |",
    "ConvertTo-Json -Compress -Depth 3"
  ].join(" ");
  try {
    const stdout = execFileSync("powershell", [
      "-NoProfile",
      "-ExecutionPolicy",
      "Bypass",
      "-Command",
      command
    ], {
      cwd: root,
      encoding: "utf8",
      windowsHide: true,
      maxBuffer: 8 * 1024 * 1024
    }).trim();
    const parsed = stdout ? JSON.parse(stdout) : [];
    return {
      inspected: true,
      source: "Win32_Process",
      processes: Array.isArray(parsed) ? parsed : [parsed]
    };
  } catch (error) {
    return {
      inspected: false,
      source: "Win32_Process",
      error: error instanceof Error ? error.message : String(error),
      processes: []
    };
  }
}

function normalizeProcess(item) {
  return {
    pid: Number(item.ProcessId ?? item.pid ?? item.processId ?? 0),
    parentPid: Number(item.ParentProcessId ?? item.parentPid ?? item.parentProcessId ?? 0),
    executablePath: item.ExecutablePath ?? item.executablePath ?? null,
    commandLine: item.CommandLine ?? item.commandLine ?? null
  };
}

function executableLeaf(item) {
  return item.executablePath ? basename(item.executablePath).toLowerCase() : "";
}

function commandLineLeaf(item) {
  const firstToken = String(item.commandLine ?? "").trim().split(/\s+/)[0]?.replace(/^"|"$/g, "") ?? "";
  return firstToken ? basename(firstToken).toLowerCase() : "";
}

function isNativeGoRuntimeProcess(item) {
  const executable = executableLeaf(item);
  const command = commandLineLeaf(item);
  const commandLine = normalizePath(item.commandLine);
  return ["go", "go.exe", "windows-control-mcp-native", "windows-control-mcp-native.exe"].includes(executable)
    || ["go", "go.exe", "windows-control-mcp-native", "windows-control-mcp-native.exe"].includes(command)
    || commandLine.includes("go run ./cmd/windows-control-mcp-native")
    || commandLine.includes("windows-control-mcp-native.exe");
}

function findServerPathProcesses(processes) {
  const normalizedServerPath = normalizePath(serverPath);
  return processes
    .map(normalizeProcess)
    .filter((item) => {
      const commandLine = normalizePath(item.commandLine);
      return commandLine.includes(normalizedServerPath)
        || commandLine.includes("go run ./cmd/windows-control-mcp-native")
        || commandLine.includes("windows-control-mcp-native.exe");
    });
}

function processSummary(item) {
  return {
    pid: item.pid,
    parentPid: item.parentPid,
    executable: item.executablePath ? basename(item.executablePath) : null,
    commandLinePreview: preview(item.commandLine),
    commandLineContainsServerPath: normalizePath(item.commandLine).includes(normalizePath(serverPath))
  };
}

function summarizeProcesses(processes) {
  return processes
    .slice(0, processPreviewLimit)
    .map((item) => ({
      ...processSummary(item),
      nativeGoRuntimeProcess: isNativeGoRuntimeProcess(item)
    }));
}

function readinessStatus() {
  if (!clientConfig.ok) {
    return "client-config-not-ready";
  }
  if (!processList.inspected) {
    return "runtime-process-not-inspected";
  }
  if (runtimeProcesses.length === 0) {
    return "client-config-ready-runtime-not-observed";
  }
  if (runtimeProcesses.length > 1) {
    return "client-config-ready-multiple-runtime-processes";
  }
  return "client-config-ready-runtime-observed";
}

function readinessSummary(status) {
  switch (status) {
    case "client-config-not-ready":
      return "Client configuration is not ready; fix configStatus issues before checking the active AI/agent session.";
    case "runtime-process-not-inspected":
      return "Client configuration was checked, but runtime process evidence could not be inspected on this machine.";
    case "client-config-ready-runtime-not-observed":
      return "Client configuration is ready, but no running stdio server process was observed for this server path.";
    case "client-config-ready-multiple-runtime-processes":
      return "Client configuration is ready and multiple stdio server runtime processes were observed; close stale sessions from the owning client, then verify the active tool namespace.";
    case "client-config-ready-runtime-observed":
      return "Client configuration is ready and one stdio server runtime process was observed; the active conversation tool list still requires client-surface verification.";
    default:
      return "Session readiness could not be summarized.";
  }
}

const clientConfig = runClientConfigCheck();
if (!clientConfig.ok) {
  addIssue("client_config_not_ready", "Client config diagnostic is not ready.", {
    configStatus: clientConfig.configStatus,
    issueCodes: Array.isArray(clientConfig.issues) ? clientConfig.issues.map((issue) => issue.code) : []
  });
}

const processList = readProcessList();
if (!processList.inspected) {
  addIssue("runtime_process_inspection_failed", "Runtime process list could not be inspected.", {
    source: processList.source,
    error: processList.error ?? null
  });
}
const serverPathProcesses = findServerPathProcesses(processList.processes);
const runtimeProcesses = serverPathProcesses.filter(isNativeGoRuntimeProcess);
const launcherProcesses = serverPathProcesses.filter((item) => !isNativeGoRuntimeProcess(item));
const clientToolList = inspectClientToolList();
const runtimeProcessStatus = processList.inspected
  ? (runtimeProcesses.length > 1 ? "multiple-running" : (runtimeProcesses.length > 0 ? "running" : "not-running"))
  : "not-inspected";

if (requireRunning && runtimeProcesses.length === 0) {
  addIssue("runtime_process_not_observed", "No running windows-control-mcp stdio server process was observed.", {
    serverPath,
    processInspectionSource: processList.source
  });
}

if (processList.inspected && runtimeProcesses.length === 0) {
  addWarning("runtime_process_not_observed", "No running windows-control-mcp stdio server process was observed.", {
    serverPath,
    processInspectionSource: processList.source
  });
}

if (clientToolList.status === "invalid-json") {
  addIssue("client_tool_list_invalid", "Client tool-list evidence could not be parsed as JSON.", {
    source: clientToolList.source,
    parseError: clientToolList.parseError
  });
} else if (clientToolList.inspected && !clientToolList.requiredToolsPresent) {
  addIssue("client_surface_required_tools_missing", "Client tool-list evidence is missing required windows-control-mcp entry tools.", {
    source: clientToolList.source,
    requiredTools: clientToolList.requiredTools,
    matchedTools: clientToolList.matchedTools,
    missingTools: clientToolList.missingTools,
    observedToolCount: clientToolList.observedToolCount,
    observedToolsPreview: clientToolList.observedToolsPreview
  });
}

if (!clientToolList.inspected || !clientToolList.requiredToolsPresent) {
  addNextAction(
    "restart-current-agent-session",
    "Restart the AI/agent client or start a new session after config changes.",
    clientToolList.inspected ? "client_surface_required_tools_missing" : "current_session_tool_list_not_inspectable"
  );
  addNextAction(
    "verify-tool-namespace",
    "Capture the active AI/agent tool list and re-run node scripts/agent-session-diagnostics.mjs --client-tool-list-json <path>.",
    clientToolList.inspected ? "client_surface_required_tools_missing" : "current_session_tool_list_not_inspectable"
  );
}
if (runtimeProcesses.length > 1) {
  addWarning("duplicate_runtime_processes_observed", "Multiple windows-control-mcp stdio server runtime processes were observed.", {
    runtimeProcessCount: runtimeProcesses.length,
    launcherProcessCount: launcherProcesses.length,
    expectedRuntimeProcessCount: 1
  });
  addNextAction(
    "review-duplicate-runtime-processes",
    "Review active AI/agent sessions and close stale sessions from the owning client instead of killing unknown processes.",
    "multiple_runtime_processes_observed"
  );
}

const sessionReadinessStatus = readinessStatus();
const currentSessionToolListStatus = clientToolList.inspected
  ? (clientToolList.status === "invalid-json"
    ? "client-surface-tool-list-invalid"
    : (clientToolList.requiredToolsPresent ? "client-surface-required-tools-observed" : "client-surface-required-tools-missing"))
  : "not-inspectable-from-repo-process";
const currentSessionToolListReason = clientToolList.inspected
  ? "Client-surface tool-list evidence was supplied by the caller and checked against required windows-control-mcp entry tools."
  : "A repository child process can inspect config files and OS processes, but it cannot read the running AI/agent conversation's MCP tool registry.";

const currentSession = {
  client,
  sessionReadinessStatus,
  sessionReadinessSummary: readinessSummary(sessionReadinessStatus),
  clientSurfaceVerificationRequired: !clientToolList.inspected || !clientToolList.requiredToolsPresent,
  currentSessionInspected: clientToolList.inspected,
  currentSessionToolListInspected: clientToolList.inspected,
  currentSessionToolListStatus,
  currentSessionToolListReason,
  currentSessionToolListSource: clientToolList.source,
  currentSessionToolListRequiredTools: clientToolList.requiredTools,
  currentSessionToolListMatchedTools: clientToolList.matchedTools,
  currentSessionToolListMissingTools: clientToolList.missingTools,
  currentSessionToolListObservedToolCount: clientToolList.observedToolCount,
  currentSessionToolListObservedToolsPreview: clientToolList.observedToolsPreview,
  currentSessionToolListObservedToolsTruncated: clientToolList.observedToolsTruncated ?? false,
  currentSessionToolListNamespaceObserved: clientToolList.namespaceObserved,
  currentSessionToolListParseError: clientToolList.parseError,
  sessionReloadRequired: Boolean(clientConfig.clientTarget?.sessionReloadRequired),
  runtimeProcessInspected: processList.inspected,
  runtimeProcessInspectionSource: processList.source,
  runtimeProcessStatus,
  runtimeProcessCount: runtimeProcesses.length,
  processPreviewLimit,
  runtimeProcessListTruncated: runtimeProcesses.length > processPreviewLimit,
  runtimeProcesses: summarizeProcesses(runtimeProcesses),
  launcherProcessCount: launcherProcesses.length,
  launcherProcessListTruncated: launcherProcesses.length > processPreviewLimit,
  launcherProcesses: summarizeProcesses(launcherProcesses),
  duplicateRuntimeProcessRisk: {
    status: runtimeProcesses.length > 1 ? "review-recommended" : "not-observed",
    runtimeProcessCount: runtimeProcesses.length,
    launcherProcessCount: launcherProcesses.length,
    expectedRuntimeProcessCount: 1,
    reviewRecommended: runtimeProcesses.length > 1
  }
};

const result = {
  ok: issues.length === 0,
  strict,
  requireRunning,
  projectRoot: root,
  serverPath,
  clientConfig: {
    ok: Boolean(clientConfig.ok),
    configStatus: clientConfig.configStatus ?? null,
    clientTarget: clientConfig.clientTarget ?? null,
    serverEntry: clientConfig.serverEntry ?? null,
    hasWindowsControlMcp: Boolean(clientConfig.hasWindowsControlMcp),
    automationProfile: clientConfig.automationProfile ?? null,
    hostTransport: clientConfig.hostTransport ?? null,
    issueCount: clientConfig.issueCount ?? 0,
    issues: clientConfig.issues ?? [],
    nextActionCount: clientConfig.nextActionCount ?? 0,
    nextActions: clientConfig.nextActions ?? []
  },
  currentSession,
  warningCount: warnings.length,
  warnings,
  issueCount: issues.length,
  issues,
  nextActionCount: nextActions.length,
  nextActions
};

console.log(JSON.stringify(result));

if ((strict || requireRunning) && !result.ok) {
  process.exit(1);
}
