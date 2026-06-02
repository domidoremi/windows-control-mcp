import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { WindowsControlRuntime, applyEvidenceLevel } from "../packages/core/dist/src/index.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const hostDll = process.env.WINDOWS_CONTROL_MCP_HOST_DLL
  || join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

function assertWindowsHostEvidence(evidence, step) {
  assert.equal(evidence.windowsStatus, "available", JSON.stringify({ step, evidence }));
  assert.equal(evidence.boundsProvider, "windows-host", JSON.stringify({ step, evidence }));
}

function asWindowList(value) {
  return Array.isArray(value) ? value : [];
}

function asActionHints(value) {
  return Array.isArray(value) ? value : [];
}

function asObject(value) {
  return value && typeof value === "object" && !Array.isArray(value) ? value : {};
}

function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function delay(ms) {
  return new Promise((resolveDelay) => setTimeout(resolveDelay, ms));
}

function waitForLine(child, expected, timeoutMs) {
  return new Promise((resolveWait, reject) => {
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
          resolveWait(line);
        }
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Desktop diagnostics window exited before ${expected}. Exit code: ${code}`));
    });
  });
}

async function findWindow(runtime, title, timeoutMs) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const result = await runtime.runTool("window.list", { limit: 200, includeUntitled: true, evidenceLevel: "standard" });
    assert.equal(result.ok, true, JSON.stringify(result.error ?? result.evidence));
    const windows = asWindowList(result.data?.windows);
    const match = windows.find((window) => window.title === title);
    if (match) {
      return { result, window: match };
    }
    await delay(150);
  }
  throw new Error(`Timed out waiting for desktop diagnostics window: ${title}`);
}

function createDiagnosticWindow(title) {
  const script = `
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$form = New-Object System.Windows.Forms.Form
$form.Text = ${psQuote(title)}
$form.StartPosition = 'CenterScreen'
$form.Size = New-Object System.Drawing.Size(360, 180)
$form.TopMost = $true

$label = New-Object System.Windows.Forms.Label
$label.Text = 'desktop diagnostics'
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
  return { child, stderr: () => stderr };
}

if (!existsSync(hostDll)) {
  throw new Error(`Windows host build is required before desktop diagnostics smoke: ${hostDll}`);
}

const runId = `${process.pid}-${Date.now()}`;
const diagnosticTitle = `WCM Desktop Diagnostics ${runId}`;
const diagnosticWindow = createDiagnosticWindow(diagnosticTitle);
const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-desktop-diagnostics-"));
const runtime = new WindowsControlRuntime({
  ...process.env,
  WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
  WINDOWS_CONTROL_MCP_HOST_DLL: hostDll,
  WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND: "1",
  WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE: "1",
  WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1"
});

try {
  await waitForLine(diagnosticWindow.child, "READY", 10000);

  const missingHostRuntime = new WindowsControlRuntime({
    ...process.env,
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
    WINDOWS_CONTROL_MCP_HOST_DLL: join(runtimeDir, "missing-host.dll")
  });
  try {
    const missingHostHealth = await missingHostRuntime.runTool("provider.health", { providers: ["windows-host"], evidenceLevel: "standard" });
    assert.equal(missingHostHealth.ok, true, JSON.stringify(missingHostHealth.error ?? missingHostHealth.evidence));
    const missingProviders = asWindowList(missingHostHealth.data?.providers);
    const missingHints = asActionHints(missingHostHealth.data?.providerActionHints);
    assert.equal(missingProviders.length, 1, JSON.stringify(missingHostHealth.data));
    assert.equal(missingProviders[0].provider, "windows-host");
    assert.notEqual(missingProviders[0].status, "available", JSON.stringify(missingProviders[0]));
    assert.equal(missingProviders[0].windowsStatus, "unavailable", JSON.stringify(missingProviders[0]));
    assert.equal(missingHints.length, 1, JSON.stringify(missingHostHealth.data));
    assert.deepEqual(missingHints[0], {
      provider: "windows-host",
      action: "build-host-probe",
      inputPath: "WINDOWS_CONTROL_MCP_HOST_TRANSPORT",
      inputValue: process.env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? "named-pipe",
      feasible: false
    });
    log("desktop-diagnostics-provider-hint-ok", {
      provider: missingHints[0].provider,
      action: missingHints[0].action,
      inputPath: missingHints[0].inputPath
    });
  } finally {
    await missingHostRuntime.dispose();
  }

  const health = await runtime.runTool("provider.health", { providers: ["windows-host"], evidenceLevel: "standard" });
  assert.equal(health.ok, true, JSON.stringify(health.error ?? health.evidence));
  const providers = asWindowList(health.data?.providers);
  const actionHints = asActionHints(health.data?.providerActionHints);
  assert.equal(providers.length, 1, JSON.stringify(health.data));
  assert.equal(providers[0].provider, "windows-host");
  assert.equal(providers[0].status, "available", JSON.stringify(providers[0]));
  assert.equal(providers[0].windowsStatus, "available", JSON.stringify(providers[0]));
  assert.equal(providers[0].actionHint, undefined, JSON.stringify(providers[0]));
  assert.equal(actionHints.length, 0, JSON.stringify(health.data));
  log("desktop-diagnostics-provider-health-ok", {
    provider: providers[0].provider,
    windowsStatus: providers[0].windowsStatus
  });

  const { result: listed, window: targetWindow } = await findWindow(runtime, diagnosticTitle, 10000);
  assert.equal(listed.ok, true, JSON.stringify(listed.error ?? listed.evidence));
  assert.equal(listed.provider, "windows-host");
  assertWindowsHostEvidence(listed.evidence, "window.list");
  assert.equal(targetWindow.title, diagnosticTitle, JSON.stringify(targetWindow));
  assert.equal(typeof targetWindow.handleHash, "string", JSON.stringify(targetWindow));
  assert.ok(targetWindow.handleHash.length > 0, JSON.stringify(targetWindow));
  log("desktop-diagnostics-window-list-ok", {
    count: listed.data?.count,
    targetTitleLength: targetWindow.title.length,
    selectedWindowState: targetWindow.windowState ?? "unknown"
  });

  const active = await runtime.runTool("window.active", { evidenceLevel: "standard" });
  assert.equal(active.ok, true, JSON.stringify(active.error ?? active.evidence));
  assert.equal(active.provider, "windows-host");
  assert.equal(active.evidence.windowsStatus, "available", JSON.stringify(active.evidence));
  assert.equal(active.evidence.rawHandleRedacted, true);
  const activeWindow = asObject(active.data?.active);
  const activeWindowHandleHash = typeof activeWindow.handleHash === "string" ? activeWindow.handleHash : "";
  assert.ok(activeWindowHandleHash, JSON.stringify(active.data));
  log("desktop-diagnostics-window-active-ok", {
    hasActive: Boolean(active.data?.active),
    permissionBoundary: active.data?.permissionBoundary ?? "unknown"
  });

  const restored = await runtime.runTool("window.restore", {
    windowHandleHash: targetWindow.handleHash,
    acknowledgeIntrusive: true,
    expectedImpact: ["windowMayRestore"],
    reason: "desktop diagnostics smoke restores its fixture window",
    evidenceLevel: "standard"
  });
  assert.equal(restored.ok, true, JSON.stringify(restored.error ?? restored.evidence));
  assert.equal(restored.provider, "windows-host");
  assert.equal(restored.evidence.rawHandleRedacted, true);
  assert.equal(restored.evidence.windowHandleHash, targetWindow.handleHash);
  assert.equal(restored.evidence.windowsStatus, "available", JSON.stringify(restored.evidence));
  assert.equal(typeof restored.evidence.restoreRecommended, "boolean");
  assert.equal(typeof restored.evidence.restoreApplied, "boolean");
  assert.equal(typeof restored.evidence.foregroundChanged, "boolean");
  assert.equal(typeof restored.evidence.boundsChanged, "boolean");
  assert.equal(restored.evidence.pointerMoved, false);
  assert.equal(restored.evidence.keyboardInput, false);
  const restoredSummary = applyEvidenceLevel(restored, "summary");
  assert.equal(restoredSummary.data, undefined);
  assert.equal(restoredSummary.evidence.windowsStatus, "available", JSON.stringify(restoredSummary.evidence));
  assert.equal(restoredSummary.evidence.windowHandleHash, undefined, JSON.stringify(restoredSummary.evidence));
  assert.equal(restoredSummary.evidence.rawHandleRedacted, true, JSON.stringify(restoredSummary.evidence));
  assert.equal(typeof restoredSummary.evidence.restoreRecommended, "boolean", JSON.stringify(restoredSummary.evidence));
  assert.equal(typeof restoredSummary.evidence.restoreApplied, "boolean", JSON.stringify(restoredSummary.evidence));
  assert.equal(typeof restoredSummary.evidence.foregroundChanged, "boolean", JSON.stringify(restoredSummary.evidence));
  assert.equal(typeof restoredSummary.evidence.boundsChanged, "boolean", JSON.stringify(restoredSummary.evidence));
  assert.equal(restoredSummary.evidence.pointerMoved, false, JSON.stringify(restoredSummary.evidence));
  assert.equal(restoredSummary.evidence.keyboardInput, false, JSON.stringify(restoredSummary.evidence));
  log("desktop-diagnostics-window-restore-ok", {
    restoreRecommended: restored.evidence.restoreRecommended,
    restoreApplied: restored.evidence.restoreApplied,
    foregroundChanged: restored.evidence.foregroundChanged,
    boundsChanged: restored.evidence.boundsChanged,
    windowsStatus: restored.evidence.windowsStatus
  });

  const focused = await runtime.runTool("window.focus", {
    windowHandleHash: targetWindow.handleHash,
    acknowledgeIntrusive: true,
    expectedImpact: ["foregroundMayChange"],
    reason: "desktop diagnostics smoke focuses its fixture window",
    evidenceLevel: "standard"
  });
  assert.equal(focused.provider, "windows-host");
  assert.equal(focused.evidence.rawHandleRedacted, true);
  assert.equal(focused.evidence.windowHandleHash, targetWindow.handleHash);
  assert.equal(focused.evidence.pointerMoved, false);
  assert.equal(focused.evidence.keyboardInput, false);
  const focusedSummary = applyEvidenceLevel(focused, "summary");
  assert.equal(focusedSummary.data, undefined);
  assert.equal(focusedSummary.evidence.windowHandleHash, undefined, JSON.stringify(focusedSummary.evidence));
  assert.equal(focusedSummary.evidence.rawHandleRedacted, true, JSON.stringify(focusedSummary.evidence));
  assert.equal(focusedSummary.evidence.pointerMoved, false, JSON.stringify(focusedSummary.evidence));
  assert.equal(focusedSummary.evidence.keyboardInput, false, JSON.stringify(focusedSummary.evidence));
  if (focused.ok) {
    assert.equal(focused.evidence.windowsStatus, "available", JSON.stringify(focused.evidence));
    assert.equal(typeof focused.evidence.foregroundChanged, "boolean");
    assert.equal(typeof focused.evidence.alreadyForeground, "boolean");
    assert.equal(focusedSummary.evidence.windowsStatus, "available", JSON.stringify(focusedSummary.evidence));
    assert.equal(typeof focusedSummary.evidence.foregroundChanged, "boolean", JSON.stringify(focusedSummary.evidence));
    assert.equal(typeof focusedSummary.evidence.alreadyForeground, "boolean", JSON.stringify(focusedSummary.evidence));
    log("desktop-diagnostics-window-focus-ok", {
      alreadyForeground: focused.evidence.alreadyForeground,
      foregroundChanged: focused.evidence.foregroundChanged,
      windowsStatus: focused.evidence.windowsStatus
    });
  } else {
    assert.equal(focused.error?.code, "permission_boundary", JSON.stringify(focused.error ?? focused.evidence));
    assert.equal(focused.evidence.windowsStatus, "permission_denied", JSON.stringify(focused.evidence));
    assert.equal(focused.evidence.foregroundChanged, false);
    assert.equal(focusedSummary.error?.code, "permission_boundary", JSON.stringify(focusedSummary.error ?? focusedSummary.evidence));
    assert.equal(focusedSummary.evidence.windowsStatus, "permission_denied", JSON.stringify(focusedSummary.evidence));
    assert.equal(focusedSummary.evidence.foregroundChanged, false, JSON.stringify(focusedSummary.evidence));
    log("desktop-diagnostics-window-focus-denied-ok", {
      code: focused.error.code,
      windowsStatus: focused.evidence.windowsStatus
    });
  }

  const capture = await runtime.runTool("screenshot.capture", {
    windowHandleHash: targetWindow.handleHash,
    reason: "desktop diagnostics smoke captures its fixture window",
    evidenceLevel: "standard"
  });
  assert.equal(capture.ok, true, JSON.stringify(capture.error ?? capture.evidence));
  assert.equal(capture.provider, "windows-host");
  assert.equal(capture.data?.captureReliable, false);
  assert.equal(capture.data?.fallbackRequired, true);
  assert.equal(typeof capture.data?.captureMethod, "string");
  assert.equal(capture.evidence.windowsStatus, "available", JSON.stringify(capture.evidence));
  assert.equal(capture.evidence.captureReliable, false);
  assert.equal(capture.evidence.fallbackRequired, true);
  const file = await stat(capture.data.artifactPath);
  assert.ok(file.size > 0);
  const captureSummary = applyEvidenceLevel(capture, "summary");
  assert.equal(captureSummary.data, undefined);
  assert.equal(captureSummary.evidence.windowsStatus, "available", JSON.stringify(captureSummary.evidence));
  assert.equal(captureSummary.evidence.captureReliable, false, JSON.stringify(captureSummary.evidence));
  assert.equal(captureSummary.evidence.fallbackRequired, true, JSON.stringify(captureSummary.evidence));
  assert.equal(captureSummary.evidence.artifactPath, undefined, JSON.stringify(captureSummary.evidence));
  assert.equal(captureSummary.evidence.artifactRef, capture.evidence.artifactRef, JSON.stringify(captureSummary.evidence));
  assert.equal(captureSummary.summary?.captureReliable, false, JSON.stringify(captureSummary.summary));
  assert.equal(captureSummary.summary?.fallbackRequired, true, JSON.stringify(captureSummary.summary));
  log("desktop-diagnostics-screenshot-policy-ok", {
    bytes: file.size,
    captureMethod: capture.data.captureMethod,
    captureReliable: capture.data.captureReliable,
    fallbackRequired: capture.data.fallbackRequired
  });

  await delay(1100);
  const workflow = await runtime.runTool("workflow.run", {
    acknowledgeIntrusive: true,
    expectedImpact: ["pointerMoved"],
    reason: "desktop diagnostics smoke runs restore and screenshot as a serial workflow",
    evidenceLevel: "standard",
    steps: [
      {
        tool: "window.restore",
        arguments: {
          windowHandleHash: targetWindow.handleHash,
          acknowledgeIntrusive: true,
          expectedImpact: ["windowMayRestore"],
          reason: "desktop diagnostics workflow restores its fixture window"
        }
      },
      {
        tool: "screenshot.capture",
        arguments: {
          windowHandleHash: targetWindow.handleHash,
          reason: "desktop diagnostics workflow captures its fixture window"
        }
      }
    ]
  });
  assert.equal(workflow.ok, true, JSON.stringify(workflow.error ?? workflow.evidence));
  assert.equal(workflow.evidence.serial, true, JSON.stringify(workflow.evidence));
  assert.equal(workflow.evidence.stepsRun, 2, JSON.stringify(workflow.evidence));
  assert.equal(typeof workflow.evidence.auditPath, "string", JSON.stringify(workflow.evidence));
  assert.equal(workflow.data?.stepsRun, 2, JSON.stringify(workflow.data));
  const workflowSteps = asWindowList(workflow.data?.stepResults);
  assert.equal(workflowSteps.length, 2, JSON.stringify(workflow.data));
  assert.equal(workflowSteps[0].tool, "window.restore", JSON.stringify(workflowSteps[0]));
  assert.equal(workflowSteps[0].ok, true, JSON.stringify(workflowSteps[0]));
  assert.equal(workflowSteps[0].evidence?.windowsStatus, "available", JSON.stringify(workflowSteps[0]));
  assert.equal(workflowSteps[0].evidence?.restoreApplied, false, JSON.stringify(workflowSteps[0]));
  assert.equal(workflowSteps[1].tool, "screenshot.capture", JSON.stringify(workflowSteps[1]));
  assert.equal(workflowSteps[1].ok, true, JSON.stringify(workflowSteps[1]));
  assert.equal(workflowSteps[1].evidence?.windowsStatus, "available", JSON.stringify(workflowSteps[1]));
  assert.equal(workflowSteps[1].evidence?.captureReliable, false, JSON.stringify(workflowSteps[1]));
  assert.equal(workflowSteps[1].evidence?.fallbackRequired, true, JSON.stringify(workflowSteps[1]));
  const workflowCapture = asObject(workflowSteps[1].evidence);
  const workflowCaptureFile = await stat(workflowCapture.artifactPath);
  assert.ok(workflowCaptureFile.size > 0);
  const workflowSummary = applyEvidenceLevel(workflow, "summary");
  assert.equal(workflowSummary.data, undefined);
  assert.equal(workflowSummary.evidence.auditPath, undefined, JSON.stringify(workflowSummary.evidence));
  assert.equal(workflowSummary.evidence.auditPathPresent, true, JSON.stringify(workflowSummary.evidence));
  assert.equal(workflowSummary.evidence.stepsRun, 2, JSON.stringify(workflowSummary.evidence));
  assert.equal(workflowSummary.summary?.stepSummary?.runCount, 2, JSON.stringify(workflowSummary.summary));
  assert.deepEqual(workflowSummary.summary?.stepSummary?.runTools, ["window.restore", "screenshot.capture"], JSON.stringify(workflowSummary.summary));
  log("desktop-diagnostics-workflow-ok", {
    stepsRun: workflow.data.stepsRun,
    bytes: workflowCaptureFile.size,
    restoreWindowsStatus: workflowSteps[0].evidence.windowsStatus,
    captureWindowsStatus: workflowSteps[1].evidence.windowsStatus
  });

  log("desktop-diagnostics-smoke-ok");
} finally {
  await runtime.dispose();
  if (diagnosticWindow.child.exitCode === null) {
    diagnosticWindow.child.kill();
  }
  await rm(runtimeDir, { recursive: true, force: true });
  const stderr = diagnosticWindow.stderr().trim();
  if (stderr) {
    console.error(stderr);
  }
}
