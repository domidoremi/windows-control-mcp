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
  try {
    const { stdout } = await execFileAsync("dotnet", [dll, ...args], {
      cwd: root,
      windowsHide: true,
      timeout: 15000,
      maxBuffer: 1024 * 1024
    });
    return JSON.parse(stdout.trim());
  } catch (error) {
    if (typeof error?.stdout === "string" && error.stdout.trim().startsWith("{")) {
      return JSON.parse(error.stdout.trim());
    }
    throw error;
  }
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

const missingWindowFocus = await runHost(["window.focus", "--window-handle-hash", "missing-window-hash"]);
assert.equal(missingWindowFocus.ok, false);
assert.equal(missingWindowFocus.code, "target_not_found");
assert.equal(missingWindowFocus.windowsStatus, "available");
console.log(JSON.stringify({ step: "host-window-focus-contract-ok", code: missingWindowFocus.code }));

const missingWindowRestore = await runHost(["window.restore", "--window-handle-hash", "missing-window-hash"]);
assert.equal(missingWindowRestore.ok, false);
assert.equal(missingWindowRestore.code, "target_not_found");
assert.equal(missingWindowRestore.windowsStatus, "available");
console.log(JSON.stringify({ step: "host-window-restore-contract-ok", code: missingWindowRestore.code }));

const invalidPointerMove = await runHost(["pointer.move", "--x", "0"]);
assert.equal(invalidPointerMove.ok, false);
assert.equal(invalidPointerMove.code, "validation_failed");
assert.equal(invalidPointerMove.windowsStatus, "unsupported");
console.log(JSON.stringify({ step: "host-pointer-move-contract-ok", code: invalidPointerMove.code }));

const invalidInputKey = await runHost(["input.key", "--key", "UnsupportedKey"]);
assert.equal(invalidInputKey.ok, false);
assert.equal(invalidInputKey.code, "validation_failed");
assert.equal(invalidInputKey.windowsStatus, "unsupported");
console.log(JSON.stringify({ step: "host-input-key-contract-ok", code: invalidInputKey.code }));

const missingUiaSetValue = await runHost(["uia.setValue", "--automation-id", "missing-uia-target", "--value", "alpha", "--timeout-ms", "50"]);
assert.equal(missingUiaSetValue.ok, false);
assert.equal(missingUiaSetValue.code, "target_not_found");
assert.equal(missingUiaSetValue.windowsStatus, "available");
console.log(JSON.stringify({ step: "host-uia-set-value-contract-ok", code: missingUiaSetValue.code }));

const missingUiaSelect = await runHost(["uia.select", "--automation-id", "missing-uia-target", "--value", "alpha", "--timeout-ms", "50"]);
assert.equal(missingUiaSelect.ok, false);
assert.equal(missingUiaSelect.code, "target_not_found");
assert.equal(missingUiaSelect.windowsStatus, "available");
console.log(JSON.stringify({ step: "host-uia-select-contract-ok", code: missingUiaSelect.code }));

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
