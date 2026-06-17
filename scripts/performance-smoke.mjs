import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import net from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const nativeGoDir = join(root, "native", "go");
const hostDll = join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");
const defaultGoCommand = "G:\\dev\\managers\\mise\\data\\installs\\go\\1.26.4\\bin\\go.exe";

function percentile(values, p) {
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1);
  return sorted[index] ?? 0;
}

async function delay(ms) {
  return new Promise((resolveDelay) => setTimeout(resolveDelay, ms));
}

async function measure(label, iterations, fn, budgetMs) {
  const values = [];
  for (let i = 0; i < iterations; i += 1) {
    const started = performance.now();
    await fn();
    values.push(performance.now() - started);
  }
  const p95 = percentile(values, 95);
  const result = { label, iterations, p95: Math.round(p95 * 100) / 100, budgetMs };
  console.log(JSON.stringify(result));
  assert.ok(p95 <= budgetMs, `${label} p95 ${p95}ms exceeded ${budgetMs}ms`);
  return result;
}

function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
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
      reject(new Error(`Process exited before ${expected}. Exit code: ${code}`));
    });
  });
}

async function run(command, args, options = {}) {
  return await new Promise((resolveRun, reject) => {
    const child = spawn(command, args, {
      cwd: options.cwd ?? root,
      env: options.env ?? process.env,
      windowsHide: true
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString();
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString();
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) {
        resolveRun({ stdout, stderr });
        return;
      }
      reject(new Error(`${command} ${args.join(" ")} failed with exit code ${code}: ${stderr || stdout}`));
    });
  });
}

function resolveGoCommand() {
  if (process.env.WINDOWS_CONTROL_MCP_GO_COMMAND) {
    return process.env.WINDOWS_CONTROL_MCP_GO_COMMAND;
  }
  if (existsSync(defaultGoCommand)) {
    return defaultGoCommand;
  }
  return "go";
}

async function buildNativeBinary(outputPath) {
  const goCommand = resolveGoCommand();
  await run(goCommand, ["build", "-o", outputPath, "./cmd/windows-control-mcp-native"], {
    cwd: nativeGoDir,
    env: process.env
  });
}

function createTransport(command, args, env) {
  return new StdioClientTransport({
    command,
    args,
    cwd: root,
    env,
    stderr: "pipe"
  });
}

