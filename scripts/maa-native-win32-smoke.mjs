import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function createLineTracker(child) {
  let buffer = "";
  const lines = [];
  const waiters = [];
  child.stdout.on("data", (chunk) => {
    buffer += chunk.toString();
    while (buffer.includes("\n")) {
      const index = buffer.indexOf("\n");
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      if (line) {
        lines.push(line);
        for (const waiter of [...waiters]) {
          if (waiter.predicate(line)) {
            waiter.resolve(line);
            waiters.splice(waiters.indexOf(waiter), 1);
          }
        }
      }
    }
  });

  return {
    waitForLine(predicate, timeoutMs) {
      for (const line of lines) {
        if (predicate(line)) {
          return Promise.resolve(line);
        }
      }
      return new Promise((resolve, reject) => {
        const waiter = { predicate, resolve, reject };
        waiters.push(waiter);
        setTimeout(() => {
          const index = waiters.indexOf(waiter);
          if (index >= 0) {
            waiters.splice(index, 1);
          }
          reject(new Error("Timed out waiting for line."));
        }, timeoutMs);
      });
    }
  };
}

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

async function waitForExit(child) {
  if (child.exitCode !== null) {
    return child.exitCode;
  }
  const [code] = await once(child, "exit");
  return code;
}

const runId = `${process.pid}-${Date.now()}`;
const title = `WCM Maa Native ${runId}`;
const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-maa-native-"));

const script = `
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$form = New-Object System.Windows.Forms.Form
$form.Text = ${psQuote(title)}
$form.StartPosition = 'CenterScreen'
$form.Size = New-Object System.Drawing.Size(360, 180)
$form.TopMost = $true
$form.BackColor = [System.Drawing.Color]::FromArgb(36, 82, 118)
$form.Tag = $false

$emitClick = {
  if (-not [bool]$form.Tag) {
    $form.Tag = $true
    [Console]::Out.WriteLine('CLICKED')
    [Console]::Out.Flush()
    $form.Close()
  }
}
$form.Add_Click($emitClick)
$form.Add_MouseClick($emitClick)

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
const stdout = createLineTracker(child);
let stderr = "";
child.stderr.on("data", (chunk) => {
  stderr += chunk.toString();
});

let runtime;
try {
  await stdout.waitForLine((line) => line === "READY", 10000);
  runtime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
    WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION: "1"
  });

  const target = await runtime.runTool("target.resolve", {
    kind: "window-region",
    provider: "maa",
    query: { windowTitle: title },
    bounds: { left: 30, top: 40, width: 260, height: 80 }
  });
  assert.equal(target.ok, true, JSON.stringify(target.error ?? target.evidence));
  assert.equal(target.data.route, "maa-win32-region");
  assert.equal(target.data.maa.mode, "native");
  assert.equal(target.evidence.rawHandleRedacted, true);
  log("maa-native-resolve-ok", { targetId: target.data.targetId });

  const capture = await runtime.runTool("screenshot.capture", { targetId: target.data.targetId });
  if (capture.ok) {
    assert.equal(capture.data.captureMethod, "maa-win32-background");
    assert.equal(capture.data.captureReliable, true);
    const file = await stat(capture.data.artifactPath);
    assert.ok(file.size > 0);
    log("maa-native-capture-ok", { bytes: file.size, method: capture.data.captureMethod });

    const click = await runtime.runTool("action.click", { targetId: target.data.targetId });
    if (click.ok) {
      assert.equal(click.data.route, "maa");
      assert.equal(click.evidence.pointerMoved, false);
      assert.equal(click.evidence.foregroundChanged, false);
      log("maa-native-click-ok", { mode: click.evidence.mode });

      await stdout.waitForLine((line) => line === "CLICKED", 10000);
      const code = await waitForExit(child);
      assert.equal(code, 0, stderr);
    } else {
      assert.equal(click.error.code, "permission_boundary");
      assert.equal(click.error.provider, "maa");
      assert.equal(click.evidence.workerIsolated, true);
      log("maa-native-click-permission-boundary-ok", {
        code: click.error.code,
        workerIsolated: click.evidence.workerIsolated
      });
    }
  } else {
    assert.equal(capture.error.code, "provider_unavailable");
    assert.equal(capture.error.provider, "maa");
    assert.equal(capture.evidence.workerIsolated, true);
    assert.equal(capture.evidence.captureReliable, false);
    assert.equal(capture.evidence.fallbackRequired, true);
    log("maa-native-capture-contained-failure-ok", {
      exitCode: capture.evidence.exitCode,
      errorName: capture.evidence.errorName
    });
  }
  log("maa-native-win32-smoke-ok");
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
