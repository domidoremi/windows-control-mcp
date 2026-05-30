import assert from "node:assert/strict";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const dll = process.env.WINDOWS_CONTROL_MCP_HOST_DLL
  || join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");

async function runHost(args) {
  const { stdout } = await execFileAsync("dotnet", [dll, ...args], {
    cwd: root,
    windowsHide: true,
    timeout: 15000,
    maxBuffer: 1024 * 1024
  });
  return JSON.parse(stdout.trim());
}

const health = await runHost(["health"]);
assert.equal(health.ok, true);
assert.equal(health.provider, "windows-host");
assert.equal(health.mode, "exec-probe");
console.log(JSON.stringify({ step: "host-health-ok", framework: health.framework }));

const windows = await runHost(["window.list", "--limit", "20"]);
assert.equal(windows.ok, true);
assert.equal(Array.isArray(windows.windows), true);
console.log(JSON.stringify({ step: "host-window-list-ok", count: windows.count }));

const active = await runHost(["window.active"]);
assert.equal(active.ok, true);
console.log(JSON.stringify({ step: "host-window-active-ok", hasActive: Boolean(active.active) }));

const clipboard = await runHost(["clipboard.get", "--max-chars", "128"]);
assert.equal(clipboard.ok, true);
assert.equal(clipboard.clipboard.type, "text");
assert.equal("text" in clipboard.clipboard, false);
console.log(JSON.stringify({ step: "host-clipboard-ok", length: clipboard.clipboard.length }));

const dir = await mkdtemp(join(tmpdir(), "wcm-host-shot-"));
try {
  const output = join(dir, "shot.png");
  const shot = await runHost(["screenshot.capture", "--output", output, "--window-handle-hash", active.active.handleHash]);
  assert.equal(shot.ok, true);
  assert.equal(shot.captureReliable, false);
  assert.equal(shot.fallbackRequired, true);
  const file = await stat(output);
  assert.ok(file.size > 0);
  console.log(JSON.stringify({ step: "host-screenshot-ok", bytes: file.size }));
} finally {
  await rm(dir, { recursive: true, force: true });
}

console.log(JSON.stringify({ step: "host-exec-probe-smoke-ok" }));
