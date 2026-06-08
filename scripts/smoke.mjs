import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

import { DEFAULT_TOOL_NAMES, HIDDEN_TOOL_NAMES, TOOL_ERROR_CODES, WindowsControlRuntime } from "../packages/core/dist/src/index.js";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

const toolResultRequiredFields = [
  "ok",
  "capability",
  "provider",
  "durationMs",
  "traceId",
  "stalenessMs",
  "warnings",
  "outputBudget",
  "evidence",
  "evidenceLevel"
];

const toolResultOptionalFields = [
  "warningCount",
  "summary",
  "data",
  "error"
];

const outputBudgetFields = [
  "evidenceLevel",
  "payloadBytes",
  "estimatedTokens",
  "estimateMethod",
  "dataIncluded",
  "summaryBytes",
  "evidenceBytes",
  "dataBytes",
  "errorBytes",
  "warningBytes",
  "warningCount",
  "requestedMaxTokens",
  "status",
  "recommendedEvidenceLevel",
  "canReduceEvidenceLevel",
  "minimumEvidenceLevelReached"
];

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

function assertSchemaObject(value, label) {
  assert.equal(value && typeof value === "object" && !Array.isArray(value), true, `${label} should be an object`);
  return value;
}

function assertToolResultOutputSchema(tool, label) {
  const outputSchema = assertSchemaObject(tool?.outputSchema, `${label} outputSchema`);
  assert.equal(outputSchema.type, "object", `${label} outputSchema type`);
  const properties = assertSchemaObject(outputSchema.properties, `${label} outputSchema properties`);
  const required = Array.isArray(outputSchema.required) ? outputSchema.required : [];
  for (const field of toolResultRequiredFields) {
    assert.equal(required.includes(field), true, `${label} outputSchema should require ${field}`);
    assertSchemaObject(properties[field], `${label} outputSchema.${field}`);
  }
  for (const field of toolResultOptionalFields) {
    assert.equal(required.includes(field), false, `${label} outputSchema should not require ${field}`);
    assertSchemaObject(properties[field], `${label} outputSchema.${field}`);
  }

  const outputBudgetSchema = assertSchemaObject(properties.outputBudget, `${label} outputBudget schema`);
  const outputBudgetProperties = assertSchemaObject(outputBudgetSchema.properties, `${label} outputBudget properties`);
  const outputBudgetRequired = Array.isArray(outputBudgetSchema.required) ? outputBudgetSchema.required : [];
  for (const field of outputBudgetFields) {
    assertSchemaObject(outputBudgetProperties[field], `${label} outputBudget.${field}`);
    if (field !== "requestedMaxTokens") {
      assert.equal(outputBudgetRequired.includes(field), true, `${label} outputBudget should require ${field}`);
    }
  }

  const errorSchema = assertSchemaObject(properties.error, `${label} error schema`);
  const errorProperties = assertSchemaObject(errorSchema.properties, `${label} error properties`);
  assert.deepEqual(errorProperties.code?.enum, [...TOOL_ERROR_CODES], `${label} error code enum`);
  assert.deepEqual(errorSchema.required, ["code", "recoverable"], `${label} error required fields`);
}

