import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function createLineTracker(child) {
  const lines = [];
  const listeners = [];
  let buffer = "";

  child.stdout.on("data", (chunk) => {
    buffer += chunk.toString();
    while (buffer.includes("\n")) {
      const index = buffer.indexOf("\n");
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      lines.push(line);
      for (const listener of [...listeners]) {
        listener(line);
      }
    }
  });

  return {
    lines,
    waitForLine(predicate, timeoutMs) {
      const existing = lines.find(predicate);
      if (existing) {
        return Promise.resolve(existing);
      }

      return new Promise((resolve, reject) => {
        let settled = false;
        const onLine = (line) => {
          if (!settled && predicate(line)) {
            settled = true;
            clearTimeout(timer);
            listeners.splice(listeners.indexOf(onLine), 1);
            resolve(line);
          }
        };
        const timer = setTimeout(() => {
          if (!settled) {
            settled = true;
            listeners.splice(listeners.indexOf(onLine), 1);
            reject(new Error(`Timed out waiting for smoke window output after ${timeoutMs}ms.`));
          }
        }, timeoutMs);

        listeners.push(onLine);
        child.once("exit", (code) => {
          if (!settled) {
            settled = true;
            clearTimeout(timer);
            listeners.splice(listeners.indexOf(onLine), 1);
            const lateLine = lines.find(predicate);
            if (lateLine) {
              resolve(lateLine);
            } else {
              reject(new Error(`Smoke window exited before expected output. Exit code: ${code}. Output: ${lines.join("|")}`));
            }
          }
        });
      });
    }
  };
}

function waitForLine(child, predicate, timeoutMs) {
  return new Promise((resolve, reject) => {
    let settled = false;
    let buffer = "";
    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        reject(new Error(`Timed out waiting for smoke window output after ${timeoutMs}ms.`));
      }
    }, timeoutMs);

    child.stdout.on("data", (chunk) => {
      buffer += chunk.toString();
      while (buffer.includes("\n")) {
        const index = buffer.indexOf("\n");
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        if (!settled && predicate(line)) {
          settled = true;
          clearTimeout(timer);
          resolve(line);
        }
      }
    });

    child.once("exit", (code) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`Smoke window exited before expected output. Exit code: ${code}`));
      }
    });
  });
}

const runId = `${process.pid}-${Date.now()}`;
const title = `WCM UIA Smoke ${runId}`;
const buttonName = `Close WCM UIA Smoke ${runId}`;
const listName = `WCM UIA Scroll List ${runId}`;

