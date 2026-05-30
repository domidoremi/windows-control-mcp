import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import net from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

import { WindowsControlRuntime } from "../packages/core/dist/src/index.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const agentCli = join(root, "packages", "agent", "dist", "src", "cli.js");
const hostDll = join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll");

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
      reject(new Error(`Process exited before ${expected}. Exit code: ${code}`));
    });
  });
}

async function runCli(command, env) {
  const child = spawn(process.execPath, [agentCli, command], { cwd: root, env, windowsHide: true });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => { stdout += chunk; });
  child.stderr.on("data", (chunk) => { stderr += chunk; });
  const [code] = await once(child, "exit");
  assert.equal(code, 0, `${command} failed: ${stderr}`);
  return JSON.parse(stdout);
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
  const socket = await new Promise((resolve, reject) => {
    const next = net.createConnection(pipePath, () => resolve(next));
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
      return new Promise((resolve, reject) => {
        pending.push({ resolve, reject });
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
$button.AccessibleName = ${psQuote(buttonName)}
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
  return { child, title, buttonName };
}

const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-perf-"));
const runtime = new WindowsControlRuntime({
  WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
  WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "named-pipe"
});
const cleanup = [];

try {
  await measure("health", 25, async () => {
    const result = await runtime.runTool("health");
    assert.equal(result.ok, true);
  }, 200);

  await measure("capabilities.list", 25, async () => {
    const result = await runtime.runTool("capabilities.list");
    assert.equal(result.ok, true);
  }, 200);

  await measure("target.resolve guarded point", 25, async () => {
    const result = await runtime.runTool("target.resolve", {
      kind: "point",
      query: { x: 1, y: 1 },
      guardBounds: { left: 0, top: 0, width: 2, height: 2 }
    });
    assert.equal(result.ok, true);
  }, 50);

  const warmWindowList = await runtime.runTool("window.list", { limit: 50 });
  assert.equal(warmWindowList.ok, true, JSON.stringify(warmWindowList.error ?? warmWindowList.evidence));

  await measure("window.list host named-pipe", 10, async () => {
    const result = await runtime.runTool("window.list", { limit: 50 });
    assert.equal(result.ok, true);
    assert.ok(Array.isArray(result.data.windows));
  }, 250);

  const uia = createUiaWindow();
  cleanup.push(() => {
    if (uia.child.exitCode === null) {
      uia.child.kill();
    }
  });
  await waitForLine(uia.child, "READY", 10000);
  await measure("target.resolve uia", 10, async () => {
    const result = await runtime.runTool("target.resolve", {
      kind: "uia",
      query: { name: uia.buttonName, controlType: "Button" },
      timeoutMs: 3000
    });
    assert.equal(result.ok, true, JSON.stringify(result.error ?? result.evidence));
  }, 800);

  const activeForCapture = await runtime.runTool("window.active", {});
  assert.equal(activeForCapture.ok, true);
  const activeHandleHash = activeForCapture.data.active?.handleHash;
  assert.equal(typeof activeHandleHash, "string");
  const first = await runtime.runTool("screenshot.capture", { windowHandleHash: activeHandleHash });
  assert.equal(first.ok || first.error?.code === "provider_unavailable", true);
  const second = await runtime.runTool("screenshot.capture", { windowHandleHash: activeHandleHash });
  assert.equal(second.ok, false);
  assert.equal(second.error?.code, "budget_exceeded");
  console.log(JSON.stringify({
    label: "screenshot throttle",
    minIntervalMs: 1000,
    observed: "budget_exceeded on immediate retry",
    firstCaptureOk: first.ok
  }));

  const agentEnv = {
    ...process.env,
    WINDOWS_CONTROL_MCP_RUNTIME_DIR: join(runtimeDir, "agent"),
    WINDOWS_CONTROL_MCP_AGENT_PORT: "43131"
  };
  await runCli("stop", agentEnv);
  const started = await runCli("start", agentEnv);
  cleanup.push(async () => {
    await runCli("stop", agentEnv).catch(() => undefined);
  });
  assert.equal(started.status, "running");
  await delay(1000);
  const agentA = await getProcessStats(started.info.pid);
  await delay(1000);
  const agentB = await getProcessStats(started.info.pid);
  const agentRssMb = Math.round((agentB.WorkingSet64 / 1024 / 1024) * 100) / 100;
  const agentCpuPercent = Math.max(0, ((agentB.CPU ?? 0) - (agentA.CPU ?? 0)) / 1) * 100;
  console.log(JSON.stringify({
    label: "agent idle resources",
    rssMb: agentRssMb,
    rssBudgetMb: 150,
    idleCpuPercent: Math.round(agentCpuPercent * 100) / 100,
    idleCpuBudgetPercent: 1
  }));
  assert.ok(agentRssMb < 150, `agent RSS ${agentRssMb}MB exceeded 150MB`);
  assert.ok(agentCpuPercent < 1, `agent idle CPU ${agentCpuPercent}% exceeded 1%`);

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
  await runtime.dispose();
  await rm(runtimeDir, { recursive: true, force: true });
}
