import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const nativeRoot = resolve(root, "native/go");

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

function createTransport(env) {
  return new StdioClientTransport({
    command: "go",
    args: ["run", "./cmd/windows-control-mcp-native"],
    cwd: nativeRoot,
    env
  });
}

function parsePayload(result, label) {
  const text = result.content?.find((item) => item.type === "text")?.text;
  assert.equal(typeof text, "string", `${label} text content`);
  return JSON.parse(text);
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

let client;
try {
  await stdout.waitForLine((line) => line === "READY", 10000);
  client = new Client({ name: "windows-control-mcp-maa-native-win32-smoke", version: "0.1.0" });
  await client.connect(createTransport({
    ...process.env,
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
    WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION: "1"
  }));

  const targetResult = await client.callTool({
    name: "target.resolve",
    arguments: {
      kind: "window-region",
      provider: "maa",
      query: { windowTitle: title },
      bounds: { left: 30, top: 40, width: 260, height: 80 },
      evidenceLevel: "debug"
    }
  });
  assert.equal(targetResult.isError, false, "target.resolve maa native isError");
  const target = parsePayload(targetResult, "target.resolve maa native");
  assert.equal(target.ok, true, JSON.stringify(target.error ?? target.evidence));
  assert.equal(target.data.route, "maa-win32-region");
  assert.equal(target.data.maa.mode, "native");
  assert.equal(target.evidence.rawHandleRedacted, true);
  log("maa-native-resolve-ok", { targetId: target.data.targetId });

  const captureResult = await client.callTool({
    name: "screenshot.capture",
    arguments: { targetId: target.data.targetId, evidenceLevel: "debug" }
  });
  const capture = parsePayload(captureResult, "screenshot.capture maa native");
  if (capture.ok) {
    assert.equal(capture.data.captureMethod, "maa-win32-background");
    assert.equal(capture.data.captureReliable, true);
    const file = await stat(capture.data.artifactPath);
    assert.ok(file.size > 0);
    log("maa-native-capture-ok", { bytes: file.size, method: capture.data.captureMethod });

    const clickResult = await client.callTool({
      name: "action.click",
      arguments: { targetId: target.data.targetId, evidenceLevel: "debug" }
    });
    const click = parsePayload(clickResult, "action.click maa native");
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
      assert.equal(click.evidence.rawHandleRedacted, true);
      log("maa-native-click-permission-boundary-ok", {
        code: click.error.code,
        rawHandleRedacted: click.evidence.rawHandleRedacted
      });
    }
  } else {
    assert.equal(capture.error.code, "provider_unavailable");
    assert.equal(capture.error.provider, "maa");
    assert.equal(capture.evidence.captureReliable, false);
    assert.equal(capture.evidence.fallbackRequired, true);
    assert.equal(capture.evidence.rawHandleRedacted, true);
    log("maa-native-capture-contained-failure-ok", {
      code: capture.error.code,
      rawHandleRedacted: capture.evidence.rawHandleRedacted
    });
  }
  log("maa-native-win32-smoke-ok");
} finally {
  await client?.close();
  if (child.exitCode === null) {
    child.kill();
  }
  await rm(runtimeDir, { recursive: true, force: true });
  if (stderr.trim()) {
    console.error(stderr.trim());
  }
}
