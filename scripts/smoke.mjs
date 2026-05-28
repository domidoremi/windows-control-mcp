import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

import { DEFAULT_TOOL_NAMES, HIDDEN_TOOL_NAMES, WindowsControlRuntime } from "../packages/core/dist/src/index.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

async function directRuntimeSmoke() {
  const runtime = new WindowsControlRuntime({});
  try {
    const visible = runtime.listTools().map((tool) => tool.name);
    assert.deepEqual(visible, [...DEFAULT_TOOL_NAMES], "default tool list changed");

    const hiddenVisible = visible.filter((name) => HIDDEN_TOOL_NAMES.includes(name));
    assert.deepEqual(hiddenVisible, [], "hidden tools leaked into default catalog");

    const hiddenCall = await runtime.runTool("exec.run", { argv: ["whoami"] });
    assert.equal(hiddenCall.ok, false);
    assert.equal(hiddenCall.error?.code, "capability_disabled");

    const health = await runtime.runTool("health");
    assert.equal(health.ok, true);
    assert.equal(health.data?.agentAutoStart, false);
    assert.equal(health.data?.heavyProvidersStarted, false);

    const observe = await runtime.runTool("observe.start", { ttlMs: 300000 });
    assert.equal(observe.ok, true);
    assert.equal(typeof observe.data?.sessionId, "string");
    const snapshot = await runtime.runTool("observe.snapshot", { sessionId: observe.data.sessionId });
    assert.equal(snapshot.ok, true, JSON.stringify(snapshot.error ?? snapshot.evidence));
    assert.equal(snapshot.data.sessionId, observe.data.sessionId);
    assert.equal(Array.isArray(snapshot.data.knownWindows), true);
    const events = await runtime.runTool("observe.events", { sessionId: observe.data.sessionId, cursor: 0 });
    assert.equal(events.ok, true, JSON.stringify(events.error ?? events.evidence));
    assert.equal(events.data.sessionId, observe.data.sessionId);
    assert.equal(typeof events.data.nextCursor, "number");
    await runtime.runTool("observe.stop", { sessionId: observe.data.sessionId });

    const point = await runtime.runTool("target.resolve", {
      kind: "point",
      query: { x: 4, y: 5 },
      guardBounds: { left: 0, top: 0, width: 10, height: 10 }
    });
    assert.equal(point.ok, true);
    assert.equal(point.data?.actionEligible, false);

    const click = await runtime.runTool("action.click", { targetId: point.data.targetId });
    assert.equal(click.ok, false);
    assert.equal(click.error?.code, "intrusive_fallback_required");

    log("runtime-smoke-ok", { toolCount: visible.length });
  } finally {
    await runtime.dispose();
  }
}

async function mcpStdioSmoke() {
  const serverPath = resolve(root, "packages/mcp/dist/src/server.js");
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [serverPath],
    env: {
      ...process.env,
      WINDOWS_CONTROL_MCP_ENABLE_EXEC: undefined
    },
    cwd: root
  });
  const client = new Client({ name: "windows-control-mcp-smoke", version: "0.1.0" });
  await client.connect(transport);
  try {
    const toolsResult = await client.listTools();
    const names = toolsResult.tools.map((tool) => tool.name);
    assert.deepEqual(names, [...DEFAULT_TOOL_NAMES]);

    const hidden = await client.callTool({
      name: "exec.run",
      arguments: { argv: ["whoami"] }
    });
    assert.equal(hidden.isError, true);
    const payload = JSON.parse(hidden.content[0].text);
    assert.equal(payload.error.code, "capability_disabled");

    const health = await client.callTool({ name: "health", arguments: {} });
    assert.equal(health.isError, false);
    const healthPayload = JSON.parse(health.content[0].text);
    assert.equal(healthPayload.data.agentAutoStart, false);
    log("mcp-stdio-smoke-ok", { toolCount: names.length });
  } finally {
    await client.close();
  }
}

async function mcpStdioFullAutoSmoke() {
  const serverPath = resolve(root, "packages/mcp/dist/src/server.js");
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [serverPath],
    env: {
      ...process.env,
      WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1"
    },
    cwd: root
  });
  const client = new Client({ name: "windows-control-mcp-full-auto-smoke", version: "0.1.0" });
  await client.connect(transport);
  try {
    const toolsResult = await client.listTools();
    const names = toolsResult.tools.map((tool) => tool.name);
    assert.equal(names.length, DEFAULT_TOOL_NAMES.length + HIDDEN_TOOL_NAMES.length);
    for (const name of HIDDEN_TOOL_NAMES) {
      assert.equal(names.includes(name), true, `${name} should be visible in full-auto MCP stdio`);
    }

    const exec = await client.callTool({
      name: "exec.run",
      arguments: { argv: [process.execPath, "-e", "console.log('mcp-full-auto')"] }
    });
    assert.equal(exec.isError, false);
    const payload = JSON.parse(exec.content[0].text);
    assert.equal(payload.ok, true);
    assert.equal(payload.evidence.trustedFullAuto, true);
    assert.equal(payload.data.execution.stdout.trim(), "mcp-full-auto");

    log("mcp-stdio-full-auto-ok", { toolCount: names.length });
  } finally {
    await client.close();
  }
}

async function agentLifecycleSmoke() {
  const cliPath = resolve(root, "packages/agent/dist/src/cli.js");
  const runtimeDir = resolve(root, ".tmp-smoke-runtime");
  const env = { ...process.env, WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir, WINDOWS_CONTROL_MCP_AGENT_PORT: "43129" };

  const run = async (command) => {
    const child = spawn(process.execPath, [cliPath, command], { cwd: root, env, windowsHide: true });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    const [code] = await once(child, "exit");
    assert.equal(code, 0, `${command} failed: ${stderr}`);
    return JSON.parse(stdout);
  };

  const stopped = await run("stop");
  assert.notEqual(stopped.status, "running");

  const started = await run("start");
  assert.equal(started.status, "running");
  const secondStart = await run("start");
  assert.equal(secondStart.status, "running");
  assert.equal(secondStart.info.pid, started.info.pid, "duplicate agent was started");

  const status = await run("status");
  assert.equal(status.status, "running");

  const stoppedAgain = await run("stop");
  assert.equal(stoppedAgain.stopped, true);
  log("agent-lifecycle-smoke-ok", { pid: started.info.pid });
}

await directRuntimeSmoke();
await mcpStdioSmoke();
await mcpStdioFullAutoSmoke();
await agentLifecycleSmoke();
log("smoke-ok");