function parseToolPayload(result, label) {
  const content = Array.isArray(result.content) ? result.content : [];
  const firstContent = content[0];
  assert.equal(firstContent?.type, "text", `${label} first content type`);
  const payload = JSON.parse(typeof firstContent?.text === "string" ? firstContent.text : "{}");
  assert.deepEqual(result.structuredContent, payload, `${label} structuredContent parity`);
  return payload;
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
    const toolsByName = new Map(toolsResult.tools.map((tool) => [tool.name, tool]));
    const healthTool = toolsByName.get("health");
    for (const tool of toolsResult.tools) {
      assertToolResultOutputSchema(tool, tool.name);
      assert.equal(tool.inputSchema?.properties?.evidenceLevel?.enum?.includes("summary"), true, `${tool.name} evidenceLevel schema`);
      assert.equal(tool.inputSchema?.properties?.maxOutputTokens?.minimum, 1, `${tool.name} maxOutputTokens schema`);
      assert.equal(typeof tool._meta?.["windows-control-mcp/capability"], "string", `${tool.name} capability metadata`);
      assert.equal(typeof tool._meta?.["windows-control-mcp/provider"], "string", `${tool.name} provider metadata`);
      assert.equal(typeof tool._meta?.["windows-control-mcp/risk"], "string", `${tool.name} risk metadata`);
      assert.equal(typeof tool._meta?.["windows-control-mcp/defaultVisible"], "boolean", `${tool.name} defaultVisible metadata`);
    }
    assert.equal(healthTool?.annotations?.readOnlyHint, true);
    assert.equal(healthTool?.annotations?.destructiveHint, false);
    assert.equal(healthTool?.annotations?.idempotentHint, true);
    assert.equal(healthTool?._meta?.["windows-control-mcp/capability"], "core.health");
    assert.equal(healthTool?._meta?.["windows-control-mcp/provider"], "core");
    assert.equal(healthTool?._meta?.["windows-control-mcp/risk"], "read");
    assert.equal(healthTool?._meta?.["windows-control-mcp/defaultVisible"], true);

    const hidden = await client.callTool({
      name: "exec.run",
      arguments: { argv: ["whoami"] }
    });
    assert.equal(hidden.isError, true);
    const payload = JSON.parse(hidden.content[0].text);
    assert.deepEqual(hidden.structuredContent, payload);
    assert.equal(payload.error.code, "capability_disabled");
    assert.equal(hidden.structuredContent?.error?.code, "capability_disabled");

    const unknown = await client.callTool({
      name: "missing.tool",
      arguments: { evidenceLevel: "debug" }
    });
    assert.equal(unknown.isError, true);
    const unknownPayload = JSON.parse(unknown.content[0].text);
    assert.deepEqual(unknown.structuredContent, unknownPayload);
    assert.equal(unknownPayload.error.code, "validation_failed");
    assert.equal(unknownPayload.error.capability, "unknown");
    assert.equal(unknownPayload.error.recoverable, false);
    assert.equal(unknownPayload.evidence.name, "missing.tool");

    const invalidArgs = await client.callTool({
      name: "target.resolve",
      arguments: {
        query: { text: "Save" },
        evidenceLevel: "debug"
      }
    });
    assert.equal(invalidArgs.isError, true);
    const invalidArgsPayload = JSON.parse(invalidArgs.content[0].text);
    assert.deepEqual(invalidArgs.structuredContent, invalidArgsPayload);
    assert.equal(invalidArgsPayload.error.code, "validation_failed");
    assert.equal(invalidArgsPayload.error.capability, "target.resolve");
    assert.equal(invalidArgsPayload.evidence.inputPath, "$.kind");
    assert.equal(invalidArgsPayload.evidence.validationReason, "required");

    const health = await client.callTool({ name: "health", arguments: { evidenceLevel: "debug" } });
    assert.equal(health.isError, false);
    const healthPayload = JSON.parse(health.content[0].text);
    assert.deepEqual(health.structuredContent, healthPayload);
    assert.equal(healthPayload.data.agentAutoStart, false);
    assert.equal(health.structuredContent?.data?.agentAutoStart, false);
    assert.equal(health.structuredContent?.evidenceLevel, "debug");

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

async function mcpAgentDecisionSmoke() {
  const serverPath = resolve(root, "packages/mcp/dist/src/server.js");
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [serverPath],
    env: {
      ...process.env,
      WINDOWS_CONTROL_MCP_ENABLE_EXEC: undefined,
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: undefined
    },
    cwd: root
  });
  const client = new Client({ name: "windows-control-mcp-agent-decision-smoke", version: "0.1.0" });
  await client.connect(transport);
  try {
    const toolsResult = await client.listTools();
    const names = toolsResult.tools.map((tool) => tool.name);
    const toolsByName = new Map(toolsResult.tools.map((tool) => [tool.name, tool]));
    assert.equal(names.includes("health"), true, "agent discovery should expose health");
    assert.equal(names.includes("capabilities.list"), true, "agent discovery should expose capabilities.list");
    assert.equal(names.includes("provider.health"), true, "agent discovery should expose provider.health");
    assert.equal(names.includes("exec.run"), false, "default agent profile should hide exec.run");
    assert.equal(names.includes("workflow.run"), false, "default agent profile should hide workflow.run");
    assert.equal(toolsByName.get("capabilities.list")?.annotations?.readOnlyHint, true);
    assert.equal(toolsByName.get("provider.health")?._meta?.["windows-control-mcp/risk"], "read");

    const health = await client.callTool({
      name: "health",
      arguments: { evidenceLevel: "debug", maxOutputTokens: 700 }
    });
    assert.equal(health.isError, false);
    const healthPayload = parseToolPayload(health, "agent health");
    assert.equal(healthPayload.data.agentAutoStart, false);
    assert.equal(healthPayload.outputBudget.requestedMaxTokens, 700);

    const capabilities = await client.callTool({
      name: "capabilities.list",
      arguments: { includeHidden: true, evidenceLevel: "summary", maxOutputTokens: 900 }
    });
    assert.equal(capabilities.isError, false);
    const capabilitiesPayload = parseToolPayload(capabilities, "agent capabilities");
    assert.equal(capabilitiesPayload.data, undefined);
    assert.equal(capabilitiesPayload.outputBudget.requestedMaxTokens, 900);
    assert.equal(capabilitiesPayload.summary?.policyManifest?.hiddenToolScope, "profile-gateable-hidden-tools");
    assert.equal(capabilitiesPayload.summary?.policyManifest?.hiddenToolCount, HIDDEN_TOOL_NAMES.length);
    assert.equal((capabilitiesPayload.summary?.policyManifest?.hiddenToolsPreview ?? []).includes("exec.run"), true);

    const unknown = await client.callTool({
      name: "missing.tool",
      arguments: { evidenceLevel: "summary", maxOutputTokens: 300 }
    });
    assert.equal(unknown.isError, true);
    const unknownPayload = parseToolPayload(unknown, "agent unknown tool recovery");
    assert.equal(unknownPayload.error.code, "validation_failed");
    assert.equal(unknownPayload.error.nextAction, "Use capabilities.list or tools/list to inspect supported tools.");
    assert.equal(unknownPayload.outputBudget.requestedMaxTokens, 300);

    const gated = await client.callTool({
      name: "exec.run",
      arguments: { argv: ["whoami"], evidenceLevel: "summary", maxOutputTokens: 800 }
    });
    assert.equal(gated.isError, true);
    const gatedPayload = parseToolPayload(gated, "agent gated tool recovery");
    assert.equal(gatedPayload.error.code, "capability_disabled");
    assert.equal(gatedPayload.evidence.recoverySummary.action, "refresh-plan");
    assert.equal(gatedPayload.evidence.recoverySummary.nextTool, "same-tool");
    assert.equal(gatedPayload.evidence.recoverySummary.nextEvidenceLevel, "summary");
    assert.equal(gatedPayload.evidence.recoverySummary.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC");
    assert.equal(gatedPayload.evidence.recoverySummary.nextInputFeasible, false);
    assert.equal((gatedPayload.evidence.recoverySummary.profileGateProfilesPreview ?? []).includes("dev-auto"), true);

    const provider = await client.callTool({
      name: "provider.health",
      arguments: { providers: ["core"], evidenceLevel: "summary", maxOutputTokens: 900 }
    });
    assert.equal(provider.isError, false);
    const providerPayload = parseToolPayload(provider, "agent provider diagnostics");
    assert.equal(providerPayload.capability, "provider.health");
    assert.equal(providerPayload.evidence.requestedProviderCount, 1);
    assert.deepEqual(providerPayload.evidence.requestedProvidersPreview, ["core"]);

    const stepArgs = {
      goal: "agent integration plan gate",
      reason: "agent decision dry run",
      resolve: {
        kind: "point",
        query: { x: 4, y: 5 },
        guardBounds: { left: 0, top: 0, width: 10, height: 10 }
      },
      action: { type: "preview" },
      budget: { maxSteps: 2, maxScreenshots: 0 }
    };
    const planned = await client.callTool({
      name: "automation.step",
      arguments: { ...stepArgs, dryRun: true, evidenceLevel: "summary", maxOutputTokens: 900 }
    });
    assert.equal(planned.isError, false);
    const plannedPayload = parseToolPayload(planned, "agent plan-first dry run");
    assert.equal(plannedPayload.data, undefined);
    assert.equal(plannedPayload.summary.dryRun, true);
    assert.equal(plannedPayload.summary.recoverySummary.action, "submit-plan");
    assert.equal(plannedPayload.summary.recoverySummary.nextTool, "automation.step");
    assert.equal(plannedPayload.summary.recoverySummary.nextInputPath, "expectedPlanId");
    assert.equal(plannedPayload.summary.recoverySummary.nextInputFeasible, true);
    const expectedPlanId = plannedPayload.summary.recoverySummary.nextInputValue;
    assert.equal(typeof expectedPlanId, "string");

    const accepted = await client.callTool({
      name: "automation.step",
      arguments: {
        ...stepArgs,
        expectedPlanId,
        idempotencyKey: "agent-decision-preview",
        evidenceLevel: "summary",
        maxOutputTokens: 900
      }
    });
    assert.equal(accepted.isError, false);
    const acceptedPayload = parseToolPayload(accepted, "agent accepted plan retry");
    assert.equal(acceptedPayload.summary.planAccepted, true);
    assert.equal(acceptedPayload.evidence.expectedPlanId, expectedPlanId);
    assert.equal(acceptedPayload.evidence.idempotencyKey, "agent-decision-preview");
    assert.equal(acceptedPayload.summary.recoverySummary.action, "none");
    assert.equal(acceptedPayload.summary.stepSummary.runCount, 2);
    assert.deepEqual(acceptedPayload.summary.stepSummary.runTools, ["target.resolve", "target.preview"]);

    log("mcp-agent-decision-smoke-ok", { toolCount: names.length });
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
    const toolsByName = new Map(toolsResult.tools.map((tool) => [tool.name, tool]));
    assert.equal(names.length, DEFAULT_TOOL_NAMES.length + HIDDEN_TOOL_NAMES.length);
    for (const name of HIDDEN_TOOL_NAMES) {
      assert.equal(names.includes(name), true, `${name} should be visible in full-auto MCP stdio`);
    }
    assertToolResultOutputSchema(toolsByName.get("exec.run"), "exec.run");
    assert.equal(toolsByName.get("exec.run")?.annotations?.destructiveHint, true);
    assert.equal(toolsByName.get("exec.run")?._meta?.["windows-control-mcp/capability"], "exec.run");
    assert.equal(toolsByName.get("exec.run")?._meta?.["windows-control-mcp/provider"], "exec");
    assert.equal(toolsByName.get("exec.run")?._meta?.["windows-control-mcp/risk"], "exec");
    assert.equal(toolsByName.get("exec.run")?._meta?.["windows-control-mcp/defaultVisible"], false);
    assert.equal(toolsByName.get("exec.run")?._meta?.["windows-control-mcp/enableEnv"], "WINDOWS_CONTROL_MCP_ENABLE_EXEC");

    const exec = await client.callTool({
      name: "exec.run",
      arguments: { argv: [process.execPath, "-e", "console.log('mcp-full-auto')"], evidenceLevel: "debug" }
    });
    assert.equal(exec.isError, false);
    const payload = JSON.parse(exec.content[0].text);
    assert.deepEqual(exec.structuredContent, payload);
    assert.equal(payload.ok, true);
    assert.equal(payload.evidence.trustedFullAuto, true);
    assert.equal(payload.data.execution.stdout.trim(), "mcp-full-auto");
    assert.equal(exec.structuredContent?.data?.execution?.stdout.trim(), "mcp-full-auto");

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

  let startedPid = null;
  let bodyError = null;
  let stopError = null;
  let stoppedAgain = null;
  try {
    const started = await run("start");
    assert.equal(started.status, "running");
    startedPid = started.info.pid;
    const secondStart = await run("start");
    assert.equal(secondStart.status, "running");
    assert.equal(secondStart.info.pid, started.info.pid, "duplicate agent was started");

    const status = await run("status");
    assert.equal(status.status, "running");
  } catch (error) {
    bodyError = error;
  } finally {
    try {
      stoppedAgain = await run("stop");
    } catch (error) {
      stopError = error;
    }
  }

  if (bodyError) {
    throw bodyError;
  }
  if (stopError) {
    throw stopError;
  }
  assert.equal(stoppedAgain.stopped, true);
  log("agent-lifecycle-smoke-ok", { pid: startedPid });
}

await directRuntimeSmoke();
await mcpStdioSmoke();
await mcpAgentDecisionSmoke();
await mcpStdioFullAutoSmoke();
await agentLifecycleSmoke();
log("smoke-ok");