const script = `
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$form = New-Object System.Windows.Forms.Form
$form.Text = ${psQuote(title)}
$form.StartPosition = 'CenterScreen'
$form.Size = New-Object System.Drawing.Size(460, 300)
$form.TopMost = $true

$list = New-Object System.Windows.Forms.ListBox
$list.Name = 'SmokeList'
$list.AccessibleName = ${psQuote(listName)}
$list.Location = New-Object System.Drawing.Point(16, 16)
$list.Size = New-Object System.Drawing.Size(410, 160)
0..80 | ForEach-Object { [void]$list.Items.Add("Item $_") }

$button = New-Object System.Windows.Forms.Button
$button.Name = 'SmokeButton'
$button.AccessibleName = ${psQuote(buttonName)}
$button.Text = ${psQuote(buttonName)}
$button.Location = New-Object System.Drawing.Point(16, 192)
$button.Size = New-Object System.Drawing.Size(410, 36)
$button.Add_Click({
  $form.Tag = 'clicked'
  $form.Close()
})

$form.Controls.Add($list)
$form.Controls.Add($button)
$form.Add_Shown({
  [Console]::Out.WriteLine('READY')
  [Console]::Out.Flush()
})

[System.Windows.Forms.Application]::Run($form)
if ($form.Tag -eq 'clicked') {
  [Console]::Out.WriteLine('CLICKED')
} else {
  [Console]::Out.WriteLine('CLOSED')
}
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
  log("uia-smoke-window-ready", { title });

  runtime = new WindowsControlRuntime(process.env);

  const scrollTarget = await runtime.runTool("target.resolve", {
    kind: "uia",
    query: { name: listName, controlType: "List" },
    timeoutMs: 3000
  });
  assert.equal(scrollTarget.ok, true, JSON.stringify(scrollTarget.error ?? scrollTarget.evidence));
  assert.equal(scrollTarget.data.route, "uia");
  assert.match(scrollTarget.data.targetId, /^uia:/);
  assert.equal(typeof scrollTarget.data.confidence, "number");
  assert.equal(scrollTarget.data.stalenessMs, 0);
  assert.equal(scrollTarget.data.targetWindowEvidence.captureReliable, false);
  assert.equal(scrollTarget.data.targetWindowEvidence.targetScope, "foreground-or-root");
  log("uia-resolve-scroll-ok", {
    targetId: scrollTarget.data.targetId,
    patterns: scrollTarget.data.uia.supportedPatterns
  });

  const scrollPreview = await runtime.runTool("target.preview", { targetId: scrollTarget.data.targetId });
  assert.equal(scrollPreview.ok, true, JSON.stringify(scrollPreview.error ?? scrollPreview.evidence));
  assert.equal(scrollPreview.data.providerEvidence.captureMethod, "uia");
  assert.equal(scrollPreview.data.providerEvidence.previewOnly, true);
  assert.equal(scrollPreview.data.providerEvidence.captureReliable, false);
  assert.equal(scrollPreview.data.providerEvidence.targetScope, "foreground-or-root");
  log("uia-preview-scroll-ok", { targetId: scrollPreview.data.targetId });

  const scroll = await runtime.runTool("action.scroll", {
    targetId: scrollTarget.data.targetId,
    direction: "down",
    amount: 1,
    timeoutMs: 3000
  });
  assert.equal(scroll.ok, true, JSON.stringify(scroll.error ?? scroll.evidence));
  assert.equal(scroll.data.route, "uia");
  assert.equal(scroll.evidence.pointerMoved, false);
  log("uia-scroll-ok", { pattern: scroll.evidence.pattern });

  const buttonTarget = await runtime.runTool("target.resolve", {
    kind: "uia",
    query: { name: buttonName, controlType: "Button" },
    timeoutMs: 3000
  });
  assert.equal(buttonTarget.ok, true, JSON.stringify(buttonTarget.error ?? buttonTarget.evidence));
  assert.equal(buttonTarget.data.route, "uia");
  assert.equal(buttonTarget.data.actionEligible, true);
  assert.equal(typeof buttonTarget.data.confidence, "number");
  assert.equal(buttonTarget.data.stalenessMs, 0);
  assert.equal(buttonTarget.data.targetWindowEvidence.captureReliable, false);
  assert.equal(buttonTarget.data.targetWindowEvidence.targetScope, "foreground-or-root");
  log("uia-resolve-button-ok", {
    targetId: buttonTarget.data.targetId,
    patterns: buttonTarget.data.uia.supportedPatterns
  });

  const buttonPreview = await runtime.runTool("target.preview", { targetId: buttonTarget.data.targetId });
  assert.equal(buttonPreview.ok, true, JSON.stringify(buttonPreview.error ?? buttonPreview.evidence));
  assert.equal(buttonPreview.data.providerEvidence.captureMethod, "uia");
  assert.equal(buttonPreview.data.providerEvidence.previewOnly, true);
  assert.equal(buttonPreview.data.providerEvidence.captureReliable, false);
  assert.equal(buttonPreview.data.providerEvidence.targetScope, "foreground-or-root");
  log("uia-preview-button-ok", { targetId: buttonPreview.data.targetId });

  const click = await runtime.runTool("action.click", {
    targetId: buttonTarget.data.targetId,
    timeoutMs: 3000
  });
  assert.equal(click.ok, true, JSON.stringify(click.error ?? click.evidence));
  assert.equal(click.data.route, "uia");
  assert.equal(click.evidence.pointerMoved, false);
  assert.equal(click.evidence.foregroundChanged, false);
  log("uia-click-ok", { pattern: click.evidence.pattern });

  const clicked = await stdout.waitForLine((line) => line === "CLICKED", 10000);
  assert.equal(clicked, "CLICKED");
  const [code] = await once(child, "exit");
  assert.equal(code, 0, stderr);
  log("uia-action-smoke-ok");
} finally {
  await runtime?.dispose();
  if (child.exitCode === null) {
    child.kill();
  }
}
