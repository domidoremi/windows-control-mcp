import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const serverPath = join(root, "scripts", "windows-control-mcp-native.cmd");
const oldOpenClawPath = ["G:", "dev", "workspaces", "openclaw"].join("\\");
const powerShellExe = join(process.env.SystemRoot ?? "C:\\Windows", "System32", "WindowsPowerShell", "v1.0", "powershell.exe");

function withEnv(overrides = {}) {
  const env = { ...process.env, ...overrides };
  if (Object.hasOwn(overrides, "PATH") || Object.hasOwn(overrides, "Path")) {
    const value = overrides.PATH ?? overrides.Path;
    env.PATH = value;
    env.Path = value;
  }
  return env;
}

async function runPowerShell(script, args, options = {}) {
  try {
    const { stdout } = await execFileAsync(powerShellExe, [
      "-NoProfile",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      script,
      ...args
    ], {
      cwd: root,
      windowsHide: true,
      env: withEnv(options.env),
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

async function runPowerShellFailure(script, args, options = {}) {
  try {
    await execFileAsync(powerShellExe, [
      "-NoProfile",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      script,
      ...args
    ], {
      cwd: root,
      windowsHide: true,
      env: withEnv(options.env),
      timeout: 15000,
      maxBuffer: 1024 * 1024
    });
  } catch (error) {
    return {
      code: typeof error?.code === "number" ? error.code : 1,
      stdout: typeof error?.stdout === "string" ? error.stdout : "",
      stderr: typeof error?.stderr === "string" ? error.stderr : ""
    };
  }
  assert.fail("expected PowerShell command to fail");
}

async function runNode(script, args, options = {}) {
  try {
    const { stdout } = await execFileAsync(process.execPath, [script, ...args], {
      cwd: root,
      windowsHide: true,
      env: withEnv(options.env),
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

async function readJson(path) {
  const text = await readFile(path, "utf8");
  return JSON.parse(text.replace(/^\uFEFF/, ""));
}

async function runClientConfigChecks(configPath, options = {}) {
  const powerShellArgs = ["-Strict", "-ConfigPath", configPath];
  const nodeArgs = ["--strict", "--config-path", configPath];
  if (options.client) {
    powerShellArgs.push("-Client", options.client);
    nodeArgs.push("--client", options.client);
  }
  if (options.expectedProfile) {
    powerShellArgs.push("-ExpectedProfile", options.expectedProfile);
    nodeArgs.push("--expected-profile", options.expectedProfile);
  }
  if (options.expectedHostTransport) {
    powerShellArgs.push("-ExpectedHostTransport", options.expectedHostTransport);
    nodeArgs.push("--expected-host-transport", options.expectedHostTransport);
  }
  if (options.serverPath) {
    powerShellArgs.push("-ServerPath", options.serverPath);
    nodeArgs.push("--server-path", options.serverPath);
  }
  return {
    powerShell: await runPowerShell(join(root, "scripts", "check-client-config.ps1"), powerShellArgs, { env: options.env }),
    node: await runNode(join(root, "scripts", "check-client-config.mjs"), nodeArgs, { env: options.env })
  };
}

function tomlString(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function codexTomlConfig(entry) {
  return [
    "[mcp_servers.windows-control-mcp]",
    "type = 'stdio'",
    `command = ${tomlString(entry.command)}`,
    `args = [${entry.args.map((arg) => tomlString(arg)).join(", ")}]`,
    "",
    "[mcp_servers.windows-control-mcp.env]",
    ...Object.entries(entry.env ?? {}).map(([key, value]) => `${key} = ${tomlString(value)}`),
    ""
  ].join("\n");
}

function assertIssueCodes(payload, codes) {
  for (const code of codes) {
    assert.equal(payload.issues.some((issue) => issue.code === code), true, `missing issue code ${code}`);
  }
}

function assertNextActions(payload, actions) {
  for (const action of actions) {
    assert.equal(payload.nextActions.some((item) => item.action === action), true, `missing next action ${action}`);
  }
}

function assertFailedConfigPair(pair, expected) {
  for (const result of [pair.powerShell, pair.node]) {
    assert.notEqual(result.code, 0);
    assert.equal(result.payload.ok, false);
    assert.equal(result.payload.configStatus, expected.configStatus);
    assertIssueCodes(result.payload, expected.issueCodes ?? []);
    assertNextActions(result.payload, expected.nextActions ?? []);
  }
}

const dir = await mkdtemp(join(tmpdir(), "wcm-install-"));
try {
  const configPath = join(dir, "claude_desktop_config.json");
  const installDry = (await runPowerShell(join(root, "scripts", "install-dev.ps1"), ["-ConfigPath", configPath])).payload;
  assert.equal(installDry.dryRun, true);
  assert.equal(installDry.serverPath, serverPath);
  assert.equal(installDry.clientTarget.client, "custom-mcpServers-json");
  assert.equal(installDry.clientTarget.configFormat, "mcpServers-json");
  assert.equal(installDry.clientTarget.serverName, "windows-control-mcp");
  assert.equal(installDry.clientTarget.sessionReloadRequired, true);
  assert.equal(installDry.clientTarget.currentSessionInspected, false);
  assert.equal(installDry.serverEntry.valid, true);
  assert.deepEqual(installDry.serverEntry.missingMarkers, []);

  const install = (await runPowerShell(join(root, "scripts", "install-dev.ps1"), ["-Apply", "-ConfigPath", configPath])).payload;
  assert.equal(install.ok, true);
  assert.equal(install.dryRun, false);
  assert.equal(install.clientTarget.client, "custom-mcpServers-json");
  assert.equal(install.clientTarget.configFormat, "mcpServers-json");
  assert.equal(install.serverEntry.valid, true);
  assert.deepEqual(install.serverEntry.missingMarkers, []);

  const config = await readJson(configPath);
  const entry = config.mcpServers["windows-control-mcp"];
  assert.equal(entry.command, serverPath);
  assert.deepEqual(entry.args, []);
  assert.equal(entry.env.WINDOWS_CONTROL_MCP_PROFILE, "desktop-auto");
  assert.equal(entry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT, "named-pipe");

  const check = (await runPowerShell(join(root, "scripts", "check-client-config.ps1"), ["-Strict", "-ConfigPath", configPath])).payload;
  assert.equal(check.ok, true);
  assert.equal(check.configStatus, "configured");
  assert.equal(check.clientTarget.client, "custom-mcpServers-json");
  assert.equal(check.clientTarget.configFormat, "mcpServers-json");
  assert.equal(check.clientTarget.serverName, "windows-control-mcp");
  assert.equal(check.clientTarget.sessionReloadRequired, true);
  assert.equal(check.clientTarget.currentSessionInspected, false);
  assert.equal(check.hasWindowsControlMcp, true);
  assert.equal(check.automationProfile, "desktop-auto");
  assert.equal(check.hostTransport, "named-pipe");
  assert.equal(check.serverEntry.valid, true);
  assert.deepEqual(check.serverEntry.missingMarkers, []);
  assert.equal(check.issueCount, 0);
  assert.deepEqual(check.issues, []);
  assert.equal(check.nextActionCount, 0);
  assert.deepEqual(check.nextActions, []);
  assert.equal(check.expectedEntry.env.WINDOWS_CONTROL_MCP_PROFILE, "desktop-auto");
  assert.equal(check.expectedEntry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT, "named-pipe");
  assert.equal(check.observedEntry.automationProfile, "desktop-auto");
  assert.equal(check.observedEntry.hostTransport, "named-pipe");

  const nodeCheck = (await runNode(join(root, "scripts", "check-client-config.mjs"), ["--strict", "--config-path", configPath])).payload;
  assert.equal(nodeCheck.ok, true);
  assert.equal(nodeCheck.configStatus, "configured");
  assert.equal(nodeCheck.clientTarget.client, "custom-mcpServers-json");
  assert.equal(nodeCheck.clientTarget.configFormat, "mcpServers-json");
  assert.equal(nodeCheck.clientTarget.serverName, "windows-control-mcp");
  assert.equal(nodeCheck.clientTarget.sessionReloadRequired, true);
  assert.equal(nodeCheck.clientTarget.currentSessionInspected, false);
  assert.equal(nodeCheck.issueCount, 0);
  assert.equal(nodeCheck.serverEntry.valid, true);
  assert.deepEqual(nodeCheck.serverEntry.missingMarkers, []);
  assert.equal(nodeCheck.expectedEntry.env.WINDOWS_CONTROL_MCP_PROFILE, "desktop-auto");
  assert.equal(nodeCheck.expectedEntry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT, "named-pipe");
  assert.equal(nodeCheck.observedEntry.automationProfile, "desktop-auto");
  assert.equal(nodeCheck.observedEntry.hostTransport, "named-pipe");

  const nodeInlineOptionCheck = (await runNode(join(root, "scripts", "check-client-config.mjs"), [
    "--strict",
    `--config-path=${configPath}`,
    "--expected-profile=desktop-auto",
    "--expected-host-transport=named-pipe",
    `--server-path=${serverPath}`
  ])).payload;
  assert.equal(nodeInlineOptionCheck.ok, true);
  assert.equal(nodeInlineOptionCheck.configStatus, "configured");
  assert.equal(nodeInlineOptionCheck.serverEntry.valid, true);
  assert.equal(nodeInlineOptionCheck.observedEntry.automationProfile, "desktop-auto");
  assert.equal(nodeInlineOptionCheck.observedEntry.hostTransport, "named-pipe");

  const codexTomlConfigPath = join(dir, "codex_config.toml");
  await writeFile(codexTomlConfigPath, codexTomlConfig({
    command: serverPath,
    args: [],
    env: {
      WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
      WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
    }
  }), "utf8");
  const codexTomlChecks = await runClientConfigChecks(codexTomlConfigPath, {
    client: "codex",
    expectedProfile: "dev-auto",
    expectedHostTransport: "named-pipe"
  });
  for (const result of [codexTomlChecks.powerShell, codexTomlChecks.node]) {
    assert.equal(result.code, 0);
    assert.equal(result.payload.ok, true);
    assert.equal(result.payload.configStatus, "configured");
    assert.equal(result.payload.clientTarget.client, "codex");
    assert.equal(result.payload.clientTarget.configFormat, "codex-toml");
    assert.equal(result.payload.clientTarget.serverName, "windows-control-mcp");
    assert.equal(result.payload.clientTarget.sessionReloadRequired, true);
    assert.equal(result.payload.clientTarget.currentSessionInspected, false);
    assert.equal(result.payload.automationProfile, "dev-auto");
    assert.equal(result.payload.hostTransport, "named-pipe");
    assert.equal(result.payload.hasWindowsControlMcp, true);
    assert.equal(result.payload.issueCount, 0);
  }
  const agentSessionProcessListPath = join(dir, "agent_session_processes.json");
  await writeFile(agentSessionProcessListPath, JSON.stringify([
    {
      ProcessId: 2101,
      ParentProcessId: 2001,
      ExecutablePath: "C:\\Program Files\\Go\\bin\\go.exe",
      CommandLine: "go run ./cmd/windows-control-mcp-native"
    },
    {
      ProcessId: 2102,
      ParentProcessId: 2002,
      ExecutablePath: "C:\\Users\\barna\\AppData\\Local\\Temp\\go-build\\windows-control-mcp-native.exe",
      CommandLine: "C:\\Users\\barna\\AppData\\Local\\Temp\\go-build\\windows-control-mcp-native.exe"
    },
    {
      ProcessId: 2001,
      ParentProcessId: 1001,
      ExecutablePath: "C:\\Windows\\System32\\cmd.exe",
      CommandLine: `cmd.exe /d /c ${serverPath}`
    }
  ]), "utf8");
  const agentSession = (await runNode(join(root, "scripts", "agent-session-diagnostics.mjs"), [
    "--client",
    "codex",
    "--config-path",
    codexTomlConfigPath,
    "--server-path",
    serverPath,
    "--process-list-json",
    agentSessionProcessListPath,
    "--process-preview-limit",
    "1",
    "--strict"
  ])).payload;
  assert.equal(agentSession.ok, true);
  assert.equal(agentSession.clientConfig.configStatus, "configured");
  assert.equal(agentSession.currentSession.sessionReadinessStatus, "client-config-ready-multiple-runtime-processes");
  assert.equal(agentSession.currentSession.clientSurfaceVerificationRequired, true);
  assert.equal(agentSession.currentSession.runtimeProcessStatus, "multiple-running");
  assert.equal(agentSession.currentSession.runtimeProcessCount, 2);
  assert.equal(agentSession.currentSession.processPreviewLimit, 1);
  assert.equal(agentSession.currentSession.runtimeProcessListTruncated, true);
  assert.equal(agentSession.currentSession.runtimeProcesses.length, 1);
  assert.equal(agentSession.currentSession.launcherProcessCount, 1);
  assert.equal(agentSession.currentSession.launcherProcessListTruncated, false);
  assert.equal(agentSession.currentSession.duplicateRuntimeProcessRisk.reviewRecommended, true);
  assert.equal(agentSession.currentSession.currentSessionToolListInspected, false);
  assert.equal(agentSession.warningCount, 1);
  assert.equal(agentSession.warnings.some((warning) => warning.code === "duplicate_runtime_processes_observed"), true);
  assert.equal(agentSession.nextActions.some((action) => action.action === "review-duplicate-runtime-processes"), true);
  const agentSessionClientToolListPath = join(dir, "agent_session_client_tools.json");
  await writeFile(agentSessionClientToolListPath, JSON.stringify({
    tools: [
      { name: "mcp__windows_control_mcp__health" },
      { name: "mcp__windows_control_mcp__capabilities_list" },
      { name: "mcp__windows_control_mcp__provider_health" }
    ]
  }), "utf8");
  const agentSessionWithClientSurface = (await runNode(join(root, "scripts", "agent-session-diagnostics.mjs"), [
    "--client",
    "codex",
    "--config-path",
    codexTomlConfigPath,
    "--server-path",
    serverPath,
    "--process-list-json",
    agentSessionProcessListPath,
    "--client-tool-list-json",
    agentSessionClientToolListPath,
    "--strict"
  ])).payload;
  assert.equal(agentSessionWithClientSurface.ok, true);
  assert.equal(agentSessionWithClientSurface.currentSession.clientSurfaceVerificationRequired, false);
  assert.equal(agentSessionWithClientSurface.currentSession.currentSessionToolListInspected, true);
  assert.equal(agentSessionWithClientSurface.currentSession.currentSessionToolListStatus, "client-surface-required-tools-observed");
  assert.deepEqual(agentSessionWithClientSurface.currentSession.currentSessionToolListRequiredTools, ["health", "capabilities.list", "provider.health"]);
  assert.deepEqual(agentSessionWithClientSurface.currentSession.currentSessionToolListMissingTools, []);
  assert.equal(agentSessionWithClientSurface.currentSession.currentSessionToolListNamespaceObserved, true);
  const codexInstallAttempt = await runPowerShellFailure(join(root, "scripts", "install-dev.ps1"), [
    "-Apply",
    "-ConfigPath",
    codexTomlConfigPath
  ]);
  assert.notEqual(codexInstallAttempt.code, 0);
  assert.match(`${codexInstallAttempt.stdout}\n${codexInstallAttempt.stderr}`, /writes mcpServers JSON only/);

  const legacyFullAutoConfigPath = join(dir, "legacy_full_auto_claude_desktop_config.json");
  await writeFile(legacyFullAutoConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: serverPath,
        args: [],
        env: {
          WINDOWS_CONTROL_MCP_PROFILE: "full-auto",
          WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
        }
      }
    }
  }), "utf8");
  const legacyFullAutoChecks = await runClientConfigChecks(legacyFullAutoConfigPath, {
    expectedProfile: "dev-auto"
  });
  for (const result of [legacyFullAutoChecks.powerShell, legacyFullAutoChecks.node]) {
    assert.equal(result.code, 0);
    assert.equal(result.payload.ok, true);
    assert.equal(result.payload.configStatus, "configured");
    assert.equal(result.payload.automationProfile, "dev-auto");
    assert.equal(result.payload.trustedFullAuto, true);
    assert.equal(result.payload.observedEntry.automationProfile, "dev-auto");
    assert.equal(result.payload.observedEntry.trustedFullAuto, true);
    assert.equal(result.payload.issueCount, 0);
  }

  const trustedFullAutoConfigPath = join(dir, "trusted_full_auto_claude_desktop_config.json");
  await writeFile(trustedFullAutoConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: serverPath,
        args: [],
        env: {
          WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1",
          WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
        }
      }
    }
  }), "utf8");
  const trustedFullAutoChecks = await runClientConfigChecks(trustedFullAutoConfigPath, {
    expectedProfile: "dev-auto"
  });
  for (const result of [trustedFullAutoChecks.powerShell, trustedFullAutoChecks.node]) {
    assert.equal(result.code, 0);
    assert.equal(result.payload.ok, true);
    assert.equal(result.payload.configStatus, "configured");
    assert.equal(result.payload.automationProfile, "dev-auto");
    assert.equal(result.payload.trustedFullAuto, true);
    assert.equal(result.payload.observedEntry.automationProfile, "dev-auto");
    assert.equal(result.payload.observedEntry.trustedFullAuto, true);
    assert.equal(result.payload.issueCount, 0);
  }

  assertFailedConfigPair(await runClientConfigChecks(configPath, {
    env: { PATH: dir }
  }), {
    configStatus: "go-command-unresolved",
    issueCodes: ["go_command_unresolved"],
    nextActions: ["fix-go-path"]
  });

  assertFailedConfigPair(await runClientConfigChecks(configPath, {
    expectedProfile: "dev-auto",
    expectedHostTransport: "exec-probe"
  }), {
    configStatus: "entry-invalid",
    issueCodes: ["profile_mismatch", "host_transport_mismatch"],
    nextActions: ["reinstall-client-config"]
  });

  assertFailedConfigPair(await runClientConfigChecks(join(dir, "missing", "claude_desktop_config.json")), {
    configStatus: "missing-config",
    issueCodes: ["config_missing"],
    nextActions: ["install-client-config"]
  });

  const staleConfigPath = join(dir, "stale_claude_desktop_config.json");
  await writeFile(staleConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: "node",
        args: [join(oldOpenClawPath, "packages", "mcp", "dist", "src", "server.js")],
        env: {
          WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
          WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
        }
      }
    }
  }), "utf8");

  const staleChecks = await runClientConfigChecks(staleConfigPath);
  assertFailedConfigPair(staleChecks, {
    configStatus: "entry-invalid",
    issueCodes: ["old_client_source_path"],
    nextActions: ["reinstall-client-config"]
  });
  assert.equal(staleChecks.powerShell.payload.clientConfigHasOldOpenClawPath, true);
  assert.equal(staleChecks.node.payload.clientConfigHasOldOpenClawPath, true);

  const missingEntryConfigPath = join(dir, "missing_entry_claude_desktop_config.json");
  await writeFile(missingEntryConfigPath, JSON.stringify({ mcpServers: {} }), "utf8");
  assertFailedConfigPair(await runClientConfigChecks(missingEntryConfigPath), {
    configStatus: "missing-entry",
    issueCodes: ["entry_missing"],
    nextActions: ["install-client-config"]
  });

  const invalidConfigPath = join(dir, "invalid_claude_desktop_config.json");
  await writeFile(invalidConfigPath, "{ invalid-json", "utf8");
  assertFailedConfigPair(await runClientConfigChecks(invalidConfigPath), {
    configStatus: "parse-error",
    issueCodes: ["config_parse_failed"]
  });

  const invalidPolicyConfigPath = join(dir, "invalid_policy_claude_desktop_config.json");
  await writeFile(invalidPolicyConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: serverPath,
        args: [],
        env: {
          WINDOWS_CONTROL_MCP_PROFILE: "manual",
          WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "stdio"
        }
      }
    }
  }), "utf8");
  assertFailedConfigPair(await runClientConfigChecks(invalidPolicyConfigPath), {
    configStatus: "entry-invalid",
    issueCodes: ["profile_invalid", "host_transport_invalid"],
    nextActions: ["reinstall-client-config"]
  });

  assertFailedConfigPair(await runClientConfigChecks(configPath, {
    serverPath: join(dir, "missing-server.cmd")
  }), {
    configStatus: "entry-invalid",
    issueCodes: ["server_missing", "command_mismatch"],
    nextActions: ["restore-native-launcher", "reinstall-client-config"]
  });

  const missingServerPath = join(dir, "missing-built-server.cmd");
  const missingServerConfigPath = join(dir, "missing_server_claude_desktop_config.json");
  await writeFile(missingServerConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: missingServerPath,
        args: [],
        env: {
          WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
          WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
        }
      }
    }
  }), "utf8");
  assertFailedConfigPair(await runClientConfigChecks(missingServerConfigPath, {
    serverPath: missingServerPath
  }), {
    configStatus: "server-missing",
    issueCodes: ["server_missing"],
    nextActions: ["restore-native-launcher"]
  });

  const invalidServerPath = join(dir, "invalid-built-server.cmd");
  const invalidServerConfigPath = join(dir, "invalid_server_claude_desktop_config.json");
  await writeFile(invalidServerPath, "echo not an MCP stdio server entry\n", "utf8");
  const invalidInstallConfigPath = join(dir, "invalid_install_claude_desktop_config.json");
  const invalidInstall = await runPowerShellFailure(join(root, "scripts", "install-dev.ps1"), [
    "-Apply",
    "-ConfigPath",
    invalidInstallConfigPath,
    "-ServerPath",
    invalidServerPath
  ]);
  assert.notEqual(invalidInstall.code, 0);
  assert.match(`${invalidInstall.stdout}\n${invalidInstall.stderr}`, /not a runnable stdio server entry/);
  assert.equal(existsSync(invalidInstallConfigPath), false);

  await writeFile(invalidServerConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: invalidServerPath,
        args: [],
        env: {
          WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
          WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
        }
      }
    }
  }), "utf8");
  const invalidServerChecks = await runClientConfigChecks(invalidServerConfigPath, {
    serverPath: invalidServerPath
  });
  assertFailedConfigPair(invalidServerChecks, {
    configStatus: "server-entry-invalid",
    issueCodes: ["server_entry_invalid"],
    nextActions: ["restore-native-launcher"]
  });
  for (const result of [invalidServerChecks.powerShell, invalidServerChecks.node]) {
    assert.equal(result.payload.serverEntry.exists, true);
    assert.equal(result.payload.serverEntry.valid, false);
    assert.equal(result.payload.serverEntry.missingMarkers.includes("nativeGoDirectory"), true);
  }

  const uninstall = (await runPowerShell(join(root, "scripts", "uninstall-dev.ps1"), ["-Apply", "-ConfigPath", configPath])).payload;
  assert.equal(uninstall.ok, true);
  assert.equal(uninstall.changed, true);

  const after = await readJson(configPath);
  assert.equal(Boolean(after.mcpServers["windows-control-mcp"]), false);

  console.log(JSON.stringify({ step: "install-rollback-smoke-ok" }));
} finally {
  await rm(dir, { recursive: true, force: true });
}
