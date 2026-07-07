import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

import { loadGoContract } from "./go-contract.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const nativeLauncher = resolve(root, "scripts", "windows-control-mcp-native.cmd");
const {
  defaultToolNames: DEFAULT_TOOL_NAMES,
  hiddenToolNames: HIDDEN_TOOL_NAMES,
  toolErrorCodes: TOOL_ERROR_CODES
} = await loadGoContract();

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

function createGoTransport(env = {}) {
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

async function withGoClient(name, env, fn) {
  const transport = createGoTransport(env);
  const client = new Client({ name, version: "0.1.0" });
  await client.connect(transport);
  try {
    return await fn(client);
  } finally {
    await client.close();
  }
}

async function directRuntimeSmoke() {
  const runtimeDir = await mkdtemp(resolve(tmpdir(), "wcm-smoke-go-"));
  try {
    await withGoClient("windows-control-mcp-smoke", {
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    }, async (client) => {
      const toolsResult = await client.listTools();
      const visible = toolsResult.tools.map((tool) => tool.name);
      assert.deepEqual(visible, [...DEFAULT_TOOL_NAMES], "default tool list changed");

      const hiddenVisible = visible.filter((name) => HIDDEN_TOOL_NAMES.includes(name));
      assert.deepEqual(hiddenVisible, [], "hidden tools leaked into default catalog");

      const hiddenCall = await client.callTool({
        name: "exec.run",
        arguments: { argv: ["whoami"] }
      });
      assert.equal(hiddenCall.isError, true);
      const hiddenPayload = parseToolPayload(hiddenCall, "hidden exec.run");
      assert.equal(hiddenPayload.error?.code, "capability_disabled");

      const health = await client.callTool({ name: "health", arguments: { evidenceLevel: "debug" } });
      assert.equal(health.isError, false);
      const healthPayload = parseToolPayload(health, "health");
      assert.equal(healthPayload.data.agentAutoStart, false);
      assert.equal(healthPayload.data.heavyProvidersStarted, false);

      const observe = await client.callTool({ name: "observe.start", arguments: { ttlMs: 300000, evidenceLevel: "debug" } });
      assert.equal(observe.isError, false);
      const observePayload = parseToolPayload(observe, "observe.start");
      assert.equal(typeof observePayload.data?.sessionId, "string");
      const snapshot = await client.callTool({ name: "observe.snapshot", arguments: { sessionId: observePayload.data.sessionId, evidenceLevel: "debug" } });
      assert.equal(snapshot.isError, false, JSON.stringify(snapshot.content?.[0]?.text ?? ""));
      const snapshotPayload = parseToolPayload(snapshot, "observe.snapshot");
      assert.equal(snapshotPayload.data.sessionId, observePayload.data.sessionId);
      assert.equal(Array.isArray(snapshotPayload.data.knownWindows), true);
      const events = await client.callTool({ name: "observe.events", arguments: { sessionId: observePayload.data.sessionId, cursor: 0, evidenceLevel: "debug" } });
      assert.equal(events.isError, false, JSON.stringify(events.content?.[0]?.text ?? ""));
      const eventsPayload = parseToolPayload(events, "observe.events");
      assert.equal(eventsPayload.data.sessionId, observePayload.data.sessionId);
      assert.equal(typeof eventsPayload.data.nextCursor, "number");
      await client.callTool({ name: "observe.stop", arguments: { sessionId: observePayload.data.sessionId, evidenceLevel: "debug" } });

      const point = await client.callTool({
        name: "target.resolve",
        arguments: {
          kind: "point",
          query: { x: 4, y: 5 },
          guardBounds: { left: 0, top: 0, width: 10, height: 10 },
          evidenceLevel: "debug"
        }
      });
      assert.equal(point.isError, false);
      const pointPayload = parseToolPayload(point, "target.resolve point");
      assert.equal(pointPayload.data?.actionEligible, false);

      const click = await client.callTool({
        name: "action.click",
        arguments: { targetId: pointPayload.data.targetId, evidenceLevel: "debug" }
      });
      assert.equal(click.isError, true);
      const clickPayload = parseToolPayload(click, "action.click point");
      assert.equal(clickPayload.error?.code, "intrusive_fallback_required");

      const step = await client.callTool({
        name: "automation.step",
        arguments: {
          resolve: {
            kind: "point",
            query: { x: 4, y: 5 },
            guardBounds: { left: 0, top: 0, width: 10, height: 10 }
          },
          action: { type: "preview" },
          evidenceLevel: "debug"
        }
      });
      assert.equal(step.isError, false, JSON.stringify(step.content?.[0]?.text ?? ""));
      const stepPayload = parseToolPayload(step, "automation.step preview");
      assert.equal(stepPayload.data.resolvedTarget.route, "guarded-point");
      assert.deepEqual(stepPayload.data.stepResults.map((item) => item.tool), ["target.resolve", "target.preview"]);
      assert.equal(stepPayload.data.auditRequired, false);
      assert.equal(stepPayload.data.budget.plannedSteps, 2);
      assert.equal(stepPayload.data.budget.plannedScreenshots, 0);
      assert.equal(stepPayload.data.policyClassification.level, "observe-only");
      assert.equal(stepPayload.evidence.auditPath, undefined);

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
          budget: { maxSteps: 3, maxScreenshots: 0 },
          evidenceLevel: "debug"
        }
      });
      assert.equal(plan.isError, false, JSON.stringify(plan.content?.[0]?.text ?? ""));
      const planPayload = parseToolPayload(plan, "automation.step dryRun");
      assert.equal(planPayload.data.dryRun, true);
      assert.equal(typeof planPayload.data.planId, "string");
      assert.equal(planPayload.data.planAccepted, true);
      assert.deepEqual(planPayload.data.plannedStepResults.map((item) => item.tool), ["target.resolve", "action.click", "target.preview"]);
      assert.deepEqual(planPayload.data.stepResults, []);
      assert.equal(planPayload.evidence.auditPath, undefined);

      log("runtime-smoke-ok", { toolCount: visible.length });
    });
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
}

