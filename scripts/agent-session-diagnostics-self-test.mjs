import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const execFileAsync = promisify(execFile);
const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const diagnosticsScript = join(root, "scripts", "agent-session-diagnostics.mjs");
const tempDir = await mkdtemp(join(tmpdir(), "wcm-agent-session-diagnostics-"));
const tests = [];

function expect(condition, message, details = {}) {
  if (!condition) {
    const error = new Error(message);
    error.details = details;
    throw error;
  }
}

async function writeText(path, text) {
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, text, "utf8");
}

async function writeServerEntry(path) {
  await writeText(path, [
    "@echo off",
    "set \"NATIVE_GO_DIR=%~dp0..\\native\\go\"",
    "if not exist \"%NATIVE_GO_DIR%\\cmd\\windows-control-mcp-native\\main.go\" exit /b 1",
    "cd /d \"%NATIVE_GO_DIR%\" || exit /b 1",
    "go run ./cmd/windows-control-mcp-native %*"
  ].join("\n"));
}

function tomlString(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

async function writeCodexConfig(path, serverPath) {
  await writeText(path, [
    "[mcp_servers.windows-control-mcp]",
    "type = 'stdio'",
    `command = ${tomlString(serverPath)}`,
    "args = []",
    "",
    "[mcp_servers.windows-control-mcp.env]",
    "WINDOWS_CONTROL_MCP_PROFILE = 'dev-auto'",
    "WINDOWS_CONTROL_MCP_HOST_TRANSPORT = 'named-pipe'",
    ""
  ].join("\n"));
}

async function runDiagnostics(args) {
  try {
    const { stdout } = await execFileAsync(process.execPath, [diagnosticsScript, ...args], {
      cwd: root,
      encoding: "utf8",
      windowsHide: true,
      timeout: 15000,
      maxBuffer: 1024 * 1024
    });
    return { status: 0, json: JSON.parse(stdout.trim()) };
  } catch (error) {
    if (typeof error.stdout === "string" && error.stdout.trim().startsWith("{")) {
      return {
        status: typeof error.code === "number" ? error.code : 1,
        json: JSON.parse(error.stdout.trim())
      };
    }
    throw error;
  }
}

function record(name, run) {
  tests.push({ name, run });
}

async function runRecordedTests() {
  const results = [];
  for (const test of tests) {
    try {
      await test.run();
      results.push({ name: test.name, ok: true });
    } catch (error) {
      results.push({
        name: test.name,
        ok: false,
        message: error instanceof Error ? error.message : String(error),
        details: error?.details ?? null
      });
    }
  }
  return results;
}

try {
  record("configured Codex session diagnostics reports running process evidence", async () => {
    const serverPath = join(tempDir, "server-valid.cmd");
    const configPath = join(tempDir, "codex-config.toml");
    const processListPath = join(tempDir, "processes-running.json");
    await writeServerEntry(serverPath);
    await writeCodexConfig(configPath, serverPath);
    await writeText(processListPath, JSON.stringify([
      {
        ProcessId: 1234,
        ParentProcessId: 1000,
        ExecutablePath: "C:\\Program Files\\Go\\bin\\go.exe",
        CommandLine: "go run ./cmd/windows-control-mcp-native"
      }
    ]));

    const result = await runDiagnostics([
      "--client", "codex",
      "--config-path", configPath,
      "--server-path", serverPath,
      "--process-list-json", processListPath,
      "--strict"
    ]);

    assertContractOutputShape(result, expect);
    assert.equal(result.status, 0);
    assert.equal(result.json.ok, true);
    assert.equal(result.json.clientConfig.configStatus, "configured");
    assert.equal(result.json.currentSession.sessionReadinessStatus, "client-config-ready-runtime-observed");
    assert.equal(result.json.currentSession.clientSurfaceVerificationRequired, true);
    assert.equal(result.json.currentSession.runtimeProcessStatus, "running");
    assert.equal(result.json.currentSession.runtimeProcessCount, 1);
    assert.equal(result.json.currentSession.processPreviewLimit, 8);
    assert.equal(result.json.currentSession.runtimeProcessListTruncated, false);
    assert.equal(result.json.currentSession.duplicateRuntimeProcessRisk.reviewRecommended, false);
    assert.equal(result.json.currentSession.currentSessionToolListInspected, false);
    assert.equal(result.json.currentSession.currentSessionToolListStatus, "not-inspectable-from-repo-process");
    assert.deepEqual(result.json.currentSession.currentSessionToolListRequiredTools, ["health", "capabilities.list", "provider.health"]);
    assert.deepEqual(result.json.currentSession.currentSessionToolListMissingTools, ["health", "capabilities.list", "provider.health"]);
    assert.equal(result.json.warningCount, 0);
    assert.equal(result.json.nextActions.some((item) => item.action === "verify-tool-namespace"), true);
  });

  record("client surface tool-list evidence verifies required entry tools", async () => {
    const serverPath = join(tempDir, "server-client-surface.cmd");
    const configPath = join(tempDir, "codex-config-client-surface.toml");
    const processListPath = join(tempDir, "processes-client-surface.json");
    const clientToolListPath = join(tempDir, "client-tools-complete.json");
    await writeServerEntry(serverPath);
    await writeCodexConfig(configPath, serverPath);
    await writeText(processListPath, JSON.stringify([
      {
        ProcessId: 1234,
        ParentProcessId: 1000,
        ExecutablePath: "C:\\Users\\barna\\AppData\\Local\\Temp\\go-build\\windows-control-mcp-native.exe",
        CommandLine: "C:\\Users\\barna\\AppData\\Local\\Temp\\go-build\\windows-control-mcp-native.exe"
      }
    ]));
    await writeText(clientToolListPath, JSON.stringify({
      tools: [
        { name: "mcp__windows_control_mcp__health" },
        { name: "mcp__windows_control_mcp__capabilities_list" },
        { name: "mcp__windows_control_mcp__provider_health" }
      ]
    }));

    const result = await runDiagnostics([
      "--client", "codex",
      "--config-path", configPath,
      "--server-path", serverPath,
      "--process-list-json", processListPath,
      "--client-tool-list-json", clientToolListPath,
      "--strict"
    ]);

    assertContractOutputShape(result, expect);
    assert.equal(result.status, 0);
    assert.equal(result.json.ok, true);
    assert.equal(result.json.currentSession.clientSurfaceVerificationRequired, false);
    assert.equal(result.json.currentSession.currentSessionInspected, true);
    assert.equal(result.json.currentSession.currentSessionToolListInspected, true);
    assert.equal(result.json.currentSession.currentSessionToolListStatus, "client-surface-required-tools-observed");
    assert.deepEqual(result.json.currentSession.currentSessionToolListMatchedTools, ["health", "capabilities.list", "provider.health"]);
    assert.deepEqual(result.json.currentSession.currentSessionToolListMissingTools, []);
    assert.equal(result.json.currentSession.currentSessionToolListNamespaceObserved, true);
    assert.equal(result.json.nextActions.some((item) => item.action === "verify-tool-namespace"), false);
  });

  record("client surface tool-list evidence fails when required entry tools are missing", async () => {
    const serverPath = join(tempDir, "server-client-surface-missing.cmd");
    const configPath = join(tempDir, "codex-config-client-surface-missing.toml");
    const processListPath = join(tempDir, "processes-client-surface-missing.json");
    const clientToolListPath = join(tempDir, "client-tools-missing.json");
    await writeServerEntry(serverPath);
    await writeCodexConfig(configPath, serverPath);
    await writeText(processListPath, JSON.stringify([
      {
        ProcessId: 1234,
        ParentProcessId: 1000,
        ExecutablePath: "C:\\Program Files\\Go\\bin\\go.exe",
        CommandLine: "go run ./cmd/windows-control-mcp-native"
      }
    ]));
    await writeText(clientToolListPath, JSON.stringify(["health"]));

    const result = await runDiagnostics([
      "--client", "codex",
      "--config-path", configPath,
      "--server-path", serverPath,
      "--process-list-json", processListPath,
      "--client-tool-list-json", clientToolListPath,
      "--strict"
    ]);

    assertContractOutputShape(result, expect);
    assert.notEqual(result.status, 0);
    assert.equal(result.json.ok, false);
    assert.equal(result.json.currentSession.clientSurfaceVerificationRequired, true);
    assert.equal(result.json.currentSession.currentSessionToolListInspected, true);
    assert.equal(result.json.currentSession.currentSessionToolListStatus, "client-surface-required-tools-missing");
    assert.deepEqual(result.json.currentSession.currentSessionToolListMatchedTools, ["health"]);
    assert.deepEqual(result.json.currentSession.currentSessionToolListMissingTools, ["capabilities.list", "provider.health"]);
    assert.equal(result.json.issues.some((issue) => issue.code === "client_surface_required_tools_missing"), true);
    assert.equal(result.json.nextActions.some((item) => item.action === "verify-tool-namespace"), true);
  });

  record("multiple runtime processes are warnings without failing diagnostics", async () => {
    const serverPath = join(tempDir, "server-multiple-running.cmd");
    const configPath = join(tempDir, "codex-config-multiple-running.toml");
    const processListPath = join(tempDir, "processes-multiple-running.json");
    await writeServerEntry(serverPath);
    await writeCodexConfig(configPath, serverPath);
    await writeText(processListPath, JSON.stringify([
      {
        ProcessId: 1234,
        ParentProcessId: 1000,
        ExecutablePath: "C:\\Program Files\\Go\\bin\\go.exe",
        CommandLine: "go run ./cmd/windows-control-mcp-native"
      },
      {
        ProcessId: 5678,
        ParentProcessId: 2000,
        ExecutablePath: "C:\\Users\\barna\\AppData\\Local\\Temp\\go-build\\windows-control-mcp-native.exe",
        CommandLine: "C:\\Users\\barna\\AppData\\Local\\Temp\\go-build\\windows-control-mcp-native.exe"
      },
      {
        ProcessId: 1000,
        ParentProcessId: 42,
        ExecutablePath: "C:\\Windows\\System32\\cmd.exe",
        CommandLine: `cmd.exe /d /c ${serverPath}`
      }
    ]));

    const result = await runDiagnostics([
      "--client", "codex",
      "--config-path", configPath,
      "--server-path", serverPath,
      "--process-list-json", processListPath,
      "--process-preview-limit", "1",
      "--strict"
    ]);

    assertContractOutputShape(result, expect);
    assert.equal(result.status, 0);
    assert.equal(result.json.ok, true);
    assert.equal(result.json.currentSession.sessionReadinessStatus, "client-config-ready-multiple-runtime-processes");
    assert.equal(result.json.currentSession.runtimeProcessStatus, "multiple-running");
    assert.equal(result.json.currentSession.runtimeProcessCount, 2);
    assert.equal(result.json.currentSession.processPreviewLimit, 1);
    assert.equal(result.json.currentSession.runtimeProcessListTruncated, true);
    assert.equal(result.json.currentSession.runtimeProcesses.length, 1);
    assert.equal(result.json.currentSession.launcherProcessCount, 1);
    assert.equal(result.json.currentSession.launcherProcessListTruncated, false);
    assert.equal(result.json.currentSession.duplicateRuntimeProcessRisk.reviewRecommended, true);
    assert.equal(result.json.warningCount, 1);
    assert.equal(result.json.warnings.some((item) => item.code === "duplicate_runtime_processes_observed"), true);
    assert.equal(result.json.nextActions.some((item) => item.action === "review-duplicate-runtime-processes"), true);
  });

  record("require-running fails when process is not observed", async () => {
    const serverPath = join(tempDir, "server-not-running.cmd");
    const configPath = join(tempDir, "codex-config-not-running.toml");
    const processListPath = join(tempDir, "processes-empty.json");
    await writeServerEntry(serverPath);
    await writeCodexConfig(configPath, serverPath);
    await writeText(processListPath, "[]");

    const result = await runDiagnostics([
      "--client", "codex",
      "--config-path", configPath,
      "--server-path", serverPath,
      "--process-list-json", processListPath,
      "--require-running"
    ]);

    assertContractOutputShape(result, expect);
    assert.notEqual(result.status, 0);
    assert.equal(result.json.ok, false);
    assert.equal(result.json.currentSession.sessionReadinessStatus, "client-config-ready-runtime-not-observed");
    assert.equal(result.json.currentSession.runtimeProcessStatus, "not-running");
    assert.equal(result.json.warningCount, 1);
    assert.equal(result.json.warnings.some((warning) => warning.code === "runtime_process_not_observed"), true);
    assert.equal(result.json.issues.some((issue) => issue.code === "runtime_process_not_observed"), true);
  });

  record("client config failure is surfaced in session diagnostics", async () => {
    const serverPath = join(tempDir, "server-config-failed.cmd");
    const configPath = join(tempDir, "missing-config.toml");
    const processListPath = join(tempDir, "processes-config-failed.json");
    await writeServerEntry(serverPath);
    await writeText(processListPath, "[]");

    const result = await runDiagnostics([
      "--client", "codex",
      "--config-path", configPath,
      "--server-path", serverPath,
      "--process-list-json", processListPath,
      "--strict"
    ]);

    assertContractOutputShape(result, expect);
    assert.notEqual(result.status, 0);
    assert.equal(result.json.ok, false);
    assert.equal(result.json.clientConfig.configStatus, "missing-config");
    assert.equal(result.json.issues.some((issue) => issue.code === "client_config_not_ready"), true);
  });
} finally {
  const results = await runRecordedTests();
  await rm(tempDir, { recursive: true, force: true });
  const output = {
    ok: results.every((test) => test.ok),
    testCount: results.length,
    tests: results
  };
  console.log(JSON.stringify(output));
  if (!output.ok) {
    process.exit(1);
  }
}
