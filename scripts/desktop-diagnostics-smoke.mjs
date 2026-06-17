import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const nativeLauncher = resolve(root, "scripts", "windows-control-mcp-native.cmd");
const hostDll = process.env.WINDOWS_CONTROL_MCP_HOST_DLL
  || join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

function assertWindowsGoEvidence(evidence, step) {
  assert.equal(evidence.windowsStatus, "available", JSON.stringify({ step, evidence }));
  assert.equal(evidence.provider, "windows-go", JSON.stringify({ step, evidence }));
  assert.equal(evidence.mode, "go-win32", JSON.stringify({ step, evidence }));
  assert.equal(evidence.hostTransport, "in-process", JSON.stringify({ step, evidence }));
  assert.equal(evidence.nativeHostRoute, true, JSON.stringify({ step, evidence }));
}

const assertWindowsHostEvidence = assertWindowsGoEvidence;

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

function createTransport(env) {
  return new StdioClientTransport({
    command: nativeLauncher,
    args: [],
    cwd: root,
    env: {
      ...process.env,
      ...env
    }
  });
}

async function withClient(name, env, fn) {
  const transport = createTransport(env);
  const client = new Client({ name, version: "0.1.0" });
  await client.connect(transport);
  try {
    return await fn(client);
  } finally {
    await client.close();
  }
}