async function mcpStdioSmoke() {
  const runtimeDir = await mkdtemp(resolve(tmpdir(), "wcm-smoke-stdio-"));
  const client = new Client({ name: "windows-control-mcp-smoke", version: "0.1.0" });
  try {
    await client.connect(createGoTransport({
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
      WINDOWS_CONTROL_MCP_ENABLE_EXEC: undefined
    }));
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
    assert.equal(typeof invalidArgsPayload.evidence.validationReason, "string"); // validationReason
    assert.equal(invalidArgsPayload.evidence.kind, "");
    assert.equal(invalidArgsPayload.evidence.nativeStatus, "partial-target-resolver");
    assert.equal(invalidArgsPayload.error.nextAction, "Fix the reported input path and retry the tool call.");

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
    assert.equal(stepPayload.summary.resolvedTarget.route, "guarded-point");
    assert.equal(stepPayload.summary.actionResult.route, "guarded-point");
    assert.equal(stepPayload.summary.actionResult.type, "preview");
    assert.equal(stepPayload.summary.resolvedTarget.actionEligible, false);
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
    assert.equal(planPayload.summary.plannedStepResultsCount, 3);
    assert.equal(planPayload.summary.stepResultsCount, 0);
    assert.deepEqual(planPayload.summary.stepSummary.plannedToolsPreview, ["target.resolve", "action.click", "target.preview"]);
    assert.equal(planPayload.summary.stepSummary.runCount, 0);
    assert.deepEqual(planPayload.summary.stepSummary.runToolsPreview, []);
    assert.equal(planPayload.evidence.auditPath, undefined);
    assert.equal(stepPayload.evidence.auditPath, undefined);
    log("mcp-stdio-smoke-ok", { toolCount: names.length });
  } finally {
    await client.close();
    await rm(runtimeDir, { recursive: true, force: true });
  }
}

async function mcpAgentDecisionSmoke() {
  const runtimeDir = await mkdtemp(resolve(tmpdir(), "wcm-smoke-agent-"));
  const client = new Client({ name: "windows-control-mcp-agent-decision-smoke", version: "0.1.0" });
  try {
    await client.connect(createGoTransport({
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
      WINDOWS_CONTROL_MCP_ENABLE_EXEC: undefined,
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: undefined
    }));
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
    assert.equal(providerPayload.summary.requestedProviderCount, 1);
    assert.deepEqual(providerPayload.evidence.requestedPreview, ["core"]);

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
    assert.deepEqual(acceptedPayload.summary.stepSummary.runToolsPreview, ["target.resolve", "target.preview"]);

    log("mcp-agent-decision-smoke-ok", { toolCount: names.length });
  } finally {
    await client.close();
    await rm(runtimeDir, { recursive: true, force: true });
  }
}

async function mcpStdioFullAutoSmoke() {
  const runtimeDir = await mkdtemp(resolve(tmpdir(), "wcm-stdio-full-auto-"));
  const client = new Client({ name: "windows-control-mcp-full-auto-smoke", version: "0.1.0" });
  try {
    await client.connect(createGoTransport({
      WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    }));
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
  const cliPath = resolve(root, "scripts", "windows-control-agent-native.cmd");
  const runtimeDir = resolve(root, ".tmp-smoke-runtime");
  const env = { ...process.env, WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir, WINDOWS_CONTROL_MCP_AGENT_PORT: "43129" };

  const run = async (command) => {
    const child = spawn("cmd.exe", ["/d", "/s", "/c", cliPath, command], { cwd: root, env, windowsHide: true });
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
