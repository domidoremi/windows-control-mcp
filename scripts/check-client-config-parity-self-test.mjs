import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { promisify } from "node:util";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const execFileAsync = promisify(execFile);
const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const powerShellExe = join(process.env.SystemRoot ?? "C:\\Windows", "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
const nodeChecker = join(root, "scripts", "check-client-config.mjs");
const powerShellChecker = join(root, "scripts", "check-client-config.ps1");
const tempDir = await mkdtemp(join(tmpdir(), "wcm-client-config-parity-"));
const tests = [];
const testCases = [];

function withEnv(overrides = {}) {
  const env = { ...process.env, ...overrides };
  if (Object.hasOwn(overrides, "PATH") || Object.hasOwn(overrides, "Path")) {
    const value = overrides.PATH ?? overrides.Path;
    env.PATH = value;
    env.Path = value;
  }
  return env;
}

async function runNodeChecker(args, options = {}) {
  return runJson(process.execPath, [nodeChecker, ...args], options);
}

async function runPowerShellChecker(args, options = {}) {
  return runJson(powerShellExe, [
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    powerShellChecker,
    ...args
  ], options);
}

async function runJson(command, args, options = {}) {
  try {
    const { stdout } = await execFileAsync(command, args, {
      cwd: root,
      env: withEnv(options.env),
      encoding: "utf8",
      windowsHide: true,
      timeout: 15000,
      maxBuffer: 1024 * 1024
    });
    return { code: 0, payload: JSON.parse(stdout.trim()) };
  } catch (error) {
    if (typeof error?.stdout === "string" && error.stdout.trim().startsWith("{")) {
      return {
        code: typeof error.code === "number" ? error.code : 1,
        payload: JSON.parse(error.stdout.trim())
      };
    }
    throw error;
  }
}

function normalizePathText(value) {
  return String(value ?? "").replace(/\\/g, "/").toLowerCase();
}

function comparablePayload(payload) {
  return {
    ok: payload.ok,
    configStatus: payload.configStatus,
    configExists: payload.configExists,
    hasWindowsControlMcp: payload.hasWindowsControlMcp,
    trustedFullAuto: payload.trustedFullAuto,
    automationProfile: payload.automationProfile,
    hostTransport: payload.hostTransport,
    issueCodes: [...new Set((payload.issues ?? []).map((issue) => issue.code))].sort(),
    nextActions: [...new Set((payload.nextActions ?? []).map((item) => item.action))].sort(),
    serverEntryExists: Boolean(payload.serverEntry?.exists),
    serverEntryIsFile: Boolean(payload.serverEntry?.isFile),
    serverEntrySizeBytes: payload.serverEntry?.sizeBytes ?? null,
    serverEntryValid: Boolean(payload.serverEntry?.valid),
    serverEntryMissingMarkers: [...(payload.serverEntry?.missingMarkers ?? [])].sort(),
    serverEntryReadError: payload.serverEntry?.readError ?? null,
    clientTargetClient: payload.clientTarget?.client ?? null,
    clientTargetConfigFormat: payload.clientTarget?.configFormat ?? null,
    clientTargetServerName: payload.clientTarget?.serverName ?? null,
    clientTargetDefaultConfigPath: payload.clientTarget?.defaultConfigPath ?? null,
    clientTargetDefaultConfigPathKind: payload.clientTarget?.defaultConfigPathKind ?? null,
    clientTargetSessionReloadRequired: payload.clientTarget?.sessionReloadRequired ?? null,
    clientTargetCurrentSessionInspected: payload.clientTarget?.currentSessionInspected ?? null,
    observedCommandLeaf: basename(normalizePathText(payload.observedEntry?.command)).toLowerCase(),
    observedArgLeaves: (payload.observedEntry?.args ?? []).map((arg) => basename(normalizePathText(arg))).sort(),
    observedTrustedFullAuto: payload.observedEntry?.trustedFullAuto ?? null,
    observedAutomationProfile: payload.observedEntry?.automationProfile ?? null,
    observedHostTransport: payload.observedEntry?.hostTransport ?? null,
    expectedProfile: payload.expectedEntry?.env?.WINDOWS_CONTROL_MCP_PROFILE ?? null,
    expectedHostTransport: payload.expectedEntry?.env?.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? null,
    expectedArgCount: Array.isArray(payload.expectedEntry?.args) ? payload.expectedEntry.args.length : null
  };
}

async function writeServerEntry(path, valid = true) {
  const text = valid
    ? [
      "import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';",
      "const transport = new StdioServerTransport();",
      "server.connect(transport);",
      "pathToFileURL(process.argv[1]);",
      "main().catch(() => process.exit(1));"
    ].join("\n")
    : "console.log('not an mcp stdio entry');\n";
  await writeFile(path, text, "utf8");
}

async function writeConfig(path, entry) {
  await writeFile(path, JSON.stringify({ mcpServers: { "windows-control-mcp": entry } }, null, 2), "utf8");
}

function tomlString(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

async function writeCodexConfig(path, entry) {
  const lines = [
    "[mcp_servers.windows-control-mcp]",
    "type = 'stdio'",
    `command = ${tomlString(entry.command)}`,
    `args = [${entry.args.map((arg) => tomlString(arg)).join(", ")}]`,
    "",
    "[mcp_servers.windows-control-mcp.env]",
    ...Object.entries(entry.env ?? {}).map(([key, value]) => `${key} = ${tomlString(value)}`),
    ""
  ];
  await writeFile(path, lines.join("\n"), "utf8");
}

async function runPair({ configPath, serverPath, expectedProfile, expectedHostTransport, strict = true, client }) {
  const nodeArgs = [
    strict ? "--strict" : null,
    client ? "--client" : null,
    client,
    "--config-path", configPath,
    "--server-path", serverPath,
    expectedProfile ? "--expected-profile" : null,
    expectedProfile,
    expectedHostTransport ? "--expected-host-transport" : null,
    expectedHostTransport
  ].filter(Boolean);
  const powerShellArgs = [
    strict ? "-Strict" : null,
    client ? "-Client" : null,
    client,
    "-ConfigPath", configPath,
    "-ServerPath", serverPath,
    expectedProfile ? "-ExpectedProfile" : null,
    expectedProfile,
    expectedHostTransport ? "-ExpectedHostTransport" : null,
    expectedHostTransport
  ].filter(Boolean);
  return {
    node: await runNodeChecker(nodeArgs),
    powerShell: await runPowerShellChecker(powerShellArgs)
  };
}

function record(name, run) {
  testCases.push({ name, run });
}

function expect(condition, message, details = {}) {
  if (!condition) {
    const error = new Error(message);
    error.details = details;
    throw error;
  }
}

async function runRecordedTests() {
  for (const testCase of testCases) {
    try {
      await testCase.run();
      tests.push({ name: testCase.name, ok: true });
    } catch (error) {
      tests.push({
        name: testCase.name,
        ok: false,
        message: error instanceof Error ? error.message : String(error),
        details: error?.details ?? null
      });
    }
  }
}

function assertPair(pair, expectedStatus) {
  assertContractOutputShape({ status: pair.node.code, json: pair.node.payload }, expect);
  assertContractOutputShape({ status: pair.powerShell.code, json: pair.powerShell.payload }, expect);
  const nodePayload = comparablePayload(pair.node.payload);
  const powerShellPayload = comparablePayload(pair.powerShell.payload);
  assert.deepEqual(powerShellPayload, nodePayload);
  assert.equal(nodePayload.configStatus, expectedStatus);
  assert.equal(pair.node.code === 0, pair.powerShell.code === 0);
}

try {
  record("configured client parity", async () => {
    const serverPath = join(tempDir, "server-valid.js");
    const configPath = join(tempDir, "configured.json");
    await writeServerEntry(serverPath, true);
    await writeConfig(configPath, {
      command: "node",
      args: [serverPath],
      env: {
        WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
        WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
      }
    });
    assertPair(await runPair({ configPath, serverPath }), "configured");
  });

  record("custom client target metadata parity", async () => {
    const serverPath = join(tempDir, "server-default-target.js");
    const configPath = join(tempDir, "custom-client-target.json");
    await writeServerEntry(serverPath, true);
    await writeConfig(configPath, {
      command: "node",
      args: [serverPath],
      env: {
        WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
        WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
      }
    });
    const pair = await runPair({
      configPath,
      serverPath,
      strict: true
    });
    assertPair(pair, "configured");
    assert.equal(pair.node.payload.clientTarget.client, "custom-mcpServers-json");
    assert.equal(pair.node.payload.clientTarget.configFormat, "mcpServers-json");
    assert.equal(pair.node.payload.clientTarget.serverName, "windows-control-mcp");
    assert.equal(pair.node.payload.clientTarget.sessionReloadRequired, true);
    assert.equal(pair.node.payload.clientTarget.currentSessionInspected, false);
  });

  record("codex toml client target parity", async () => {
    const serverPath = join(tempDir, "server-codex.js");
    const configPath = join(tempDir, "codex-config.toml");
    await writeServerEntry(serverPath, true);
    await writeCodexConfig(configPath, {
      command: "node",
      args: [serverPath],
      env: {
        WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
        WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
      }
    });
    const pair = await runPair({
      client: "codex",
      configPath,
      serverPath,
      expectedProfile: "dev-auto",
      expectedHostTransport: "named-pipe",
      strict: true
    });
    assertPair(pair, "configured");
    assert.equal(pair.node.payload.clientTarget.client, "codex");
    assert.equal(pair.node.payload.clientTarget.configFormat, "codex-toml");
    assert.equal(pair.node.payload.clientTarget.serverName, "windows-control-mcp");
    assert.equal(pair.node.payload.clientTarget.sessionReloadRequired, true);
    assert.equal(pair.node.payload.clientTarget.currentSessionInspected, false);
    assert.equal(pair.node.payload.automationProfile, "dev-auto");
    assert.equal(pair.powerShell.payload.hostTransport, "named-pipe");
  });

  record("legacy full-auto profile parity", async () => {
    const serverPath = join(tempDir, "server-legacy.js");
    const configPath = join(tempDir, "legacy.json");
    await writeServerEntry(serverPath, true);
    await writeConfig(configPath, {
      command: "node",
      args: [serverPath],
      env: {
        WINDOWS_CONTROL_MCP_PROFILE: "full-auto",
        WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1",
        WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
      }
    });
    const pair = await runPair({ configPath, serverPath, expectedProfile: "dev-auto", expectedHostTransport: "named-pipe" });
    assertPair(pair, "configured");
    assert.equal(pair.node.payload.automationProfile, "dev-auto");
    assert.equal(pair.powerShell.payload.trustedFullAuto, true);
    assert.equal(pair.node.payload.observedEntry.trustedFullAuto, true);
    assert.equal(pair.powerShell.payload.observedEntry.automationProfile, "dev-auto");
  });

  record("invalid entry parity", async () => {
    const serverPath = join(tempDir, "server-invalid-entry.js");
    const configPath = join(tempDir, "invalid-entry.json");
    await writeServerEntry(serverPath, true);
    await writeConfig(configPath, {
      command: "not-node",
      args: [join(tempDir, "other-server.js")],
      env: {
        WINDOWS_CONTROL_MCP_PROFILE: "manual",
        WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "bad-transport"
      }
    });
    assertPair(await runPair({ configPath, serverPath }), "entry-invalid");
  });

  record("server entry invalid parity", async () => {
    const serverPath = join(tempDir, "server-invalid.js");
    const configPath = join(tempDir, "server-entry-invalid.json");
    await writeServerEntry(serverPath, false);
    await writeConfig(configPath, {
      command: "node",
      args: [serverPath],
      env: {
        WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
        WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
      }
    });
    const pair = await runPair({ configPath, serverPath });
    assertPair(pair, "server-entry-invalid");
    assert.deepEqual(pair.node.payload.serverEntry.missingMarkers, pair.powerShell.payload.serverEntry.missingMarkers);
    assert.equal(pair.node.payload.serverEntry.valid, false);
    assert.equal(pair.powerShell.payload.serverEntry.exists, true);
  });

  record("missing config parity", async () => {
    const serverPath = join(tempDir, "server-missing-config.js");
    const configPath = join(tempDir, "missing-config.json");
    await writeServerEntry(serverPath, true);
    assertPair(await runPair({ configPath, serverPath }), "missing-config");
  });
} finally {
  await runRecordedTests();
  await rm(tempDir, { recursive: true, force: true });
  const result = {
    ok: tests.every((test) => test.ok),
    testCount: tests.length,
    tests
  };
  console.log(JSON.stringify(result));
  if (!result.ok) {
    process.exit(1);
  }
}
