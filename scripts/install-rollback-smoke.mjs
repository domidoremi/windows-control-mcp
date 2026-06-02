import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const serverPath = join(root, "packages", "mcp", "dist", "src", "server.js");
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

  const install = (await runPowerShell(join(root, "scripts", "install-dev.ps1"), ["-Apply", "-ConfigPath", configPath])).payload;
  assert.equal(install.ok, true);
  assert.equal(install.dryRun, false);

  const config = await readJson(configPath);
  const entry = config.mcpServers["windows-control-mcp"];
  assert.match(entry.command, /node(\.exe|\.cmd)?$/i);
  assert.ok(entry.args[0].endsWith("packages\\mcp\\dist\\src\\server.js"));
  assert.equal(entry.env.WINDOWS_CONTROL_MCP_PROFILE, "desktop-auto");
  assert.equal(entry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT, "named-pipe");

  const check = (await runPowerShell(join(root, "scripts", "check-client-config.ps1"), ["-Strict", "-ConfigPath", configPath])).payload;
  assert.equal(check.ok, true);
  assert.equal(check.configStatus, "configured");
  assert.equal(check.hasWindowsControlMcp, true);
  assert.equal(check.automationProfile, "desktop-auto");
  assert.equal(check.hostTransport, "named-pipe");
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
  assert.equal(nodeCheck.issueCount, 0);
  assert.equal(nodeCheck.expectedEntry.env.WINDOWS_CONTROL_MCP_PROFILE, "desktop-auto");
  assert.equal(nodeCheck.expectedEntry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT, "named-pipe");
  assert.equal(nodeCheck.observedEntry.automationProfile, "desktop-auto");
  assert.equal(nodeCheck.observedEntry.hostTransport, "named-pipe");

  assertFailedConfigPair(await runClientConfigChecks(configPath, {
    env: { PATH: dir }
  }), {
    configStatus: "node-command-unresolved",
    issueCodes: ["node_command_unresolved"],
    nextActions: ["fix-node-path"]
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
        command: "node",
        args: [serverPath],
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
    serverPath: join(dir, "missing-server.js")
  }), {
    configStatus: "entry-invalid",
    issueCodes: ["server_missing", "server_path_mismatch"],
    nextActions: ["build-typescript", "reinstall-client-config"]
  });

  const missingServerPath = join(dir, "missing-built-server.js");
  const missingServerConfigPath = join(dir, "missing_server_claude_desktop_config.json");
  await writeFile(missingServerConfigPath, JSON.stringify({
    mcpServers: {
      "windows-control-mcp": {
        command: "node",
        args: [missingServerPath],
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
    nextActions: ["build-typescript"]
  });

  const uninstall = (await runPowerShell(join(root, "scripts", "uninstall-dev.ps1"), ["-Apply", "-ConfigPath", configPath])).payload;
  assert.equal(uninstall.ok, true);
  assert.equal(uninstall.changed, true);

  const after = await readJson(configPath);
  assert.equal(Boolean(after.mcpServers["windows-control-mcp"]), false);

  console.log(JSON.stringify({ step: "install-rollback-smoke-ok" }));
} finally {
  await rm(dir, { recursive: true, force: true });
}
