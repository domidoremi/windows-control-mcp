import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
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

    const step = await runtime.runTool("automation.step", {
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 }
      },
      action: { type: "preview" }
    });
    assert.equal(step.ok, true, JSON.stringify(step.error ?? step.evidence));
    assert.equal(step.data.resolvedTarget.route, "guarded-point");
    assert.deepEqual(step.data.stepResults.map((item) => item.tool), ["target.resolve", "target.preview"]);
    assert.equal(step.data.auditRequired, false);
    assert.equal(step.data.budget.plannedSteps, 2);
    assert.equal(step.data.budget.plannedScreenshots, 0);
    assert.equal(step.data.policyClassification.level, "observe-only");
    assert.equal(step.evidence.auditPath, undefined);

    const plan = await runtime.runTool("automation.step", {
      dryRun: true,
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 }
      },
      action: { type: "click" },
      verify: { preview: true },
      budget: { maxSteps: 3, maxScreenshots: 0 }
    });
    assert.equal(plan.ok, true, JSON.stringify(plan.error ?? plan.evidence));
    assert.equal(plan.data.dryRun, true);
    assert.equal(typeof plan.data.planId, "string");
    assert.equal(plan.data.planAccepted, true);
    assert.deepEqual(plan.data.plannedStepResults.map((item) => item.tool), ["target.resolve", "action.click", "target.preview"]);
    assert.deepEqual(plan.data.stepResults, []);
    assert.equal(plan.evidence.auditPath, undefined);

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

    const health = await client.callTool({ name: "health", arguments: { evidenceLevel: "debug" } });
    assert.equal(health.isError, false);
    const healthPayload = JSON.parse(health.content[0].text);
    assert.equal(healthPayload.data.agentAutoStart, false);

    const step = await client.callTool({
      name: "automation.step",
      arguments: {
        resolve: {
          kind: "point",
          query: { x: 4, y: 5 },
          guardBounds: { left: 0, top: 0, width: 10, height: 10 }
        },
        action: { type: "preview" }
      }
    });
    assert.equal(step.isError, false);
    const stepPayload = JSON.parse(step.content[0].text);
    assert.equal(stepPayload.data, undefined);
    assert.equal(stepPayload.summary.resolvedTarget, undefined);
    assert.equal(stepPayload.summary.actionResult, undefined);
    assert.equal(stepPayload.summary.targetSummary.route, "guarded-point");
    assert.equal(stepPayload.summary.targetSummary.actionEligible, false);
    assert.equal(stepPayload.summary.actionSummary.type, "preview");
    assert.equal(stepPayload.summary.actionSummary.provider, "point-guard");
    assert.equal(stepPayload.summary.auditRequired, false);
    assert.equal(stepPayload.summary.budget.plannedSteps, 2);
    assert.equal(stepPayload.summary.budget.plannedScreenshots, 0);
    assert.equal(stepPayload.summary.policyClassification.level, "observe-only");

    const plan = await client.callTool({
      name: "automation.step",
      arguments: {
        dryRun: true,
        resolve: {
          kind: "point",
          query: { x: 4, y: 5 },
          guardBounds: { left: 0, top: 0, width: 10, height: 10 }
        },
        action: { type: "click" },
        verify: { preview: true },
        budget: { maxSteps: 3, maxScreenshots: 0 }
      }
    });
    assert.equal(plan.isError, false);
    const planPayload = JSON.parse(plan.content[0].text);
    assert.equal(planPayload.summary.dryRun, true);
    assert.equal(typeof planPayload.summary.planId, "string");
    assert.equal(planPayload.summary.planAccepted, true);
    assert.equal(planPayload.data, undefined);
    assert.equal(planPayload.summary.plannedStepResults, undefined);
    assert.equal(planPayload.summary.stepResults, undefined);
    assert.deepEqual(planPayload.summary.stepSummary.plannedTools, ["target.resolve", "action.click", "target.preview"]);
    assert.equal(planPayload.summary.stepSummary.runCount, 0);
    assert.deepEqual(planPayload.summary.stepSummary.runTools, []);
    assert.equal(planPayload.evidence.auditPath, undefined);
    assert.equal(stepPayload.evidence.auditPath, undefined);
    log("mcp-stdio-smoke-ok", { toolCount: names.length });
  } finally {
    await client.close();
  }
}

async function mcpStdioFullAutoSmoke() {
  const serverPath = resolve(root, "packages/mcp/dist/src/server.js");
  const runtimeDir = await mkdtemp(resolve(tmpdir(), "wcm-stdio-full-auto-"));
  const client = new Client({ name: "windows-control-mcp-full-auto-smoke", version: "0.1.0" });
  try {
    const transport = new StdioClientTransport({
      command: process.execPath,
      args: [serverPath],
      env: {
        ...process.env,
        WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
        WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
      },
      cwd: root
    });
    await client.connect(transport);
    const toolsResult = await client.listTools();
    const names = toolsResult.tools.map((tool) => tool.name);
    assert.equal(names.length, DEFAULT_TOOL_NAMES.length + HIDDEN_TOOL_NAMES.length);
    for (const name of HIDDEN_TOOL_NAMES) {
      assert.equal(names.includes(name), true, `${name} should be visible in full-auto MCP stdio`);
    }

    const exec = await client.callTool({
      name: "exec.run",
      arguments: { argv: [process.execPath, "-e", "console.log('mcp-full-auto')"], evidenceLevel: "debug" }
    });
    assert.equal(exec.isError, false);
    const payload = JSON.parse(exec.content[0].text);
    assert.equal(payload.ok, true);
    assert.equal(payload.evidence.trustedFullAuto, true);
    assert.equal(payload.data.execution.stdout.trim(), "mcp-full-auto");

    log("mcp-stdio-full-auto-ok", { toolCount: names.length });
  } finally {
    await client.close().catch(() => undefined);
    await rm(runtimeDir, { recursive: true, force: true });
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
