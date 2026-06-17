import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const nativeLauncher = resolve(root, "scripts", "windows-control-mcp-native.cmd");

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

      return new Promise((resolveWait, reject) => {
        let settled = false;
        const onLine = (line) => {
          if (!settled && predicate(line)) {
            settled = true;
            clearTimeout(timer);
            listeners.splice(listeners.indexOf(onLine), 1);
            resolveWait(line);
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
              resolveWait(lateLine);
            } else {
              reject(new Error(`Smoke window exited before expected output. Exit code: ${code}. Output: ${lines.join("|")}`));
            }
          }
        });
      });
    }
  };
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

function delay(ms) {
  return new Promise((resolveDelay) => setTimeout(resolveDelay, ms));
}

async function findWindow(client, title, timeoutMs) {
  const started = Date.now();
  let lastMatch = null;
  while (Date.now() - started < timeoutMs) {
    const result = await client.callTool({
      name: "window.list",
      arguments: { limit: 200, includeUntitled: true, evidenceLevel: "debug" }
    });
    const payload = parsePayload(result, "window.list");
    assert.equal(result.isError, false, JSON.stringify(payload.error ?? payload.evidence));
    assert.equal(payload.ok, true, JSON.stringify(payload.error ?? payload.evidence));
    const windows = Array.isArray(payload.data?.windows) ? payload.data.windows : [];
    const match = windows.find((window) => window.title === title);
    if (match) {
      return match;
    }
    lastMatch = match ?? lastMatch;
    await delay(150);
  }
  throw new Error(`Timed out waiting for UIA smoke window: ${title}. Last match: ${JSON.stringify(lastMatch)}`);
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

try {
  await stdout.waitForLine((line) => line === "READY", 10000);
  log("uia-smoke-window-ready", { title });

  await withClient("windows-control-mcp-uia-action-smoke", {}, async (client) => {
    const smokeWindow = await findWindow(client, title, 10000);
    assert.equal(typeof smokeWindow.handleHash, "string", JSON.stringify(smokeWindow));
    assert.ok(smokeWindow.handleHash.length > 0, JSON.stringify(smokeWindow));
    log("uia-smoke-window-found", { handleHash: smokeWindow.handleHash });

    const scrollTargetResult = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "uia",
        query: {
          controlType: "List",
          windowHandleHash: smokeWindow.handleHash
        },
        timeoutMs: 3000,
        evidenceLevel: "debug"
      }
    });
    const scrollTarget = parsePayload(scrollTargetResult, "target.resolve scroll");
    assert.equal(scrollTargetResult.isError, false, JSON.stringify(scrollTarget.error ?? scrollTarget.evidence));
    assert.equal(scrollTarget.ok, true, JSON.stringify(scrollTarget.error ?? scrollTarget.evidence));
    assert.equal(scrollTarget.data.route, "uia");
    assert.match(scrollTarget.data.targetId, /^uia:/);
    assert.equal(typeof scrollTarget.data.confidence, "number");
    assert.equal(scrollTarget.data.stalenessMs, 0);
    assert.equal(scrollTarget.data.targetWindowEvidence.captureReliable, true);
    assert.equal(scrollTarget.data.targetWindowEvidence.provider, "windows-go");
    assert.equal(scrollTarget.data.targetWindowEvidence.windowHandleHash, smokeWindow.handleHash);
    assert.equal(scrollTarget.data.targetWindowEvidence.targetScope, "window");
    log("uia-resolve-scroll-ok", {
      targetId: scrollTarget.data.targetId,
      patterns: scrollTarget.data.uia.supportedPatterns
    });

    const scrollPreviewResult = await client.callTool({
      name: "target.preview",
      arguments: { targetId: scrollTarget.data.targetId, evidenceLevel: "debug" }
    });
    const scrollPreview = parsePayload(scrollPreviewResult, "target.preview scroll");
    assert.equal(scrollPreviewResult.isError, false, JSON.stringify(scrollPreview.error ?? scrollPreview.evidence));
    assert.equal(scrollPreview.ok, true, JSON.stringify(scrollPreview.error ?? scrollPreview.evidence));
    assert.equal(scrollPreview.data.providerEvidence.previewOnly, true);
    assert.equal(scrollPreview.data.providerEvidence.provider, "windows-go");
    assert.equal(scrollPreview.data.providerEvidence.captureReliable, true);
    assert.equal(scrollPreview.data.providerEvidence.windowHandleHash, smokeWindow.handleHash);
    assert.equal(scrollPreview.data.providerEvidence.targetScope, "window");
    log("uia-preview-scroll-ok", { targetId: scrollPreview.data.targetId });

    const scrollResult = await client.callTool({
      name: "action.scroll",
      arguments: {
        targetId: scrollTarget.data.targetId,
        direction: "down",
        amount: 1,
        timeoutMs: 3000,
        evidenceLevel: "debug"
      }
    });
    const scroll = parsePayload(scrollResult, "action.scroll");
    assert.equal(scrollResult.isError, false, JSON.stringify(scroll.error ?? scroll.evidence));
    assert.equal(scroll.ok, true, JSON.stringify(scroll.error ?? scroll.evidence));
    assert.equal(scroll.data.route, "uia");
    assert.equal(scroll.evidence.provider, "windows-go");
    assert.equal(scroll.evidence.hostTransport, "in-process");
    assert.equal(scroll.evidence.pointerMoved, false);
    log("uia-scroll-ok", { pattern: scroll.evidence.pattern });

    const buttonTargetResult = await client.callTool({
      name: "target.resolve",
      arguments: {
        kind: "uia",
        query: {
          controlType: "Button",
          windowHandleHash: smokeWindow.handleHash
        },
        timeoutMs: 3000,
        evidenceLevel: "debug"
      }
    });
    const buttonTarget = parsePayload(buttonTargetResult, "target.resolve button");
    assert.equal(buttonTargetResult.isError, false, JSON.stringify(buttonTarget.error ?? buttonTarget.evidence));
    assert.equal(buttonTarget.ok, true, JSON.stringify(buttonTarget.error ?? buttonTarget.evidence));
    assert.equal(buttonTarget.data.route, "uia");
    assert.equal(buttonTarget.data.actionEligible, true);
    assert.equal(typeof buttonTarget.data.confidence, "number");
    assert.equal(buttonTarget.data.stalenessMs, 0);
    assert.equal(buttonTarget.data.targetWindowEvidence.captureReliable, true);
    assert.equal(buttonTarget.data.targetWindowEvidence.provider, "windows-go");
    assert.equal(buttonTarget.data.targetWindowEvidence.windowHandleHash, smokeWindow.handleHash);
    assert.equal(buttonTarget.data.targetWindowEvidence.targetScope, "window");
    log("uia-resolve-button-ok", {
      targetId: buttonTarget.data.targetId,
      patterns: buttonTarget.data.uia.supportedPatterns
    });

    const buttonPreviewResult = await client.callTool({
      name: "target.preview",
      arguments: { targetId: buttonTarget.data.targetId, evidenceLevel: "debug" }
    });
    const buttonPreview = parsePayload(buttonPreviewResult, "target.preview button");
    assert.equal(buttonPreviewResult.isError, false, JSON.stringify(buttonPreview.error ?? buttonPreview.evidence));
    assert.equal(buttonPreview.ok, true, JSON.stringify(buttonPreview.error ?? buttonPreview.evidence));
    assert.equal(buttonPreview.data.providerEvidence.previewOnly, true);
    assert.equal(buttonPreview.data.providerEvidence.provider, "windows-go");
    assert.equal(buttonPreview.data.providerEvidence.captureReliable, true);
    assert.equal(buttonPreview.data.providerEvidence.windowHandleHash, smokeWindow.handleHash);
    assert.equal(buttonPreview.data.providerEvidence.targetScope, "window");
    log("uia-preview-button-ok", { targetId: buttonPreview.data.targetId });

    const clickResult = await client.callTool({
      name: "action.click",
      arguments: {
        targetId: buttonTarget.data.targetId,
        timeoutMs: 3000,
        evidenceLevel: "debug"
      }
    });
    const click = parsePayload(clickResult, "action.click");
    assert.equal(clickResult.isError, false, JSON.stringify(click.error ?? click.evidence));
    assert.equal(click.ok, true, JSON.stringify(click.error ?? click.evidence));
    assert.equal(click.data.route, "uia");
    assert.equal(click.evidence.provider, "windows-go");
    assert.equal(click.evidence.hostTransport, "in-process");
    assert.equal(click.evidence.pointerMoved, false);
    assert.equal(click.evidence.foregroundChanged, false);
    log("uia-click-ok", { pattern: click.evidence.pattern });

    const clicked = await stdout.waitForLine((line) => line === "CLICKED", 10000);
    assert.equal(clicked, "CLICKED");
    const [code] = await once(child, "exit");
    assert.equal(code, 0, stderr);
    log("uia-action-smoke-ok");
  });
} finally {
  if (child.exitCode === null) {
    child.kill();
  }
}
