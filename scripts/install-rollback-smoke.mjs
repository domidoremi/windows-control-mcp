import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));

async function runPowerShell(script, args) {
  const { stdout } = await execFileAsync("powershell.exe", [
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    script,
    ...args
  ], {
    cwd: root,
    windowsHide: true,
    timeout: 15000,
    maxBuffer: 1024 * 1024
  });
  return JSON.parse(stdout.trim());
}

async function readJson(path) {
  const text = await readFile(path, "utf8");
  return JSON.parse(text.replace(/^\uFEFF/, ""));
}

const dir = await mkdtemp(join(tmpdir(), "wcm-install-"));
try {
  const configPath = join(dir, "claude_desktop_config.json");
  const installDry = await runPowerShell(join(root, "scripts", "install-dev.ps1"), ["-ConfigPath", configPath]);
  assert.equal(installDry.dryRun, true);

  const install = await runPowerShell(join(root, "scripts", "install-dev.ps1"), ["-Apply", "-ConfigPath", configPath]);
  assert.equal(install.ok, true);
  assert.equal(install.dryRun, false);

  const config = await readJson(configPath);
  const entry = config.mcpServers["windows-control-mcp"];
  assert.match(entry.command, /node(\.exe|\.cmd)?$/i);
  assert.ok(entry.args[0].endsWith("packages\\mcp\\dist\\src\\server.js"));
  assert.equal(entry.env.WINDOWS_CONTROL_MCP_PROFILE, "desktop-auto");
  assert.equal(entry.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT, "named-pipe");

  const check = await runPowerShell(join(root, "scripts", "check-client-config.ps1"), ["-Strict", "-ConfigPath", configPath]);
  assert.equal(check.ok, true);
  assert.equal(check.hasWindowsControlMcp, true);
  assert.equal(check.automationProfile, "desktop-auto");
  assert.equal(check.hostTransport, "named-pipe");

  const uninstall = await runPowerShell(join(root, "scripts", "uninstall-dev.ps1"), ["-Apply", "-ConfigPath", configPath]);
  assert.equal(uninstall.ok, true);
  assert.equal(uninstall.changed, true);

  const after = await readJson(configPath);
  assert.equal(Boolean(after.mcpServers["windows-control-mcp"]), false);

  console.log(JSON.stringify({ step: "install-rollback-smoke-ok" }));
} finally {
  await rm(dir, { recursive: true, force: true });
}
