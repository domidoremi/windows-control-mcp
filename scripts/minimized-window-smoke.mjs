import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { rm, stat, mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const hostDll = process.env.WINDOWS_CONTROL_MCP_HOST_DLL
  || join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function waitForLine(child, expected, timeoutMs) {
  return new Promise((resolve, reject) => {
    let buffer = "";
    const timer = setTimeout(() => reject(new Error(`Timed out waiting for ${expected}.`)), timeoutMs);
    child.stdout.on("data", (chunk) => {
      buffer += chunk.toString();
      while (buffer.includes("\n")) {
        const index = buffer.indexOf("\n");
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        if (line === expected) {
          clearTimeout(timer);
          resolve(line);
        }
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Window process exited before ${expected}. Exit code: ${code}`));
    });
  });
}

async function findWindow(runtime, title, timeoutMs, expectedWindowState = null) {
  const started = Date.now();
  let lastMatch = null;
  while (Date.now() - started < timeoutMs) {
    const result = await runtime.runTool("window.list", { limit: 200, includeUntitled: true });
    assert.equal(result.ok, true, JSON.stringify(result.error ?? result.evidence));
    const windows = Array.isArray(result.data.windows) ? result.data.windows : [];
    const match = windows.find((window) => window.title === title);
    if (match && (!expectedWindowState || match.windowState === expectedWindowState)) {
      return match;
    }
    lastMatch = match ?? lastMatch;
    await delay(150);
  }
  throw new Error(`Timed out waiting for minimized smoke window: ${title}. Last match: ${JSON.stringify(lastMatch)}`);
}

const runId = `${process.pid}-${Date.now()}`;
const title = `WCM Minimized Smoke ${runId}`;

if (!existsSync(hostDll)) {
  throw new Error(`Windows host build is required before minimized window restore smoke: ${hostDll}`);
}

const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-minimized-"));

const script = `
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$form = New-Object System.Windows.Forms.Form
$form.Text = ${psQuote(title)}
$form.StartPosition = 'CenterScreen'
$form.Size = New-Object System.Drawing.Size(320, 160)

$label = New-Object System.Windows.Forms.Label
$label.Text = 'minimized smoke'
$label.Dock = 'Fill'
$label.TextAlign = 'MiddleCenter'
$form.Controls.Add($label)

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 60000
$timer.Add_Tick({
  $timer.Stop()
  $form.Close()
})

$form.Add_Shown({
  $form.WindowState = 'Minimized'
  $timer.Start()
  [Console]::Out.WriteLine('READY')
  [Console]::Out.Flush()
})

[System.Windows.Forms.Application]::Run($form)
[Console]::Out.WriteLine('CLOSED')
[Console]::Out.Flush()
`;

const child = spawn("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-STA", "-Command", script], {
  stdio: ["ignore", "pipe", "pipe"],
  windowsHide: false
});

let stderr = "";
child.stderr.on("data", (chunk) => {
  stderr += chunk.toString();
});

let runtime;
try {
  await waitForLine(child, "READY", 10000);
  runtime = new WindowsControlRuntime({
    ...process.env,
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
    WINDOWS_CONTROL_MCP_HOST_DLL: hostDll,
    WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND: "1",
    WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE: "1"
  });
  const window = await findWindow(runtime, title, 10000, "minimized");
  assert.equal(window.windowState, "minimized", JSON.stringify(window));
  assert.equal(typeof window.handleHash, "string");
  log("minimized-window-found", { handleHash: window.handleHash });

  const capture = await runtime.runTool("screenshot.capture", {
    windowHandleHash: window.handleHash,
    reason: "minimized window reliability smoke"
  });
  assert.equal(capture.ok, true, JSON.stringify(capture.error ?? capture.evidence));
  assert.equal(capture.data.windowState, "minimized");
  assert.equal(capture.data.captureReliable, false);
  assert.equal(capture.data.fallbackRequired, true);
  assert.equal(capture.data.captureMethod, "minimized-window-metadata-only");
  const file = await stat(capture.data.artifactPath);
  assert.ok(file.size > 0);
  log("minimized-capture-policy-ok", {
    bytes: file.size,
    captureMethod: capture.data.captureMethod,
    fallbackRequired: capture.data.fallbackRequired
  });

  const focusBeforeRestore = await runtime.runTool("window.focus", {
    windowHandleHash: window.handleHash,
    acknowledgeIntrusive: true,
    expectedImpact: ["foregroundMayChange"],
    reason: "minimized window focus preflight smoke",
    evidenceLevel: "standard"
  });
  assert.equal(focusBeforeRestore.ok, false, JSON.stringify(focusBeforeRestore.error ?? focusBeforeRestore.evidence));
  assert.equal(focusBeforeRestore.provider, "windows-host");
  assert.equal(focusBeforeRestore.error?.code, "intrusive_fallback_required", JSON.stringify(focusBeforeRestore.error));
  assert.equal(focusBeforeRestore.evidence.rawHandleRedacted, true);
  assert.equal(focusBeforeRestore.evidence.windowHandleHash, window.handleHash);
  assert.equal(focusBeforeRestore.evidence.windowsStatus, "available", JSON.stringify(focusBeforeRestore.evidence));
  assert.equal(focusBeforeRestore.evidence.restoreRecommended, true, JSON.stringify(focusBeforeRestore.evidence));
  assert.equal(focusBeforeRestore.evidence.restoreApplied, false, JSON.stringify(focusBeforeRestore.evidence));
  assert.equal(focusBeforeRestore.evidence.foregroundChanged, false, JSON.stringify(focusBeforeRestore.evidence));
  assert.equal(focusBeforeRestore.evidence.pointerMoved, false);
  assert.equal(focusBeforeRestore.evidence.keyboardInput, false);
  log("minimized-window-focus-preflight-ok", {
    code: focusBeforeRestore.error.code,
    restoreRecommended: focusBeforeRestore.evidence.restoreRecommended,
    restoreApplied: focusBeforeRestore.evidence.restoreApplied,
    windowsStatus: focusBeforeRestore.evidence.windowsStatus
  });

  const restored = await runtime.runTool("window.restore", {
    windowHandleHash: window.handleHash,
    acknowledgeIntrusive: true,
    expectedImpact: ["windowMayRestore"],
    reason: "minimized window restore smoke",
    evidenceLevel: "standard"
  });
  assert.equal(restored.ok, true, JSON.stringify(restored.error ?? restored.evidence));
  assert.equal(restored.provider, "windows-host");
  assert.equal(restored.evidence.rawHandleRedacted, true);
  assert.equal(restored.evidence.windowHandleHash, window.handleHash);
  assert.equal(restored.evidence.windowsStatus, "available", JSON.stringify(restored.evidence));
  assert.equal(restored.evidence.restoreRecommended, true, JSON.stringify(restored.evidence));
  assert.equal(restored.evidence.restoreApplied, true, JSON.stringify(restored.evidence));
  assert.equal(typeof restored.evidence.foregroundChanged, "boolean");
  assert.equal(typeof restored.evidence.boundsChanged, "boolean");
  assert.equal(restored.evidence.pointerMoved, false);
  assert.equal(restored.evidence.keyboardInput, false);
  log("minimized-window-restore-ok", {
    restoreRecommended: restored.evidence.restoreRecommended,
    restoreApplied: restored.evidence.restoreApplied,
    foregroundChanged: restored.evidence.foregroundChanged,
    boundsChanged: restored.evidence.boundsChanged,
    windowsStatus: restored.evidence.windowsStatus
  });

  log("minimized-window-smoke-ok");
} finally {
  await runtime?.dispose();
  if (child.exitCode === null) {
    child.kill();
  }
  await rm(runtimeDir, { recursive: true, force: true });
  if (stderr.trim()) {
    console.error(stderr.trim());
  }
}