async function withClient(name, command, args, env, fn) {
  const transport = createTransport(command, args, env);
  const client = new Client({ name, version: "0.1.0" });
  await client.connect(transport);
  try {
    return await fn(client, transport);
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

function assertToolOk(result, label) {
  const payload = parsePayload(result, label);
  assert.equal(result.isError, false, JSON.stringify(payload.error ?? payload.evidence));
  assert.equal(payload.ok, true, JSON.stringify(payload.error ?? payload.evidence));
  return payload;
}

async function callToolOk(client, name, args, label = name) {
  const result = await client.callTool({ name, arguments: args });
  return assertToolOk(result, label);
}

async function getProcessStats(pid) {
  const script = `Get-Process -Id ${pid} | Select-Object Id,CPU,WorkingSet64 | ConvertTo-Json -Compress`;
  const child = spawn("powershell", ["-NoProfile", "-Command", script], { windowsHide: true });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => { stdout += chunk; });
  child.stderr.on("data", (chunk) => { stderr += chunk; });
  const [code] = await once(child, "exit");
  assert.equal(code, 0, stderr);
  return JSON.parse(stdout);
}

async function createPipeClient(pipePath) {
  const socket = await new Promise((resolveSocket, reject) => {
    const next = net.createConnection(pipePath, () => resolveSocket(next));
    next.once("error", reject);
  });
  let buffer = "";
  const pending = [];
  socket.setEncoding("utf8");
  socket.on("data", (chunk) => {
    buffer += chunk;
    while (buffer.includes("\n")) {
      const index = buffer.indexOf("\n");
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      const next = pending.shift();
      if (next && line) {
        next.resolve(JSON.parse(line));
      }
    }
  });
  socket.on("error", (error) => {
    while (pending.length > 0) {
      pending.shift().reject(error);
    }
  });

  return {
    request(payload) {
      return new Promise((resolveRequest, reject) => {
        pending.push({ resolve: resolveRequest, reject });
        socket.write(`${JSON.stringify(payload)}\n`, "utf8", (error) => {
          if (error) {
            reject(error);
          }
        });
      });
    },
    close() {
      socket.end();
    }
  };
}

async function connectPipeWithRetry(pipePath, timeoutMs = 5000) {
  const started = Date.now();
  let lastError;
  while (Date.now() - started < timeoutMs) {
    try {
      return await createPipeClient(pipePath);
    } catch (error) {
      lastError = error;
      await delay(100);
    }
  }
  throw lastError ?? new Error("Timed out connecting to host named pipe.");
}

function createUiaWindow() {
  const runId = `${process.pid}-${Date.now()}`;
  const title = `WCM Perf UIA ${runId}`;
  const buttonName = `Perf Button ${runId}`;
  const script = `
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$form = New-Object System.Windows.Forms.Form
$form.Text = ${psQuote(title)}
$form.StartPosition = 'CenterScreen'
$form.Size = New-Object System.Drawing.Size(320, 160)
$form.TopMost = $true

$button = New-Object System.Windows.Forms.Button
$button.Name = 'PerfButton'
$button.Text = ${psQuote(buttonName)}
$button.Dock = 'Fill'
$form.Controls.Add($button)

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
  return { child, title };
}

async function findWindow(client, title, timeoutMs) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const payload = await callToolOk(client, "window.list", {
      limit: 200,
      includeUntitled: true,
      evidenceLevel: "debug"
    }, "window.list");
    const windows = Array.isArray(payload.data?.windows) ? payload.data.windows : [];
    const match = windows.find((window) => window.title === title);
    if (match) {
      return match;
    }
    await delay(100);
  }
  throw new Error(`Timed out waiting for UIA performance smoke window: ${title}`);
}

if (!existsSync(hostDll)) {
  throw new Error(`Windows host build is required before performance smoke: ${hostDll}`);
}

const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-perf-"));
const nativeBinary = join(runtimeDir, "windows-control-mcp-native.exe");
const nativeRuntimeDir = join(runtimeDir, "native-runtime");
const runtimeEnv = {
  ...process.env,
  WINDOWS_CONTROL_MCP_RUNTIME_DIR: nativeRuntimeDir,
  WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe",
  WINDOWS_CONTROL_MCP_HOST_DLL: hostDll
};
const cleanup = [];

try {
  await buildNativeBinary(nativeBinary);

  await withClient("windows-control-mcp-performance-smoke", nativeBinary, [], runtimeEnv, async (client, transport) => {
    await measure("health", 25, async () => {
      await callToolOk(client, "health", { evidenceLevel: "standard" }, "health");
    }, 200);

    await measure("capabilities.list", 25, async () => {
      await callToolOk(client, "capabilities.list", { evidenceLevel: "standard" }, "capabilities.list");
    }, 200);

    await measure("target.resolve guarded point", 25, async () => {
      const payload = await callToolOk(client, "target.resolve", {
        kind: "point",
        query: { x: 1, y: 1 },
        guardBounds: { left: 0, top: 0, width: 2, height: 2 },
        evidenceLevel: "standard"
      }, "target.resolve guarded point");
      assert.equal(payload.data.route, "guarded-point");
    }, 50);

    const warmWindowList = await callToolOk(client, "window.list", { limit: 50, evidenceLevel: "standard" }, "window.list warm");
    assert.ok(Array.isArray(warmWindowList.data?.windows));

    await measure("window.list native-go", 10, async () => {
      const payload = await callToolOk(client, "window.list", { limit: 50, evidenceLevel: "standard" }, "window.list");
      assert.ok(Array.isArray(payload.data?.windows));
    }, 250);

    const uia = createUiaWindow();
    cleanup.push(() => {
      if (uia.child.exitCode === null) {
        uia.child.kill();
      }
    });
    await waitForLine(uia.child, "READY", 10000);
    const smokeWindow = await findWindow(client, uia.title, 10000);
    assert.equal(typeof smokeWindow.handleHash, "string");

    await measure("target.resolve uia", 10, async () => {
      const payload = await callToolOk(client, "target.resolve", {
        kind: "uia",
        query: { controlType: "Button", windowHandleHash: smokeWindow.handleHash },
        timeoutMs: 3000,
        evidenceLevel: "debug"
      }, "target.resolve uia");
      assert.equal(payload.data.route, "uia");
      assert.equal(payload.data.targetWindowEvidence.targetScope, "window");
    }, 800);

    const activeForCapture = await callToolOk(client, "window.active", { evidenceLevel: "debug" }, "window.active");
    const activeHandleHash = activeForCapture.data?.active?.handleHash;
    assert.equal(typeof activeHandleHash, "string");

    const firstCaptureResult = await client.callTool({
      name: "screenshot.capture",
      arguments: { windowHandleHash: activeHandleHash, evidenceLevel: "standard" }
    });
    const firstCapture = parsePayload(firstCaptureResult, "screenshot.capture first");
    assert.equal(firstCapture.ok || firstCapture.error?.code === "provider_unavailable", true, JSON.stringify(firstCapture));

    const secondCaptureResult = await client.callTool({
      name: "screenshot.capture",
      arguments: { windowHandleHash: activeHandleHash, evidenceLevel: "standard" }
    });
    const secondCapture = parsePayload(secondCaptureResult, "screenshot.capture second");
    assert.equal(secondCapture.ok, false, JSON.stringify(secondCapture));
    assert.equal(secondCapture.error?.code, "budget_exceeded");
    console.log(JSON.stringify({
      label: "screenshot throttle",
      minIntervalMs: 1000,
      observed: "budget_exceeded on immediate retry",
      firstCaptureOk: firstCapture.ok
    }));

    assert.equal(typeof transport.pid, "number");
    await delay(1000);
    const nativeA = await getProcessStats(transport.pid);
    await delay(1000);
    const nativeB = await getProcessStats(transport.pid);
    const nativeRssMb = Math.round((nativeB.WorkingSet64 / 1024 / 1024) * 100) / 100;
    const nativeCpuPercent = Math.max(0, ((nativeB.CPU ?? 0) - (nativeA.CPU ?? 0)) / 1) * 100;
    console.log(JSON.stringify({
      label: "native stdio resources",
      rssMb: nativeRssMb,
      rssBudgetMb: 150,
      idleCpuPercent: Math.round(nativeCpuPercent * 100) / 100,
      idleCpuBudgetPercent: 1,
      pid: transport.pid
    }));
    assert.ok(nativeRssMb < 150, `native stdio RSS ${nativeRssMb}MB exceeded 150MB`);
    assert.ok(nativeCpuPercent < 1, `native stdio idle CPU ${nativeCpuPercent}% exceeded 1%`);
  });

  const pipeName = `windows-control-mcp-perf-${process.pid}-${Date.now()}`;
  const pipePath = `\\\\.\\pipe\\${pipeName}`;
  const host = spawn("dotnet", [hostDll, "serve-named-pipe", "--name", pipeName], {
    cwd: root,
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"]
  });
  cleanup.push(() => {
    if (host.exitCode === null) {
      host.kill();
    }
  });
  const client = await connectPipeWithRetry(pipePath);
  cleanup.push(() => client.close());
  const health = await client.request({ command: "health" });
  assert.equal(health.ok, true);
  await delay(1000);
  const hostA = await getProcessStats(health.pid);
  await delay(1000);
  const hostB = await getProcessStats(health.pid);
  const hostRssMb = Math.round((hostB.WorkingSet64 / 1024 / 1024) * 100) / 100;
  console.log(JSON.stringify({
    label: "host resources",
    rssMb: hostRssMb,
    rssBudgetMb: 100
  }));
  assert.ok(hostRssMb < 100, `host RSS ${hostRssMb}MB exceeded 100MB`);
  const shutdown = await client.request({ command: "shutdown" });
  assert.equal(shutdown.ok, true);
  client.close();
  await once(host, "exit");

  console.log(JSON.stringify({ step: "performance-smoke-ok" }));
} finally {
  for (const action of cleanup.reverse()) {
    await action();
  }
  await rm(runtimeDir, { recursive: true, force: true });
}