function parsePayload(result, label) {
  const first = Array.isArray(result.content) ? result.content[0] : null;
  assert.equal(first?.type, "text", `${label} content type`);
  const payload = JSON.parse(first?.text ?? "{}");
  assert.deepEqual(result.structuredContent, payload, `${label} structuredContent parity`);
  return payload;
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

async function findWindow(client, title, timeoutMs) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const result = await client.callTool({
      name: "window.list",
      arguments: { limit: 200, includeUntitled: true, evidenceLevel: "standard" }
    });
    const payload = parsePayload(result, "window.list");
    assert.equal(result.isError, false, JSON.stringify(payload.error ?? payload.evidence));
    assert.equal(payload.ok, true, JSON.stringify(payload.error ?? payload.evidence));
    const windows = asWindowList(payload.data?.windows);
    const match = windows.find((window) => window.title === title);
    if (match) {
      return { result: payload, window: match };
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
const runtimeEnv = {
  WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
  WINDOWS_CONTROL_MCP_HOST_DLL: hostDll,
  WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND: "1",
  WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE: "1",
  WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1"
};

try {
  await waitForLine(diagnosticWindow.child, "READY", 10000);

  await withClient("windows-control-mcp-desktop-diagnostics-missing-host", {
    ...runtimeEnv,
    WINDOWS_CONTROL_MCP_HOST_DLL: join(runtimeDir, "missing-host.dll")
  }, async (client) => {
    const missingHostHealthResult = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["windows-host"], evidenceLevel: "standard" }
    });
    const missingHostHealth = parsePayload(missingHostHealthResult, "provider.health missing host");
    assert.equal(missingHostHealthResult.isError, false, JSON.stringify(missingHostHealth.error ?? missingHostHealth.evidence));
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
  });

  let targetWindow;
  await withClient("windows-control-mcp-desktop-diagnostics", runtimeEnv, async (client) => {
    const healthResult = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["windows-host"], evidenceLevel: "standard" }
    });
    const health = parsePayload(healthResult, "provider.health");
    assert.equal(healthResult.isError, false, JSON.stringify(health.error ?? health.evidence));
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

    const listed = await findWindow(client, diagnosticTitle, 10000);
    targetWindow = listed.window;
    assert.equal(listed.result.ok, true, JSON.stringify(listed.result.error ?? listed.result.evidence));
    assert.equal(listed.result.provider, "windows-go");
    assertWindowsGoEvidence(listed.result.evidence, "window.list");
    assert.equal(targetWindow.title, diagnosticTitle, JSON.stringify(targetWindow));
    assert.equal(typeof targetWindow.handleHash, "string", JSON.stringify(targetWindow));
    assert.ok(targetWindow.handleHash.length > 0, JSON.stringify(targetWindow));
    log("desktop-diagnostics-window-list-ok", {
      count: listed.result.data?.count,
      targetTitleLength: targetWindow.title.length,
      selectedWindowState: targetWindow.windowState ?? "unknown"
    });

    const activeResult = await client.callTool({
      name: "window.active",
      arguments: { evidenceLevel: "standard" }
    });
    const active = parsePayload(activeResult, "window.active");
    assert.equal(activeResult.isError, false, JSON.stringify(active.error ?? active.evidence));
    assert.equal(active.ok, true, JSON.stringify(active.error ?? active.evidence));
    assert.equal(active.provider, "windows-go");
    assertWindowsGoEvidence(active.evidence, "window.active");
    const activeWindow = asObject(active.data?.active);
    const activeWindowHandleHash = typeof activeWindow.handleHash === "string" ? activeWindow.handleHash : "";
    assert.ok(activeWindowHandleHash, JSON.stringify(active.data));
    log("desktop-diagnostics-window-active-ok", {
      hasActive: Boolean(active.data?.active),
      permissionBoundary: active.data?.permissionBoundary ?? "unknown"
    });

    const restoredResult = await client.callTool({
      name: "window.restore",
      arguments: {
        windowHandleHash: targetWindow.handleHash,
        acknowledgeIntrusive: true,
        expectedImpact: ["windowMayRestore"],
        reason: "desktop diagnostics smoke restores its fixture window",
        evidenceLevel: "standard"
      }
    });
    const restored = parsePayload(restoredResult, "window.restore");
    assert.equal(restoredResult.isError, false, JSON.stringify(restored.error ?? restored.evidence));
    assert.equal(restored.ok, true, JSON.stringify(restored.error ?? restored.evidence));
    assert.equal(restored.provider, "windows-go");
    assertWindowsGoEvidence(restored.evidence, "window.restore");
    assert.equal(restored.evidence.rawHandleRedacted, true);
    assert.equal(restored.evidence.windowHandleHash, targetWindow.handleHash);
    assert.equal(typeof restored.evidence.restoreRecommended, "boolean");
    assert.equal(typeof restored.evidence.restoreApplied, "boolean");
    assert.equal(typeof restored.evidence.foregroundChanged, "boolean");
    assert.equal(typeof restored.evidence.boundsChanged, "boolean");
    assert.equal(restored.evidence.pointerMoved, false);
    assert.equal(restored.evidence.keyboardInput, false);
    log("desktop-diagnostics-window-restore-ok", {
      restoreRecommended: restored.evidence.restoreRecommended,
      restoreApplied: restored.evidence.restoreApplied,
      foregroundChanged: restored.evidence.foregroundChanged,
      boundsChanged: restored.evidence.boundsChanged,
      windowsStatus: restored.evidence.windowsStatus
    });

    const focusedResult = await client.callTool({
      name: "window.focus",
      arguments: {
        windowHandleHash: targetWindow.handleHash,
        acknowledgeIntrusive: true,
        expectedImpact: ["foregroundMayChange"],
        reason: "desktop diagnostics smoke focuses its fixture window",
        evidenceLevel: "standard"
      }
    });
    const focused = parsePayload(focusedResult, "window.focus");
    assert.equal(focused.provider, "windows-go");
    assert.equal(focused.evidence.provider, "windows-go");
    assert.equal(focused.evidence.hostTransport, "in-process");
    assert.equal(focused.evidence.rawHandleRedacted, true);
    assert.equal(focused.evidence.windowHandleHash, targetWindow.handleHash);
    assert.equal(focused.evidence.pointerMoved, false);
    assert.equal(focused.evidence.keyboardInput, false);
    if (focused.ok) {
      assert.equal(focusedResult.isError, false, JSON.stringify(focused.error ?? focused.evidence));
      assertWindowsGoEvidence(focused.evidence, "window.focus");
      assert.equal(typeof focused.evidence.foregroundChanged, "boolean");
      assert.equal(typeof focused.evidence.alreadyForeground, "boolean");
      log("desktop-diagnostics-window-focus-ok", {
        alreadyForeground: focused.evidence.alreadyForeground,
        foregroundChanged: focused.evidence.foregroundChanged,
        windowsStatus: focused.evidence.windowsStatus
      });
    } else {
      assert.equal(focusedResult.isError, true, JSON.stringify(focused.error ?? focused.evidence));
      assert.equal(focused.error?.code, "permission_boundary", JSON.stringify(focused.error ?? focused.evidence));
      assert.equal(focused.evidence.windowsStatus, "permission_denied", JSON.stringify(focused.evidence));
      assert.equal(focused.evidence.foregroundChanged, false);
      log("desktop-diagnostics-window-focus-denied-ok", {
        code: focused.error.code,
        windowsStatus: focused.evidence.windowsStatus
      });
    }

    const captureResult = await client.callTool({
      name: "screenshot.capture",
      arguments: {
        windowHandleHash: targetWindow.handleHash,
        reason: "desktop diagnostics smoke captures its fixture window",
        evidenceLevel: "standard"
      }
    });
    const capture = parsePayload(captureResult, "screenshot.capture");
    assert.equal(captureResult.isError, false, JSON.stringify(capture.error ?? capture.evidence));
    assert.equal(capture.ok, true, JSON.stringify(capture.error ?? capture.evidence));
    assert.equal(capture.provider, "capture-router");
    assertWindowsGoEvidence(capture.evidence, "screenshot.capture");
    assert.equal(capture.data?.captureReliable, false);
    assert.equal(capture.data?.fallbackRequired, true);
    assert.equal(typeof capture.data?.captureMethod, "string");
    assert.equal(capture.evidence.captureReliable, false);
    assert.equal(capture.evidence.fallbackRequired, true);
    const file = await stat(capture.data.artifactPath);
    assert.ok(file.size > 0);
    log("desktop-diagnostics-screenshot-policy-ok", {
      bytes: file.size,
      captureMethod: capture.data.captureMethod,
      captureReliable: capture.data.captureReliable,
      fallbackRequired: capture.data.fallbackRequired
    });

    await delay(1100);
    const workflowResult = await client.callTool({
      name: "workflow.run",
      arguments: {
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
      }
    });
    const workflow = parsePayload(workflowResult, "workflow.run");
    assert.equal(workflowResult.isError, false, JSON.stringify(workflow.error ?? workflow.evidence));
    assert.equal(workflow.ok, true, JSON.stringify(workflow.error ?? workflow.evidence));
    assert.equal(workflow.evidence.serial, true, JSON.stringify(workflow.evidence));
    assert.equal(workflow.evidence.stepsRun, 2, JSON.stringify(workflow.evidence));
    assert.equal(typeof workflow.evidence.auditPath, "string", JSON.stringify(workflow.evidence));
    assert.equal(workflow.data?.stepsRun, 2, JSON.stringify(workflow.data));
    const workflowSteps = asWindowList(workflow.data?.stepResults);
    assert.equal(workflowSteps.length, 2, JSON.stringify(workflow.data));
    assert.equal(workflowSteps[0].tool, "window.restore", JSON.stringify(workflowSteps[0]));
    assert.equal(workflowSteps[0].ok, true, JSON.stringify(workflowSteps[0]));
    assert.equal(workflowSteps[0].evidence?.provider, "windows-go", JSON.stringify(workflowSteps[0]));
    assert.equal(workflowSteps[1].tool, "screenshot.capture", JSON.stringify(workflowSteps[1]));
    assert.equal(workflowSteps[1].ok, true, JSON.stringify(workflowSteps[1]));
    assert.equal(workflowSteps[1].evidence?.provider, "capture-router", JSON.stringify(workflowSteps[1]));
    log("desktop-diagnostics-workflow-ok", {
      stepsRun: workflow.data.stepsRun,
      restoreProvider: workflowSteps[0].evidence.provider,
      captureProvider: workflowSteps[1].evidence.provider
    });
  });

  await withClient("windows-control-mcp-desktop-diagnostics-summary", runtimeEnv, async (client) => {
    assert.equal(typeof targetWindow?.handleHash, "string", JSON.stringify(targetWindow));

    const restoredSummaryResult = await client.callTool({
      name: "window.restore",
      arguments: {
        windowHandleHash: targetWindow.handleHash,
        acknowledgeIntrusive: true,
        expectedImpact: ["windowMayRestore"],
        reason: "desktop diagnostics summary smoke restores its fixture window",
        evidenceLevel: "summary"
      }
    });
    const restoredSummary = parsePayload(restoredSummaryResult, "window.restore summary");
    assert.equal(restoredSummaryResult.isError, false, JSON.stringify(restoredSummary.error ?? restoredSummary.evidence));
    assert.equal(restoredSummary.ok, true, JSON.stringify(restoredSummary.error ?? restoredSummary.evidence));
    assert.equal(restoredSummary.data, undefined);
    assert.equal(restoredSummary.evidence.provider, "windows-go", JSON.stringify(restoredSummary.evidence));
    assert.equal(restoredSummary.evidence.windowsStatus, "available", JSON.stringify(restoredSummary.evidence));
    assert.equal(restoredSummary.evidence.windowHandleHash, targetWindow.handleHash, JSON.stringify(restoredSummary.evidence));
    assert.equal(restoredSummary.evidence.rawHandleRedacted, true, JSON.stringify(restoredSummary.evidence));
    assert.equal(typeof restoredSummary.evidence.restoreRecommended, "boolean", JSON.stringify(restoredSummary.evidence));
    assert.equal(typeof restoredSummary.evidence.restoreApplied, "boolean", JSON.stringify(restoredSummary.evidence));
    assert.equal(typeof restoredSummary.evidence.foregroundChanged, "boolean", JSON.stringify(restoredSummary.evidence));
    assert.equal(typeof restoredSummary.evidence.boundsChanged, "boolean", JSON.stringify(restoredSummary.evidence));
    assert.equal(restoredSummary.evidence.pointerMoved, false, JSON.stringify(restoredSummary.evidence));
    assert.equal(restoredSummary.evidence.keyboardInput, false, JSON.stringify(restoredSummary.evidence));

    const focusedSummaryResult = await client.callTool({
      name: "window.focus",
      arguments: {
        windowHandleHash: targetWindow.handleHash,
        acknowledgeIntrusive: true,
        expectedImpact: ["foregroundMayChange"],
        reason: "desktop diagnostics summary smoke focuses its fixture window",
        evidenceLevel: "summary"
      }
    });
    const focusedSummary = parsePayload(focusedSummaryResult, "window.focus summary");
    assert.equal(focusedSummary.data, undefined);
    assert.equal(focusedSummary.evidence.provider, "windows-go", JSON.stringify(focusedSummary.evidence));
    assert.equal(focusedSummary.evidence.windowHandleHash, targetWindow.handleHash, JSON.stringify(focusedSummary.evidence));
    assert.equal(focusedSummary.evidence.rawHandleRedacted, true, JSON.stringify(focusedSummary.evidence));
    assert.equal(focusedSummary.evidence.pointerMoved, false, JSON.stringify(focusedSummary.evidence));
    assert.equal(focusedSummary.evidence.keyboardInput, false, JSON.stringify(focusedSummary.evidence));
    if (focusedSummary.ok) {
      assert.equal(focusedSummaryResult.isError, false, JSON.stringify(focusedSummary.error ?? focusedSummary.evidence));
      assert.equal(focusedSummary.evidence.windowsStatus, "available", JSON.stringify(focusedSummary.evidence));
      assert.equal(typeof focusedSummary.evidence.foregroundChanged, "boolean", JSON.stringify(focusedSummary.evidence));
      assert.equal(typeof focusedSummary.evidence.alreadyForeground, "boolean", JSON.stringify(focusedSummary.evidence));
    } else {
      assert.equal(focusedSummaryResult.isError, true, JSON.stringify(focusedSummary.error ?? focusedSummary.evidence));
      assert.equal(focusedSummary.error?.code, "permission_boundary", JSON.stringify(focusedSummary.error ?? focusedSummary.evidence));
      assert.equal(focusedSummary.evidence.windowsStatus, "permission_denied", JSON.stringify(focusedSummary.evidence));
      assert.equal(focusedSummary.evidence.foregroundChanged, false, JSON.stringify(focusedSummary.evidence));
    }

    const captureSummaryResult = await client.callTool({
      name: "screenshot.capture",
      arguments: {
        windowHandleHash: targetWindow.handleHash,
        reason: "desktop diagnostics summary smoke captures its fixture window",
        evidenceLevel: "summary"
      }
    });
    const captureSummary = parsePayload(captureSummaryResult, "screenshot.capture summary");
    assert.equal(captureSummaryResult.isError, false, JSON.stringify(captureSummary.error ?? captureSummary.evidence));
    assert.equal(captureSummary.ok, true, JSON.stringify(captureSummary.error ?? captureSummary.evidence));
    assert.equal(captureSummary.data, undefined);
    assert.equal(captureSummary.provider, "capture-router", JSON.stringify(captureSummary));
    assert.equal(captureSummary.evidence.provider, "windows-go", JSON.stringify(captureSummary.evidence));
    assert.equal(captureSummary.evidence.windowsStatus, "available", JSON.stringify(captureSummary.evidence));
    assert.equal(captureSummary.evidence.captureReliable, false, JSON.stringify(captureSummary.evidence));
    assert.equal(captureSummary.evidence.fallbackRequired, true, JSON.stringify(captureSummary.evidence));
    assert.equal(typeof captureSummary.evidence.artifactPath, "string", JSON.stringify(captureSummary.evidence));
    assert.equal(typeof captureSummary.evidence.artifactRef, "string", JSON.stringify(captureSummary.evidence));
    assert.equal(captureSummary.summary?.captureReliable, false, JSON.stringify(captureSummary.summary));
    assert.equal(captureSummary.summary?.fallbackRequired, true, JSON.stringify(captureSummary.summary));

    await delay(1100);
    const workflowSummaryResult = await client.callTool({
      name: "workflow.run",
      arguments: {
        acknowledgeIntrusive: true,
        expectedImpact: ["pointerMoved"],
        reason: "desktop diagnostics summary smoke runs restore and screenshot as a serial workflow",
        evidenceLevel: "summary",
        steps: [
          {
            tool: "window.restore",
            arguments: {
              windowHandleHash: targetWindow.handleHash,
              acknowledgeIntrusive: true,
              expectedImpact: ["windowMayRestore"],
              reason: "desktop diagnostics summary workflow restores its fixture window"
            }
          },
          {
            tool: "screenshot.capture",
            arguments: {
              windowHandleHash: targetWindow.handleHash,
              reason: "desktop diagnostics summary workflow captures its fixture window"
            }
          }
        ]
      }
    });
    const workflowSummary = parsePayload(workflowSummaryResult, "workflow.run summary");
    assert.equal(workflowSummaryResult.isError, false, JSON.stringify(workflowSummary.error ?? workflowSummary.evidence));
    assert.equal(workflowSummary.ok, true, JSON.stringify(workflowSummary.error ?? workflowSummary.evidence));
    assert.equal(workflowSummary.data, undefined);
    assert.equal(typeof workflowSummary.evidence.auditPath, "string", JSON.stringify(workflowSummary.evidence));
    assert.equal(workflowSummary.evidence.stepsRun, 2, JSON.stringify(workflowSummary.evidence));
    assert.equal(workflowSummary.summary?.stepSummary?.runCount, 2, JSON.stringify(workflowSummary.summary));
    assert.deepEqual(workflowSummary.summary?.stepSummary?.runToolsPreview, ["window.restore", "screenshot.capture"], JSON.stringify(workflowSummary.summary));
  });

  log("desktop-diagnostics-smoke-ok");
} finally {
  if (diagnosticWindow.child.exitCode === null) {
    diagnosticWindow.child.kill();
  }
  await rm(runtimeDir, { recursive: true, force: true });
  const stderr = diagnosticWindow.stderr().trim();
  if (stderr) {
    console.error(stderr);
  }
}
