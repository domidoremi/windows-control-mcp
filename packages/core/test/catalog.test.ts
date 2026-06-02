import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { join } from "node:path";
import { tmpdir } from "node:os";
import test from "node:test";

import {
  DEFAULT_TOOL_NAMES,
  HIDDEN_TOOL_NAMES,
  HostExecProbeError,
  TOOL_BY_NAME,
  WORKFLOW_ALLOWLIST,
  WORKFLOW_MAX_STEPS,
  WindowsControlRuntime,
  auditRecordMatches,
  auditRecordOutcome,
  auditRecordPlanId,
  auditRecordSummaryString,
  applyWorkflowRecoveryPatches,
  applyEvidenceLevel,
  automationFailureRetryClass,
  automationRecoveryState,
  compactAuditRecord,
  currentWorkflowRecoveryPatchEvidence,
  createProviderHealthBaseStatuses,
  createWindowsHostProviderStatus,
  evaluateAutomationVerification,
  isRecoveryPatchValue,
  isSafeAuditId,
  isWorkflowArgumentInputPath,
  listEnvGatedToolNames,
  parseWorkflowRecoveryPatches,
  preflightAuditSummary,
  preflightExecutionSummary,
  preflightPlanSummary,
  preflightRecoverySummary,
  providerHealthRecoveryHint,
  providerHealthTargets,
  recoveryNextEvidenceLevel,
  recoveryNextTool,
  recoveryRetryClass,
  requiredIntrusiveImpact,
  retryDelayMsFromEvidence,
  resolveAutomationProfile,
  runHostExecProbe,
  storedWorkflowRecoveryPatchEvidence,
  summarizeProviderHealth,
  summarizeVerificationEvaluation,
  targetRefinementInputPaths,
  windowsHostActionFailure,
  windowsHostActionSuccessEvidence,
  windowsHostErrorEvidence,
  windowsHostStatusEvidence,
  windowsHostStatusFromCode,
  windowsHostStatusFromTransportError,
  workflowInnerRecoveryHints,
  workflowAuditSummary,
  workflowExecutionSummary,
  workflowInputPath,
  workflowRecoveryInputPatch,
  workflowRecoveryPatchProvenance,
  workflowRecoveryPatchSummary,
  workflowRecoverySummary,
  workflowRecoveryState,
  workflowStepEvidence,
  withWindowsHostStatus
} from "../src/index.js";
import type { ProviderStatus, ToolResult } from "../src/index.js";

function encodeWsFrame(text: string): Buffer {
  const payload = Buffer.from(text, "utf8");
  if (payload.length < 126) {
    return Buffer.concat([Buffer.from([0x81, payload.length]), payload]);
  }
  if (payload.length <= 0xffff) {
    const header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 126;
    header.writeUInt16BE(payload.length, 2);
    return Buffer.concat([header, payload]);
  }
  throw new Error("Mock websocket response is too large.");
}

function decodeWsFrame(buffer: Buffer): { opcode: number; text: string } {
  const opcode = buffer[0] & 0x0f;
  const masked = (buffer[1] & 0x80) !== 0;
  let length = buffer[1] & 0x7f;
  let offset = 2;
  if (length === 126) {
    length = buffer.readUInt16BE(offset);
    offset += 2;
  }
  if (length === 127) {
    throw new Error("Mock websocket does not support 64-bit frames.");
  }
  let payload = buffer.subarray(offset, offset + length);
  if (masked) {
    const mask = buffer.subarray(offset, offset + 4);
    offset += 4;
    payload = buffer.subarray(offset, offset + length);
    payload = Buffer.from(payload.map((byte, index) => byte ^ mask[index % 4]));
  }
  return { opcode, text: payload.toString("utf8") };
}

async function withMockCdp<T>(
  pagesForList: () => Array<Record<string, unknown>>,
  run: (endpoint: string) => Promise<T>
): Promise<T> {
  const server = createServer((request, response) => {
    const port = (server.address() as { port: number }).port;
    if (request.url === "/json/version") {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify({ Browser: "MockChrome/1.0", "Protocol-Version": "1.3" }));
      return;
    }
    if (request.url === "/json/list") {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify(pagesForList().map((page) => ({
        type: "page",
        title: "Mock Page",
        url: "https://example.test/",
        ...page,
        webSocketDebuggerUrl: page.webSocketDebuggerUrl ?? `ws://127.0.0.1:${port}/devtools/page/${page.id}`
      }))));
      return;
    }
    response.writeHead(404);
    response.end();
  });

  server.on("upgrade", (request, socket) => {
    const key = request.headers["sec-websocket-key"];
    const accept = createHash("sha1")
      .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.write([
      "HTTP/1.1 101 Switching Protocols",
      "Upgrade: websocket",
      "Connection: Upgrade",
      `Sec-WebSocket-Accept: ${accept}`,
      "",
      ""
    ].join("\r\n"));

    socket.on("data", (chunk) => {
      const frame = decodeWsFrame(chunk);
      if (frame.opcode === 8) {
        socket.end(Buffer.from([0x88, 0x00]));
        return;
      }
      if (frame.opcode !== 1 || frame.text.length === 0) {
        return;
      }
      const message = JSON.parse(frame.text) as { id: number; method?: string; params?: { expression?: string } };
      if (message.method === "Page.captureScreenshot") {
        socket.write(encodeWsFrame(JSON.stringify({
          id: message.id,
          result: { data: Buffer.from("mock-png").toString("base64") }
        })));
        return;
      }
      const expression = message.params?.expression ?? "";
      if (expression.includes('action: "setValue"')) {
        socket.write(encodeWsFrame(JSON.stringify({
          id: message.id,
          result: {
            result: {
              value: {
                ok: true,
                action: "setValue",
                valueLength: 5,
                bounds: { left: 10, top: 20, width: 80, height: 24 }
              }
            }
          }
        })));
        return;
      }
      if (expression.includes('action: "select"')) {
        socket.write(encodeWsFrame(JSON.stringify({
          id: message.id,
          result: {
            result: {
              value: {
                ok: true,
                action: "select",
                selectedIndex: 1,
                optionCount: 3,
                valueLength: 4,
                bounds: { left: 10, top: 20, width: 80, height: 24 }
              }
            }
          }
        })));
        return;
      }
      socket.write(encodeWsFrame(JSON.stringify({
        id: message.id,
        result: {
          result: {
            value: {
              found: true,
              tagName: "BUTTON",
              id: "save",
              role: "button",
              name: "Save",
              bounds: { left: 10, top: 20, width: 80, height: 24 },
              href: null
            }
          }
        }
      })));
    });
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const port = (server.address() as { port: number }).port;
    return await run(`http://127.0.0.1:${port}`);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}

test("default tools list is exact and ordered", () => {
  const runtime = new WindowsControlRuntime({});
  assert.deepEqual(runtime.listTools().map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);
  assert.equal(DEFAULT_TOOL_NAMES.length, 16);
  assert.equal(DEFAULT_TOOL_NAMES[7], "automation.step");
  assert.equal(WORKFLOW_MAX_STEPS, 20);
  assert.equal(WORKFLOW_ALLOWLIST.has("health"), true);
  assert.equal(WORKFLOW_ALLOWLIST.has("window.restore"), true);
  assert.equal(WORKFLOW_ALLOWLIST.has("pointer.click"), true);
  assert.equal(WORKFLOW_ALLOWLIST.has("exec.run"), true);
  assert.equal(WORKFLOW_ALLOWLIST.has("workflow.run"), false);
});

test("hidden tools are not visible by default", () => {
  const runtime = new WindowsControlRuntime({});
  const visible = new Set(runtime.listTools().map((tool) => tool.name));
  for (const name of HIDDEN_TOOL_NAMES) {
    assert.equal(visible.has(name), false, `${name} should be hidden`);
  }
});

test("optional semantic action schemas expose host timeout controls", () => {
  for (const name of ["action.setValue", "action.select"]) {
    const tool = TOOL_BY_NAME.get(name);
    assert.equal(Boolean(tool), true);
    const properties = tool?.inputSchema.properties as Record<string, unknown>;
    const timeout = properties.timeoutMs as { type?: string; minimum?: number; maximum?: number; default?: number };
    assert.equal(timeout.type, "number");
    assert.equal(timeout.minimum, 50);
    assert.equal(timeout.maximum, 5000);
    assert.equal(timeout.default, 800);
  }
});

test("hidden tool direct call returns capability_disabled", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("exec.run", { argv: ["whoami"] });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "capability_disabled");
  const planSummary = result.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string; recommendedAction?: string; policyLevel?: string; plannedSteps?: number; plannedTools?: string[] };
  assert.equal(planSummary.status, "plan-blocked");
  assert.equal(planSummary.readyToRun, false);
  assert.equal(planSummary.willExecute, false);
  assert.equal(planSummary.blockedReason, "capability");
  assert.equal(planSummary.recommendedAction, "enable-capability");
  assert.equal(planSummary.policyLevel, "exec");
  assert.equal(planSummary.plannedSteps, 0);
  assert.deepEqual(planSummary.plannedTools, ["exec.run"]);
  const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-plan-blocked");
  assert.equal(auditSummary.required, false);
  assert.equal(auditSummary.willWrite, false);
  assert.equal(auditSummary.written, false);
  assert.equal(auditSummary.reason, "capability_disabled");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; nextTool?: string; nextEvidenceLevel?: string; retryable?: boolean; reason?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "refresh-plan");
  assert.equal(recoverySummary.nextTool, "same-tool");
  assert.equal(recoverySummary.nextEvidenceLevel, "summary");
  assert.equal(recoverySummary.retryable, true);
  assert.equal(recoverySummary.reason, "capability_disabled");
  assert.equal(recoverySummary.nextPlanRequired, true);
  assert.equal(recoverySummary.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC");
  assert.equal(recoverySummary.nextInputValue, "1");
  assert.equal(recoverySummary.nextInputFeasible, false);
  assert.equal(recoverySummary.nextRetryClass, "plan-refresh");
  const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.failedStep, "exec.run");
  assert.equal(executionSummary.errorCode, "capability_disabled");
});

test("evidence levels expose output budget estimates", () => {
  const baseResult = {
    ok: true,
    capability: "unit.output-budget",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-output-budget",
    stalenessMs: null,
    warnings: Array.from({ length: 6 }, (_, index) => `warning-${index}-${"w".repeat(120)}`),
    evidence: {
      reason: "r".repeat(240),
      planSummary: {
        status: "ready",
        plannedTools: Array.from({ length: 10 }, (_, index) => `tool.${index}.${"t".repeat(80)}`)
      }
    },
    data: {
      name: "output-budget-unit",
      windows: Array.from({ length: 8 }, (_, index) => ({
        processId: index + 1,
        processName: `app-${index}`,
        title: `Window ${index} ${"x".repeat(200)}`
      })),
      payload: { secretSelector: "#raw-value" }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const standard = applyEvidenceLevel(baseResult, "standard");
  const debug = applyEvidenceLevel(baseResult, "debug");

  assert.equal(summary.outputBudget?.evidenceLevel, "summary");
  assert.equal(summary.outputBudget?.estimateMethod, "utf8-json-bytes-div-4");
  assert.equal(summary.outputBudget?.dataIncluded, false);
  assert.equal(summary.outputBudget?.warningCount, 6);
  assert.equal(summary.outputBudget?.estimatedTokens, Math.ceil((summary.outputBudget?.payloadBytes ?? 0) / 4));
  assert.equal(summary.data, undefined);
  assert.equal(summary.outputBudget?.dataBytes, 0);
  assert.equal(summary.outputBudget?.errorBytes, 0);
  assert.equal(typeof summary.outputBudget?.summaryBytes, "number");
  assert.equal(typeof summary.outputBudget?.evidenceBytes, "number");
  assert.equal(typeof summary.outputBudget?.warningBytes, "number");
  assert.equal(summary.outputBudget?.status, "not-requested");
  assert.equal(summary.outputBudget?.recommendedEvidenceLevel, "summary");
  assert.equal(summary.outputBudget?.canReduceEvidenceLevel, false);
  assert.equal(summary.outputBudget?.minimumEvidenceLevelReached, false);
  assert.equal((summary.outputBudget?.payloadBytes ?? 0) < Buffer.byteLength(JSON.stringify(summary), "utf8"), true);

  assert.equal(standard.outputBudget?.evidenceLevel, "standard");
  assert.equal(standard.outputBudget?.dataIncluded, true);
  assert.equal(debug.outputBudget?.evidenceLevel, "debug");
  assert.equal(debug.outputBudget?.dataIncluded, true);
  assert.equal((summary.outputBudget?.estimatedTokens ?? 0) < (standard.outputBudget?.estimatedTokens ?? 0), true);
  assert.equal((summary.outputBudget?.estimatedTokens ?? 0) < (debug.outputBudget?.estimatedTokens ?? 0), true);

  const overBudgetDebug = applyEvidenceLevel(baseResult, "debug", 1);
  assert.equal(overBudgetDebug.outputBudget?.requestedMaxTokens, 1);
  assert.equal(overBudgetDebug.outputBudget?.status, "over-budget");
  assert.equal(overBudgetDebug.outputBudget?.recommendedEvidenceLevel, "standard");
  assert.equal(overBudgetDebug.outputBudget?.canReduceEvidenceLevel, true);
  assert.equal(overBudgetDebug.outputBudget?.minimumEvidenceLevelReached, false);
  assert.equal(overBudgetDebug.data?.name, "output-budget-unit");

  const overBudgetStandard = applyEvidenceLevel(baseResult, "standard", 1);
  assert.equal(overBudgetStandard.outputBudget?.requestedMaxTokens, 1);
  assert.equal(overBudgetStandard.outputBudget?.status, "over-budget");
  assert.equal(overBudgetStandard.outputBudget?.recommendedEvidenceLevel, "summary");
  assert.equal(overBudgetStandard.outputBudget?.canReduceEvidenceLevel, true);
  assert.equal(overBudgetStandard.outputBudget?.minimumEvidenceLevelReached, false);

  const overBudgetSummary = applyEvidenceLevel(baseResult, "summary", 1);
  assert.equal(overBudgetSummary.outputBudget?.requestedMaxTokens, 1);
  assert.equal(overBudgetSummary.outputBudget?.status, "over-budget");
  assert.equal(overBudgetSummary.outputBudget?.recommendedEvidenceLevel, "summary");
  assert.equal(overBudgetSummary.outputBudget?.canReduceEvidenceLevel, false);
  assert.equal(overBudgetSummary.outputBudget?.minimumEvidenceLevelReached, true);
  assert.equal(overBudgetSummary.data, undefined);

  const withinBudgetSummary = applyEvidenceLevel(baseResult, "summary", (summary.outputBudget?.estimatedTokens ?? 0) + 100);
  assert.equal(withinBudgetSummary.outputBudget?.status, "within-budget");
  assert.equal(withinBudgetSummary.outputBudget?.recommendedEvidenceLevel, "summary");
  assert.equal(withinBudgetSummary.outputBudget?.canReduceEvidenceLevel, false);
  assert.equal(withinBudgetSummary.outputBudget?.minimumEvidenceLevelReached, false);
});

test("summary evidence level bounds window previews", () => {
  const result = applyEvidenceLevel({
    ok: true,
    capability: "desktop.windows",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-window-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      windows: Array.from({ length: 6 }, (_, index) => ({
        processId: index + 100,
        processName: `app-${index}`,
        title: `Window ${index} ${"t".repeat(180)}`,
        handleHash: `hash-${index}`,
        windowState: "normal",
        minimized: false,
        maximized: false,
        visible: true,
        rawHandle: `raw-${index}`,
        bounds: { left: index, top: index, width: 800, height: 600 },
        children: [{ title: "child" }]
      }))
    }
  }, "summary");

  assert.equal(result.data, undefined);
  assert.equal(result.summary?.windowCount, 6);
  const preview = result.summary?.windowsPreview as Array<{ processName?: string; title?: string; titleLength?: number; titlePreview?: string; rawHandle?: string; bounds?: unknown; children?: unknown }>;
  assert.equal(preview.length, 5);
  assert.equal(preview[0].processName, "app-0");
  assert.equal(preview[0].title, undefined);
  assert.equal(preview[0].titleLength, 189);
  assert.equal(preview[0].titlePreview, `Window 0 ${"t".repeat(111)}`);
  assert.equal(preview[0].rawHandle, undefined);
  assert.equal(preview[0].bounds, undefined);
  assert.equal(preview[0].children, undefined);
});

test("summary evidence level bounds active window title", () => {
  const title = `Active ${"a".repeat(180)}`;
  const result = applyEvidenceLevel({
    ok: true,
    capability: "desktop.activeWindow",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-active-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      active: {
        processId: 42,
        processName: "app",
        title,
        handleHash: "hash",
        windowState: "normal",
        minimized: false,
        maximized: false
      }
    }
  }, "summary");

  const active = result.summary?.active as { title?: string; titleLength?: number; titlePreview?: string; processName?: string };
  assert.equal(result.data, undefined);
  assert.equal(active.processName, "app");
  assert.equal(active.title, undefined);
  assert.equal(active.titleLength, title.length);
  assert.equal(active.titlePreview, title.slice(0, 120));
});

test("summary evidence level bounds provider warnings", () => {
  const baseResult = {
    ok: true,
    capability: "core.providers",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-provider-summary",
    stalenessMs: 0,
    warnings: ["one", "two", "three", "four", "five"],
    evidence: {},
    data: {
      providers: [
        {
          provider: "alpha",
          status: "warning",
          latencyMs: 12,
          warnings: ["a", "b", "c", "d", "e"],
          evidence: { verbose: true }
        },
        {
          provider: "bravo",
          status: "ok",
          latencyMs: 13,
          warnings: []
        },
        {
          provider: "charlie",
          status: "ok",
          latencyMs: 14,
          warnings: []
        },
        {
          provider: "delta",
          status: "ok",
          latencyMs: 15,
          warnings: []
        },
        {
          provider: "echo",
          status: "ok",
          latencyMs: 16,
          warnings: []
        }
      ]
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.warningCount, 5);
  assert.deepEqual(summary.warnings, ["one", "two", "three", "four"]);
  assert.equal(summary.data, undefined);
  assert.equal(summary.summary?.providerCount, 5);
  assert.equal(summary.summary?.providers, undefined);
  const providers = summary.summary?.providersPreview as Array<{ warningCount?: number; warnings?: string[]; warningsPreview?: string[]; windowsStatus?: string; evidence?: unknown }>;
  assert.equal(providers.length, 4);
  assert.equal(providers[0].warningCount, 5);
  assert.equal(providers[0].warnings, undefined);
  assert.deepEqual(providers[0].warningsPreview, ["a", "b", "c", "d"]);
  assert.equal(providers[0].windowsStatus, undefined);
  assert.equal(providers[0].evidence, undefined);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.warningCount, 5);
  assert.deepEqual(standard.warnings, ["one", "two", "three", "four", "five"]);
  assert.equal((standard.data?.providers as Array<{ warnings?: string[] }>).length, 5);
  assert.deepEqual((standard.data?.providers as Array<{ warnings?: string[] }>)[0].warnings, ["a", "b", "c", "d", "e"]);
});

test("summary evidence level exposes compact provider health issue counts", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("provider.health", {});
  assert.equal(result.ok, true);
  assert.equal(Array.isArray(result.data?.providers), true);
  const providers = result.data?.providers as Array<{ provider?: string; status?: string; windowsStatus?: string }>;
  const issueProviders = providers.filter((provider) => provider.status !== "available").map((provider) => provider.provider);
  assert.deepEqual(result.data?.issueProviders, issueProviders);
  assert.equal(result.data?.providerIssueCount, issueProviders.length);
  const actionHints = result.data?.providerActionHints as Array<{ provider?: string; action?: string; inputPath?: string; feasible?: boolean; evidence?: unknown }>;
  assert.equal(Array.isArray(actionHints), true);
  assert.equal(actionHints.length, issueProviders.length);
  assert.deepEqual(actionHints.map((hint) => hint.provider), issueProviders);
  assert.equal(actionHints.every((hint) => typeof hint.action === "string" && typeof hint.inputPath === "string"), true);

  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.data, undefined);
  assert.equal(summary.summary?.providerCount, providers.length);
  assert.equal(summary.summary?.providers, undefined);
  assert.equal(summary.summary?.providerIssueCount, issueProviders.length);
  assert.equal(summary.summary?.providerAvailableCount, providers.filter((provider) => provider.status === "available").length);
  assert.equal(summary.summary?.providerDisabledCount, providers.filter((provider) => provider.status === "disabled").length);
  assert.equal(summary.summary?.providerUnavailableCount, providers.filter((provider) => provider.status === "unavailable").length);
  assert.equal(summary.summary?.providerWarningCount, providers.filter((provider) => provider.status === "warning").length);
  assert.equal(summary.summary?.issueProviders, undefined);
  assert.equal(summary.summary?.issueProviderCount, issueProviders.length);
  assert.deepEqual(summary.summary?.issueProvidersPreview, issueProviders.slice(0, 8));
  assert.equal(summary.summary?.providerActionHints, undefined);
  assert.equal(summary.summary?.providerActionHintCount, actionHints.length);
  const providerPreview = summary.summary?.providersPreview as Array<{ provider?: string; windowsStatus?: string; evidence?: unknown }>;
  const windowsHost = providers.find((provider) => provider.provider === "windows-host");
  const windowsHostPreview = providerPreview.find((provider) => provider.provider === "windows-host");
  assert.equal(typeof windowsHost?.windowsStatus, "string");
  assert.equal(windowsHostPreview?.windowsStatus, windowsHost?.windowsStatus);
  assert.equal(windowsHostPreview?.evidence, undefined);
  const actionHintPreview = summary.summary?.providerActionHintsPreview as Array<{ provider?: string; action?: string; inputPath?: string; feasible?: boolean; evidence?: unknown }>;
  assert.equal(actionHintPreview.length, Math.min(4, actionHints.length));
  assert.equal(actionHintPreview.every((hint) => typeof hint.provider === "string" && typeof hint.action === "string" && typeof hint.inputPath === "string"), true);
  assert.equal(actionHintPreview.every((hint) => hint.feasible === false), true);
  assert.equal(actionHintPreview.every((hint) => hint.evidence === undefined), true);

  const standard = applyEvidenceLevel(result, "standard");
  assert.deepEqual(standard.data?.issueProviders, issueProviders);
  assert.deepEqual(standard.data?.providerActionHints, actionHints);
  assert.equal((standard.data?.providers as unknown[]).length, providers.length);
});

test("provider diagnostics summarize provider.health data and warnings", () => {
  const statuses: ProviderStatus[] = [
    {
      provider: "core",
      status: "available",
      latencyMs: 0,
      warnings: [],
      evidence: {}
    },
    {
      provider: "windows-host",
      status: "warning",
      windowsStatus: "unavailable",
      latencyMs: 0,
      warnings: ["host build missing"],
      evidence: {},
      actionHint: {
        provider: "windows-host",
        action: "build-host-probe",
        inputPath: "WINDOWS_CONTROL_MCP_HOST_TRANSPORT",
        inputValue: "named-pipe",
        feasible: false
      }
    },
    {
      provider: "dom",
      status: "disabled",
      latencyMs: 0,
      warnings: ["dom endpoint missing"],
      evidence: {},
      actionHint: {
        provider: "dom",
        action: "configure-endpoint",
        inputPath: "WINDOWS_CONTROL_MCP_CDP_ENDPOINT",
        inputValue: false,
        feasible: false
      }
    }
  ];

  const all = summarizeProviderHealth(statuses, []);
  assert.deepEqual((all.data.providers as ProviderStatus[]).map((provider) => provider.provider), ["core", "windows-host", "dom"]);
  assert.equal(all.data.requestedProviderCount, 0);
  assert.equal(all.data.unknownRequestedProviderCount, 0);
  assert.equal(all.data.providerAvailableCount, 1);
  assert.equal(all.data.providerIssueCount, 2);
  assert.equal(all.data.providerDisabledCount, 1);
  assert.equal(all.data.providerUnavailableCount, 0);
  assert.equal(all.data.providerWarningCount, 1);
  assert.deepEqual(all.data.issueProviders, ["windows-host", "dom"]);
  assert.deepEqual((all.data.providerActionHints as Array<{ provider?: string }>).map((hint) => hint.provider), ["windows-host", "dom"]);
  assert.deepEqual(all.warnings, ["host build missing", "dom endpoint missing"]);

  const filtered = summarizeProviderHealth(statuses, ["windows-host", "missing-provider"]);
  assert.deepEqual((filtered.data.providers as ProviderStatus[]).map((provider) => provider.provider), ["windows-host"]);
  assert.equal(filtered.data.requestedProviderCount, 2);
  assert.equal(filtered.data.unknownRequestedProviderCount, 1);
  assert.deepEqual(filtered.data.unknownRequestedProviders, ["missing-provider"]);
  assert.equal(filtered.data.providerAvailableCount, 0);
  assert.equal(filtered.data.providerIssueCount, 1);
  assert.equal(filtered.data.providerWarningCount, 1);
  assert.deepEqual(filtered.data.issueProviders, ["windows-host"]);
  assert.deepEqual((filtered.data.providerActionHints as Array<{ provider?: string }>).map((hint) => hint.provider), ["windows-host"]);
  assert.deepEqual(filtered.warnings, ["host build missing", "Unknown requested provider: missing-provider"]);
});

test("provider diagnostics create base provider statuses", () => {
  const maaStatus: ProviderStatus = {
    provider: "maa",
    status: "disabled",
    latencyMs: 0,
    warnings: ["maa disabled"],
    evidence: { configured: false }
  };
  const domStatus: ProviderStatus = {
    provider: "dom",
    status: "unavailable",
    latencyMs: 0,
    warnings: ["dom endpoint missing"],
    evidence: { endpointConfigured: false }
  };

  const statuses = createProviderHealthBaseStatuses({
    env: {
      WINDOWS_CONTROL_MCP_AGENT_PORT: "43210",
      WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "exec-probe"
    },
    hostBuilt: false,
    hostSupported: false,
    maaStatus,
    domStatus,
    pid: 1234,
    platform: "linux"
  });

  assert.deepEqual(statuses.map((status) => status.provider), ["core", "powershell-probe", "agent", "windows-host", "maa", "dom"]);
  assert.deepEqual(statuses[0].evidence, { pid: 1234, adapterOnly: true });
  assert.equal(statuses[1].status, "unavailable");
  assert.deepEqual(statuses[1].warnings, ["PowerShell Windows probes require win32 platform."]);
  assert.deepEqual(statuses[1].evidence, { platform: "linux" });
  assert.equal(statuses[2].status, "disabled");
  assert.deepEqual(statuses[2].warnings, ["MCP adapter does not auto-start the agent."]);
  assert.deepEqual(statuses[2].evidence, { port: 43210 });
  assert.equal(statuses[3].provider, "windows-host");
  assert.equal(statuses[3].status, "warning");
  assert.equal(statuses[3].windowsStatus, "unsupported");
  assert.deepEqual(statuses[3].evidence, {
    transport: "exec-probe",
    windowsStatus: "unsupported"
  });
  assert.equal(statuses[4], maaStatus);
  assert.equal(statuses[5], domStatus);
});

test("provider diagnostics map failures to provider.health inputs", () => {
  assert.deepEqual(providerHealthTargets("windows-host", "action.click", "uia"), ["windows-host"]);
  assert.deepEqual(providerHealthTargets("action-router", "action.click", "point"), ["windows-host", "dom", "maa"]);
  assert.deepEqual(providerHealthTargets("capture-router", "screenshot.capture", "window"), ["windows-host", "dom", "maa"]);
  assert.deepEqual(providerHealthTargets("action-router", "target.resolve", "dom"), ["windows-host", "dom", "maa"]);
  assert.deepEqual(providerHealthTargets("unknown-provider", "target.resolve", "dom"), ["dom"]);
  assert.deepEqual(providerHealthTargets("unknown-provider", "target.resolve", "uia"), ["windows-host"]);
  assert.deepEqual(providerHealthTargets("unknown-provider", "target.resolve", "image"), ["maa"]);
  assert.deepEqual(providerHealthTargets("unknown-provider", "action.click", "point"), []);

  assert.deepEqual(providerHealthRecoveryHint("windows-host", "action.click", "uia"), {
    nextDiagnosticTool: "provider.health",
    nextDiagnosticEvidenceLevel: "summary",
    nextDiagnosticInputPath: "providers",
    nextDiagnosticInputValue: "windows-host",
    nextDiagnosticInputFeasible: true,
    nextDiagnosticProviders: ["windows-host"]
  });
  assert.deepEqual(providerHealthRecoveryHint("action-router", "action.click", "point"), {
    nextDiagnosticTool: "provider.health",
    nextDiagnosticEvidenceLevel: "summary",
    nextDiagnosticInputPath: "providers",
    nextDiagnosticInputValue: null,
    nextDiagnosticInputFeasible: true,
    nextDiagnosticProviders: ["windows-host", "dom", "maa"]
  });
  assert.deepEqual(providerHealthRecoveryHint("unknown-provider", "action.click", "point"), {
    nextDiagnosticTool: "provider.health",
    nextDiagnosticEvidenceLevel: "summary",
    nextDiagnosticInputPath: null,
    nextDiagnosticInputValue: null,
    nextDiagnosticInputFeasible: false,
    nextDiagnosticProviders: []
  });
});

test("runtime decision helpers preserve recovery and preflight contracts", () => {
  assert.equal(recoveryNextTool("none"), null);
  assert.equal(recoveryNextTool("refresh-plan"), "automation.step");
  assert.equal(recoveryNextEvidenceLevel("inspect-step-results"), "standard");
  assert.equal(recoveryNextEvidenceLevel("refresh-plan"), "summary");
  assert.equal(recoveryRetryClass("adjust-budget"), "budget-adjustment");
  assert.equal(recoveryRetryClass("wait-and-retry"), "wait");
  assert.equal(recoveryRetryClass("change-idempotency-key"), "idempotency-refresh");
  assert.equal(recoveryRetryClass("refine-verification"), "input-refinement");
  assert.equal(automationFailureRetryClass("inspect-step-results", "provider_unavailable"), "provider-health");
  assert.equal(automationFailureRetryClass("inspect-step-results", "validation_failed"), "inspect");
  assert.equal(retryDelayMsFromEvidence({ minIntervalMs: 1000, elapsedMs: 250 }), 750);
  assert.equal(retryDelayMsFromEvidence({ minIntervalMs: "1000", elapsedMs: 250 }), null);

  assert.equal(automationRecoveryState("submit-plan", { nextInputFeasible: false }), "refine-tool-input");
  assert.equal(automationRecoveryState("refresh-plan", { nextInputPath: "expectedPlanId", nextInputFeasible: true }), "refresh-plan-id");
  assert.equal(automationRecoveryState("adjust-budget", { nextInputPath: "budget.maxScreenshots" }), "adjust-screenshot-budget");
  assert.equal(automationRecoveryState("wait-and-retry", { retryBudgetHint: "screenshot.throttle" }), "wait-for-screenshot-throttle");
  assert.equal(automationRecoveryState("refine-target", { reason: "stale_target" }), "refine-target-input");
  assert.equal(automationRecoveryState("refine-target", { reason: "intrusive_fallback_required" }), "refine-action-target");
  assert.equal(workflowRecoveryState("refine-target", { nextInputPath: "recoveryPatches" }), "invalid-recovery-patch");
  assert.equal(workflowRecoveryState("refine-target", {}), "refine-workflow-input");

  assert.deepEqual(targetRefinementInputPaths("window-region"), ["resolve.kind", "resolve.bounds", "resolve.query.windowTitle", "resolve.query.className", "action.type"]);
  assert.deepEqual(targetRefinementInputPaths("point"), ["resolve.kind", "resolve.query.x", "resolve.query.y", "resolve.guardBounds", "action.type"]);
  assert.deepEqual(summarizeVerificationEvaluation([
    { name: "route", passed: true },
    { name: "actionProvider", passed: false },
    { name: "", passed: false },
    { passed: false }
  ]), {
    checkCount: 4,
    failedCount: 3,
    failedCheckNames: ["actionProvider"]
  });
  assert.deepEqual(evaluateAutomationVerification({
    expected: {},
    resolvedTarget: { route: "uia", confidence: 0.92, stalenessMs: 10, actionEligible: true },
    verification: {},
    actionType: "preview",
    actionResult: { type: "preview", provider: "uia", route: "uia", captureReliable: false }
  }), {
    status: "not-requested",
    checks: [],
    checkCount: 0,
    failedCount: 0,
    failedCheckNames: []
  });
  assert.deepEqual(evaluateAutomationVerification({
    expected: {
      route: "uia",
      actionEligible: true,
      minConfidence: 0.9,
      maxStalenessMs: 25,
      previewCaptureReliable: false,
      actionType: "preview",
      actionProvider: "uia"
    },
    resolvedTarget: { route: "uia", confidence: 0.92, stalenessMs: 10, actionEligible: true },
    verification: {},
    actionType: "preview",
    actionResult: { type: "preview", provider: "uia", route: "uia", captureReliable: false }
  }).status, "passed");
  const failedVerification = evaluateAutomationVerification({
    expected: {
      route: "dom",
      minConfidence: 0.9,
      screenshotCaptureReliable: true,
      pointerClicked: true,
      valueLength: 5
    },
    resolvedTarget: { route: "uia", confidence: 0.75, stalenessMs: 10, actionEligible: true },
    verification: { screenshot: { captureReliable: false } },
    actionType: "setValue",
    actionResult: { type: "setValue", provider: "uia", route: "uia", pointerClicked: false, valueLength: 4 }
  });
  assert.equal(failedVerification.status, "failed");
  assert.equal(failedVerification.checkCount, 5);
  assert.equal(failedVerification.failedCount, 5);
  assert.deepEqual(failedVerification.failedCheckNames, ["route", "minConfidence", "screenshotCaptureReliable", "pointerClicked", "valueLength"]);

  const focusTool = TOOL_BY_NAME.get("window.focus");
  const pointerClickTool = TOOL_BY_NAME.get("pointer.click");
  const pointerMoveTool = TOOL_BY_NAME.get("pointer.move");
  const inputTypeTool = TOOL_BY_NAME.get("input.type");
  const execTool = TOOL_BY_NAME.get("exec.run");
  assert.ok(focusTool);
  assert.ok(pointerClickTool);
  assert.ok(pointerMoveTool);
  assert.ok(inputTypeTool);
  assert.ok(execTool);
  assert.equal(requiredIntrusiveImpact(focusTool), "foregroundMayChange");
  assert.equal(requiredIntrusiveImpact(pointerClickTool), "pointerClicked");
  assert.equal(requiredIntrusiveImpact(pointerMoveTool), "pointerMoved");
  assert.equal(requiredIntrusiveImpact(inputTypeTool), "keyboardInput");

  assert.deepEqual(preflightPlanSummary(execTool, "capability", "enable-capability"), {
    status: "plan-blocked",
    readyToRun: false,
    willExecute: false,
    blockedReason: "capability",
    recommendedAction: "enable-capability",
    policyLevel: "exec",
    plannedSteps: 0,
    plannedTools: ["exec.run"]
  });
  assert.deepEqual(preflightAuditSummary("capability_disabled"), {
    state: "skipped-plan-blocked",
    required: false,
    willWrite: false,
    written: false,
    reason: "capability_disabled"
  });
  assert.deepEqual(preflightRecoverySummary("refresh-plan", {
    reason: "capability_disabled",
    nextInputPath: "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC",
    nextInputValue: "1",
    nextInputFeasible: false,
    nextRetryClass: "plan-refresh",
    profileGateProfiles: ["system-auto", "dev-auto"]
  }), {
    status: "recommended",
    action: "refresh-plan",
    recoveryState: "refresh-plan",
    nextTool: "same-tool",
    nextEvidenceLevel: "summary",
    retryable: true,
    reason: "capability_disabled",
    nextPlanRequired: true,
    nextRetryClass: "plan-refresh",
    nextInputPath: "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC",
    nextInputValue: "1",
    nextInputFeasible: false,
    profileGateProfiles: ["system-auto", "dev-auto"]
  });
  assert.deepEqual(preflightExecutionSummary(execTool, "capability_disabled"), {
    state: "blocked",
    serial: true,
    plannedSteps: 0,
    stepsRun: 0,
    stoppedAt: null,
    failedStep: "exec.run",
    errorCode: "capability_disabled"
  });

  assert.deepEqual(workflowAuditSummary("written", {
    reason: "success",
    outcome: "success",
    willWrite: true,
    written: true,
    audit: { auditId: "audit_unit" }
  }), {
    state: "written",
    required: true,
    willWrite: true,
    written: true,
    reason: "success",
    outcome: "success",
    auditId: "audit_unit"
  });
  assert.deepEqual(workflowRecoverySummary("inspect-step-results", {
    reason: "target_not_found",
    failedStep: "observe.snapshot"
  }), {
    status: "recommended",
    action: "inspect-step-results",
    recoveryState: "inspect-step-results",
    nextTool: "workflow.run",
    nextEvidenceLevel: "standard",
    retryable: true,
    reason: "target_not_found",
    nextPlanRequired: false,
    nextRetryClass: "inspect",
    failedStep: "observe.snapshot"
  });
  assert.deepEqual(workflowRecoverySummary("none", { retryable: false }), {
    status: "not-needed",
    action: "none",
    recoveryState: "not-needed",
    nextTool: null,
    nextEvidenceLevel: "summary",
    retryable: false,
    reason: null,
    nextPlanRequired: false,
    nextRetryClass: "none"
  });
  assert.deepEqual(workflowExecutionSummary("stopped", 3, {
    stepsRun: 2,
    stoppedAt: 1,
    failedStep: "automation.step",
    failedTraceId: "trace-unit",
    errorCode: "provider_unavailable",
    lastStep: "automation.step"
  }), {
    state: "stopped",
    serial: true,
    plannedSteps: 3,
    stepsRun: 2,
    stoppedAt: 1,
    lastStep: "automation.step",
    failedStep: "automation.step",
    failedTraceId: "trace-unit",
    errorCode: "provider_unavailable"
  });
});

test("workflow recovery patch helpers preserve patch and inner recovery contracts", () => {
  assert.equal(workflowInputPath(2, "resolve.query.selector"), "steps.2.arguments.resolve.query.selector");
  assert.equal(isWorkflowArgumentInputPath("resolve.query.selector"), true);
  assert.equal(isWorkflowArgumentInputPath("env.WINDOWS_CONTROL_MCP_PROFILE"), false);
  assert.equal(isWorkflowArgumentInputPath("external.agent"), false);
  assert.equal(isWorkflowArgumentInputPath("automationProfile"), false);
  assert.equal(isWorkflowArgumentInputPath("providers"), false);
  assert.equal(isWorkflowArgumentInputPath("WINDOWS_CONTROL_MCP_PROFILE"), false);
  assert.equal(isRecoveryPatchValue("alpha"), true);
  assert.equal(isRecoveryPatchValue(3), true);
  assert.equal(isRecoveryPatchValue(false), true);
  assert.equal(isRecoveryPatchValue(null), true);
  assert.equal(isRecoveryPatchValue({ value: "alpha" }), false);

  assert.deepEqual(workflowRecoveryInputPatch(1, "resolve.query.selector", "#save", true), {
    path: "steps.1.arguments.resolve.query.selector",
    value: "#save",
    sourceStepIndex: 1,
    sourceInputPath: "resolve.query.selector"
  });
  assert.equal(workflowRecoveryInputPatch(1, "resolve.query.selector", "#save", false), null);
  assert.equal(workflowRecoveryInputPatch(1, "env.WINDOWS_CONTROL_MCP_PROFILE", "dev-auto", true), null);

  const parsed = parseWorkflowRecoveryPatches([
    { path: "steps.1.arguments.resolve.query.selector", value: "#save" }
  ], 3);
  assert.equal(parsed.requestedCount, 1);
  assert.equal(parsed.error, undefined);
  assert.equal(parsed.patches.length, 1);
  assert.deepEqual(parsed.patches[0], {
    path: "steps.1.arguments.resolve.query.selector",
    stepIndex: 1,
    inputPath: "resolve.query.selector",
    segments: ["resolve", "query", "selector"],
    value: "#save"
  });
  assert.deepEqual(parseWorkflowRecoveryPatches([
    { path: "steps.0.arguments.__proto__.polluted", value: "blocked" }
  ], 1).error, {
    reason: "unsafeRecoveryPatchPath",
    path: "steps.0.arguments.__proto__.polluted",
    index: 0
  });
  assert.deepEqual(parseWorkflowRecoveryPatches([
    { path: "steps.0.arguments.resolve.kind", value: "dom" },
    { path: "steps.0.arguments.resolve.kind", value: "uia" }
  ], 1).error, {
    reason: "duplicateRecoveryPatchPath",
    path: "steps.0.arguments.resolve.kind",
    index: 1
  });

  const originalTargetStep = { tool: "automation.step", arguments: { resolve: { kind: "dom", query: { selector: "#old" } } } };
  const originalSteps = [
    { tool: "health", arguments: { keep: true } },
    originalTargetStep
  ];
  const patched = applyWorkflowRecoveryPatches(originalSteps, parsed.patches) as Array<{ arguments?: { resolve?: { query?: { selector?: string } } } }>;
  assert.equal(patched[1]?.arguments?.resolve?.query?.selector, "#save");
  assert.equal(originalTargetStep.arguments.resolve.query.selector, "#old");

  assert.deepEqual(workflowRecoveryPatchSummary(parsed.patches, parsed.requestedCount), {
    recoveryPatchState: "complete",
    recoveryPatchCount: 1,
    recoveryPatchAppliedCount: 1,
    recoveryPatchUnappliedCount: 0,
    recoveryPatchRejectedCount: 0,
    recoveryPatchComplete: true,
    recoveryPatchPaths: ["steps.1.arguments.resolve.query.selector"]
  });
  assert.deepEqual(workflowRecoveryPatchSummary([], 1, {
    reason: "invalidRecoveryPatchValue",
    path: "steps.0.arguments.resolve.kind",
    index: 0
  }), {
    recoveryPatchState: "rejected",
    recoveryPatchCount: 1,
    recoveryPatchAppliedCount: 0,
    recoveryPatchUnappliedCount: 1,
    recoveryPatchRejectedCount: 1,
    recoveryPatchComplete: false,
    recoveryPatchRejectedReason: "invalidRecoveryPatchValue",
    recoveryPatchRejectedPath: "steps.0.arguments.resolve.kind",
    recoveryPatchRejectedIndex: 0
  });
  assert.deepEqual(workflowRecoveryPatchProvenance({ recoveryPatchSourceAuditId: "audit_1" }, true), {
    recoveryPatchSourceAuditId: "audit_1"
  });
  assert.deepEqual(workflowRecoveryPatchProvenance({ recoveryPatchSourceAuditId: "audit_1" }, false), {});

  const storedEvidenceSource = {
    recoveryPatchCount: 2,
    recoveryPatchAppliedCount: 1,
    recoveryPatchUnappliedCount: 1,
    recoveryPatchComplete: false,
    recoveryPatchRejectedCount: 1,
    recoveryPatchRejectedIndex: 0,
    recoveryPatchRejectedPath: "steps.0.arguments.resolve.kind",
    recoveryPatchRejectedReason: "invalidRecoveryPatchValue",
    recoveryPatchState: "partial",
    recoveryPatchSourceAuditId: "audit_1",
    recoveryPatchPaths: ["steps.0.arguments.resolve.kind", "steps.1.arguments.resolve.query.selector"],
    rawStepResults: [{ traceId: "hidden" }]
  };
  assert.deepEqual(storedWorkflowRecoveryPatchEvidence(storedEvidenceSource), {
    recoveryPatchCount: 2,
    recoveryPatchAppliedCount: 1,
    recoveryPatchUnappliedCount: 1,
    recoveryPatchComplete: false,
    recoveryPatchRejectedCount: 1,
    recoveryPatchRejectedIndex: 0,
    recoveryPatchRejectedPath: "steps.0.arguments.resolve.kind",
    recoveryPatchRejectedReason: "invalidRecoveryPatchValue",
    recoveryPatchState: "partial",
    recoveryPatchSourceAuditId: "audit_1",
    recoveryPatchPaths: ["steps.0.arguments.resolve.kind", "steps.1.arguments.resolve.query.selector"]
  });
  assert.deepEqual(currentWorkflowRecoveryPatchEvidence(storedEvidenceSource), {
    currentRecoveryPatchCount: 2,
    currentRecoveryPatchAppliedCount: 1,
    currentRecoveryPatchUnappliedCount: 1,
    currentRecoveryPatchComplete: false,
    currentRecoveryPatchRejectedCount: 1,
    currentRecoveryPatchRejectedIndex: 0,
    currentRecoveryPatchRejectedPath: "steps.0.arguments.resolve.kind",
    currentRecoveryPatchRejectedReason: "invalidRecoveryPatchValue",
    currentRecoveryPatchState: "partial",
    currentRecoveryPatchSourceAuditId: "audit_1",
    currentRecoveryPatchPaths: ["steps.0.arguments.resolve.kind", "steps.1.arguments.resolve.query.selector"]
  });

  const innerResult: ToolResult = {
    ok: false,
    capability: "automation.step",
    provider: "core",
    durationMs: 1,
    traceId: "trace-inner-recovery",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      recoverySummary: {
        status: "recommended",
        action: "refine-target",
        recoveryState: "refine-target-input",
        nextTool: "automation.step",
        nextEvidenceLevel: "summary",
        retryable: true,
        reason: "target_not_found",
        nextPlanRequired: true,
        nextInputPath: "resolve.query.selector",
        nextInputValue: "#save",
        nextInputFeasible: true,
        nextInputPaths: ["resolve.query.selector", "env.WINDOWS_CONTROL_MCP_PROFILE"],
        nextDiagnosticProviders: ["dom", "windows-host", "maa", "extra", "ignored"],
        failedStep: "target.resolve",
        rawStepResults: [{ traceId: "not-copied" }]
      }
    },
    error: {
      code: "target_not_found",
      message: "Target missing.",
      capability: "automation.step",
      provider: "core",
      recoverable: true,
      nextAction: "Refine target."
    }
  };
  assert.deepEqual(workflowInnerRecoveryHints(innerResult, 2), {
    innerRecoveryStatus: "recommended",
    innerRecoveryAction: "refine-target",
    innerRecoveryState: "refine-target-input",
    innerRecoveryNextTool: "automation.step",
    innerRecoveryNextEvidenceLevel: "summary",
    innerRecoveryRetryable: true,
    innerRecoveryReason: "target_not_found",
    innerRecoveryNextPlanRequired: true,
    innerRecoveryNextInputPath: "resolve.query.selector",
    innerRecoveryNextInputValue: "#save",
    innerRecoveryNextInputFeasible: true,
    innerRecoveryFailedStep: "target.resolve",
    innerRecoveryNextInputPaths: ["resolve.query.selector", "env.WINDOWS_CONTROL_MCP_PROFILE"],
    innerRecoveryWorkflowInputPaths: ["steps.2.arguments.resolve.query.selector"],
    innerRecoveryWorkflowInputFeasible: true,
    innerRecoveryWorkflowInputPath: "steps.2.arguments.resolve.query.selector",
    innerRecoveryWorkflowInputValue: "#save",
    innerRecoveryWorkflowInputPatchReady: true,
    innerRecoveryWorkflowInputPatches: [{
      path: "steps.2.arguments.resolve.query.selector",
      value: "#save",
      sourceStepIndex: 2,
      sourceInputPath: "resolve.query.selector"
    }],
    innerRecoveryNextDiagnosticProviders: ["dom", "windows-host", "maa", "extra"]
  });
});

test("audit record helpers preserve query filtering and compact output contracts", () => {
  const record = {
    id: "audit_unit",
    createdAt: "2026-06-02T00:00:00.000Z",
    action: "workflow.run",
    capability: "workflow.run",
    profile: "system-auto",
    reason: "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
    summary: {
      planId: "plan_unit",
      expectedPlanId: "plan_expected",
      idempotencyKey: "idem_unit",
      sourceAuditId: "audit_source",
      recoveryPatchSourceAuditId: "audit_recovery",
      planAccepted: true,
      stepsRun: 2,
      stoppedAt: 1,
      errorCode: "validation_failed",
      exitCode: 1,
      timedOut: false,
      stdoutBytes: 10,
      stderrBytes: 5,
      shell: false,
      auditSummary: {
        reason: "failure",
        outcome: "failure"
      },
      rawStepResults: [{ traceId: "hidden" }]
    }
  };

  assert.equal(isSafeAuditId("audit_abc-123_X"), true);
  assert.equal(isSafeAuditId("audit_../bad"), false);
  assert.equal(auditRecordOutcome(record), "failure");
  assert.equal(auditRecordOutcome({ summary: { exitCode: 0 } }), "success");
  assert.equal(auditRecordOutcome({ summary: { exitCode: 2 } }), "failure");
  assert.equal(auditRecordOutcome({ summary: { errorCode: "provider_unavailable" } }), "failure");
  assert.equal(auditRecordOutcome({ summary: {} }), "unknown");
  assert.equal(auditRecordPlanId(record), "plan_unit");
  assert.equal(auditRecordSummaryString(record, "idempotencyKey"), "idem_unit");

  const baseFilters = {
    auditId: "",
    planId: "",
    idempotencyKey: "",
    sourceAuditId: "",
    recoveryPatchSourceAuditId: "",
    action: "",
    outcome: "",
    sinceMs: null
  };
  assert.equal(auditRecordMatches(record, baseFilters), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, auditId: "audit_unit" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, auditId: "audit_other" }), false);
  assert.equal(auditRecordMatches(record, { ...baseFilters, planId: "plan_unit" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, idempotencyKey: "idem_unit" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, sourceAuditId: "audit_source" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, recoveryPatchSourceAuditId: "audit_recovery" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, action: "workflow.run" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, outcome: "failure" }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, outcome: "success" }), false);
  assert.equal(auditRecordMatches(record, { ...baseFilters, sinceMs: Date.parse("2026-06-01T00:00:00.000Z") }), true);
  assert.equal(auditRecordMatches(record, { ...baseFilters, sinceMs: Date.parse("2026-06-03T00:00:00.000Z") }), false);
  assert.equal(auditRecordMatches({ ...record, createdAt: "not-a-date" }, { ...baseFilters, sinceMs: Date.parse("2026-06-01T00:00:00.000Z") }), false);

  const compact = compactAuditRecord(record, false);
  assert.deepEqual(compact, {
    auditId: "audit_unit",
    createdAt: "2026-06-02T00:00:00.000Z",
    action: "workflow.run",
    capability: "workflow.run",
    profile: "system-auto",
    outcome: "failure",
    planId: "plan_unit",
    expectedPlanId: "plan_expected",
    idempotencyKey: "idem_unit",
    sourceAuditId: "audit_source",
    recoveryPatchSourceAuditId: "audit_recovery",
    planAccepted: true,
    stepsRun: 2,
    stoppedAt: 1,
    errorCode: "validation_failed",
    exitCode: 1,
    timedOut: false,
    stdoutBytes: 10,
    stderrBytes: 5,
    shell: false,
    auditReason: "failure",
    reasonLength: 104,
    reasonPreview: "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzab"
  });
  assert.equal("summary" in compact, false);
  const compactWithSummary = compactAuditRecord(record, true);
  assert.deepEqual(compactWithSummary.summary, record.summary);
});

test("host exec-probe unavailable payload exposes windows host status", async () => {
  await assert.rejects(
    runHostExecProbe("health", [], {
      WINDOWS_CONTROL_MCP_HOST_DLL: join(tmpdir(), "windows-control-mcp-missing-host.dll")
    }),
    (error) => {
      assert.equal(error instanceof HostExecProbeError, true);
      const hostError = error as HostExecProbeError;
      assert.equal(hostError.code, "provider_unavailable");
      assert.equal(hostError.payload.windowsStatus, "unavailable");
      assert.equal(hostError.payload.hostTransportFailure, true);
      assert.equal(typeof hostError.payload.windowsStatusReason, "string");
      return true;
    }
  );
});

test("windows host status helpers normalize diagnostics payloads", () => {
  assert.equal(windowsHostStatusFromCode("permission_boundary"), "permission_denied");
  assert.equal(windowsHostStatusFromCode("validation_failed"), "unsupported");
  assert.equal(windowsHostStatusFromCode("target_not_found"), "available");
  assert.equal(windowsHostStatusFromTransportError(new Error("Named pipe is not running.")), "host_unreachable");
  assert.equal(windowsHostStatusFromTransportError(new Error("Timed out connecting to Windows host.")), "timeout");

  assert.deepEqual(withWindowsHostStatus({ ok: false, code: "validation_failed" }), {
    ok: false,
    code: "validation_failed",
    windowsStatus: "unsupported"
  });
  assert.deepEqual(windowsHostStatusEvidence({
    windowsStatus: "permission_denied",
    windowsStatusReason: "Windows rejected foreground activation."
  }), {
    windowsStatus: "permission_denied",
    windowsStatusReason: "Windows rejected foreground activation."
  });
  assert.deepEqual(windowsHostErrorEvidence(new HostExecProbeError("provider_unavailable", "Host missing.", {
    ok: false,
    code: "provider_unavailable",
    windowsStatus: "unavailable",
    windowsStatusReason: "Host missing."
  })), {
    ok: false,
    code: "provider_unavailable",
    windowsStatus: "unavailable",
    windowsStatusReason: "Host missing."
  });

  const providerStatus = createWindowsHostProviderStatus({
    env: { WINDOWS_CONTROL_MCP_HOST_TRANSPORT: "exec-probe" },
    hostBuilt: false,
    hostSupported: true
  });
  assert.equal(providerStatus.provider, "windows-host");
  assert.equal(providerStatus.status, "warning");
  assert.equal(providerStatus.windowsStatus, "unavailable");
  assert.deepEqual(providerStatus.evidence, {
    transport: "exec-probe",
    windowsStatus: "unavailable"
  });
});

test("windows host action result helpers preserve evidence contracts", () => {
  assert.deepEqual(windowsHostActionSuccessEvidence({
    mode: "named-pipe",
    windowsStatus: "available",
    windowsStatusReason: "unit host"
  }, {
    WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto"
  }, {
    windowHandleHash: "unit-window",
    foregroundChanged: false,
    pointerMoved: false,
    keyboardInput: false
  }), {
    mode: "named-pipe",
    windowHandleHash: "unit-window",
    foregroundChanged: false,
    pointerMoved: false,
    keyboardInput: false,
    trustedFullAuto: true,
    automationProfile: "desktop-auto",
    windowsStatus: "available",
    windowsStatusReason: "unit host"
  });

  const tool = TOOL_BY_NAME.get("window.focus");
  assert.ok(tool);
  const result = windowsHostActionFailure(tool, 100, new HostExecProbeError("permission_boundary", "Windows rejected foreground activation.", {
    ok: false,
    code: "permission_boundary",
    windowsStatus: "permission_denied",
    windowsStatusReason: "Windows rejected foreground activation."
  }), "Retry after user interaction.", {
    windowHandleHash: "unit-window",
    foregroundChanged: false,
    pointerMoved: false,
    keyboardInput: false
  });
  assert.equal(result.ok, false);
  assert.equal(result.provider, "windows-host");
  assert.equal(result.error?.code, "permission_boundary");
  assert.equal(result.error?.nextAction, "Retry after user interaction.");
  assert.equal(result.evidence.windowHandleHash, "unit-window");
  assert.equal(result.evidence.foregroundChanged, false);
  assert.equal(result.evidence.pointerMoved, false);
  assert.equal(result.evidence.keyboardInput, false);
  assert.equal(result.evidence.windowsStatus, "permission_denied");
  assert.equal(result.evidence.windowsStatusReason, "Windows rejected foreground activation.");
});

test("workflow step evidence keeps compact action fields", () => {
  const result: ToolResult = {
    ok: false,
    capability: "action.semantic.optional",
    provider: "windows-host",
    durationMs: 12,
    traceId: "trace-workflow-step-evidence",
    stalenessMs: null,
    warnings: [],
    evidence: {
      targetId: "uia:unit",
      route: "uia",
      mode: "exec-probe",
      pointerMoved: false,
      pointerClicked: true,
      foregroundChanged: false,
      restoreRecommended: true,
      restoreApplied: false,
      boundsChanged: true,
      keyboardInput: false,
      valueLength: 5,
      textLength: 8,
      windowsStatus: "available",
      windowsStatusReason: "unit",
      captureReliable: false,
      fallbackRequired: true,
      artifactRef: "wcm-artifact://unit",
      artifactPath: "G:/Project/windows-control-mcp/.tmp/unit-screenshot.png",
      bytes: 123,
      captureMethod: "desktop-copy-from-screen-target-visible",
      windowState: "visible",
      auditPath: "G:/Project/windows-control-mcp/.tmp/unit-audit.json",
      rawHandleRedacted: true,
      bulkyData: { ignored: true }
    },
    error: {
      code: "provider_unavailable",
      message: "provider unavailable",
      capability: "action.semantic.optional",
      provider: "windows-host",
      recoverable: true,
      nextAction: "Check provider.health."
    }
  };

  assert.deepEqual(workflowStepEvidence(result), {
    targetId: "uia:unit",
    route: "uia",
    mode: "exec-probe",
    pointerMoved: false,
    pointerClicked: true,
    foregroundChanged: false,
    restoreRecommended: true,
    restoreApplied: false,
    boundsChanged: true,
    keyboardInput: false,
    valueLength: 5,
    textLength: 8,
    windowsStatus: "available",
    windowsStatusReason: "unit",
    captureReliable: false,
    fallbackRequired: true,
    artifactRef: "wcm-artifact://unit",
    artifactPath: "G:/Project/windows-control-mcp/.tmp/unit-screenshot.png",
    bytes: 123,
    captureMethod: "desktop-copy-from-screen-target-visible",
    windowState: "visible",
    errorCode: "provider_unavailable",
    auditPathPresent: true
  });
});

test("provider.health summary exposes unknown requested provider filters", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("provider.health", { providers: ["core", "missing-provider"] });
  assert.equal(result.ok, true);
  const providers = result.data?.providers as Array<{ provider?: string; status?: string }>;
  assert.deepEqual(providers.map((provider) => provider.provider), ["core"]);
  assert.equal(result.data?.requestedProviderCount, 2);
  assert.equal(result.data?.unknownRequestedProviderCount, 1);
  assert.deepEqual(result.data?.unknownRequestedProviders, ["missing-provider"]);
  assert.deepEqual(result.warnings, ["Unknown requested provider: missing-provider"]);

  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.warningCount, 1);
  assert.deepEqual(summary.warnings, ["Unknown requested provider: missing-provider"]);
  assert.equal(summary.summary?.providerCount, 1);
  assert.equal(summary.summary?.requestedProviderCount, 2);
  assert.equal(summary.summary?.unknownRequestedProviderCount, 1);
  assert.equal(summary.summary?.unknownRequestedProviders, undefined);
  assert.deepEqual(summary.summary?.unknownRequestedProvidersPreview, ["missing-provider"]);
  assert.equal(summary.summary?.providerIssueCount, 0);
  assert.equal(summary.summary?.issueProviderCount, 0);
  assert.deepEqual(summary.summary?.issueProvidersPreview, []);

  const standard = applyEvidenceLevel(result, "standard");
  assert.deepEqual(standard.data?.unknownRequestedProviders, ["missing-provider"]);
});

test("summary evidence level bounds preview object scalar strings", () => {
  const longValue = `value.${"v".repeat(120)}`;
  const baseResult = {
    ok: true,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-preview-scalar-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      resolvedTarget: {
        targetId: "target-short",
        route: longValue,
        windowState: longValue,
        confidence: 1,
        actionEligible: true
      },
      actionResult: {
        targetId: "target-short",
        type: longValue,
        provider: longValue,
        route: longValue,
        direction: longValue,
        amount: 1
      }
    },
    data: {
      windows: [
        {
          processId: 1,
          processName: longValue,
          handleHash: longValue,
          windowState: longValue,
          visible: true
        }
      ],
      providers: [
        {
          provider: longValue,
          status: longValue,
          latencyMs: 1,
          warnings: []
        }
      ],
      resolvedTarget: {
        targetId: "target-short",
        route: longValue,
        windowState: longValue,
        confidence: 1,
        actionEligible: true
      },
      actionResult: {
        targetId: "target-short",
        type: longValue,
        provider: longValue,
        route: longValue,
        direction: longValue,
        amount: 1
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const windowPreview = (summary.summary?.windowsPreview as Array<Record<string, unknown>>)[0];
  for (const key of ["processName", "handleHash", "windowState"]) {
    assert.equal(windowPreview[key], undefined);
    assert.equal(windowPreview[`${key}Length`], longValue.length);
    assert.equal(windowPreview[`${key}Preview`], longValue.slice(0, 80));
  }
  const providerPreview = (summary.summary?.providersPreview as Array<Record<string, unknown>>)[0];
  for (const key of ["provider", "status"]) {
    assert.equal(providerPreview[key], undefined);
    assert.equal(providerPreview[`${key}Length`], longValue.length);
    assert.equal(providerPreview[`${key}Preview`], longValue.slice(0, 80));
  }
  for (const item of [summary.summary?.targetSummary, summary.evidence.targetSummary] as Array<Record<string, unknown> | undefined>) {
    const target = item as Record<string, unknown>;
    for (const key of ["route", "windowState"]) {
      assert.equal(target[key], undefined);
      assert.equal(target[`${key}Length`], longValue.length);
      assert.equal(target[`${key}Preview`], longValue.slice(0, 80));
    }
  }
  for (const item of [summary.summary?.actionSummary, summary.evidence.actionSummary] as Array<Record<string, unknown> | undefined>) {
    const action = item as Record<string, unknown>;
    for (const key of ["type", "provider", "route", "direction"]) {
      assert.equal(action[key], undefined);
      assert.equal(action[`${key}Length`], longValue.length);
      assert.equal(action[`${key}Preview`], longValue.slice(0, 80));
    }
  }

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(((standard.data?.windows as Array<{ processName?: string }>)[0]).processName, longValue);
  assert.equal(((standard.data?.providers as Array<{ provider?: string }>)[0]).provider, longValue);
  assert.equal((standard.data?.resolvedTarget as { route?: string }).route, longValue);
  assert.equal((standard.evidence.resolvedTarget as { route?: string }).route, longValue);
});

test("summary evidence level bounds execution argv", () => {
  const baseResult = {
    ok: true,
    capability: "system.exec",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-execution-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      execution: {
        argv: ["node", "script.js", "--one", "--two", "--three", "--four"],
        cwd: "C:/work",
        exitCode: 0,
        signal: null,
        stdout: "large stdout",
        stderr: "large stderr",
        stdoutBytes: 12,
        stderrBytes: 0,
        timedOut: false,
        shell: false
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const executionSummary = summary.summary?.execution as { argv?: string[]; argvCount?: number; argvPreview?: string[]; stdout?: string; stderr?: string };
  assert.equal(summary.data, undefined);
  assert.equal(executionSummary.argv, undefined);
  assert.equal(executionSummary.argvCount, 6);
  assert.deepEqual(executionSummary.argvPreview, ["node", "script.js", "--one", "--two"]);
  assert.equal(executionSummary.stdout, undefined);
  assert.equal(executionSummary.stderr, undefined);

  const standard = applyEvidenceLevel(baseResult, "standard");
  const execution = standard.data?.execution as { argv?: string[]; stdout?: string };
  assert.deepEqual(execution.argv, ["node", "script.js", "--one", "--two", "--three", "--four"]);
  assert.equal(execution.stdout, "large stdout");
});

test("summary evidence level bounds pipeline execution details", () => {
  const longMode = `mode.${"m".repeat(120)}`;
  const longStatus = `status.${"s".repeat(120)}`;
  const baseResult = {
    ok: true,
    capability: "maa.pipeline",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-pipeline-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      pipeline: {
        mode: longMode,
        dryRun: false,
        execute: true,
        scanned: true,
        actionCount: 6,
        blockedActions: [
          { path: "pipeline.actions.0", type: "shell", reason: "high-risk", payload: { command: "a" } },
          { path: "pipeline.actions.1", type: "keyboard", reason: "unsupported", payload: { text: "b" } },
          { path: "pipeline.actions.2", type: "admin", reason: "high-risk", payload: { text: "c" } },
          { path: "pipeline.actions.3", type: "network", reason: "unsupported", payload: { text: "d" } },
          { path: "pipeline.actions.4", type: "extra", reason: "unsupported", payload: { text: "e" } }
        ],
        execution: {
          status: longStatus,
          steps: [{ action: "click" }],
          transcript: "large nested execution output"
        }
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const pipeline = summary.summary?.pipeline as { mode?: string; execution?: unknown; executionState?: string; blockedActions?: unknown[]; blockedActionCount?: number; blockedActionsPreview?: Array<{ path?: string; type?: string; reason?: string; payload?: unknown }> };
  assert.equal(summary.data, undefined);
  assert.equal(pipeline.execution, undefined);
  assert.equal(pipeline.mode, undefined);
  assert.equal((pipeline as { modeLength?: number }).modeLength, longMode.length);
  assert.equal((pipeline as { modePreview?: string }).modePreview, longMode.slice(0, 80));
  assert.equal(pipeline.executionState, undefined);
  assert.equal((pipeline as { executionStateLength?: number }).executionStateLength, longStatus.length);
  assert.equal((pipeline as { executionStatePreview?: string }).executionStatePreview, longStatus.slice(0, 80));
  assert.equal(pipeline.blockedActions, undefined);
  assert.equal(pipeline.blockedActionCount, 5);
  assert.equal(pipeline.blockedActionsPreview?.length, 4);
  const firstPreview = pipeline.blockedActionsPreview?.[0] as { path?: string; type?: string; reason?: string; payload?: unknown };
  assert.equal(firstPreview.path, "pipeline.actions.0");
  assert.equal(firstPreview.type, "shell");
  assert.equal(firstPreview.reason, "high-risk");
  assert.equal(firstPreview.payload, undefined);

  const standard = applyEvidenceLevel(baseResult, "standard");
  const standardPipeline = standard.data?.pipeline as { mode?: string; execution?: { status?: string; transcript?: string }; blockedActions?: unknown[] };
  assert.equal(standardPipeline.mode, longMode);
  assert.equal(standardPipeline.execution?.status, longStatus);
  assert.equal(standardPipeline.execution?.transcript, "large nested execution output");
  assert.equal(standardPipeline.blockedActions?.length, 5);
});

test("summary evidence level bounds object preview string fields", () => {
  const longText = `value.${"v".repeat(120)}`;
  const baseResult = {
    ok: true,
    capability: "maa.pipeline",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-object-preview-string-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      providers: [
        {
          provider: "alpha",
          status: "warning",
          warnings: [longText]
        }
      ],
      execution: {
        argv: [longText],
        stdoutBytes: 0,
        stderrBytes: 0
      },
      pipeline: {
        actionCount: 1,
        blockedActions: [
          {
            path: longText,
            type: longText,
            reason: longText,
            payload: { verbose: true }
          }
        ]
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const provider = (summary.summary?.providersPreview as Array<{ warningsPreview?: string[] }>)[0];
  assert.deepEqual(provider.warningsPreview, [longText.slice(0, 80)]);
  const execution = summary.summary?.execution as { argvPreview?: string[] };
  assert.deepEqual(execution.argvPreview, [longText.slice(0, 80)]);
  const pipeline = summary.summary?.pipeline as { blockedActionsPreview?: Array<{ path?: string; pathLength?: number; pathPreview?: string; type?: string; typeLength?: number; typePreview?: string; reason?: string; reasonLength?: number; reasonPreview?: string; payload?: unknown }> };
  assert.equal(pipeline.blockedActionsPreview?.[0]?.path, undefined);
  assert.equal(pipeline.blockedActionsPreview?.[0]?.pathLength, longText.length);
  assert.equal(pipeline.blockedActionsPreview?.[0]?.pathPreview, longText.slice(0, 80));
  assert.equal(pipeline.blockedActionsPreview?.[0]?.type, undefined);
  assert.equal(pipeline.blockedActionsPreview?.[0]?.typeLength, longText.length);
  assert.equal(pipeline.blockedActionsPreview?.[0]?.typePreview, longText.slice(0, 80));
  assert.equal(pipeline.blockedActionsPreview?.[0]?.reason, undefined);
  assert.equal(pipeline.blockedActionsPreview?.[0]?.reasonLength, longText.length);
  assert.equal(pipeline.blockedActionsPreview?.[0]?.reasonPreview, longText.slice(0, 80));
  assert.equal(pipeline.blockedActionsPreview?.[0]?.payload, undefined);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal((standard.data?.execution as { argv?: string[] }).argv?.[0], longText);
  assert.equal(((standard.data?.pipeline as { blockedActions?: Array<{ path?: string }> }).blockedActions ?? [])[0]?.path, longText);
  assert.equal(((standard.data?.pipeline as { blockedActions?: Array<{ type?: string }> }).blockedActions ?? [])[0]?.type, longText);
  assert.equal(((standard.data?.pipeline as { blockedActions?: Array<{ reason?: string }> }).blockedActions ?? [])[0]?.reason, longText);
});

test("summary evidence level bounds top-level objects", () => {
  const baseResult = {
    ok: true,
    capability: "target.resolve",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-object-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      budget: {
        maxSteps: 4,
        plannedSteps: 3,
        transcript: "large budget transcript",
        nested: { verbose: true }
      }
    },
    data: {
      bounds: {
        left: 1,
        top: 2,
        width: 3,
        height: 4,
        rawRect: "large raw rect",
        nested: { verbose: true }
      },
      budget: {
        maxSteps: 4,
        maxScreenshots: 1,
        plannedSteps: 3,
        plannedScreenshots: 0,
        screenshotAllowed: true,
        screenshotRequested: false,
        transcript: "large budget transcript",
        nested: { verbose: true }
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const bounds = summary.summary?.bounds as { left?: number; top?: number; width?: number; height?: number; rawRect?: string; nested?: unknown };
  assert.deepEqual(bounds, { left: 1, top: 2, width: 3, height: 4 });
  const budget = summary.summary?.budget as { maxSteps?: number; maxScreenshots?: number; plannedSteps?: number; plannedScreenshots?: number; screenshotAllowed?: boolean; screenshotRequested?: boolean; transcript?: string; nested?: unknown };
  assert.deepEqual(budget, {
    maxSteps: 4,
    maxScreenshots: 1,
    plannedSteps: 3,
    plannedScreenshots: 0,
    screenshotAllowed: true,
    screenshotRequested: false
  });
  const evidenceBudget = summary.evidence.budget as { maxSteps?: number; plannedSteps?: number; transcript?: string; nested?: unknown };
  assert.deepEqual(evidenceBudget, { maxSteps: 4, plannedSteps: 3 });

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal((standard.data?.bounds as { rawRect?: string }).rawRect, "large raw rect");
  assert.equal((standard.data?.budget as { transcript?: string }).transcript, "large budget transcript");
  assert.equal((standard.evidence.budget as { transcript?: string }).transcript, "large budget transcript");
});

test("summary evidence level drops non-scalar values from scalar allowlists", () => {
  const verboseObject = { nested: "value" };
  const verboseArray = ["value"];
  const baseResult = {
    ok: true,
    capability: "core.health",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-scalar-allowlist-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      trustedFullAuto: verboseObject,
      maxSteps: verboseArray,
      endpointConfigured: true,
      budget: {
        maxSteps: verboseObject,
        plannedSteps: 2
      }
    },
    data: {
      count: verboseObject,
      ttlMs: 100,
      bounds: {
        left: verboseObject,
        top: 2,
        width: verboseArray,
        height: 4
      },
      budget: {
        maxSteps: verboseObject,
        maxScreenshots: 1,
        plannedSteps: verboseArray,
        screenshotAllowed: true
      },
      active: {
        processId: verboseObject,
        minimized: verboseArray,
        maximized: false,
        visible: true,
        processName: "app"
      },
      execution: {
        exitCode: verboseObject,
        stdoutBytes: 12,
        shell: verboseArray,
        timedOut: false
      },
      pipeline: {
        dryRun: verboseObject,
        execute: true,
        scanned: verboseArray,
        actionCount: 3
      },
      clipboard: {
        type: "text",
        length: verboseArray
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.summary?.count, undefined);
  assert.equal(summary.summary?.ttlMs, 100);
  assert.deepEqual(summary.summary?.bounds, { top: 2, height: 4 });
  assert.deepEqual(summary.summary?.budget, { maxScreenshots: 1, screenshotAllowed: true });
  const active = summary.summary?.active as Record<string, unknown>;
  assert.equal(active.processId, undefined);
  assert.equal(active.minimized, undefined);
  assert.equal(active.maximized, false);
  assert.equal(active.visible, true);
  const execution = summary.summary?.execution as Record<string, unknown>;
  assert.equal(execution.exitCode, undefined);
  assert.equal(execution.stdoutBytes, 12);
  assert.equal(execution.shell, undefined);
  assert.equal(execution.timedOut, false);
  const pipeline = summary.summary?.pipeline as Record<string, unknown>;
  assert.equal(pipeline.dryRun, undefined);
  assert.equal(pipeline.execute, true);
  assert.equal(pipeline.scanned, undefined);
  assert.equal(pipeline.actionCount, 3);
  assert.deepEqual(summary.summary?.clipboard, { type: "text" });
  assert.equal(summary.evidence.trustedFullAuto, undefined);
  assert.equal(summary.evidence.maxSteps, undefined);
  assert.equal(summary.evidence.endpointConfigured, true);
  assert.deepEqual(summary.evidence.budget, { plannedSteps: 2 });

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.deepEqual(standard.data?.count, verboseObject);
  assert.deepEqual((standard.data?.bounds as { left?: unknown }).left, verboseObject);
  assert.deepEqual((standard.evidence.budget as { maxSteps?: unknown }).maxSteps, verboseObject);
});

test("summary evidence level bounds top-level scalar strings", () => {
  const longValue = `value.${"v".repeat(120)}`;
  const baseResult = {
    ok: true,
    capability: "core.health",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-top-level-scalar-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      name: longValue,
      version: longValue,
      limitedTo: longValue,
      route: longValue,
      windowState: longValue,
      captureMethod: longValue,
      actionPreflight: longValue,
      verificationStatus: longValue,
      count: 1
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  for (const key of ["name", "version", "limitedTo", "route", "windowState", "captureMethod", "actionPreflight", "verificationStatus"]) {
    assert.equal(summary.summary?.[key], undefined);
    assert.equal(summary.summary?.[`${key}Length`], longValue.length);
    assert.equal(summary.summary?.[`${key}Preview`], longValue.slice(0, 80));
  }
  assert.equal(summary.summary?.count, 1);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.data?.name, longValue);
  assert.equal(standard.data?.verificationStatus, longValue);
});

test("summary evidence level bounds verification check values", () => {
  const longText = "x".repeat(120);
  const longKey = `key.${"k".repeat(120)}`;
  const baseResult = {
    ok: false,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-check-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      verificationChecks: [
        { name: "longText", passed: false, expected: longText, actual: `${longText}-actual` },
        { name: "objectValue", passed: false, expected: { alpha: 1, beta: 2, gamma: 3, [longKey]: 4 }, actual: [1, 2, 3] },
        { name: "shortText", passed: true, expected: "ok", actual: "ok" }
      ]
    },
    data: {
      verificationChecks: [
        { name: "longText", passed: false, expected: longText, actual: `${longText}-actual` },
        { name: "objectValue", passed: false, expected: { alpha: 1, beta: 2, gamma: 3, [longKey]: 4 }, actual: [1, 2, 3] },
        { name: "shortText", passed: true, expected: "ok", actual: "ok" }
      ]
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const checks = summary.summary?.verificationChecks as Array<{ expected?: unknown; actual?: unknown }>;
  assert.deepEqual(checks[0].expected, { type: "string", length: 120, preview: "x".repeat(80) });
  assert.deepEqual(checks[0].actual, { type: "string", length: 127, preview: "x".repeat(80) });
  assert.deepEqual(checks[1].expected, { type: "object", keyCount: 4, keysPreview: ["alpha", "beta", "gamma", longKey.slice(0, 80)] });
  assert.deepEqual(checks[1].actual, { type: "array", length: 3 });
  assert.equal(checks[2].expected, "ok");
  assert.equal(checks[2].actual, "ok");
  assert.deepEqual(summary.evidence.verificationChecks, checks);

  const standard = applyEvidenceLevel(baseResult, "standard");
  const standardChecks = standard.data?.verificationChecks as Array<{ expected?: unknown }>;
  assert.equal(standardChecks[0].expected, longText);
  assert.equal((standardChecks[1].expected as Record<string, unknown>)[longKey], 4);
});

test("summary evidence level bounds catalog arrays", () => {
  const tools = Array.from({ length: 12 }, (_, index) => `tool.${index}`);
  const longCapability = `capability.${"c".repeat(120)}`;
  const longRisk = `risk.${"r".repeat(120)}`;
  const baseResult = {
    ok: true,
    capability: "core.capabilities",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-catalog-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      tools,
      defaultTools: tools.slice(0, 10),
      visibleTools: tools.slice(0, 9),
      hiddenTools: tools.slice(9),
      capabilities: tools.map((tool, index) => ({
        capability: index === 0 ? longCapability : `capability.${index}`,
        enabled: index % 2 === 0,
        defaultVisible: index < 4,
        risk: index === 0 ? longRisk : index % 2 === 0 ? "read" : "optional",
        tools: [tool],
        enableEnv: `ENABLE_${index}`
      }))
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.data, undefined);
  assert.equal(summary.summary?.tools, undefined);
  assert.equal(summary.summary?.defaultTools, undefined);
  assert.equal(summary.summary?.visibleTools, undefined);
  assert.equal(summary.summary?.hiddenTools, undefined);
  assert.equal(summary.summary?.capabilities, undefined);
  assert.equal(summary.summary?.toolsCount, 12);
  assert.deepEqual(summary.summary?.toolsPreview, tools.slice(0, 8));
  assert.equal(summary.summary?.defaultToolsCount, 10);
  assert.equal(summary.summary?.visibleToolsCount, 9);
  assert.equal(summary.summary?.hiddenToolsCount, 3);
  assert.equal(summary.summary?.capabilityCount, 12);
  const capabilityPreview = summary.summary?.capabilityPreview as Array<{ capability?: string; enabled?: boolean; defaultVisible?: boolean; risk?: string; tools?: string[]; enableEnv?: string }>;
  assert.equal(capabilityPreview.length, 8);
  const firstCapability = capabilityPreview[0] as { capability?: string; capabilityLength?: number; capabilityPreview?: string; enabled?: boolean; defaultVisible?: boolean; risk?: string; riskLength?: number; riskPreview?: string; tools?: string[]; enableEnv?: string };
  assert.equal(firstCapability.capability, undefined);
  assert.equal(firstCapability.capabilityLength, longCapability.length);
  assert.equal(firstCapability.capabilityPreview, longCapability.slice(0, 80));
  assert.equal(firstCapability.enabled, true);
  assert.equal(firstCapability.defaultVisible, true);
  assert.equal(firstCapability.risk, undefined);
  assert.equal(firstCapability.riskLength, longRisk.length);
  assert.equal(firstCapability.riskPreview, longRisk.slice(0, 80));
  assert.equal(firstCapability.tools, undefined);
  assert.equal(firstCapability.enableEnv, undefined);
  const secondCapability = capabilityPreview[1] as { capability?: string; risk?: string };
  assert.equal(secondCapability.capability, "capability.1");
  assert.equal(secondCapability.risk, "optional");

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.deepEqual(standard.data?.tools, tools);
  assert.equal((standard.data?.capabilities as Array<{ tools?: string[] }>)[0].tools?.[0], "tool.0");
  assert.equal((standard.data?.capabilities as Array<{ capability?: string; risk?: string }>)[0].capability, longCapability);
  assert.equal((standard.data?.capabilities as Array<{ capability?: string; risk?: string }>)[0].risk, longRisk);
});

test("summary evidence level bounds goal text", () => {
  const goal = `automate ${"x".repeat(220)}`;
  const baseResult = {
    ok: true,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-goal-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      goal,
      planId: "plan_1"
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.summary?.goal, undefined);
  assert.equal(summary.summary?.goalLength, goal.length);
  assert.equal(summary.summary?.goalPreview, goal.slice(0, 160));

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.data?.goal, goal);
});

test("summary evidence level bounds long identifier text", () => {
  const longId = `id_${"x".repeat(220)}`;
  const shortId = "plan_short";
  const baseResult = {
    ok: true,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-id-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      planId: shortId,
      expectedPlanId: longId,
      idempotencyKey: longId,
      artifactRef: longId,
      auditId: longId,
      sourceAuditId: longId,
      targetId: longId,
      resolvedTarget: {
        targetId: longId,
        route: "dom",
        confidence: 1,
        actionEligible: true
      },
      actionResult: {
        type: "preview",
        provider: "dom",
        targetId: longId
      }
    },
    data: {
      sessionId: longId,
      planId: shortId,
      expectedPlanId: longId,
      idempotencyKey: longId,
      artifactRef: longId,
      auditId: longId,
      sourceAuditId: longId,
      targetId: longId,
      resolvedTarget: {
        targetId: longId,
        route: "dom",
        confidence: 1,
        actionEligible: true
      },
      actionResult: {
        type: "preview",
        provider: "dom",
        targetId: longId
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.summary?.planId, shortId);
  assert.equal(summary.summary?.sessionId, undefined);
  assert.equal(summary.summary?.sessionIdLength, longId.length);
  assert.equal(summary.summary?.sessionIdPreview, longId.slice(0, 160));
  assert.equal(summary.summary?.expectedPlanId, undefined);
  assert.equal(summary.summary?.expectedPlanIdLength, longId.length);
  assert.equal(summary.summary?.expectedPlanIdPreview, longId.slice(0, 160));
  assert.equal(summary.summary?.artifactRef, undefined);
  assert.equal(summary.summary?.artifactRefLength, longId.length);
  assert.equal(summary.summary?.auditIdPreview, longId.slice(0, 160));
  assert.equal(summary.summary?.sourceAuditId, undefined);
  assert.equal(summary.summary?.sourceAuditIdLength, longId.length);
  assert.equal(summary.summary?.sourceAuditIdPreview, longId.slice(0, 160));
  assert.equal(summary.summary?.targetId, undefined);
  assert.equal(summary.summary?.targetIdLength, longId.length);
  assert.equal(summary.summary?.targetIdPreview, longId.slice(0, 160));
  const targetSummary = summary.summary?.targetSummary as { targetId?: string; targetIdLength?: number; targetIdPreview?: string };
  assert.equal(targetSummary.targetId, undefined);
  assert.equal(targetSummary.targetIdLength, longId.length);
  assert.equal(targetSummary.targetIdPreview, longId.slice(0, 160));
  const actionSummary = summary.summary?.actionSummary as { targetId?: string; targetIdLength?: number; targetIdPreview?: string };
  assert.equal(actionSummary.targetId, undefined);
  assert.equal(actionSummary.targetIdLength, longId.length);
  assert.equal(actionSummary.targetIdPreview, longId.slice(0, 160));
  assert.equal(summary.evidence.planId, shortId);
  assert.equal(summary.evidence.idempotencyKey, undefined);
  assert.equal(summary.evidence.idempotencyKeyLength, longId.length);
  assert.equal(summary.evidence.artifactRefPreview, longId.slice(0, 160));
  assert.equal(summary.evidence.sourceAuditId, undefined);
  assert.equal(summary.evidence.sourceAuditIdLength, longId.length);
  assert.equal(summary.evidence.sourceAuditIdPreview, longId.slice(0, 160));
  assert.equal(summary.evidence.targetIdPreview, longId.slice(0, 160));
  const evidenceTarget = summary.evidence.targetSummary as { targetId?: string; targetIdLength?: number; targetIdPreview?: string };
  assert.equal(evidenceTarget.targetId, undefined);
  assert.equal(evidenceTarget.targetIdLength, longId.length);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.data?.sessionId, longId);
  assert.equal(standard.data?.targetId, longId);
  assert.equal(standard.data?.sourceAuditId, longId);
  assert.equal(standard.evidence.idempotencyKey, longId);
  assert.equal(standard.evidence.sourceAuditId, longId);
});

test("summary evidence level bounds nested artifact and execution path text", () => {
  const longRef = `artifact_${"a".repeat(220)}`;
  const longCwd = `C:/workspace/${"nested/".repeat(40)}project`;
  const longStatus = `status.${"s".repeat(120)}`;
  const longProvider = `provider.${"p".repeat(120)}`;
  const baseResult = {
    ok: true,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-nested-ref-path-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      verification: {
        status: longStatus,
        preview: {
          provider: longProvider,
          captureReliable: true,
          fallbackRequired: false,
          artifactRef: longRef,
          bytes: 12
        },
        screenshot: {
          provider: "host",
          captureReliable: true,
          fallbackRequired: false,
          artifactRef: "short-ref",
          bytes: 24
        }
      },
      execution: {
        cwd: longCwd,
        argv: ["node"],
        exitCode: 0,
        stdoutBytes: 0,
        stderrBytes: 0,
        timedOut: false,
        shell: false
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const verification = summary.summary?.verification as {
    status?: string;
    statusLength?: number;
    statusPreview?: string;
    preview?: { provider?: string; providerLength?: number; providerPreview?: string; artifactRef?: string; artifactRefLength?: number; artifactRefPreview?: string };
    screenshot?: { artifactRef?: string; artifactRefLength?: number; artifactRefPreview?: string };
  };
  assert.equal(verification.status, undefined);
  assert.equal(verification.statusLength, longStatus.length);
  assert.equal(verification.statusPreview, longStatus.slice(0, 80));
  assert.equal(verification.preview?.provider, undefined);
  assert.equal(verification.preview?.providerLength, longProvider.length);
  assert.equal(verification.preview?.providerPreview, longProvider.slice(0, 80));
  assert.equal(verification.preview?.artifactRef, undefined);
  assert.equal(verification.preview?.artifactRefLength, longRef.length);
  assert.equal(verification.preview?.artifactRefPreview, longRef.slice(0, 160));
  assert.equal(verification.screenshot?.artifactRef, "short-ref");
  assert.equal(verification.screenshot?.artifactRefLength, undefined);
  const execution = summary.summary?.execution as { cwd?: string; cwdLength?: number; cwdPreview?: string };
  assert.equal(execution.cwd, undefined);
  assert.equal(execution.cwdLength, longCwd.length);
  assert.equal(execution.cwdPreview, longCwd.slice(0, 160));

  const standard = applyEvidenceLevel(baseResult, "standard");
  const standardVerification = standard.data?.verification as { status?: string; preview?: { provider?: string; artifactRef?: string } };
  assert.equal(standardVerification.status, longStatus);
  assert.equal(standardVerification.preview?.provider, longProvider);
  assert.equal(standardVerification.preview?.artifactRef, longRef);
  assert.equal((standard.data?.execution as { cwd?: string }).cwd, longCwd);
});

test("summary evidence level bounds evidence reason text", () => {
  const reason = `operator approved ${"r".repeat(220)}`;
  const baseResult = {
    ok: true,
    capability: "system.exec",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-reason-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      reason,
      argvOnly: true
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.evidence.reason, undefined);
  assert.equal(summary.evidence.reasonLength, reason.length);
  assert.equal(summary.evidence.reasonPreview, reason.slice(0, 160));
  assert.equal(summary.evidence.argvOnly, true);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.evidence.reason, reason);
});

test("summary evidence level bounds error text", () => {
  const message = `failure ${"m".repeat(220)}`;
  const nextAction = `next ${"n".repeat(220)}`;
  const capability = `capability.${"c".repeat(120)}`;
  const provider = `provider.${"p".repeat(120)}`;
  const baseResult = {
    ok: false,
    capability,
    provider,
    durationMs: 1,
    traceId: "trace-error-summary",
    stalenessMs: null,
    warnings: [],
    evidence: {},
    error: {
      code: "validation_failed" as const,
      message,
      capability,
      provider,
      recoverable: true,
      nextAction
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  const error = summary.error as unknown as {
    code?: string;
    message?: string;
    messageLength?: number;
    messagePreview?: string;
    nextAction?: string;
    nextActionLength?: number;
    nextActionPreview?: string;
    capability?: string;
    capabilityLength?: number;
    capabilityPreview?: string;
    provider?: string;
    providerLength?: number;
    providerPreview?: string;
    recoverable?: boolean;
  };
  assert.equal(error.code, "validation_failed");
  assert.equal(error.recoverable, true);
  assert.equal(error.capability, undefined);
  assert.equal(error.capabilityLength, capability.length);
  assert.equal(error.capabilityPreview, capability.slice(0, 80));
  assert.equal(error.provider, undefined);
  assert.equal(error.providerLength, provider.length);
  assert.equal(error.providerPreview, provider.slice(0, 80));
  assert.equal(error.message, undefined);
  assert.equal(error.messageLength, message.length);
  assert.equal(error.messagePreview, message.slice(0, 160));
  assert.equal(error.nextAction, undefined);
  assert.equal(error.nextActionLength, nextAction.length);
  assert.equal(error.nextActionPreview, nextAction.slice(0, 160));

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.error?.capability, capability);
  assert.equal(standard.error?.provider, provider);
  assert.equal(standard.error?.message, message);
  assert.equal(standard.error?.nextAction, nextAction);
});

test("summary evidence level bounds side effect lists", () => {
  const sideEffects = Array.from({ length: 10 }, (_, index) => `effect.${index}`);
  const baseResult = {
    ok: true,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-side-effects-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      sideEffects,
      planSummary: {
        status: "ready",
        plannedTools: ["target.resolve", "target.preview"],
        expectedCheckNames: ["route", "previewCaptureReliable"],
        sideEffects
      },
      recoverySummary: {
        status: "recommended",
        failedCheckNames: ["route", "previewCaptureReliable", "actionProvider"]
      },
      policyClassification: {
        level: "low-impact-action",
        auditRequired: true,
        sideEffects
      }
    },
    data: {
      sideEffects,
      planSummary: {
        status: "ready",
        plannedTools: ["target.resolve", "target.preview"],
        expectedCheckNames: ["route", "previewCaptureReliable"],
        sideEffects
      },
      recoverySummary: {
        status: "recommended",
        failedCheckNames: ["route", "previewCaptureReliable", "actionProvider"]
      },
      policyClassification: {
        level: "low-impact-action",
        auditRequired: true,
        sideEffects
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.summary?.sideEffects, undefined);
  assert.equal(summary.summary?.sideEffectCount, 10);
  assert.deepEqual(summary.summary?.sideEffectsPreview, sideEffects.slice(0, 8));
  const summaryPlan = summary.summary?.planSummary as { sideEffects?: string[]; sideEffectCount?: number; sideEffectsPreview?: string[]; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[]; expectedCheckNames?: string[]; expectedCheckNameCount?: number; expectedCheckNamesPreview?: string[] };
  assert.equal(summaryPlan.sideEffects, undefined);
  assert.equal(summaryPlan.sideEffectCount, 10);
  assert.deepEqual(summaryPlan.sideEffectsPreview, sideEffects.slice(0, 8));
  assert.equal(summaryPlan.plannedTools, undefined);
  assert.equal(summaryPlan.plannedToolCount, 2);
  assert.deepEqual(summaryPlan.plannedToolsPreview, ["target.resolve", "target.preview"]);
  assert.equal(summaryPlan.expectedCheckNames, undefined);
  assert.equal(summaryPlan.expectedCheckNameCount, 2);
  assert.deepEqual(summaryPlan.expectedCheckNamesPreview, ["route", "previewCaptureReliable"]);
  const summaryRecovery = summary.summary?.recoverySummary as { failedCheckNames?: string[]; failedCheckNameCount?: number; failedCheckNamesPreview?: string[] };
  assert.equal(summaryRecovery.failedCheckNames, undefined);
  assert.equal(summaryRecovery.failedCheckNameCount, 3);
  assert.deepEqual(summaryRecovery.failedCheckNamesPreview, ["route", "previewCaptureReliable", "actionProvider"]);
  const summaryPolicy = summary.summary?.policyClassification as { sideEffects?: string[]; sideEffectCount?: number; sideEffectsPreview?: string[] };
  assert.equal(summaryPolicy.sideEffects, undefined);
  assert.equal(summaryPolicy.sideEffectCount, 10);
  assert.deepEqual(summaryPolicy.sideEffectsPreview, sideEffects.slice(0, 8));
  assert.equal(summary.evidence.sideEffects, undefined);
  assert.equal(summary.evidence.sideEffectCount, 10);
  assert.deepEqual(summary.evidence.sideEffectsPreview, sideEffects.slice(0, 8));
  const evidencePolicy = summary.evidence.policyClassification as { sideEffects?: string[]; sideEffectCount?: number; sideEffectsPreview?: string[] };
  assert.equal(evidencePolicy.sideEffects, undefined);
  assert.equal(evidencePolicy.sideEffectCount, 10);
  assert.deepEqual(evidencePolicy.sideEffectsPreview, sideEffects.slice(0, 8));
  const evidenceRecovery = summary.evidence.recoverySummary as { failedCheckNames?: string[]; failedCheckNameCount?: number; failedCheckNamesPreview?: string[] };
  assert.equal(evidenceRecovery.failedCheckNames, undefined);
  assert.equal(evidenceRecovery.failedCheckNameCount, 3);
  assert.deepEqual(evidenceRecovery.failedCheckNamesPreview, ["route", "previewCaptureReliable", "actionProvider"]);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.deepEqual(standard.data?.sideEffects, sideEffects);
  assert.deepEqual((standard.data?.planSummary as { plannedTools?: string[] }).plannedTools, ["target.resolve", "target.preview"]);
  assert.deepEqual((standard.data?.recoverySummary as { failedCheckNames?: string[] }).failedCheckNames, ["route", "previewCaptureReliable", "actionProvider"]);
  assert.deepEqual((standard.data?.policyClassification as { sideEffects?: string[] }).sideEffects, sideEffects);
  assert.deepEqual(standard.evidence.sideEffects, sideEffects);
});

test("summary evidence level allowlists nested summary fields", () => {
  const longStatus = `ready.${"s".repeat(120)}`;
  const longNote = `note.${"n".repeat(220)}`;
  const nestedObject = { token: "x".repeat(220) };
  const nestedArray = Array.from({ length: 12 }, (_, index) => `item.${index}.${"i".repeat(120)}`);
  const unknownOnlySummary = {
    unexpectedFreeText: longNote,
    unexpectedObject: nestedObject,
    unexpectedArray: nestedArray
  };
  const planSummary = {
    status: longStatus,
    readyToRun: true,
    willExecute: true,
    blockedReason: null,
    recommendedAction: "execute",
    unexpectedFreeText: longNote,
    unexpectedObject: nestedObject,
    unexpectedArray: nestedArray,
    plannedTools: nestedArray
  };
  const baseResult = {
    ok: true,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-nested-summary-allowlist",
    stalenessMs: 0,
    warnings: [],
    evidence: { planSummary, auditSummary: unknownOnlySummary },
    data: { planSummary, auditSummary: unknownOnlySummary }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.summary?.auditSummary, undefined);
  assert.equal(summary.evidence.auditSummary, undefined);
  for (const plan of [summary.summary?.planSummary, summary.evidence.planSummary] as Array<Record<string, unknown> | undefined>) {
    const nestedPlan = plan as {
      status?: string;
      statusLength?: number;
      statusPreview?: string;
      unexpectedFreeText?: string;
      unexpectedObject?: unknown;
      unexpectedArray?: unknown[];
      plannedTools?: string[];
      plannedToolCount?: number;
      plannedToolsPreview?: string[];
    };
    assert.equal(nestedPlan.status, undefined);
    assert.equal(nestedPlan.statusLength, longStatus.length);
    assert.equal(nestedPlan.statusPreview, longStatus.slice(0, 80));
    assert.equal(nestedPlan.unexpectedFreeText, undefined);
    assert.equal(nestedPlan.unexpectedObject, undefined);
    assert.equal(nestedPlan.unexpectedArray, undefined);
    assert.equal(nestedPlan.plannedTools, undefined);
    assert.equal(nestedPlan.plannedToolCount, nestedArray.length);
    assert.deepEqual(nestedPlan.plannedToolsPreview, nestedArray.slice(0, 8).map((item) => item.slice(0, 80)));
  }

  const standard = applyEvidenceLevel(baseResult, "standard");
  const standardPlan = standard.data?.planSummary as {
    status?: string;
    unexpectedFreeText?: string;
    unexpectedObject?: unknown;
    unexpectedArray?: unknown[];
    plannedTools?: string[];
  };
  assert.equal(standardPlan.status, longStatus);
  assert.equal(standardPlan.unexpectedFreeText, longNote);
  assert.deepEqual(standardPlan.unexpectedObject, nestedObject);
  assert.deepEqual(standardPlan.unexpectedArray, nestedArray);
  assert.deepEqual(standardPlan.plannedTools, nestedArray);
  assert.deepEqual(standard.data?.auditSummary, unknownOnlySummary);
  assert.deepEqual(standard.evidence.auditSummary, unknownOnlySummary);
});

test("summary evidence level exposes bounded recovery next action hints", () => {
  const longNextTool = `automation.${"t".repeat(120)}`;
  const baseResult = {
    ok: false,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-recovery-next-action-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      recoverySummary: {
        status: "recommended",
        action: "inspect-step-results",
        nextTool: longNextTool,
        nextEvidenceLevel: "standard",
        nextInputPath: `input.${"p".repeat(120)}`,
        nextInputPaths: Array.from({ length: 10 }, (_, index) => `input.${index}.${"i".repeat(120)}`),
        nextInputValue: `value.${"v".repeat(120)}`,
        nextInputFeasible: true,
        nextRetryClass: `retry.${"r".repeat(120)}`,
        retryDelayMs: 250,
        retryBudgetHint: `budget.${"b".repeat(120)}`,
        nextDiagnosticTool: `provider.${"d".repeat(120)}`,
        nextDiagnosticInputPath: `providers.${"p".repeat(120)}`,
        nextDiagnosticProviders: Array.from({ length: 6 }, (_, index) => `provider.${index}.${"p".repeat(120)}`),
        retryable: true,
        reason: "provider_unavailable",
        nextPlanRequired: false,
        rawStepResults: [{ traceId: "hidden" }]
      }
    },
    data: {
      recoverySummary: {
        status: "recommended",
        action: "inspect-step-results",
        nextTool: longNextTool,
        nextEvidenceLevel: "standard",
        nextInputPath: `input.${"p".repeat(120)}`,
        nextInputPaths: Array.from({ length: 10 }, (_, index) => `input.${index}.${"i".repeat(120)}`),
        nextInputValue: `value.${"v".repeat(120)}`,
        nextInputFeasible: true,
        nextRetryClass: `retry.${"r".repeat(120)}`,
        retryDelayMs: 250,
        retryBudgetHint: `budget.${"b".repeat(120)}`,
        nextDiagnosticTool: `provider.${"d".repeat(120)}`,
        nextDiagnosticInputPath: `providers.${"p".repeat(120)}`,
        nextDiagnosticProviders: Array.from({ length: 6 }, (_, index) => `provider.${index}.${"p".repeat(120)}`),
        retryable: true,
        reason: "provider_unavailable",
        nextPlanRequired: false,
        rawStepResults: [{ traceId: "hidden" }]
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  for (const recovery of [summary.summary?.recoverySummary, summary.evidence.recoverySummary] as Array<Record<string, unknown> | undefined>) {
    const longInputPath = `input.${"p".repeat(120)}`;
    const longInputPaths = Array.from({ length: 10 }, (_, index) => `input.${index}.${"i".repeat(120)}`);
    const longInputValue = `value.${"v".repeat(120)}`;
    const longRetryClass = `retry.${"r".repeat(120)}`;
    const longRetryBudgetHint = `budget.${"b".repeat(120)}`;
    const longDiagnosticTool = `provider.${"d".repeat(120)}`;
    const longDiagnosticInputPath = `providers.${"p".repeat(120)}`;
    const longDiagnosticProviders = Array.from({ length: 6 }, (_, index) => `provider.${index}.${"p".repeat(120)}`);
    assert.equal(recovery?.action, "inspect-step-results");
    assert.equal(recovery?.nextTool, undefined);
    assert.equal(recovery?.nextToolLength, longNextTool.length);
    assert.equal(recovery?.nextToolPreview, longNextTool.slice(0, 80));
    assert.equal(recovery?.nextEvidenceLevel, "standard");
    assert.equal(recovery?.nextInputPath, undefined);
    assert.equal(recovery?.nextInputPathLength, longInputPath.length);
    assert.equal(recovery?.nextInputPathPreview, longInputPath.slice(0, 80));
    assert.equal(recovery?.nextInputPathCount, 10);
    assert.deepEqual(recovery?.nextInputPathsPreview, longInputPaths.slice(0, 8).map((item) => item.slice(0, 80)));
    assert.equal(recovery?.nextInputValue, undefined);
    assert.equal(recovery?.nextInputValueLength, longInputValue.length);
    assert.equal(recovery?.nextInputValuePreview, longInputValue.slice(0, 80));
    assert.equal(recovery?.nextInputFeasible, true);
    assert.equal(recovery?.nextRetryClass, undefined);
    assert.equal(recovery?.nextRetryClassLength, longRetryClass.length);
    assert.equal(recovery?.nextRetryClassPreview, longRetryClass.slice(0, 80));
    assert.equal(recovery?.retryDelayMs, 250);
    assert.equal(recovery?.retryBudgetHint, undefined);
    assert.equal(recovery?.retryBudgetHintLength, longRetryBudgetHint.length);
    assert.equal(recovery?.retryBudgetHintPreview, longRetryBudgetHint.slice(0, 80));
    assert.equal(recovery?.nextDiagnosticTool, undefined);
    assert.equal(recovery?.nextDiagnosticToolLength, longDiagnosticTool.length);
    assert.equal(recovery?.nextDiagnosticToolPreview, longDiagnosticTool.slice(0, 80));
    assert.equal(recovery?.nextDiagnosticInputPath, undefined);
    assert.equal(recovery?.nextDiagnosticInputPathLength, longDiagnosticInputPath.length);
    assert.equal(recovery?.nextDiagnosticInputPathPreview, longDiagnosticInputPath.slice(0, 80));
    assert.equal(recovery?.nextDiagnosticProviderCount, 6);
    assert.deepEqual(recovery?.nextDiagnosticProvidersPreview, longDiagnosticProviders.map((item) => item.slice(0, 80)));
    assert.equal(recovery?.rawStepResults, undefined);
  }

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal((standard.data?.recoverySummary as { nextTool?: string }).nextTool, longNextTool);
  assert.deepEqual((standard.evidence.recoverySummary as { rawStepResults?: unknown[] }).rawStepResults, [{ traceId: "hidden" }]);
});

test("summary evidence level bounds string preview item length", () => {
  const longTool = `tool.${"t".repeat(120)}`;
  const longWarning = `warning ${"w".repeat(120)}`;
  const longEffect = `effect.${"e".repeat(120)}`;
  const longCheck = `check.${"c".repeat(120)}`;
  const baseResult = {
    ok: false,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-string-preview-item-summary",
    stalenessMs: 0,
    warnings: [longWarning],
    evidence: {
      sideEffects: [longEffect],
      planSummary: {
        plannedTools: [longTool],
        expectedCheckNames: [longCheck]
      },
      recoverySummary: {
        failedCheckNames: [longCheck]
      },
      verificationChecks: [
        { name: longCheck, passed: false }
      ]
    },
    data: {
      tools: [longTool],
      sideEffects: [longEffect],
      planSummary: {
        plannedTools: [longTool],
        expectedCheckNames: [longCheck]
      },
      recoverySummary: {
        failedCheckNames: [longCheck]
      }
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.warnings[0], longWarning.slice(0, 80));
  assert.deepEqual(summary.summary?.toolsPreview, [longTool.slice(0, 80)]);
  assert.deepEqual(summary.summary?.sideEffectsPreview, [longEffect.slice(0, 80)]);
  const summaryPlan = summary.summary?.planSummary as { plannedToolsPreview?: string[]; expectedCheckNamesPreview?: string[] };
  assert.deepEqual(summaryPlan.plannedToolsPreview, [longTool.slice(0, 80)]);
  assert.deepEqual(summaryPlan.expectedCheckNamesPreview, [longCheck.slice(0, 80)]);
  const summaryRecovery = summary.summary?.recoverySummary as { failedCheckNamesPreview?: string[] };
  assert.deepEqual(summaryRecovery.failedCheckNamesPreview, [longCheck.slice(0, 80)]);
  assert.deepEqual(summary.evidence.sideEffectsPreview, [longEffect.slice(0, 80)]);
  assert.deepEqual(summary.evidence.verificationFailedCheckNamesPreview, [longCheck.slice(0, 80)]);
  const evidenceChecks = summary.evidence.verificationChecks as Array<{ name?: string; nameLength?: number; namePreview?: string }>;
  assert.equal(evidenceChecks[0].name, undefined);
  assert.equal(evidenceChecks[0].nameLength, longCheck.length);
  assert.equal(evidenceChecks[0].namePreview, longCheck.slice(0, 80));

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.warnings[0], longWarning);
  assert.deepEqual(standard.data?.tools, [longTool]);
  assert.deepEqual(standard.evidence.sideEffects, [longEffect]);
});

test("summary evidence level bounds step summary tool fields", () => {
  const longTool = `automation.${"t".repeat(120)}`;
  const longError = `error_${"e".repeat(120)}`;
  const baseResult = {
    ok: false,
    capability: "automation.step",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-step-tool-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      planSummary: {
        plannedTools: [longTool]
      },
      executionSummary: {
        lastStep: longTool,
        stepsRun: 1
      },
      plannedStepResults: [
        { index: 0, tool: longTool, planned: true }
      ],
      stepResults: [
        { index: 0, tool: longTool, ok: false, errorCode: longError }
      ]
    },
    data: {
      planSummary: {
        plannedTools: [longTool]
      },
      executionSummary: {
        lastStep: longTool,
        stepsRun: 1
      },
      plannedStepResults: [
        { index: 0, tool: longTool, planned: true }
      ],
      stepResults: [
        { index: 0, tool: longTool, ok: false, errorCode: longError }
      ]
    }
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  for (const stepSummary of [summary.summary?.stepSummary, summary.evidence.stepSummary] as Array<Record<string, unknown> | undefined>) {
    const nested = stepSummary as {
      plannedTools?: string[];
      runTools?: string[];
      lastTool?: string;
      lastToolLength?: number;
      lastToolPreview?: string;
      failedSteps?: Array<{
        index?: number;
        tool?: string;
        toolLength?: number;
        toolPreview?: string;
        errorCode?: string;
        errorCodeLength?: number;
        errorCodePreview?: string;
      }>;
    };
    assert.deepEqual(nested.plannedTools, [longTool.slice(0, 80)]);
    assert.deepEqual(nested.runTools, [longTool.slice(0, 80)]);
    assert.equal(nested.lastTool, undefined);
    assert.equal(nested.lastToolLength, longTool.length);
    assert.equal(nested.lastToolPreview, longTool.slice(0, 80));
    assert.equal(nested.failedSteps?.[0]?.index, 0);
    assert.equal(nested.failedSteps?.[0]?.tool, undefined);
    assert.equal(nested.failedSteps?.[0]?.toolLength, longTool.length);
    assert.equal(nested.failedSteps?.[0]?.toolPreview, longTool.slice(0, 80));
    assert.equal(nested.failedSteps?.[0]?.errorCode, undefined);
    assert.equal(nested.failedSteps?.[0]?.errorCodeLength, longError.length);
    assert.equal(nested.failedSteps?.[0]?.errorCodePreview, longError.slice(0, 80));
  }

  const standard = applyEvidenceLevel(baseResult, "standard");
  const standardStep = (standard.data?.stepResults as Array<{ tool?: string; errorCode?: string }>)[0];
  assert.equal(standardStep.tool, longTool);
  assert.equal(standardStep.errorCode, longError);
});

test("summary evidence level bounds required profile lists", () => {
  const profiles = Array.from({ length: 10 }, (_, index) => `profile.${index}.${"p".repeat(120)}`);
  const impacts = Array.from({ length: 10 }, (_, index) => `impact.${index}.${"i".repeat(120)}`);
  const requiredImpacts = Array.from({ length: 10 }, (_, index) => `required.${index}.${"r".repeat(120)}`);
  const baseResult = {
    ok: false,
    capability: "workflow.run",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-required-profiles-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      requiredImpact: requiredImpacts,
      requiredProfiles: profiles,
      expectedImpact: impacts
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.evidence.requiredProfiles, undefined);
  assert.equal(summary.evidence.requiredProfilesCount, 10);
  assert.equal((summary.evidence.requiredProfilesPreview as string[]).length, 8);
  assert.equal((summary.evidence.requiredProfilesPreview as string[])[0], profiles[0].slice(0, 80));
  assert.equal(summary.evidence.expectedImpact, undefined);
  assert.equal(summary.evidence.expectedImpactCount, 10);
  assert.equal((summary.evidence.expectedImpactPreview as string[]).length, 8);
  assert.equal((summary.evidence.expectedImpactPreview as string[])[0], impacts[0].slice(0, 80));
  assert.equal(summary.evidence.requiredImpact, undefined);
  assert.equal(summary.evidence.requiredImpactCount, 10);
  assert.equal((summary.evidence.requiredImpactPreview as string[]).length, 8);
  assert.equal((summary.evidence.requiredImpactPreview as string[])[0], requiredImpacts[0].slice(0, 80));

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.deepEqual(standard.evidence.requiredProfiles, profiles);
  assert.deepEqual(standard.evidence.expectedImpact, impacts);
  assert.deepEqual(standard.evidence.requiredImpact, requiredImpacts);
});

test("summary evidence level bounds object-shaped evidence", () => {
  const longKey = `selector.${"s".repeat(120)}`;
  const requested = Array.from({ length: 10 }, (_, index) => `provider.${index}.${"p".repeat(120)}`);
  const query = {
    selector: "#save",
    text: "Save draft",
    role: "button",
    [longKey]: "do not expose"
  };
  const providerEvidence = {
    captureReliable: false,
    platform: "linux",
    nested: { verbose: true }
  };
  const baseResult = {
    ok: false,
    capability: "target.resolve",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-object-shaped-evidence-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      query,
      providerEvidence,
      requested,
      guardBounds: { left: 1, top: 2, width: 3, height: 4, rawRect: "hidden" },
      bounds: { left: 5, top: 6, width: 7, height: 8, nested: { verbose: true } }
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.evidence.query, undefined);
  assert.deepEqual(summary.evidence.querySummary, {
    type: "object",
    keyCount: 4,
    keysPreview: ["selector", "text", "role", longKey.slice(0, 80)]
  });
  assert.equal(summary.evidence.providerEvidence, undefined);
  assert.deepEqual(summary.evidence.providerEvidenceSummary, {
    type: "object",
    keyCount: 3,
    keysPreview: ["captureReliable", "platform", "nested"]
  });
  assert.equal(summary.evidence.requested, undefined);
  assert.equal(summary.evidence.requestedProviderCount, 10);
  assert.equal((summary.evidence.requestedProvidersPreview as string[]).length, 8);
  assert.equal((summary.evidence.requestedProvidersPreview as string[])[0], requested[0].slice(0, 80));
  assert.deepEqual(summary.evidence.guardBounds, { left: 1, top: 2, width: 3, height: 4 });
  assert.deepEqual(summary.evidence.bounds, { left: 5, top: 6, width: 7, height: 8 });

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.deepEqual(standard.evidence.query, query);
  assert.deepEqual(standard.evidence.providerEvidence, providerEvidence);
  assert.deepEqual(standard.evidence.requested, requested);
  assert.equal((standard.evidence.guardBounds as { rawRect?: string }).rawRect, "hidden");
});

test("summary evidence level bounds blocked action evidence", () => {
  const longText = `blocked.${"b".repeat(120)}`;
  const blockedActions = Array.from({ length: 5 }, (_, index) => ({
    path: index === 0 ? longText : `actions.${index}`,
    type: index === 0 ? longText : "shell",
    reason: index === 0 ? longText : "unsupported",
    payload: { command: `cmd-${index}` }
  }));
  const baseResult = {
    ok: true,
    capability: "maa.pipeline",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-blocked-actions-evidence-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      blockedActions
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.evidence.blockedActions, undefined);
  assert.equal(summary.evidence.blockedActionCount, 5);
  const preview = summary.evidence.blockedActionsPreview as Array<Record<string, unknown>>;
  assert.equal(preview.length, 4);
  assert.equal(preview[0].path, undefined);
  assert.equal(preview[0].pathLength, longText.length);
  assert.equal(preview[0].pathPreview, longText.slice(0, 80));
  assert.equal(preview[0].type, undefined);
  assert.equal(preview[0].typeLength, longText.length);
  assert.equal(preview[0].typePreview, longText.slice(0, 80));
  assert.equal(preview[0].reason, undefined);
  assert.equal(preview[0].reasonLength, longText.length);
  assert.equal(preview[0].reasonPreview, longText.slice(0, 80));
  assert.equal(preview[0].payload, undefined);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.deepEqual(standard.evidence.blockedActions, blockedActions);
});

test("summary evidence level bounds evidence scalar strings", () => {
  const longValue = `value.${"v".repeat(120)}`;
  const baseResult = {
    ok: false,
    capability: "system.exec",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-evidence-scalar-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      automationProfile: longValue,
      policy: longValue,
      enableEnv: longValue,
      requiredImpact: "system",
      captureMethod: longValue,
      windowState: longValue,
      mode: longValue,
      route: longValue,
      direction: longValue,
      actionPreflight: longValue,
      verificationStatus: longValue,
      failedTraceId: longValue,
      provider: longValue,
      trustedFullAuto: true,
      defaultVisible: false,
      endpointConfigured: true,
      pointerMoved: false,
      foregroundChanged: false
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  for (const key of ["automationProfile", "policy", "enableEnv", "captureMethod", "windowState", "mode", "route", "direction", "actionPreflight", "verificationStatus", "failedTraceId", "provider"]) {
    assert.equal(summary.evidence[key], undefined);
    assert.equal(summary.evidence[`${key}Length`], longValue.length);
    assert.equal(summary.evidence[`${key}Preview`], longValue.slice(0, 80));
  }
  assert.equal(summary.evidence.requiredImpact, "system");
  assert.equal(summary.evidence.trustedFullAuto, true);
  assert.equal(summary.evidence.defaultVisible, false);
  assert.equal(summary.evidence.endpointConfigured, true);
  assert.equal(summary.evidence.pointerMoved, false);
  assert.equal(summary.evidence.foregroundChanged, false);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.evidence.automationProfile, longValue);
  assert.equal(standard.evidence.provider, longValue);
  assert.equal(standard.evidence.direction, longValue);
});

test("summary evidence level includes screenshot throttle retry context", () => {
  const baseResult = {
    ok: false,
    capability: "screenshot.capture",
    provider: "capture-router",
    durationMs: 1,
    traceId: "trace-screenshot-throttle-summary",
    stalenessMs: null,
    warnings: [],
    evidence: {
      minIntervalMs: 1000,
      elapsedMs: 250
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.evidence.minIntervalMs, 1000);
  assert.equal(summary.evidence.elapsedMs, 250);
  assert.equal(summary.evidence.retryAfterMs, 750);

  const elapsedPastInterval = applyEvidenceLevel({
    ...baseResult,
    evidence: {
      minIntervalMs: 1000,
      elapsedMs: 1200
    }
  }, "summary");
  assert.equal(elapsedPastInterval.evidence.retryAfterMs, 0);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.evidence.minIntervalMs, 1000);
  assert.equal(standard.evidence.elapsedMs, 250);
  assert.equal(standard.evidence.retryAfterMs, undefined);
});

test("summary evidence level redacts audit path", () => {
  const baseResult = {
    ok: true,
    capability: "system.exec",
    provider: "unit",
    durationMs: 1,
    traceId: "trace-audit-path-summary",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      auditId: "audit_1",
      auditPath: "C:/Users/example/AppData/Local/WindowsControlMcp/audit/audit_1.json",
      auditSummary: { state: "written", auditId: "audit_1" }
    },
    data: {}
  };

  const summary = applyEvidenceLevel(baseResult, "summary");
  assert.equal(summary.evidence.auditId, "audit_1");
  assert.equal(summary.evidence.auditPath, undefined);
  assert.equal(summary.evidence.auditPathPresent, true);

  const standard = applyEvidenceLevel(baseResult, "standard");
  assert.equal(standard.evidence.auditPath, "C:/Users/example/AppData/Local/WindowsControlMcp/audit/audit_1.json");
});

test("enabled intrusive tool requires acknowledgement", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1" });
  const result = await runtime.runTool("exec.run", { argv: ["whoami"] });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
  const planSummary = result.evidence.planSummary as { blockedReason?: string; recommendedAction?: string; plannedTools?: string[] };
  assert.equal(planSummary.blockedReason, "acknowledgeIntrusive");
  assert.equal(planSummary.recommendedAction, "submit-plan");
  assert.deepEqual(planSummary.plannedTools, ["exec.run"]);
  const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-plan-blocked");
  assert.equal(auditSummary.required, false);
  assert.equal(auditSummary.reason, "acknowledgeIntrusive");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; nextInputPath?: string; nextInputValue?: boolean; nextInputFeasible?: boolean; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "submit-plan");
  assert.equal(recoverySummary.nextInputPath, "acknowledgeIntrusive");
  assert.equal(recoverySummary.nextInputValue, true);
  assert.equal(recoverySummary.nextInputFeasible, true);
  assert.equal(recoverySummary.nextRetryClass, "input-refinement");
  const executionSummary = result.evidence.executionSummary as { state?: string; failedStep?: string; errorCode?: string };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.failedStep, "exec.run");
  assert.equal(executionSummary.errorCode, "intrusive_ack_required");
});

test("enabled intrusive tool requires a reason", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1" });
  const result = await runtime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('ok')"],
    acknowledgeIntrusive: true
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
  const planSummary = result.evidence.planSummary as { blockedReason?: string; recommendedAction?: string };
  assert.equal(planSummary.blockedReason, "reason");
  assert.equal(planSummary.recommendedAction, "submit-plan");
  const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-plan-blocked");
  assert.equal(auditSummary.required, false);
  assert.equal(auditSummary.reason, "reason");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "submit-plan");
  assert.equal(recoverySummary.nextInputPath, "reason");
  assert.equal(recoverySummary.nextInputValue, null);
  assert.equal(recoverySummary.nextInputFeasible, false);
  assert.equal(recoverySummary.nextRetryClass, "input-refinement");
  const executionSummary = result.evidence.executionSummary as { state?: string; failedStep?: string; errorCode?: string };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.failedStep, "exec.run");
  assert.equal(executionSummary.errorCode, "intrusive_ack_required");
});

test("enabled desktop intrusive tool requires expected impact", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND: "1" });
  const result = await runtime.runTool("window.focus", {
    windowHandleHash: "unit-window",
    acknowledgeIntrusive: true,
    reason: "unit test"
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
  assert.equal(result.evidence.requiredImpact, "foregroundMayChange");
  const planSummary = result.evidence.planSummary as { blockedReason?: string; recommendedAction?: string };
  assert.equal(planSummary.blockedReason, "expectedImpact");
  assert.equal(planSummary.recommendedAction, "submit-plan");
  const recoverySummary = result.evidence.recoverySummary as { nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean };
  assert.equal(recoverySummary.nextInputPath, "expectedImpact");
  assert.equal(recoverySummary.nextInputValue, "foregroundMayChange");
  assert.equal(recoverySummary.nextInputFeasible, true);
});

test("enabled pointer tool requires expected impact", async () => {
  const moveRuntime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER: "1" });
  const moveResult = await moveRuntime.runTool("pointer.move", {
    x: 10,
    y: 20,
    acknowledgeIntrusive: true,
    reason: "unit test"
  });
  assert.equal(moveResult.ok, false);
  assert.equal(moveResult.error?.code, "intrusive_ack_required");
  assert.equal(moveResult.evidence.requiredImpact, "pointerMoved");
  const movePlanSummary = moveResult.evidence.planSummary as { blockedReason?: string };
  assert.equal(movePlanSummary.blockedReason, "expectedImpact");

  const clickRuntime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER: "1" });
  const clickResult = await clickRuntime.runTool("pointer.click", {
    x: 10,
    y: 20,
    acknowledgeIntrusive: true,
    reason: "unit test"
  });
  assert.equal(clickResult.ok, false);
  assert.equal(clickResult.error?.code, "intrusive_ack_required");
  assert.equal(clickResult.evidence.requiredImpact, "pointerClicked");
  const clickRecoverySummary = clickResult.evidence.recoverySummary as { nextInputValue?: string };
  assert.equal(clickRecoverySummary.nextInputValue, "pointerClicked");
});

test("enabled keyboard tool requires expected impact", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD: "1" });
  const result = await runtime.runTool("input.type", {
    text: "alpha",
    acknowledgeIntrusive: true,
    reason: "unit test"
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
  assert.equal(result.evidence.requiredImpact, "keyboardInput");
  const recoverySummary = result.evidence.recoverySummary as { nextInputPath?: string; nextInputValue?: string };
  assert.equal(recoverySummary.nextInputPath, "expectedImpact");
  assert.equal(recoverySummary.nextInputValue, "keyboardInput");
});

test("exec.run uses argv-only execution when enabled and acknowledged", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-exec-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("exec.run", {
      argv: [process.execPath, "-e", "console.log('argv-only')"],
      acknowledgeIntrusive: true,
      reason: "unit test"
    });
    assert.equal(result.ok, true);
    assert.equal(result.evidence.shell, false);
    assert.equal(typeof result.evidence.auditPath, "string");
    assert.equal(result.data?.execution && typeof result.data.execution === "object", true);
    const execution = result.data?.execution as { stdout?: string; shell?: boolean };
    assert.equal(execution.shell, false);
    assert.equal(execution.stdout?.trim(), "argv-only");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("input profile runs host pointer move and click without per-call acknowledgement", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "input-auto" });
  const runtimeHooks = runtime as unknown as {
    pointerMove: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    pointerClick: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
  };
  runtimeHooks.pointerMove = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "input.pointer",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-pointer-move",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      x: args.x,
      y: args.y,
      pointerMoved: true,
      foregroundChanged: false,
      keyboardInput: false,
      trustedFullAuto: true,
      automationProfile: "input-auto"
    },
    data: {
      action: { action: "move", pointerMoved: true },
      x: args.x,
      y: args.y
    }
  });
  runtimeHooks.pointerClick = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "input.pointer",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-pointer-click",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      x: args.x,
      y: args.y,
      pointerMoved: true,
      pointerClicked: true,
      foregroundChanged: false,
      keyboardInput: false,
      trustedFullAuto: true,
      automationProfile: "input-auto"
    },
    data: {
      action: { action: "click", pointerMoved: true, pointerClicked: true },
      x: args.x,
      y: args.y
    }
  });

  const moved = await runtime.runTool("pointer.move", { x: 10, y: 20 });
  assert.equal(moved.ok, true);
  assert.equal(moved.evidence.pointerMoved, true);
  assert.equal(moved.evidence.foregroundChanged, false);
  assert.equal(moved.evidence.keyboardInput, false);

  const clicked = await runtime.runTool("pointer.click", { x: 10, y: 20 });
  assert.equal(clicked.ok, true);
  assert.equal(clicked.evidence.pointerMoved, true);
  assert.equal(clicked.evidence.pointerClicked, true);
  const summary = applyEvidenceLevel(clicked, "summary");
  assert.equal(summary.evidence.pointerMoved, true);
  assert.equal(summary.evidence.pointerClicked, true);
});

test("input profile runs host keyboard fallback without per-call acknowledgement", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "input-auto" });
  const runtimeHooks = runtime as unknown as {
    inputType: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    inputKey: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
  };
  runtimeHooks.inputType = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "input.keyboard",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-input-type",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      textLength: typeof args.text === "string" ? args.text.length : 0,
      keyboardInput: true,
      pointerMoved: false,
      foregroundChanged: false,
      trustedFullAuto: true,
      automationProfile: "input-auto"
    },
    data: {
      action: { action: "type", keyboardInput: true },
      textLength: typeof args.text === "string" ? args.text.length : 0
    }
  });
  runtimeHooks.inputKey = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "input.keyboard",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-input-key",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      key: args.key,
      keyboardInput: true,
      pointerMoved: false,
      foregroundChanged: false,
      trustedFullAuto: true,
      automationProfile: "input-auto"
    },
    data: {
      action: { action: "key", keyboardInput: true },
      key: args.key
    }
  });

  const typed = await runtime.runTool("input.type", { text: "alpha" });
  assert.equal(typed.ok, true);
  assert.equal(typed.evidence.keyboardInput, true);
  assert.equal(typed.evidence.pointerMoved, false);
  assert.equal(typed.evidence.foregroundChanged, false);
  assert.equal(typed.evidence.textLength, 5);
  const typedSummary = applyEvidenceLevel(typed, "summary");
  assert.equal(typedSummary.evidence.keyboardInput, true);
  assert.equal(typedSummary.evidence.textLength, 5);

  const keyed = await runtime.runTool("input.key", { key: "Enter" });
  assert.equal(keyed.ok, true);
  assert.equal(keyed.evidence.keyboardInput, true);
  assert.equal(keyed.evidence.key, "Enter");
});

test("desktop profile runs host window focus and restore without per-call acknowledgement", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto" });
  const runtimeHooks = runtime as unknown as {
    windowFocus: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    windowRestore: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
  };
  runtimeHooks.windowFocus = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "window.foreground",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-window-focus",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      rawHandleRedacted: true,
      windowHandleHash: args.windowHandleHash,
      foregroundChanged: true,
      pointerMoved: false,
      keyboardInput: false,
      trustedFullAuto: true,
      automationProfile: "desktop-auto"
    },
    data: {
      action: { action: "focus", foregroundChanged: true, pointerMoved: false },
      windowHandleHash: args.windowHandleHash
    }
  });
  runtimeHooks.windowRestore = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "window.restore",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-window-restore",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      rawHandleRedacted: true,
      windowHandleHash: args.windowHandleHash,
      restoreRecommended: true,
      restoreApplied: true,
      foregroundChanged: false,
      boundsChanged: true,
      pointerMoved: false,
      keyboardInput: false,
      trustedFullAuto: true,
      automationProfile: "desktop-auto"
    },
    data: {
      action: { action: "restore", restoreApplied: true, boundsChanged: true },
      windowHandleHash: args.windowHandleHash
    }
  });

  const focused = await runtime.runTool("window.focus", { windowHandleHash: "unit-window" });
  assert.equal(focused.ok, true);
  assert.equal(focused.evidence.foregroundChanged, true);
  assert.equal(focused.evidence.pointerMoved, false);
  assert.equal(focused.evidence.keyboardInput, false);
  const focusSummary = applyEvidenceLevel(focused, "summary");
  assert.equal(focusSummary.evidence.foregroundChanged, true);
  assert.equal(focusSummary.evidence.keyboardInput, false);

  const restored = await runtime.runTool("window.restore", { windowHandleHash: "unit-window" });
  assert.equal(restored.ok, true);
  assert.equal(restored.evidence.restoreRecommended, true);
  assert.equal(restored.evidence.restoreApplied, true);
  assert.equal(restored.evidence.boundsChanged, true);
  const restoreSummary = applyEvidenceLevel(restored, "summary");
  assert.equal(restoreSummary.evidence.restoreRecommended, true);
  assert.equal(restoreSummary.evidence.restoreApplied, true);
  assert.equal(restoreSummary.evidence.boundsChanged, true);
});

test("window focus fallback summary preserves restore recommendation", () => {
  const tool = TOOL_BY_NAME.get("window.focus");
  assert.equal(Boolean(tool), true);
  const result: ToolResult = {
    ok: false,
    capability: tool?.capability ?? "window.foreground",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-window-focus-restore-recommended",
    stalenessMs: null,
    warnings: [],
    evidence: {
      rawHandleRedacted: true,
      windowHandleHash: "unit-window",
      mode: "named-pipe",
      windowsStatus: "permission_denied",
      windowsStatusReason: "Windows rejected foreground activation for the requested window.",
      restoreRecommended: true,
      restoreApplied: false,
      foregroundChanged: false,
      pointerMoved: false,
      keyboardInput: false
    },
    error: {
      code: "intrusive_fallback_required" as const,
      message: "window.focus requires window.restore before foreground activation for minimized windows.",
      capability: tool?.capability ?? "window.foreground",
      provider: "windows-host",
      recoverable: true,
      nextAction: "Run window.restore before retrying window.focus."
    }
  };

  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.evidence.windowsStatus, "permission_denied");
  assert.equal(summary.evidence.windowsStatusReason, "Windows rejected foreground activation for the requested window.");
  assert.equal(summary.evidence.restoreRecommended, true);
  assert.equal(summary.evidence.restoreApplied, false);
  assert.equal(summary.evidence.foregroundChanged, false);
  assert.equal(summary.evidence.pointerMoved, false);
  assert.equal(summary.evidence.keyboardInput, false);
  assert.equal(summary.error?.code, "intrusive_fallback_required");
});

test("desktop-auto exposes desktop automation tools without system execution tools", () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto" });
  const visible = new Set(runtime.listTools().map((tool) => tool.name));
  for (const name of ["clipboard.set", "window.focus", "window.restore", "dom.find", "action.setValue", "action.select"]) {
    assert.equal(visible.has(name), true, `${name} should be visible in desktop-auto`);
  }
  for (const name of ["input.type", "input.key", "pointer.move", "pointer.click", "exec.run", "admin.request", "maa.run", "workflow.run", "audit.query"]) {
    assert.equal(visible.has(name), false, `${name} should stay hidden in desktop-auto`);
  }
});

test("input-auto exposes physical input fallback but not system tools", () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "input-auto" });
  const visible = new Set(runtime.listTools().map((tool) => tool.name));
  for (const name of ["input.type", "input.key", "pointer.move", "pointer.click"]) {
    assert.equal(visible.has(name), true, `${name} should be visible in input-auto`);
  }
  for (const name of ["exec.run", "admin.request", "maa.run", "workflow.run", "audit.query"]) {
    assert.equal(visible.has(name), false, `${name} should stay hidden in input-auto`);
  }
});

test("system-auto exposes system automation tools without physical input fallback", () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "system-auto" });
  const visible = new Set(runtime.listTools().map((tool) => tool.name));
  for (const name of ["exec.run", "admin.request", "maa.run", "workflow.run"]) {
    assert.equal(visible.has(name), true, `${name} should be visible in system-auto`);
  }
  for (const name of ["input.type", "input.key", "pointer.move", "pointer.click", "audit.query"]) {
    assert.equal(visible.has(name), false, `${name} should stay hidden in system-auto`);
  }
});

test("capabilities.list returns compact profile policy manifest without expanding default tools", async () => {
  const runtime = new WindowsControlRuntime({});
  assert.deepEqual(runtime.listTools().map((tool) => tool.name), [...DEFAULT_TOOL_NAMES]);

  const result = await runtime.runTool("capabilities.list", {});
  assert.equal(result.ok, true);
  const manifest = result.data?.policyManifest as {
    automationProfile?: string;
    profileSource?: string;
    trustedFullAuto?: boolean;
    acknowledgementWaived?: boolean;
    publicToolCount?: number;
    hiddenToolScope?: string;
    visibleToolCount?: number;
    hiddenToolCount?: number;
    hiddenTools?: string[];
    defaultEvidenceLevel?: string;
    outputBudgetHint?: string;
    responseControlArgs?: string[];
    responseControlArgsExcludedFromPlanIdentity?: boolean;
    planIdentityExcludedArgs?: string[];
    targetBindingRequired?: boolean;
    screenshotTargetRequired?: boolean;
    internalQueryToolCount?: number;
    internalQueryTools?: string[];
    explicitEnvOnlyToolCount?: number;
    explicitEnvOnlyTools?: string[];
    envGatedToolCount?: number;
    envGatedTools?: string[];
    profileGates?: Array<{ profile?: string }>;
    currentProfileGate?: { profile?: string; profileGateToolScope?: string; enabledHiddenToolCount?: number; enabledHiddenTools?: string[]; excludedExplicitEnvOnlyToolCount?: number; excludedExplicitEnvOnlyTools?: string[]; allProfileGateableHiddenTools?: boolean };
  };
  assert.equal(manifest.automationProfile, "manual");
  assert.equal(manifest.profileSource, "manual-default");
  assert.equal(manifest.trustedFullAuto, false);
  assert.equal(manifest.acknowledgementWaived, false);
  assert.equal(manifest.publicToolCount, DEFAULT_TOOL_NAMES.length);
  assert.equal(manifest.hiddenToolScope, "profile-gateable-hidden-tools");
  assert.equal(manifest.visibleToolCount, DEFAULT_TOOL_NAMES.length);
  assert.equal(manifest.hiddenToolCount, HIDDEN_TOOL_NAMES.length);
  assert.deepEqual(manifest.hiddenTools, [...HIDDEN_TOOL_NAMES]);
  assert.equal(manifest.defaultEvidenceLevel, "summary");
  assert.equal(manifest.outputBudgetHint, "maxOutputTokens");
  assert.deepEqual(manifest.responseControlArgs, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(manifest.responseControlArgsExcludedFromPlanIdentity, true);
  assert.deepEqual(manifest.planIdentityExcludedArgs, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(manifest.targetBindingRequired, true);
  assert.equal(manifest.screenshotTargetRequired, true);
  assert.equal(manifest.internalQueryToolCount, 1);
  assert.deepEqual(manifest.internalQueryTools, ["audit.query"]);
  assert.equal(manifest.explicitEnvOnlyToolCount, 1);
  assert.deepEqual(manifest.explicitEnvOnlyTools, ["audit.query"]);
  assert.equal(manifest.envGatedToolCount, listEnvGatedToolNames().length);
  assert.equal(manifest.envGatedTools?.includes("audit.query"), true);
  assert.equal(manifest.currentProfileGate?.profile, "manual");
  assert.equal(manifest.currentProfileGate?.profileGateToolScope, "profile-gateable-hidden-tools");
  assert.equal(manifest.currentProfileGate?.enabledHiddenToolCount, 0);
  assert.deepEqual(manifest.currentProfileGate?.enabledHiddenTools, []);
  assert.equal(manifest.currentProfileGate?.excludedExplicitEnvOnlyToolCount, 1);
  assert.deepEqual(manifest.currentProfileGate?.excludedExplicitEnvOnlyTools, ["audit.query"]);
  assert.equal(manifest.currentProfileGate?.allProfileGateableHiddenTools, false);
  assert.equal(manifest.profileGates?.length, 5);

  const summary = applyEvidenceLevel(result, "summary");
  const compact = summary.summary?.policyManifest as {
    automationProfile?: string;
    publicToolCount?: number;
    hiddenToolScope?: string;
    hiddenToolCount?: number;
    hiddenTools?: unknown;
    hiddenToolsPreview?: string[];
    responseControlArgCount?: number;
    responseControlArgs?: unknown;
    responseControlArgsPreview?: string[];
    responseControlArgsExcludedFromPlanIdentity?: boolean;
    planIdentityExcludedArgCount?: number;
    planIdentityExcludedArgs?: unknown;
    planIdentityExcludedArgsPreview?: string[];
    internalQueryToolCount?: number;
    internalQueryTools?: unknown;
    internalQueryToolsPreview?: string[];
    explicitEnvOnlyToolCount?: number;
    explicitEnvOnlyTools?: unknown;
    explicitEnvOnlyToolsPreview?: string[];
    envGatedToolCount?: number;
    envGatedTools?: unknown;
    envGatedToolsPreview?: string[];
    profileGateCount?: number;
    profileGates?: unknown;
    profileGatesPreview?: unknown[];
    currentProfileGate?: { profile?: string; profileGateToolScope?: string; enabledHiddenToolCount?: number; enabledHiddenTools?: unknown; enabledHiddenToolsPreview?: string[]; excludedExplicitEnvOnlyToolCount?: number; excludedExplicitEnvOnlyTools?: unknown; excludedExplicitEnvOnlyToolsPreview?: string[]; allProfileGateableHiddenTools?: boolean };
  };
  assert.equal(compact.automationProfile, "manual");
  assert.equal(compact.publicToolCount, DEFAULT_TOOL_NAMES.length);
  assert.equal(compact.hiddenToolScope, "profile-gateable-hidden-tools");
  assert.equal(compact.hiddenToolCount, HIDDEN_TOOL_NAMES.length);
  assert.equal(compact.hiddenTools, undefined);
  assert.deepEqual(compact.hiddenToolsPreview, [...HIDDEN_TOOL_NAMES].slice(0, 8));
  assert.equal(compact.responseControlArgCount, 2);
  assert.equal(compact.responseControlArgs, undefined);
  assert.deepEqual(compact.responseControlArgsPreview, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(compact.responseControlArgsExcludedFromPlanIdentity, true);
  assert.equal(compact.planIdentityExcludedArgCount, 2);
  assert.equal(compact.planIdentityExcludedArgs, undefined);
  assert.deepEqual(compact.planIdentityExcludedArgsPreview, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(compact.internalQueryToolCount, 1);
  assert.equal(compact.internalQueryTools, undefined);
  assert.deepEqual(compact.internalQueryToolsPreview, ["audit.query"]);
  assert.equal(compact.explicitEnvOnlyToolCount, 1);
  assert.equal(compact.explicitEnvOnlyTools, undefined);
  assert.deepEqual(compact.explicitEnvOnlyToolsPreview, ["audit.query"]);
  assert.equal(compact.envGatedToolCount, listEnvGatedToolNames().length);
  assert.equal(compact.envGatedTools, undefined);
  assert.equal(compact.envGatedToolsPreview?.length, Math.min(8, listEnvGatedToolNames().length));
  assert.equal(compact.profileGateCount, 5);
  assert.equal(compact.profileGates, undefined);
  assert.equal(compact.profileGatesPreview?.length, 5);
  assert.equal(compact.currentProfileGate?.profile, "manual");
  assert.equal(compact.currentProfileGate?.profileGateToolScope, "profile-gateable-hidden-tools");
  assert.equal(compact.currentProfileGate?.enabledHiddenToolCount, 0);
  assert.equal(compact.currentProfileGate?.enabledHiddenTools, undefined);
  assert.deepEqual(compact.currentProfileGate?.enabledHiddenToolsPreview, []);
  assert.equal(compact.currentProfileGate?.excludedExplicitEnvOnlyToolCount, 1);
  assert.equal(compact.currentProfileGate?.excludedExplicitEnvOnlyTools, undefined);
  assert.deepEqual(compact.currentProfileGate?.excludedExplicitEnvOnlyToolsPreview, ["audit.query"]);
  assert.equal(compact.currentProfileGate?.allProfileGateableHiddenTools, false);
});

test("capabilities.list policy manifest exposes active dev-auto policy", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "dev-auto" });
  const result = await runtime.runTool("capabilities.list", { includeHidden: true });
  assert.equal(result.ok, true);
  const manifest = result.data?.policyManifest as {
    automationProfile?: string;
    trustedFullAuto?: boolean;
    acknowledgementWaived?: boolean;
    enabledOptionalToolCount?: number;
    auditRequiredVisibleToolCount?: number;
    auditRequiredTools?: string[];
    explicitEnvOnlyToolCount?: number;
    explicitEnvOnlyTools?: string[];
    currentProfileGate?: { profile?: string; profileGateToolScope?: string; enabledHiddenToolCount?: number; enabledHiddenTools?: string[]; excludedExplicitEnvOnlyToolCount?: number; excludedExplicitEnvOnlyTools?: string[]; allProfileGateableHiddenTools?: boolean; allHiddenTools?: boolean };
  };
  assert.equal(manifest.automationProfile, "dev-auto");
  assert.equal(manifest.trustedFullAuto, true);
  assert.equal(manifest.acknowledgementWaived, true);
  assert.equal(manifest.enabledOptionalToolCount, HIDDEN_TOOL_NAMES.length);
  assert.equal(manifest.auditRequiredVisibleToolCount, 4);
  assert.equal(runtime.listTools().some((tool) => tool.name === "audit.query"), false);
  const profileOnlyAuditQuery = await runtime.runTool("audit.query", {});
  assert.equal(profileOnlyAuditQuery.ok, false);
  assert.equal(profileOnlyAuditQuery.error?.code, "capability_disabled");
  assert.deepEqual(manifest.auditRequiredTools, ["exec.run", "admin.request", "workflow.run", "maa.run"]);
  assert.equal(manifest.explicitEnvOnlyToolCount, 1);
  assert.deepEqual(manifest.explicitEnvOnlyTools, ["audit.query"]);
  assert.equal(manifest.currentProfileGate?.profile, "dev-auto");
  assert.equal(manifest.currentProfileGate?.profileGateToolScope, "profile-gateable-hidden-tools");
  assert.equal(manifest.currentProfileGate?.enabledHiddenToolCount, HIDDEN_TOOL_NAMES.length);
  assert.deepEqual(manifest.currentProfileGate?.enabledHiddenTools, [...HIDDEN_TOOL_NAMES]);
  assert.equal(manifest.currentProfileGate?.excludedExplicitEnvOnlyToolCount, 1);
  assert.deepEqual(manifest.currentProfileGate?.excludedExplicitEnvOnlyTools, ["audit.query"]);
  assert.equal(manifest.currentProfileGate?.allProfileGateableHiddenTools, true);
  assert.equal(manifest.currentProfileGate?.allHiddenTools, true);

  const summary = applyEvidenceLevel(result, "summary");
  const compact = summary.summary?.policyManifest as {
    auditRequiredToolsPreview?: string[];
    currentProfileGate?: { profileGateToolScope?: string; enabledHiddenToolCount?: number; excludedExplicitEnvOnlyToolCount?: number; excludedExplicitEnvOnlyTools?: unknown; excludedExplicitEnvOnlyToolsPreview?: string[]; allProfileGateableHiddenTools?: boolean; allHiddenTools?: boolean; enabledHiddenTools?: unknown; enabledHiddenToolsPreview?: string[] };
  };
  assert.deepEqual(compact.auditRequiredToolsPreview, ["exec.run", "admin.request", "workflow.run", "maa.run"]);
  assert.equal(compact.currentProfileGate?.profileGateToolScope, "profile-gateable-hidden-tools");
  assert.equal(compact.currentProfileGate?.enabledHiddenToolCount, HIDDEN_TOOL_NAMES.length);
  assert.equal(compact.currentProfileGate?.excludedExplicitEnvOnlyToolCount, 1);
  assert.equal(compact.currentProfileGate?.excludedExplicitEnvOnlyTools, undefined);
  assert.deepEqual(compact.currentProfileGate?.excludedExplicitEnvOnlyToolsPreview, ["audit.query"]);
  assert.equal(compact.currentProfileGate?.allProfileGateableHiddenTools, true);
  assert.equal(compact.currentProfileGate?.allHiddenTools, true);
  assert.equal(compact.currentProfileGate?.enabledHiddenTools, undefined);
  assert.deepEqual(compact.currentProfileGate?.enabledHiddenToolsPreview, [...HIDDEN_TOOL_NAMES].slice(0, 8));
});

test("audit.query stays hidden by default and returns empty compact state when enabled", async () => {
  const blocked = await new WindowsControlRuntime({}).runTool("audit.query", {});
  assert.equal(blocked.ok, false);
  assert.equal(blocked.error?.code, "capability_disabled");
  assert.equal(blocked.evidence.explicitEnvOnly, true);
  assert.equal(blocked.evidence.profileGateable, false);
  assert.deepEqual(blocked.evidence.profileGateProfiles, []);
  assert.deepEqual((blocked.evidence.recoverySummary as { profileGateProfiles?: string[] }).profileGateProfiles, []);
  const blockedSummary = applyEvidenceLevel(blocked, "summary");
  assert.equal(blockedSummary.evidence.explicitEnvOnly, true);
  assert.equal(blockedSummary.evidence.profileGateable, false);
  assert.equal(blockedSummary.evidence.profileGateProfiles, undefined);
  assert.deepEqual((blockedSummary.evidence as { profileGateProfilesPreview?: string[] }).profileGateProfilesPreview, []);
  const blockedRecovery = blockedSummary.evidence.recoverySummary as { nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; profileGateProfiles?: string[]; profileGateProfileCount?: number; profileGateProfilesPreview?: string[] };
  assert.equal(blockedRecovery.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY");
  assert.equal(blockedRecovery.nextInputValue, "1");
  assert.equal(blockedRecovery.nextInputFeasible, false);
  assert.equal(blockedRecovery.profileGateProfiles, undefined);
  assert.equal(blockedRecovery.profileGateProfileCount, 0);
  assert.deepEqual(blockedRecovery.profileGateProfilesPreview, []);

  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-audit-query-empty-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const query = await runtime.runTool("audit.query", {});
    assert.equal(query.ok, true);
    assert.equal(query.data?.auditDirPresent, false);
    assert.equal(query.data?.auditRecordCount, 0);
    assert.deepEqual(query.data?.auditRecords, []);
    const summary = applyEvidenceLevel(query, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.summary?.auditDirPresent, false);
    assert.equal(summary.summary?.auditRecordCount, 0);
    assert.deepEqual(summary.summary?.auditRecordsPreview, []);
    assert.equal(summary.evidence.auditRecordCount, 0);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("hidden profile tools expose profile-gateable preflight evidence", async () => {
  const blocked = await new WindowsControlRuntime({}).runTool("exec.run", { argv: [process.execPath, "-e", "console.log('blocked')"] });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.error?.code, "capability_disabled");
  assert.equal(blocked.evidence.explicitEnvOnly, false);
  assert.equal(blocked.evidence.profileGateable, true);
  assert.deepEqual(blocked.evidence.profileGateProfiles, ["system-auto", "dev-auto"]);
  assert.deepEqual((blocked.evidence.recoverySummary as { profileGateProfiles?: string[] }).profileGateProfiles, ["system-auto", "dev-auto"]);

  const summary = applyEvidenceLevel(blocked, "summary");
  assert.equal(summary.evidence.explicitEnvOnly, false);
  assert.equal(summary.evidence.profileGateable, true);
  assert.equal(summary.evidence.profileGateProfiles, undefined);
  assert.deepEqual((summary.evidence as { profileGateProfilesPreview?: string[] }).profileGateProfilesPreview, ["system-auto", "dev-auto"]);
  const recovery = summary.evidence.recoverySummary as { nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; profileGateProfiles?: string[]; profileGateProfileCount?: number; profileGateProfilesPreview?: string[] };
  assert.equal(recovery.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC");
  assert.equal(recovery.nextInputValue, "1");
  assert.equal(recovery.nextInputFeasible, false);
  assert.equal(recovery.profileGateProfiles, undefined);
  assert.equal(recovery.profileGateProfileCount, 2);
  assert.deepEqual(recovery.profileGateProfilesPreview, ["system-auto", "dev-auto"]);
});

test("audit.query returns bounded audit records and requires auditId for stored summary", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-audit-query-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_PROFILE: "system-auto",
      WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const rejected = await runtime.runTool("audit.query", { includeSummary: true });
    assert.equal(rejected.ok, false);
    assert.equal(rejected.error?.code, "validation_failed");

    const exec = await runtime.runTool("exec.run", {
      argv: [process.execPath, "-e", "console.log('audit-query')"]
    });
    assert.equal(exec.ok, true);
    assert.equal(typeof exec.data?.auditId, "string");

    const list = await runtime.runTool("audit.query", {
      action: "exec.run",
      outcome: "success",
      limit: 5
    });
    assert.equal(list.ok, true);
    assert.equal(list.data?.auditDirPresent, true);
    assert.equal(list.data?.auditRecordCount, 1);
    const records = list.data?.auditRecords as Array<{ auditId?: string; action?: string; outcome?: string; summary?: unknown; reasonPreview?: string; exitCode?: number; shell?: boolean; idempotencyKey?: string | null }>;
    assert.equal(records[0].auditId, exec.data?.auditId);
    assert.equal(records[0].action, "exec.run");
    assert.equal(records[0].outcome, "success");
    assert.equal(records[0].exitCode, 0);
    assert.equal(records[0].shell, false);
    assert.equal(records[0].idempotencyKey, undefined);
    assert.equal(records[0].summary, undefined);
    assert.equal(records[0].reasonPreview, "system-auto profile: exec.run");

    const withSummary = await runtime.runTool("audit.query", {
      auditId: exec.data?.auditId,
      includeSummary: true
    });
    assert.equal(withSummary.ok, true);
    const summaryRecords = withSummary.data?.auditRecords as Array<{ summary?: { exitCode?: number } }>;
    assert.equal(summaryRecords[0].summary?.exitCode, 0);

    const compact = applyEvidenceLevel(withSummary, "summary");
    assert.equal(compact.data, undefined);
    assert.equal(compact.summary?.auditRecordCount, 1);
    const preview = compact.summary?.auditRecordsPreview as Array<{ auditId?: string; summaryIncluded?: boolean; reasonPreview?: string; exitCode?: number }>;
    assert.equal(preview[0].auditId, exec.data?.auditId);
    assert.equal(preview[0].summaryIncluded, true);
    assert.equal(preview[0].reasonPreview, "system-auto profile: exec.run");
    assert.equal(preview[0].exitCode, 0);
    assert.equal((preview[0] as { summary?: unknown }).summary, undefined);
    assert.equal(compact.evidence.auditRecordCount, 1);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("audit.query filters automation records by idempotency and recovery provenance", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-audit-query-provenance-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_PROFILE: "system-auto",
      WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const automationIdempotencyKey = "unit-audit-query-automation-step";
    const step = await runtime.runTool("automation.step", {
      idempotencyKey: automationIdempotencyKey,
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" },
      verify: { expected: { actionType: "preview" } }
    });
    assert.equal(step.ok, true);
    assert.equal(typeof step.data?.auditId, "string");

    const byIdempotency = await runtime.runTool("audit.query", {
      action: "automation.step",
      idempotencyKey: automationIdempotencyKey
    });
    assert.equal(byIdempotency.ok, true);
    assert.equal(byIdempotency.data?.auditRecordCount, 1);
    const stepRecords = byIdempotency.data?.auditRecords as Array<{ auditId?: string; action?: string; idempotencyKey?: string; outcome?: string }>;
    assert.equal(stepRecords[0].auditId, step.data?.auditId);
    assert.equal(stepRecords[0].action, "automation.step");
    assert.equal(stepRecords[0].idempotencyKey, automationIdempotencyKey);
    assert.equal(stepRecords[0].outcome, "success");

    const sourceFailure = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit audit query provenance source",
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 5, y: 6 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(sourceFailure.ok, false);
    const sourceAuditId = (sourceFailure.evidence.auditSummary as { auditId?: string }).auditId;
    const recoverySummary = sourceFailure.evidence.recoverySummary as {
      innerRecoveryWorkflowInputPatches?: Array<{ path?: string; value?: string; sourceStepIndex?: number; sourceInputPath?: string }>;
    };
    assert.equal(typeof sourceAuditId, "string");
    assert.equal(Array.isArray(recoverySummary.innerRecoveryWorkflowInputPatches), true);

    const repaired = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit audit query provenance repaired",
      idempotencyKey: "unit-audit-query-workflow-repair",
      recoveryPatches: recoverySummary.innerRecoveryWorkflowInputPatches,
      recoveryPatchSourceAuditId: sourceAuditId,
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 5, y: 6 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(repaired.ok, true);

    const byRecoverySource = await runtime.runTool("audit.query", {
      action: "workflow.run",
      recoveryPatchSourceAuditId: sourceAuditId
    });
    assert.equal(byRecoverySource.ok, true);
    assert.equal(byRecoverySource.data?.auditRecordCount, 1);
    const workflowRecords = byRecoverySource.data?.auditRecords as Array<{ auditId?: string; action?: string; idempotencyKey?: string; recoveryPatchSourceAuditId?: string; outcome?: string }>;
    assert.equal(workflowRecords[0].auditId, repaired.evidence.auditId);
    assert.equal(workflowRecords[0].action, "workflow.run");
    assert.equal(workflowRecords[0].idempotencyKey, "unit-audit-query-workflow-repair");
    assert.equal(workflowRecords[0].recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(workflowRecords[0].outcome, "success");

    const compact = applyEvidenceLevel(byRecoverySource, "summary");
    const preview = compact.summary?.auditRecordsPreview as Array<{ recoveryPatchSourceAuditId?: string; idempotencyKey?: string }>;
    assert.equal(preview[0].recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(preview[0].idempotencyKey, "unit-audit-query-workflow-repair");

    const invalid = await runtime.runTool("audit.query", { sourceAuditId: "not-a-safe-id" });
    assert.equal(invalid.ok, false);
    assert.equal(invalid.error?.code, "validation_failed");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("legacy trusted full-auto maps to dev-auto and exposes all hidden tools", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-full-auto-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    assert.equal(resolveAutomationProfile({ WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO: "1" }), "dev-auto");
    const visible = new Set(runtime.listTools().map((tool) => tool.name));
    for (const name of HIDDEN_TOOL_NAMES) {
      assert.equal(visible.has(name), true, `${name} should be visible in dev-auto`);
    }

    const exec = await runtime.runTool("exec.run", {
      argv: [process.execPath, "-e", "console.log('full-auto')"]
    });
    assert.equal(exec.ok, true);
    assert.equal(exec.evidence.trustedFullAuto, true);
    assert.equal(exec.evidence.automationProfile, "dev-auto");
    assert.equal(typeof exec.evidence.auditPath, "string");
    const execution = exec.data?.execution as { stdout?: string; shell?: boolean };
    assert.equal(execution.shell, false);
    assert.equal(execution.stdout?.trim(), "full-auto");

    const workflow = await runtime.runTool("workflow.run", {
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: {} }
      ]
    });
    assert.equal(workflow.ok, true);
    assert.equal(workflow.evidence.trustedFullAuto, true);
    assert.equal(typeof workflow.evidence.auditPath, "string");
    assert.equal(workflow.data?.stepsRun, 2);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("admin.request writes pending request without elevation", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-admin-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("admin.request", {
      action: "inspect service state",
      acknowledgeIntrusive: true,
      reason: "unit test"
    });
    assert.equal(result.ok, true);
    assert.equal(result.evidence.noElevationPerformed, true);
    assert.equal(typeof result.evidence.auditPath, "string");
    const path = (result.data as { path: string }).path;
    const written = JSON.parse(await readFile(path, "utf8"));
    assert.equal(written.status, "pending");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run enforces allowlist and runs serial steps", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_PROFILE: "system-auto",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const runtimeHooks = runtime as unknown as {
      windowRestore: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    };
    runtimeHooks.windowRestore = (_tool, _startedAt, args) => ({
      ok: true,
      capability: "window.restore",
      provider: "windows-host",
      durationMs: 1,
      traceId: "trace-workflow-window-restore",
      stalenessMs: 0,
      warnings: [],
      evidence: {
        rawHandleRedacted: true,
        windowHandleHash: args.windowHandleHash,
        restoreRecommended: true,
        restoreApplied: true,
        foregroundChanged: false,
        boundsChanged: true,
        pointerMoved: false,
        keyboardInput: false,
        trustedFullAuto: true,
        automationProfile: "system-auto"
      },
      data: {
        action: { action: "restore", restoreApplied: true, boundsChanged: true },
        windowHandleHash: args.windowHandleHash
      }
    });
    const ok = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit test",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "window.restore", arguments: { windowHandleHash: "unit-window", acknowledgeIntrusive: true, reason: "restore unit", expectedImpact: ["windowMayRestore"] } },
        { tool: "capabilities.list", arguments: {} }
      ]
    });
    assert.equal(ok.ok, true);
    assert.equal(typeof ok.evidence.auditPath, "string");
    assert.equal(ok.data?.stepsRun, 3);
    const okPlan = ok.evidence.planSummary as { status?: string; readyToRun?: boolean; plannedSteps?: number; plannedTools?: string[] };
    assert.equal(okPlan.status, "ready");
    assert.equal(okPlan.readyToRun, true);
    assert.equal(okPlan.plannedSteps, 3);
    assert.deepEqual(okPlan.plannedTools, ["health", "window.restore", "capabilities.list"]);
    const okAudit = ok.evidence.auditSummary as { state?: string; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(okAudit.state, "written");
    assert.equal(okAudit.written, true);
    assert.equal(okAudit.reason, "success");
    assert.equal(okAudit.outcome, "success");
    assert.equal(typeof okAudit.auditId, "string");
    const okRecovery = ok.evidence.recoverySummary as { status?: string; action?: string; retryable?: boolean };
    assert.equal(okRecovery.status, "not-needed");
    assert.equal(okRecovery.action, "none");
    assert.equal(okRecovery.retryable, false);
    const okExecution = ok.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null; lastStep?: string };
    assert.equal(okExecution.state, "completed");
    assert.equal(okExecution.stepsRun, 3);
    assert.equal(okExecution.stoppedAt, null);
    assert.equal(okExecution.lastStep, "capabilities.list");
    const okSteps = ok.data?.stepResults as Array<{ tool?: string; ok?: boolean; evidence?: Record<string, unknown> }>;
    assert.deepEqual(okSteps.map((step) => step.tool), ["health", "window.restore", "capabilities.list"]);
    assert.equal(okSteps[1]?.ok, true);
    assert.equal(okSteps[1]?.evidence?.restoreApplied, true);
    const okSummary = applyEvidenceLevel(ok, "summary");
    assert.equal(okSummary.data, undefined);
    assert.equal(okSummary.summary?.stepResults, undefined);
    const okSummaryPlan = okSummary.summary?.planSummary as { plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(okSummaryPlan.plannedTools, undefined);
    assert.equal(okSummaryPlan.plannedToolCount, 3);
    assert.deepEqual(okSummaryPlan.plannedToolsPreview, ["health", "window.restore", "capabilities.list"]);
    assert.equal(okSummary.evidence.auditPath, undefined);
    assert.equal(okSummary.evidence.auditPathPresent, true);
    const okSummaryAudit = okSummary.evidence.auditSummary as { state?: string; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(okSummaryAudit.state, "written");
    assert.equal(okSummaryAudit.written, true);
    assert.equal(okSummaryAudit.reason, "success");
    assert.equal(okSummaryAudit.outcome, "success");
    assert.equal(okSummaryAudit.auditId, okAudit.auditId);
    const okSummaryRecovery = okSummary.evidence.recoverySummary as { status?: string; action?: string; recoveryState?: string; retryable?: boolean; nextPlanRequired?: boolean; nextRetryClass?: string };
    assert.equal(okSummaryRecovery.status, "not-needed");
    assert.equal(okSummaryRecovery.action, "none");
    assert.equal(okSummaryRecovery.recoveryState, "not-needed");
    assert.equal(okSummaryRecovery.retryable, false);
    assert.equal(okSummaryRecovery.nextPlanRequired, false);
    assert.equal(okSummaryRecovery.nextRetryClass, "none");
    const okSummaryExecution = okSummary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null; lastStep?: string };
    assert.equal(okSummaryExecution.state, "completed");
    assert.equal(okSummaryExecution.stepsRun, 3);
    assert.equal(okSummaryExecution.stoppedAt, null);
    assert.equal(okSummaryExecution.lastStep, "capabilities.list");

    const denied = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit test",
      steps: [
        { tool: "pointer.click", arguments: { x: 1, y: 1 } }
      ]
    });
    assert.equal(denied.ok, false);
    assert.equal(denied.error?.code, "capability_disabled");
    assert.equal(denied.evidence.auditPath, undefined);
    assert.equal(denied.evidence.failedStepIndex, 0);
    assert.equal(denied.evidence.stepTool, "pointer.click");
    assert.deepEqual(denied.evidence.requiredProfiles, ["input-auto", "dev-auto"]);
    const deniedPlan = denied.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string; recommendedAction?: string; plannedTools?: string[] };
    assert.equal(deniedPlan.status, "plan-blocked");
    assert.equal(deniedPlan.readyToRun, false);
    assert.equal(deniedPlan.willExecute, false);
    assert.equal(deniedPlan.blockedReason, "automationProfile");
    assert.equal(deniedPlan.recommendedAction, "refresh-plan");
    assert.deepEqual(deniedPlan.plannedTools, ["pointer.click"]);
    const deniedAudit = denied.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(deniedAudit.state, "skipped-plan-blocked");
    assert.equal(deniedAudit.required, true);
    assert.equal(deniedAudit.willWrite, false);
    assert.equal(deniedAudit.written, false);
    assert.equal(deniedAudit.reason, "automationProfile");
    const deniedRecovery = denied.evidence.recoverySummary as { action?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(deniedRecovery.action, "refresh-plan");
    assert.equal(deniedRecovery.nextTool, "workflow.run");
    assert.equal(deniedRecovery.nextEvidenceLevel, "summary");
    assert.equal(deniedRecovery.nextInputPath, "automationProfile");
    assert.equal(deniedRecovery.nextInputValue, "dev-auto");
    assert.equal(deniedRecovery.nextInputFeasible, false);
    assert.equal(deniedRecovery.nextRetryClass, "plan-refresh");
    assert.equal(deniedRecovery.failedStep, "steps.0.tool");
    const deniedExecution = denied.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
    assert.equal(deniedExecution.state, "blocked");
    assert.equal(deniedExecution.stepsRun, 0);
    assert.equal(deniedExecution.failedStep, "steps.0.tool");
    assert.equal(deniedExecution.errorCode, "capability_disabled");
    const deniedSummary = applyEvidenceLevel(denied, "summary");
    assert.equal(deniedSummary.evidence.failedStepIndex, 0);
    assert.equal(deniedSummary.evidence.stepTool, "pointer.click");
    const deniedSummaryPlan = deniedSummary.evidence.planSummary as { blockedReason?: string; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(deniedSummaryPlan.blockedReason, "automationProfile");
    assert.equal(deniedSummaryPlan.plannedTools, undefined);
    assert.equal(deniedSummaryPlan.plannedToolCount, 1);
    assert.deepEqual(deniedSummaryPlan.plannedToolsPreview, ["pointer.click"]);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run preserves compact inner action evidence", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-action-evidence-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_PROFILE: "dev-auto",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const runtimeHooks = runtime as unknown as {
      pointerClick: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
      actionSetValue: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    };
    runtimeHooks.pointerClick = (_tool, _startedAt, args) => ({
      ok: true,
      capability: "input.pointer",
      provider: "windows-host",
      durationMs: 1,
      traceId: "trace-workflow-pointer-click",
      stalenessMs: 0,
      warnings: [],
      evidence: {
        x: args.x,
        y: args.y,
        pointerMoved: true,
        pointerClicked: true,
        foregroundChanged: false,
        keyboardInput: false,
        windowsStatus: "available",
        windowsStatusReason: "unit pointer route"
      },
      data: {
        action: { action: "click", pointerMoved: true, pointerClicked: true },
        x: args.x,
        y: args.y
      }
    });
    runtimeHooks.actionSetValue = (_tool, _startedAt, args) => ({
      ok: true,
      capability: "action.semantic.optional",
      provider: "dom",
      durationMs: 1,
      traceId: "trace-workflow-set-value",
      stalenessMs: 0,
      warnings: [],
      evidence: {
        targetId: args.targetId,
        route: "dom",
        valueLength: typeof args.value === "string" ? args.value.length : 0,
        pointerMoved: false,
        foregroundChanged: false
      },
      data: {
        route: "dom",
        targetId: args.targetId,
        valueLength: typeof args.value === "string" ? args.value.length : 0,
        action: { action: "setValue" }
      }
    });

    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow compact action evidence",
      steps: [
        { tool: "pointer.click", arguments: { x: 10, y: 20, acknowledgeIntrusive: true, reason: "click unit", expectedImpact: ["pointerClicked"] } },
        { tool: "action.setValue", arguments: { targetId: "dom:unit:workflow-value", value: "alpha" } }
      ]
    });
    assert.equal(result.ok, true, JSON.stringify(result.error ?? result.evidence));
    const stepResults = result.data?.stepResults as Array<{ tool?: string; evidence?: Record<string, unknown> }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["pointer.click", "action.setValue"]);
    assert.equal(stepResults[0]?.evidence?.pointerMoved, true);
    assert.equal(stepResults[0]?.evidence?.pointerClicked, true);
    assert.equal(stepResults[0]?.evidence?.foregroundChanged, false);
    assert.equal(stepResults[0]?.evidence?.keyboardInput, false);
    assert.equal(stepResults[0]?.evidence?.windowsStatus, "available");
    assert.equal(stepResults[0]?.evidence?.windowsStatusReason, "unit pointer route");
    assert.equal(stepResults[1]?.evidence?.targetId, "dom:unit:workflow-value");
    assert.equal(stepResults[1]?.evidence?.route, "dom");
    assert.equal(stepResults[1]?.evidence?.valueLength, 5);
    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.equal(written.summary.stepResults[0].evidence.pointerClicked, true);
    assert.equal(written.summary.stepResults[1].evidence.valueLength, 5);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run dryRun returns a plan without executing or auditing", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-dry-run-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow dry run",
      dryRun: true,
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: {} }
      ]
    });
    assert.equal(result.ok, true);
    assert.equal(result.data?.dryRun, true);
    assert.equal(typeof result.data?.planId, "string");
    assert.equal(result.data?.expectedPlanId, null);
    assert.equal(result.data?.planAccepted, true);
    assert.equal(result.data?.stepsRun, 0);
    assert.deepEqual(result.data?.stepResults, []);
    const dataPlanDiff = result.data?.planDiff as { status?: string; changed?: boolean; currentPlanId?: string; expectedPlanId?: null; submitPlanRequired?: boolean; responseControlArgsExcluded?: string[]; planInputFields?: string[]; plannedTools?: string[] };
    assert.equal(dataPlanDiff.status, "baseline");
    assert.equal(dataPlanDiff.changed, false);
    assert.equal(dataPlanDiff.currentPlanId, result.data?.planId);
    assert.equal(dataPlanDiff.expectedPlanId, null);
    assert.equal(dataPlanDiff.submitPlanRequired, true);
    assert.deepEqual(dataPlanDiff.responseControlArgsExcluded, ["evidenceLevel", "maxOutputTokens"]);
    assert.deepEqual(dataPlanDiff.planInputFields, ["steps", "serial", "maxSteps"]);
    assert.deepEqual(dataPlanDiff.plannedTools, ["health", "capabilities.list"]);
    assert.equal(result.evidence.auditPath, undefined);
    assert.equal(result.evidence.dryRun, true);
    assert.equal(result.evidence.planId, result.data?.planId);
    const planSummary = result.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; recommendedAction?: string; plannedSteps?: number; plannedTools?: string[] };
    assert.equal(planSummary.status, "ready");
    assert.equal(planSummary.readyToRun, true);
    assert.equal(planSummary.willExecute, false);
    assert.equal(planSummary.recommendedAction, "submit-plan");
    assert.equal(planSummary.plannedSteps, 2);
    assert.deepEqual(planSummary.plannedTools, ["health", "capabilities.list"]);
    const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(auditSummary.state, "skipped-dry-run");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, false);
    assert.equal(auditSummary.written, false);
    assert.equal(auditSummary.reason, "dryRun");
    const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
    assert.equal(recoverySummary.action, "submit-plan");
    assert.equal(recoverySummary.recoveryState, "ready-to-submit");
    assert.equal(recoverySummary.nextTool, "workflow.run");
    assert.equal(recoverySummary.nextEvidenceLevel, "summary");
    assert.equal(recoverySummary.nextInputPath, "expectedPlanId");
    assert.equal(recoverySummary.nextInputValue, result.data?.planId);
    assert.equal(recoverySummary.nextInputFeasible, true);
    assert.equal(recoverySummary.nextRetryClass, "plan-refresh");
    const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null };
    assert.equal(executionSummary.state, "dry-run");
    assert.equal(executionSummary.stepsRun, 0);
    assert.equal(executionSummary.stoppedAt, null);

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, undefined);
    assert.equal(summary.evidence.dryRun, true);
    assert.equal(summary.evidence.planId, result.data?.planId);
    const summaryPlanDiff = summary.evidence.planDiff as { status?: string; changed?: boolean; currentPlanId?: string; submitPlanRequired?: boolean; responseControlArgExcludedCount?: number; responseControlArgsExcludedPreview?: string[]; planInputFieldCount?: number; planInputFieldsPreview?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(summaryPlanDiff.status, "baseline");
    assert.equal(summaryPlanDiff.changed, false);
    assert.equal(summaryPlanDiff.currentPlanId, result.data?.planId);
    assert.equal(summaryPlanDiff.submitPlanRequired, true);
    assert.equal(summaryPlanDiff.responseControlArgExcludedCount, 2);
    assert.deepEqual(summaryPlanDiff.responseControlArgsExcludedPreview, ["evidenceLevel", "maxOutputTokens"]);
    assert.equal(summaryPlanDiff.planInputFieldCount, 3);
    assert.deepEqual(summaryPlanDiff.planInputFieldsPreview, ["steps", "serial", "maxSteps"]);
    assert.equal(summaryPlanDiff.plannedToolCount, 2);
    assert.deepEqual(summaryPlanDiff.plannedToolsPreview, ["health", "capabilities.list"]);
    const summaryPlan = summary.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; recommendedAction?: string; plannedSteps?: number };
    assert.equal(summaryPlan.status, "ready");
    assert.equal(summaryPlan.readyToRun, true);
    assert.equal(summaryPlan.willExecute, false);
    assert.equal(summaryPlan.recommendedAction, "submit-plan");
    assert.equal(summaryPlan.plannedSteps, 2);
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
    assert.equal(summaryRecovery.action, "submit-plan");
    assert.equal(summaryRecovery.recoveryState, "ready-to-submit");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextEvidenceLevel, "summary");
    assert.equal(summaryRecovery.nextInputPath, "expectedPlanId");
    assert.equal(summaryRecovery.nextInputValue, result.data?.planId);
    assert.equal(summaryRecovery.nextInputFeasible, true);
    assert.equal(summaryRecovery.nextRetryClass, "plan-refresh");
    const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null };
    assert.equal(summaryExecution.state, "dry-run");
    assert.equal(summaryExecution.stepsRun, 0);
    assert.equal(summaryExecution.stoppedAt, null);
    const summarySteps = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[] };
    assert.equal(summarySteps.plannedCount, 2);
    assert.equal(summarySteps.runCount, 0);
    assert.equal(summarySteps.failedCount, 0);
    assert.deepEqual(summarySteps.plannedTools, ["health", "capabilities.list"]);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run enforces expectedPlanId before executing steps", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-plan-gate-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const steps = [
      { tool: "health", arguments: {} },
      { tool: "capabilities.list", arguments: {} }
    ];
    const planned = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow plan",
      dryRun: true,
      steps
    });
    assert.equal(planned.ok, true);
    const currentPlanId = planned.data?.planId;
    assert.equal(typeof currentPlanId, "string");

    const accepted = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow execute",
      expectedPlanId: currentPlanId,
      steps
    });
    assert.equal(accepted.ok, true);
    assert.equal(accepted.data?.planId, currentPlanId);
    assert.equal(accepted.data?.expectedPlanId, currentPlanId);
    assert.equal(accepted.data?.planAccepted, true);
    assert.equal(accepted.data?.stepsRun, 2);

    const rejected = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow reject",
      expectedPlanId: currentPlanId,
      idempotencyKey: "unit-workflow-plan-diff-mismatch",
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(rejected.ok, false);
    assert.equal(rejected.error?.code, "validation_failed");
    assert.equal(rejected.evidence.auditPath, undefined);
    assert.equal(rejected.evidence.planAccepted, false);
    assert.notEqual(rejected.evidence.planId, currentPlanId);
    assert.equal(rejected.evidence.expectedPlanId, currentPlanId);
    const planDiff = rejected.evidence.planDiff as { status?: string; comparison?: string; changed?: boolean; currentPlanId?: string; expectedPlanId?: string; previousPlanId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgsExcluded?: string[]; planInputFields?: string[]; plannedTools?: string[]; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean };
    assert.equal(planDiff.status, "changed");
    assert.equal(planDiff.comparison, "expectedPlanId");
    assert.equal(planDiff.changed, true);
    assert.equal(planDiff.currentPlanId, rejected.evidence.planId);
    assert.equal(planDiff.expectedPlanId, currentPlanId);
    assert.equal(planDiff.previousPlanId, currentPlanId);
    assert.equal(planDiff.expectedPlanRefreshRequired, true);
    assert.equal(planDiff.idempotencyBindingAffected, true);
    assert.deepEqual(planDiff.responseControlArgsExcluded, ["evidenceLevel", "maxOutputTokens"]);
    assert.deepEqual(planDiff.planInputFields, ["steps", "serial", "maxSteps"]);
    assert.deepEqual(planDiff.plannedTools, ["health"]);
    assert.equal(planDiff.nextInputPath, "expectedPlanId");
    assert.equal(planDiff.nextInputValue, rejected.evidence.planId);
    assert.equal(planDiff.nextInputFeasible, true);
    const planSummary = rejected.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string; recommendedAction?: string; plannedSteps?: number };
    assert.equal(planSummary.status, "plan-blocked");
    assert.equal(planSummary.readyToRun, false);
    assert.equal(planSummary.willExecute, false);
    assert.equal(planSummary.blockedReason, "expectedPlanId");
    assert.equal(planSummary.recommendedAction, "refresh-plan");
    assert.equal(planSummary.plannedSteps, 1);
    const auditSummary = rejected.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(auditSummary.state, "skipped-plan-blocked");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, false);
    assert.equal(auditSummary.written, false);
    assert.equal(auditSummary.reason, "expectedPlanId");
    const recoverySummary = rejected.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(recoverySummary.action, "refresh-plan");
    assert.equal(recoverySummary.recoveryState, "refresh-plan-id");
    assert.equal(recoverySummary.nextTool, "workflow.run");
    assert.equal(recoverySummary.nextEvidenceLevel, "summary");
    assert.equal(recoverySummary.nextPlanRequired, true);
    assert.equal(recoverySummary.nextInputPath, "expectedPlanId");
    assert.equal(recoverySummary.nextInputValue, rejected.evidence.planId);
    assert.equal(recoverySummary.nextInputFeasible, true);
    assert.equal(recoverySummary.nextRetryClass, "plan-refresh");
    assert.equal(recoverySummary.failedStep, "plan");
    const executionSummary = rejected.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
    assert.equal(executionSummary.state, "blocked");
    assert.equal(executionSummary.stepsRun, 0);
    assert.equal(executionSummary.failedStep, "plan");
    assert.equal(executionSummary.errorCode, "validation_failed");
    const summary = applyEvidenceLevel(rejected, "summary");
    assert.equal(summary.evidence.planAccepted, false);
    assert.equal(summary.evidence.planId, rejected.evidence.planId);
    assert.equal(summary.evidence.expectedPlanId, currentPlanId);
    const summaryPlanDiff = summary.evidence.planDiff as { status?: string; changed?: boolean; currentPlanId?: string; previousPlanId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgExcludedCount?: number; responseControlArgsExcludedPreview?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(summaryPlanDiff.status, "changed");
    assert.equal(summaryPlanDiff.changed, true);
    assert.equal(summaryPlanDiff.currentPlanId, rejected.evidence.planId);
    assert.equal(summaryPlanDiff.previousPlanId, currentPlanId);
    assert.equal(summaryPlanDiff.expectedPlanRefreshRequired, true);
    assert.equal(summaryPlanDiff.idempotencyBindingAffected, true);
    assert.equal(summaryPlanDiff.responseControlArgExcludedCount, 2);
    assert.deepEqual(summaryPlanDiff.responseControlArgsExcludedPreview, ["evidenceLevel", "maxOutputTokens"]);
    assert.equal(summaryPlanDiff.plannedToolCount, 1);
    assert.deepEqual(summaryPlanDiff.plannedToolsPreview, ["health"]);
    const summaryPlan = summary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string; plannedSteps?: number };
    assert.equal(summaryPlan.status, "plan-blocked");
    assert.equal(summaryPlan.blockedReason, "expectedPlanId");
    assert.equal(summaryPlan.recommendedAction, "refresh-plan");
    assert.equal(summaryPlan.plannedSteps, 1);
    const summaryAudit = summary.evidence.auditSummary as { state?: string; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(summaryAudit.state, "skipped-plan-blocked");
    assert.equal(summaryAudit.willWrite, false);
    assert.equal(summaryAudit.written, false);
    assert.equal(summaryAudit.reason, "expectedPlanId");
    const summaryRecovery = summary.evidence.recoverySummary as { recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
    assert.equal(summaryRecovery.recoveryState, "refresh-plan-id");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextEvidenceLevel, "summary");
    assert.equal(summaryRecovery.nextInputPath, "expectedPlanId");
    assert.equal(summaryRecovery.nextInputValue, rejected.evidence.planId);
    assert.equal(summaryRecovery.nextInputFeasible, true);
    assert.equal(summaryRecovery.nextRetryClass, "plan-refresh");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run ignores response control args for plan identity and replay", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-response-control-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const steps = [
      { tool: "health", arguments: { evidenceLevel: "debug", maxOutputTokens: 1 } },
      { tool: "capabilities.list", arguments: { includeHidden: true, evidenceLevel: "standard", maxOutputTokens: 2 } }
    ];
    const planned = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow response control dry run",
      dryRun: true,
      steps
    });
    const cleanPlanned = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow response control dry run",
      dryRun: true,
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: { includeHidden: true } }
      ]
    });
    assert.equal(planned.ok, true);
    assert.equal(cleanPlanned.ok, true);
    assert.equal(planned.data?.planId, cleanPlanned.data?.planId);

    const executed = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow response control execute",
      expectedPlanId: planned.data?.planId,
      idempotencyKey: "unit-workflow-response-control",
      steps
    });
    assert.equal(executed.ok, true);
    assert.equal(executed.data?.planAccepted, true);
    assert.equal(executed.data?.planId, planned.data?.planId);

    const replay = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow response control replay",
      expectedPlanId: cleanPlanned.data?.planId,
      idempotencyKey: "unit-workflow-response-control",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: { includeHidden: true } }
      ]
    });
    assert.equal(replay.ok, true);
    assert.equal(replay.data?.replay, true);
    assert.equal(replay.data?.planId, executed.data?.planId);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run replays completed idempotencyKey without rerunning steps", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-replay-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const args = {
      acknowledgeIntrusive: true,
      reason: "unit workflow replay",
      idempotencyKey: "unit-workflow-replay",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: {} }
      ]
    };
    const first = await runtime.runTool("workflow.run", args);
    assert.equal(first.ok, true);
    assert.equal(first.data?.replay, undefined);
    assert.equal(first.data?.idempotencyKey, "unit-workflow-replay");
    assert.equal(typeof first.evidence.auditPath, "string");
    const firstAuditId = (first.evidence.auditSummary as { auditId?: string }).auditId;
    assert.equal(typeof firstAuditId, "string");

    const replay = await runtime.runTool("workflow.run", args);
    assert.equal(replay.ok, true);
    assert.equal(replay.data?.replay, true);
    assert.equal(replay.data?.idempotencyKey, "unit-workflow-replay");
    assert.equal(replay.data?.planId, first.data?.planId);
    assert.equal(replay.data?.sourceAuditId, firstAuditId);
    assert.equal(replay.evidence.replay, true);
    assert.equal(replay.evidence.sourceAuditId, firstAuditId);
    assert.equal(replay.evidence.auditPath, undefined);
    const planSummary = replay.evidence.planSummary as { status?: string; willExecute?: boolean; recommendedAction?: string };
    assert.equal(planSummary.status, "replay");
    assert.equal(planSummary.willExecute, false);
    assert.equal(planSummary.recommendedAction, "use-replay");
    const auditSummary = replay.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(auditSummary.state, "replay-not-written");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, false);
    assert.equal(auditSummary.written, false);
    assert.equal(auditSummary.reason, "idempotency-replay");
    const recoverySummary = replay.evidence.recoverySummary as { action?: string; recoveryState?: string; retryable?: boolean; reason?: string; nextTool?: string | null };
    assert.equal(recoverySummary.action, "use-replay");
    assert.equal(recoverySummary.recoveryState, "use-replay");
    assert.equal(recoverySummary.retryable, false);
    assert.equal(recoverySummary.reason, "idempotency-replay");
    assert.equal(recoverySummary.nextTool, "workflow.run");
    const executionSummary = replay.evidence.executionSummary as { state?: string; stepsRun?: number };
    assert.equal(executionSummary.state, "replay");
    assert.equal(executionSummary.stepsRun, 0);

    const summary = applyEvidenceLevel(replay, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.replay, true);
    assert.equal(summary.evidence.sourceAuditId, firstAuditId);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, undefined);
    const summaryPlan = summary.evidence.planSummary as { status?: string; willExecute?: boolean; recommendedAction?: string };
    assert.equal(summaryPlan.status, "replay");
    assert.equal(summaryPlan.willExecute, false);
    assert.equal(summaryPlan.recommendedAction, "use-replay");
    const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(summaryAudit.state, "replay-not-written");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, false);
    assert.equal(summaryAudit.written, false);
    assert.equal(summaryAudit.reason, "idempotency-replay");
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; retryable?: boolean; reason?: string; nextTool?: string | null; nextRetryClass?: string };
    assert.equal(summaryRecovery.action, "use-replay");
    assert.equal(summaryRecovery.recoveryState, "use-replay");
    assert.equal(summaryRecovery.retryable, false);
    assert.equal(summaryRecovery.reason, "idempotency-replay");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextRetryClass, "none");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run rejects idempotencyKey reuse for a changed plan", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-replay-change-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const first = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow replay changed first",
      idempotencyKey: "unit-workflow-replay-change",
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(first.ok, true);
    const firstAuditId = (first.evidence.auditSummary as { auditId?: string }).auditId;
    assert.equal(typeof firstAuditId, "string");

    const changed = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow replay changed second",
      idempotencyKey: "unit-workflow-replay-change",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "capabilities.list", arguments: {} }
      ]
    });
    assert.equal(changed.ok, false);
    assert.equal(changed.error?.code, "validation_failed");
    assert.equal(changed.evidence.replay, false);
    assert.equal(changed.evidence.idempotencyKey, "unit-workflow-replay-change");
    assert.notEqual(changed.evidence.planId, first.data?.planId);
    assert.equal(changed.evidence.previousPlanId, first.data?.planId);
    assert.equal(changed.evidence.sourceAuditId, firstAuditId);
    assert.equal(changed.evidence.auditPath, undefined);
    const planDiff = changed.evidence.planDiff as { status?: string; comparison?: string; reason?: string; changed?: boolean; currentPlanId?: string; previousPlanId?: string; expectedPlanId?: string | null; idempotencyKey?: string; sourceAuditId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgsExcluded?: string[]; planInputFields?: string[]; plannedTools?: string[]; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean };
    assert.equal(planDiff.status, "changed");
    assert.equal(planDiff.comparison, "idempotencyKey");
    assert.equal(planDiff.reason, "idempotencyKey");
    assert.equal(planDiff.changed, true);
    assert.equal(planDiff.currentPlanId, changed.evidence.planId);
    assert.equal(planDiff.previousPlanId, first.data?.planId);
    assert.equal(planDiff.expectedPlanId, null);
    assert.equal(planDiff.idempotencyKey, "unit-workflow-replay-change");
    assert.equal(planDiff.sourceAuditId, firstAuditId);
    assert.equal(planDiff.expectedPlanRefreshRequired, false);
    assert.equal(planDiff.idempotencyBindingAffected, true);
    assert.deepEqual(planDiff.responseControlArgsExcluded, ["evidenceLevel", "maxOutputTokens"]);
    assert.deepEqual(planDiff.planInputFields, ["steps", "serial", "maxSteps"]);
    assert.deepEqual(planDiff.plannedTools, ["health", "capabilities.list"]);
    assert.equal(planDiff.nextInputPath, "idempotencyKey");
    assert.equal(planDiff.nextInputValue, null);
    assert.equal(planDiff.nextInputFeasible, false);
    const planSummary = changed.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string };
    assert.equal(planSummary.status, "plan-blocked");
    assert.equal(planSummary.blockedReason, "idempotencyKey");
    assert.equal(planSummary.recommendedAction, "change-idempotency-key");
    const auditSummary = changed.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(auditSummary.state, "skipped-plan-blocked");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, false);
    assert.equal(auditSummary.written, false);
    assert.equal(auditSummary.reason, "idempotencyKey");
    const recoverySummary = changed.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(recoverySummary.action, "change-idempotency-key");
    assert.equal(recoverySummary.recoveryState, "idempotency-conflict");
    assert.equal(recoverySummary.nextTool, "workflow.run");
    assert.equal(recoverySummary.nextInputPath, "idempotencyKey");
    assert.equal(recoverySummary.nextInputValue, null);
    assert.equal(recoverySummary.nextInputFeasible, false);
    assert.equal(recoverySummary.nextRetryClass, "idempotency-refresh");
    assert.equal(recoverySummary.failedStep, "plan");
    const executionSummary = changed.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
    assert.equal(executionSummary.state, "blocked");
    assert.equal(executionSummary.stepsRun, 0);
    assert.equal(executionSummary.failedStep, "plan");
    assert.equal(executionSummary.errorCode, "validation_failed");

    const summary = applyEvidenceLevel(changed, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.replay, false);
    assert.equal(summary.evidence.previousPlanId, first.data?.planId);
    assert.equal(summary.evidence.sourceAuditId, firstAuditId);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, undefined);
    const summaryPlanDiff = summary.evidence.planDiff as { status?: string; comparison?: string; reason?: string; currentPlanId?: string; previousPlanId?: string; idempotencyKey?: string; sourceAuditId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgExcludedCount?: number; responseControlArgsExcludedPreview?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[]; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean };
    assert.equal(summaryPlanDiff.status, "changed");
    assert.equal(summaryPlanDiff.comparison, "idempotencyKey");
    assert.equal(summaryPlanDiff.reason, "idempotencyKey");
    assert.equal(summaryPlanDiff.currentPlanId, changed.evidence.planId);
    assert.equal(summaryPlanDiff.previousPlanId, first.data?.planId);
    assert.equal(summaryPlanDiff.idempotencyKey, "unit-workflow-replay-change");
    assert.equal(summaryPlanDiff.sourceAuditId, firstAuditId);
    assert.equal(summaryPlanDiff.expectedPlanRefreshRequired, false);
    assert.equal(summaryPlanDiff.idempotencyBindingAffected, true);
    assert.equal(summaryPlanDiff.responseControlArgExcludedCount, 2);
    assert.deepEqual(summaryPlanDiff.responseControlArgsExcludedPreview, ["evidenceLevel", "maxOutputTokens"]);
    assert.equal(summaryPlanDiff.plannedToolCount, 2);
    assert.deepEqual(summaryPlanDiff.plannedToolsPreview, ["health", "capabilities.list"]);
    assert.equal(summaryPlanDiff.nextInputPath, "idempotencyKey");
    assert.equal(summaryPlanDiff.nextInputValue, null);
    assert.equal(summaryPlanDiff.nextInputFeasible, false);
    const summaryPlan = summary.evidence.planSummary as { status?: string; blockedReason?: string; recommendedAction?: string };
    assert.equal(summaryPlan.status, "plan-blocked");
    assert.equal(summaryPlan.blockedReason, "idempotencyKey");
    assert.equal(summaryPlan.recommendedAction, "change-idempotency-key");
    const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
    assert.equal(summaryAudit.state, "skipped-plan-blocked");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, false);
    assert.equal(summaryAudit.written, false);
    assert.equal(summaryAudit.reason, "idempotencyKey");
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(summaryRecovery.action, "change-idempotency-key");
    assert.equal(summaryRecovery.recoveryState, "idempotency-conflict");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextInputPath, "idempotencyKey");
    assert.equal(summaryRecovery.nextInputValue, null);
    assert.equal(summaryRecovery.nextInputFeasible, false);
    assert.equal(summaryRecovery.nextRetryClass, "idempotency-refresh");
    assert.equal(summaryRecovery.failedStep, "plan");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("idempotency replay records are isolated by tool namespace", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-idempotency-namespace-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const sharedKey = "unit-shared-replay-key";
    const workflow = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit namespace workflow",
      idempotencyKey: sharedKey,
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(workflow.ok, true);

    const step = await runtime.runTool("automation.step", {
      idempotencyKey: sharedKey,
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" }
    });
    assert.equal(step.ok, true);
    assert.equal(step.data?.replay, undefined);
    assert.equal(step.data?.idempotencyKey, sharedKey);

    const stepReplay = await runtime.runTool("automation.step", {
      idempotencyKey: sharedKey,
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" }
    });
    assert.equal(stepReplay.ok, true);
    assert.equal(stepReplay.data?.replay, true);

    const workflowReplay = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit namespace workflow",
      idempotencyKey: sharedKey,
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(workflowReplay.ok, true);
    assert.equal(workflowReplay.data?.replay, true);

    for (let index = 0; index < 100; index += 1) {
      const filler = await runtime.runTool("workflow.run", {
        acknowledgeIntrusive: true,
        reason: "unit namespace eviction",
        idempotencyKey: `unit-workflow-namespace-${index}`,
        steps: [
          { tool: "health", arguments: {} }
        ]
      });
      assert.equal(filler.ok, true);
    }

    const stepReplayAfterWorkflowEviction = await runtime.runTool("automation.step", {
      idempotencyKey: sharedKey,
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" }
    });
    assert.equal(stepReplayAfterWorkflowEviction.ok, true);
    assert.equal(stepReplayAfterWorkflowEviction.data?.replay, true);

    const workflowRerunAfterWorkflowEviction = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit namespace workflow",
      idempotencyKey: sharedKey,
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(workflowRerunAfterWorkflowEviction.ok, true);
    assert.equal(workflowRerunAfterWorkflowEviction.data?.replay, undefined);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run writes compact failure audit after a started step fails", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-failure-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow failure",
      steps: [
        { tool: "health", arguments: {} },
        { tool: "observe.snapshot", arguments: { sessionId: "missing" } }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "target_not_found");
    assert.equal(typeof result.evidence.auditPath, "string");
    const planSummary = result.evidence.planSummary as { status?: string; readyToRun?: boolean; plannedSteps?: number; plannedTools?: string[] };
    assert.equal(planSummary.status, "ready");
    assert.equal(planSummary.readyToRun, true);
    assert.equal(planSummary.plannedSteps, 2);
    assert.deepEqual(planSummary.plannedTools, ["health", "observe.snapshot"]);
    const auditSummary = result.evidence.auditSummary as { state?: string; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(auditSummary.state, "written");
    assert.equal(auditSummary.written, true);
    assert.equal(auditSummary.reason, "failure");
    assert.equal(auditSummary.outcome, "failure");
    assert.equal(typeof auditSummary.auditId, "string");
    const recoverySummary = result.evidence.recoverySummary as { status?: string; action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; reason?: string; failedStep?: string; nextRetryClass?: string };
    assert.equal(recoverySummary.status, "recommended");
    assert.equal(recoverySummary.action, "inspect-step-results");
    assert.equal(recoverySummary.recoveryState, "inspect-step-results");
    assert.equal(recoverySummary.nextTool, "workflow.run");
    assert.equal(recoverySummary.nextEvidenceLevel, "standard");
    assert.equal(recoverySummary.reason, "target_not_found");
    assert.equal(recoverySummary.failedStep, "observe.snapshot");
    assert.equal(recoverySummary.nextRetryClass, "inspect");
    assert.equal((recoverySummary as { innerRecoveryAction?: string }).innerRecoveryAction, undefined);
    const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; failedTraceId?: string; errorCode?: string; lastStep?: string };
    assert.equal(executionSummary.state, "stopped");
    assert.equal(executionSummary.stepsRun, 2);
    assert.equal(executionSummary.stoppedAt, 1);
    assert.equal(executionSummary.failedStep, "observe.snapshot");
    assert.equal(typeof executionSummary.failedTraceId, "string");
    assert.equal(executionSummary.errorCode, "target_not_found");
    assert.equal(executionSummary.lastStep, "observe.snapshot");
    const stepResults = result.evidence.stepResults as Array<{ tool: string; ok: boolean; errorCode: string | null }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["health", "observe.snapshot"]);
    assert.deepEqual(stepResults.map((step) => step.ok), [true, false]);
    assert.equal(stepResults[1].errorCode, "target_not_found");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    const summaryPlan = summary.evidence.planSummary as { plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
    assert.equal(summaryPlan.plannedTools, undefined);
    assert.equal(summaryPlan.plannedToolCount, 2);
    assert.deepEqual(summaryPlan.plannedToolsPreview, ["health", "observe.snapshot"]);
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; failedStep?: string };
    assert.equal(summaryRecovery.action, "inspect-step-results");
    assert.equal(summaryRecovery.recoveryState, "inspect-step-results");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextEvidenceLevel, "standard");
    assert.equal(summaryRecovery.failedStep, "observe.snapshot");
    const summaryAudit = summary.evidence.auditSummary as { state?: string; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(summaryAudit.state, "written");
    assert.equal(summaryAudit.written, true);
    assert.equal(summaryAudit.reason, "failure");
    assert.equal(summaryAudit.outcome, "failure");
    assert.equal(summaryAudit.auditId, auditSummary.auditId);
    const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; failedTraceId?: string; errorCode?: string; lastStep?: string };
    assert.equal(summaryExecution.state, "stopped");
    assert.equal(summaryExecution.stepsRun, 2);
    assert.equal(summaryExecution.stoppedAt, 1);
    assert.equal(summaryExecution.failedStep, "observe.snapshot");
    assert.equal(typeof summaryExecution.failedTraceId, "string");
    assert.equal(summaryExecution.errorCode, "target_not_found");
    assert.equal(summaryExecution.lastStep, "observe.snapshot");
    const summaryStep = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; failedSteps?: Array<{ index?: number; tool?: string; errorCode?: string }> };
    assert.equal(summaryStep.plannedCount, 2);
    assert.equal(summaryStep.runCount, 2);
    assert.equal(summaryStep.failedCount, 1);
    assert.deepEqual(summaryStep.failedSteps, [{ index: 1, tool: "observe.snapshot", errorCode: "target_not_found" }]);

    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.equal(written.action, "workflow.run");
    assert.equal(written.reason, "unit workflow failure");
    assert.equal(written.summary.outcome, "failure");
    assert.deepEqual(written.summary.auditSummary, result.evidence.auditSummary);
    assert.deepEqual(written.summary.recoverySummary, result.evidence.recoverySummary);
    assert.deepEqual(written.summary.executionSummary, result.evidence.executionSummary);
    assert.equal(Array.isArray(written.summary.stepResults), true);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run lifts bounded inner recovery hints from failed automation steps", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-inner-recovery-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const runtimeHooks = runtime as unknown as {
      targetResolve: (...args: unknown[]) => unknown;
    };
    runtimeHooks.targetResolve = () => ({
      ok: false,
      capability: "target.resolve",
      provider: "windows-host",
      durationMs: 1,
      traceId: "trace-workflow-inner-recovery",
      stalenessMs: 0,
      warnings: [],
      evidence: { provider: "windows-host" },
      error: {
        code: "provider_unavailable",
        message: "provider unavailable",
        capability: "target.resolve",
        provider: "windows-host",
        recoverable: true,
        nextAction: "Check provider.health."
      }
    });

    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner recovery",
      steps: [
        {
          tool: "automation.step",
          arguments: {
            resolve: {
              kind: "uia",
              query: { name: "Save" }
            },
            action: { type: "click" }
          }
        }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "provider_unavailable");
    const recoverySummary = result.evidence.recoverySummary as {
      action?: string;
      failedStep?: string;
      innerRecoveryAction?: string;
      innerRecoveryState?: string;
      innerRecoveryReason?: string;
      innerRecoveryNextTool?: string;
      innerRecoveryNextEvidenceLevel?: string;
      innerRecoveryNextInputPaths?: string[];
      innerRecoveryWorkflowInputFeasible?: boolean;
      innerRecoveryWorkflowInputPatchReady?: boolean;
      innerRecoveryWorkflowInputPath?: string;
      innerRecoveryWorkflowInputPaths?: string[];
      innerRecoveryNextRetryClass?: string;
      innerRecoveryNextDiagnosticTool?: string;
      innerRecoveryNextDiagnosticEvidenceLevel?: string;
      innerRecoveryNextDiagnosticInputPath?: string;
      innerRecoveryNextDiagnosticInputValue?: string;
      innerRecoveryNextDiagnosticInputFeasible?: boolean;
      innerRecoveryNextDiagnosticProviders?: string[];
      innerRecoveryFailedStep?: string;
    };
    assert.equal(recoverySummary.action, "inspect-step-results");
    assert.equal(recoverySummary.failedStep, "automation.step");
    assert.equal(recoverySummary.innerRecoveryAction, "inspect-step-results");
    assert.equal(recoverySummary.innerRecoveryState, "provider-health");
    assert.equal(recoverySummary.innerRecoveryReason, "provider_unavailable");
    assert.equal(recoverySummary.innerRecoveryNextTool, "automation.step");
    assert.equal(recoverySummary.innerRecoveryNextEvidenceLevel, "standard");
    assert.deepEqual(recoverySummary.innerRecoveryNextInputPaths, ["resolve.kind", "resolve.query", "action.type"]);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputFeasible, false);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputPath, undefined);
    assert.deepEqual(recoverySummary.innerRecoveryWorkflowInputPaths, ["steps.0.arguments.resolve.kind", "steps.0.arguments.resolve.query", "steps.0.arguments.action.type"]);
    assert.equal(recoverySummary.innerRecoveryNextRetryClass, "provider-health");
    assert.equal(recoverySummary.innerRecoveryNextDiagnosticTool, "provider.health");
    assert.equal(recoverySummary.innerRecoveryNextDiagnosticEvidenceLevel, "summary");
    assert.equal(recoverySummary.innerRecoveryNextDiagnosticInputPath, "providers");
    assert.equal(recoverySummary.innerRecoveryNextDiagnosticInputValue, "windows-host");
    assert.equal(recoverySummary.innerRecoveryNextDiagnosticInputFeasible, true);
    assert.deepEqual(recoverySummary.innerRecoveryNextDiagnosticProviders, ["windows-host"]);
    assert.equal(recoverySummary.innerRecoveryFailedStep, "target.resolve");

    const summary = applyEvidenceLevel(result, "summary");
    const summaryRecovery = summary.evidence.recoverySummary as {
      innerRecoveryNextInputPaths?: string[];
      innerRecoveryState?: string;
      innerRecoveryNextInputPathCount?: number;
      innerRecoveryNextInputPathsPreview?: string[];
      innerRecoveryWorkflowInputPaths?: string[];
      innerRecoveryWorkflowInputFeasible?: boolean;
      innerRecoveryWorkflowInputPathCount?: number;
      innerRecoveryWorkflowInputPathsPreview?: string[];
      innerRecoveryNextDiagnosticProviders?: string[];
      innerRecoveryNextDiagnosticProviderCount?: number;
      innerRecoveryNextDiagnosticProvidersPreview?: string[];
      innerRecoveryNextRetryClass?: string;
      innerRecoveryNextDiagnosticTool?: string;
      innerRecoveryNextDiagnosticInputValue?: string;
    };
    assert.equal(summaryRecovery.innerRecoveryState, "provider-health");
    assert.equal(summaryRecovery.innerRecoveryNextInputPaths, undefined);
    assert.equal(summaryRecovery.innerRecoveryNextInputPathCount, 3);
    assert.deepEqual(summaryRecovery.innerRecoveryNextInputPathsPreview, ["resolve.kind", "resolve.query", "action.type"]);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPaths, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputFeasible, false);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPathCount, 3);
    assert.deepEqual(summaryRecovery.innerRecoveryWorkflowInputPathsPreview, ["steps.0.arguments.resolve.kind", "steps.0.arguments.resolve.query", "steps.0.arguments.action.type"]);
    assert.equal(summaryRecovery.innerRecoveryNextDiagnosticProviders, undefined);
    assert.equal(summaryRecovery.innerRecoveryNextDiagnosticProviderCount, 1);
    assert.deepEqual(summaryRecovery.innerRecoveryNextDiagnosticProvidersPreview, ["windows-host"]);
    assert.equal(summaryRecovery.innerRecoveryNextRetryClass, "provider-health");
    assert.equal(summaryRecovery.innerRecoveryNextDiagnosticTool, "provider.health");
    assert.equal(summaryRecovery.innerRecoveryNextDiagnosticInputValue, "windows-host");

    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.deepEqual(written.summary.recoverySummary, result.evidence.recoverySummary);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run does not map external inner recovery inputs to step arguments", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-inner-external-input-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow external inner input",
      steps: [
        { tool: "dom.find", arguments: { selector: "#save" } }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "capability_disabled");
    const recoverySummary = result.evidence.recoverySummary as {
      innerRecoveryNextInputPath?: string;
      innerRecoveryNextInputValue?: string;
      innerRecoveryNextInputFeasible?: boolean;
      innerRecoveryWorkflowInputFeasible?: boolean;
      innerRecoveryWorkflowInputPatchReady?: boolean;
      innerRecoveryWorkflowInputPath?: string;
      innerRecoveryWorkflowInputValue?: string;
      innerRecoveryWorkflowInputPatches?: Array<{ path?: string; value?: string; sourceStepIndex?: number; sourceInputPath?: string }>;
      innerRecoveryWorkflowInputPaths?: string[];
    };
    assert.equal(recoverySummary.innerRecoveryNextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER");
    assert.equal(recoverySummary.innerRecoveryNextInputValue, "1");
    assert.equal(recoverySummary.innerRecoveryNextInputFeasible, false);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputFeasible, undefined);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputPath, undefined);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputValue, undefined);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputPatches, undefined);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputPaths, undefined);

    const summary = applyEvidenceLevel(result, "summary");
    const summaryRecovery = summary.evidence.recoverySummary as {
      innerRecoveryNextInputPath?: string;
      innerRecoveryWorkflowInputPath?: string;
      innerRecoveryWorkflowInputFeasible?: boolean;
      innerRecoveryWorkflowInputValue?: string;
      innerRecoveryWorkflowInputPatchCount?: number;
      innerRecoveryWorkflowInputPatchesPreview?: Array<{ path?: string; value?: string; sourceStepIndex?: number; sourceInputPath?: string }>;
      innerRecoveryWorkflowInputPathCount?: number;
      innerRecoveryWorkflowInputPathsPreview?: string[];
    };
    assert.equal(summaryRecovery.innerRecoveryNextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER");
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputFeasible, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPath, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputValue, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPatchCount, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPatchesPreview, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPathCount, undefined);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPathsPreview, undefined);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run maps single inner argument recovery inputs to workflow patch paths", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-inner-single-input-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner single input",
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 10, y: 20 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "validation_failed");
    const recoverySummary = result.evidence.recoverySummary as {
      innerRecoveryNextInputPath?: string;
      innerRecoveryNextInputValue?: string;
      innerRecoveryNextInputFeasible?: boolean;
      innerRecoveryWorkflowInputFeasible?: boolean;
      innerRecoveryWorkflowInputPatchReady?: boolean;
      innerRecoveryWorkflowInputPath?: string;
      innerRecoveryWorkflowInputValue?: string;
      innerRecoveryWorkflowInputPatches?: Array<{ path?: string; value?: string; sourceStepIndex?: number; sourceInputPath?: string }>;
    };
    assert.equal(recoverySummary.innerRecoveryNextInputPath, "expectedPlanId");
    assert.equal(typeof recoverySummary.innerRecoveryNextInputValue, "string");
    assert.equal(recoverySummary.innerRecoveryNextInputFeasible, true);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputFeasible, true);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputPatchReady, true);
    assert.equal(recoverySummary.innerRecoveryWorkflowInputPath, "steps.0.arguments.expectedPlanId");
    assert.equal(recoverySummary.innerRecoveryWorkflowInputValue, recoverySummary.innerRecoveryNextInputValue);
    assert.deepEqual(recoverySummary.innerRecoveryWorkflowInputPatches, [
      { path: "steps.0.arguments.expectedPlanId", value: recoverySummary.innerRecoveryNextInputValue, sourceStepIndex: 0, sourceInputPath: "expectedPlanId" }
    ]);

    const summary = applyEvidenceLevel(result, "summary");
    const summaryRecovery = summary.evidence.recoverySummary as {
      innerRecoveryWorkflowInputFeasible?: boolean;
      innerRecoveryWorkflowInputPatchReady?: boolean;
      innerRecoveryWorkflowInputPath?: string;
      innerRecoveryWorkflowInputValue?: string;
      innerRecoveryWorkflowInputPatchCount?: number;
      innerRecoveryWorkflowInputPatchesPreview?: Array<{ path?: string; value?: string; sourceStepIndex?: number; sourceInputPath?: string }>;
    };
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputFeasible, true);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPatchReady, true);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPath, "steps.0.arguments.expectedPlanId");
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputValue, recoverySummary.innerRecoveryNextInputValue);
    assert.equal(summaryRecovery.innerRecoveryWorkflowInputPatchCount, 1);
    assert.deepEqual(summaryRecovery.innerRecoveryWorkflowInputPatchesPreview, [
      { path: "steps.0.arguments.expectedPlanId", sourceInputPath: "expectedPlanId", sourceStepIndex: 0, value: recoverySummary.innerRecoveryNextInputValue }
    ]);
    const sourceAuditId = (result.evidence.auditSummary as { auditId?: string }).auditId;
    assert.equal(typeof sourceAuditId, "string");
    const strippedRecoveryPatches = recoverySummary.innerRecoveryWorkflowInputPatches?.map((patch) => ({
      path: patch.path,
      value: patch.value
    }));

    const repairedDryRun = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner single input repaired dry run",
      dryRun: true,
      recoveryPatches: recoverySummary.innerRecoveryWorkflowInputPatches,
      recoveryPatchSourceAuditId: sourceAuditId,
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 10, y: 20 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    const strippedDryRun = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner single input stripped repaired dry run",
      dryRun: true,
      recoveryPatches: strippedRecoveryPatches,
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 10, y: 20 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(repairedDryRun.ok, true);
    assert.equal(strippedDryRun.ok, true);
    assert.equal(repairedDryRun.data?.planId, strippedDryRun.data?.planId);
    assert.equal(repairedDryRun.data?.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(strippedDryRun.data?.recoveryPatchSourceAuditId, undefined);

    const repaired = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner single input repaired",
      idempotencyKey: "unit-workflow-inner-single-input-repaired",
      recoveryPatches: recoverySummary.innerRecoveryWorkflowInputPatches,
      recoveryPatchSourceAuditId: sourceAuditId,
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 10, y: 20 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(repaired.ok, true);
    assert.equal(repaired.data?.recoveryPatchState, "complete");
    assert.equal(repaired.data?.recoveryPatchCount, 1);
    assert.equal(repaired.data?.recoveryPatchAppliedCount, 1);
    assert.equal(repaired.data?.recoveryPatchUnappliedCount, 0);
    assert.equal(repaired.data?.recoveryPatchComplete, true);
    assert.equal(repaired.data?.recoveryPatchSourceAuditId, sourceAuditId);
    assert.deepEqual(repaired.data?.recoveryPatchPaths, ["steps.0.arguments.expectedPlanId"]);
    assert.equal(repaired.evidence.recoveryPatchState, "complete");
    assert.equal(repaired.evidence.recoveryPatchUnappliedCount, 0);
    assert.equal(repaired.evidence.recoveryPatchComplete, true);
    assert.equal(repaired.evidence.recoveryPatchSourceAuditId, sourceAuditId);
    const repairedPlanSummary = repaired.evidence.planSummary as { recoveryPatchState?: string; recoveryPatchCount?: number; recoveryPatchAppliedCount?: number; recoveryPatchUnappliedCount?: number; recoveryPatchComplete?: boolean; recoveryPatchSourceAuditId?: string; recoveryPatchPaths?: string[] };
    assert.equal(repairedPlanSummary.recoveryPatchState, "complete");
    assert.equal(repairedPlanSummary.recoveryPatchCount, 1);
    assert.equal(repairedPlanSummary.recoveryPatchAppliedCount, 1);
    assert.equal(repairedPlanSummary.recoveryPatchUnappliedCount, 0);
    assert.equal(repairedPlanSummary.recoveryPatchComplete, true);
    assert.equal(repairedPlanSummary.recoveryPatchSourceAuditId, sourceAuditId);
    assert.deepEqual(repairedPlanSummary.recoveryPatchPaths, ["steps.0.arguments.expectedPlanId"]);
    const repairedSummary = applyEvidenceLevel(repaired, "summary");
    assert.equal(repairedSummary.evidence.recoveryPatchState, "complete");
    assert.equal(repairedSummary.evidence.recoveryPatchCount, 1);
    assert.equal(repairedSummary.evidence.recoveryPatchAppliedCount, 1);
    assert.equal(repairedSummary.evidence.recoveryPatchUnappliedCount, 0);
    assert.equal(repairedSummary.evidence.recoveryPatchComplete, true);
    assert.equal(repairedSummary.evidence.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(repairedSummary.evidence.recoveryPatchPathCount, 1);
    assert.deepEqual(repairedSummary.evidence.recoveryPatchPathsPreview, ["steps.0.arguments.expectedPlanId"]);
    const repairedAudit = JSON.parse(await readFile(repaired.evidence.auditPath as string, "utf8"));
    assert.equal(repairedAudit.summary.recoveryPatchSourceAuditId, sourceAuditId);

    const replayedRepair = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner single input replay repaired",
      idempotencyKey: "unit-workflow-inner-single-input-repaired",
      recoveryPatches: strippedRecoveryPatches,
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 10, y: 20 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(replayedRepair.ok, true);
    assert.equal(replayedRepair.data?.replay, true);
    assert.equal(replayedRepair.data?.recoveryPatchState, "complete");
    assert.equal(replayedRepair.data?.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(replayedRepair.data?.recoveryPatchUnappliedCount, 0);
    assert.equal(replayedRepair.data?.recoveryPatchComplete, true);
    assert.equal(replayedRepair.evidence.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(replayedRepair.evidence.recoveryPatchState, "complete");
    assert.equal(replayedRepair.evidence.recoveryPatchUnappliedCount, 0);
    assert.equal(replayedRepair.evidence.recoveryPatchComplete, true);
    const replayPlanSummary = replayedRepair.evidence.planSummary as { status?: string; recoveryPatchState?: string; recoveryPatchSourceAuditId?: string; recoveryPatchAppliedCount?: number; recoveryPatchUnappliedCount?: number; recoveryPatchComplete?: boolean };
    assert.equal(replayPlanSummary.status, "replay");
    assert.equal(replayPlanSummary.recoveryPatchState, "complete");
    assert.equal(replayPlanSummary.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(replayPlanSummary.recoveryPatchAppliedCount, 1);
    assert.equal(replayPlanSummary.recoveryPatchUnappliedCount, 0);
    assert.equal(replayPlanSummary.recoveryPatchComplete, true);
    const replaySummary = applyEvidenceLevel(replayedRepair, "summary");
    assert.equal(replaySummary.evidence.replay, true);
    assert.equal(replaySummary.evidence.recoveryPatchState, "complete");
    assert.equal(replaySummary.evidence.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(replaySummary.evidence.recoveryPatchUnappliedCount, 0);
    assert.equal(replaySummary.evidence.recoveryPatchComplete, true);
    const replayRecoverySummary = replayedRepair.evidence.recoverySummary as { recoveryState?: string };
    assert.equal(replayRecoverySummary.recoveryState, "use-replay");

    const changedRepair = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow inner single input changed repaired",
      idempotencyKey: "unit-workflow-inner-single-input-repaired",
      recoveryPatches: recoverySummary.innerRecoveryWorkflowInputPatches,
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(changedRepair.ok, false);
    assert.equal(changedRepair.error?.code, "validation_failed");
    assert.equal(changedRepair.evidence.replay, false);
    assert.equal(changedRepair.evidence.recoveryPatchState, "complete");
    assert.equal(changedRepair.evidence.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(changedRepair.evidence.recoveryPatchAppliedCount, 1);
    assert.equal(changedRepair.evidence.recoveryPatchUnappliedCount, 0);
    assert.equal(changedRepair.evidence.recoveryPatchComplete, true);
    assert.deepEqual(changedRepair.evidence.recoveryPatchPaths, ["steps.0.arguments.expectedPlanId"]);
    assert.equal(changedRepair.evidence.currentRecoveryPatchCount, 1);
    assert.equal(changedRepair.evidence.currentRecoveryPatchState, "complete");
    assert.equal(changedRepair.evidence.currentRecoveryPatchAppliedCount, 1);
    assert.equal(changedRepair.evidence.currentRecoveryPatchUnappliedCount, 0);
    assert.equal(changedRepair.evidence.currentRecoveryPatchComplete, true);
    assert.deepEqual(changedRepair.evidence.currentRecoveryPatchPaths, ["steps.0.arguments.expectedPlanId"]);
    const changedRepairRecovery = changedRepair.evidence.recoverySummary as { recoveryState?: string };
    assert.equal(changedRepairRecovery.recoveryState, "idempotency-conflict");
    const changedSummary = applyEvidenceLevel(changedRepair, "summary");
    assert.equal(changedSummary.evidence.recoveryPatchState, "complete");
    assert.equal(changedSummary.evidence.recoveryPatchSourceAuditId, sourceAuditId);
    assert.equal(changedSummary.evidence.recoveryPatchUnappliedCount, 0);
    assert.equal(changedSummary.evidence.recoveryPatchComplete, true);
    assert.equal(changedSummary.evidence.recoveryPatchPathCount, 1);
    assert.deepEqual(changedSummary.evidence.recoveryPatchPathsPreview, ["steps.0.arguments.expectedPlanId"]);
    assert.equal(changedSummary.evidence.currentRecoveryPatchState, "complete");
    assert.equal(changedSummary.evidence.currentRecoveryPatchComplete, true);
    assert.equal(changedSummary.evidence.currentRecoveryPatchUnappliedCount, 0);
    assert.equal(changedSummary.evidence.currentRecoveryPatchPathCount, 1);
    assert.deepEqual(changedSummary.evidence.currentRecoveryPatchPathsPreview, ["steps.0.arguments.expectedPlanId"]);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run rejects recovery patches outside workflow step arguments", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-recovery-patch-invalid-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow invalid recovery patch",
      recoveryPatches: [
        { path: "env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER", value: "1" }
      ],
      steps: [
        { tool: "health", arguments: {} }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "validation_failed");
    assert.equal(result.evidence.auditPath, undefined);
    assert.equal(result.evidence.recoveryPatchState, "rejected");
    assert.equal(result.evidence.recoveryPatchCount, 1);
    assert.equal(result.evidence.recoveryPatchAppliedCount, 0);
    assert.equal(result.evidence.recoveryPatchUnappliedCount, 1);
    assert.equal(result.evidence.recoveryPatchRejectedCount, 1);
    assert.equal(result.evidence.recoveryPatchComplete, false);
    assert.equal(result.evidence.recoveryPatchRejectedReason, "unsupportedRecoveryPatchPath");
    assert.equal(result.evidence.recoveryPatchRejectedPath, "env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER");
    const planSummary = result.evidence.planSummary as { status?: string; blockedReason?: string; recoveryPatchState?: string; recoveryPatchRejectedReason?: string; recoveryPatchRejectedPath?: string };
    assert.equal(planSummary.status, "plan-blocked");
    assert.equal(planSummary.blockedReason, "recoveryPatches");
    assert.equal(planSummary.recoveryPatchState, "rejected");
    assert.equal(planSummary.recoveryPatchRejectedReason, "unsupportedRecoveryPatchPath");
    assert.equal(planSummary.recoveryPatchRejectedPath, "env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER");
    const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(recoverySummary.action, "refine-target");
    assert.equal(recoverySummary.recoveryState, "invalid-recovery-patch");
    assert.equal(recoverySummary.nextInputPath, "recoveryPatches");
    assert.equal(recoverySummary.nextInputValue, null);
    assert.equal(recoverySummary.nextInputFeasible, false);
    assert.equal(recoverySummary.nextRetryClass, "input-refinement");
    assert.equal(recoverySummary.failedStep, "recoveryPatches");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.evidence.recoveryPatchState, "rejected");
    assert.equal(summary.evidence.recoveryPatchCount, 1);
    assert.equal(summary.evidence.recoveryPatchAppliedCount, 0);
    assert.equal(summary.evidence.recoveryPatchUnappliedCount, 1);
    assert.equal(summary.evidence.recoveryPatchRejectedCount, 1);
    assert.equal(summary.evidence.recoveryPatchComplete, false);
    assert.equal(summary.evidence.recoveryPatchRejectedIndex, 0);
    assert.equal(summary.evidence.recoveryPatchRejectedReason, "unsupportedRecoveryPatchPath");
    assert.equal(summary.evidence.recoveryPatchRejectedPath, "env.WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER");
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(summaryRecovery.action, "refine-target");
    assert.equal(summaryRecovery.recoveryState, "invalid-recovery-patch");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextEvidenceLevel, "summary");
    assert.equal(summaryRecovery.nextInputPath, "recoveryPatches");
    assert.equal(summaryRecovery.nextInputValue, null);
    assert.equal(summaryRecovery.nextInputFeasible, false);
    assert.equal(summaryRecovery.nextRetryClass, "input-refinement");
    assert.equal(summaryRecovery.failedStep, "recoveryPatches");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run exposes partial recovery patch state when a later patch is rejected", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-workflow-recovery-patch-partial-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const result = await runtime.runTool("workflow.run", {
      acknowledgeIntrusive: true,
      reason: "unit workflow partial recovery patch",
      recoveryPatches: [
        { path: "steps.0.arguments.expectedPlanId", value: "patched-plan" },
        { path: "external.profile", value: "dev-auto" }
      ],
      steps: [
        {
          tool: "automation.step",
          arguments: {
            expectedPlanId: "plan_mismatch",
            resolve: {
              kind: "point",
              query: { x: 10, y: 20 },
              guardBounds: { left: 0, top: 0, width: 50, height: 50 }
            },
            action: { type: "preview" }
          }
        }
      ]
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "validation_failed");
    assert.equal(result.evidence.auditPath, undefined);
    assert.equal(result.evidence.recoveryPatchState, "partial");
    assert.equal(result.evidence.recoveryPatchCount, 2);
    assert.equal(result.evidence.recoveryPatchAppliedCount, 1);
    assert.equal(result.evidence.recoveryPatchUnappliedCount, 1);
    assert.equal(result.evidence.recoveryPatchRejectedCount, 1);
    assert.equal(result.evidence.recoveryPatchComplete, false);
    assert.deepEqual(result.evidence.recoveryPatchPaths, ["steps.0.arguments.expectedPlanId"]);
    assert.equal(result.evidence.recoveryPatchRejectedReason, "unsupportedRecoveryPatchPath");
    assert.equal(result.evidence.recoveryPatchRejectedPath, "external.profile");
    assert.equal(result.evidence.recoveryPatchRejectedIndex, 1);
    const planSummary = result.evidence.planSummary as { status?: string; blockedReason?: string; recoveryPatchState?: string; recoveryPatchAppliedCount?: number; recoveryPatchUnappliedCount?: number; recoveryPatchPaths?: string[]; recoveryPatchRejectedIndex?: number };
    assert.equal(planSummary.status, "plan-blocked");
    assert.equal(planSummary.blockedReason, "recoveryPatches");
    assert.equal(planSummary.recoveryPatchState, "partial");
    assert.equal(planSummary.recoveryPatchAppliedCount, 1);
    assert.equal(planSummary.recoveryPatchUnappliedCount, 1);
    assert.equal(planSummary.recoveryPatchRejectedIndex, 1);
    assert.deepEqual(planSummary.recoveryPatchPaths, ["steps.0.arguments.expectedPlanId"]);

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.evidence.recoveryPatchState, "partial");
    assert.equal(summary.evidence.recoveryPatchCount, 2);
    assert.equal(summary.evidence.recoveryPatchAppliedCount, 1);
    assert.equal(summary.evidence.recoveryPatchUnappliedCount, 1);
    assert.equal(summary.evidence.recoveryPatchRejectedCount, 1);
    assert.equal(summary.evidence.recoveryPatchComplete, false);
    assert.equal(summary.evidence.recoveryPatchPathCount, 1);
    assert.deepEqual(summary.evidence.recoveryPatchPathsPreview, ["steps.0.arguments.expectedPlanId"]);
    assert.equal(summary.evidence.recoveryPatchRejectedReason, "unsupportedRecoveryPatchPath");
    assert.equal(summary.evidence.recoveryPatchRejectedPath, "external.profile");
    assert.equal(summary.evidence.recoveryPatchRejectedIndex, 1);
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
    assert.equal(summaryRecovery.action, "refine-target");
    assert.equal(summaryRecovery.recoveryState, "invalid-recovery-patch");
    assert.equal(summaryRecovery.nextTool, "workflow.run");
    assert.equal(summaryRecovery.nextEvidenceLevel, "summary");
    assert.equal(summaryRecovery.nextInputPath, "recoveryPatches");
    assert.equal(summaryRecovery.nextInputValue, null);
    assert.equal(summaryRecovery.nextInputFeasible, false);
    assert.equal(summaryRecovery.nextRetryClass, "input-refinement");
    assert.equal(summaryRecovery.failedStep, "recoveryPatches");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("workflow.run blocks system tools outside system automation profiles", async () => {
  const runtime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
    WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW: "1",
    WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1"
  });
  const result = await runtime.runTool("workflow.run", {
    acknowledgeIntrusive: true,
    reason: "unit test",
    steps: [
      { tool: "exec.run", arguments: { argv: [process.execPath, "-e", "console.log('blocked')"] } }
    ]
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "capability_disabled");
  assert.equal(result.evidence.automationProfile, "desktop-auto");
  assert.equal(result.evidence.failedStepIndex, 0);
  assert.equal(result.evidence.stepTool, "exec.run");
  const planSummary = result.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string; recommendedAction?: string; plannedTools?: string[] };
  assert.equal(planSummary.status, "plan-blocked");
  assert.equal(planSummary.readyToRun, false);
  assert.equal(planSummary.willExecute, false);
  assert.equal(planSummary.blockedReason, "automationProfile");
  assert.equal(planSummary.recommendedAction, "refresh-plan");
  assert.deepEqual(planSummary.plannedTools, ["exec.run"]);
  const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-plan-blocked");
  assert.equal(auditSummary.required, true);
  assert.equal(auditSummary.willWrite, false);
  assert.equal(auditSummary.written, false);
  assert.equal(auditSummary.reason, "automationProfile");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
  assert.equal(recoverySummary.action, "refresh-plan");
  assert.equal(recoverySummary.nextTool, "workflow.run");
  assert.equal(recoverySummary.nextEvidenceLevel, "summary");
  assert.equal(recoverySummary.nextInputPath, "automationProfile");
  assert.equal(recoverySummary.nextInputValue, "system-auto");
  assert.equal(recoverySummary.nextInputFeasible, false);
  assert.equal(recoverySummary.nextRetryClass, "plan-refresh");
  assert.equal(recoverySummary.failedStep, "steps.0.tool");
  const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.failedStep, "steps.0.tool");
  assert.equal(executionSummary.errorCode, "capability_disabled");
  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.evidence.failedStepIndex, 0);
  assert.equal(summary.evidence.stepTool, "exec.run");
  const summaryPlan = summary.evidence.planSummary as { blockedReason?: string; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(summaryPlan.blockedReason, "automationProfile");
  assert.equal(summaryPlan.plannedTools, undefined);
  assert.equal(summaryPlan.plannedToolCount, 1);
  assert.deepEqual(summaryPlan.plannedToolsPreview, ["exec.run"]);
});

test("automation profile does not waive acknowledgement for separately gated tools", async () => {
  const runtime = new WindowsControlRuntime({
    WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
    WINDOWS_CONTROL_MCP_ENABLE_EXEC: "1"
  });
  const result = await runtime.runTool("exec.run", {
    argv: [process.execPath, "-e", "console.log('still gated')"]
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "intrusive_ack_required");
});

test("guarded point target resolves but is not action eligible", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("target.resolve", {
    kind: "point",
    query: { x: 10, y: 20 },
    guardBounds: { left: 0, top: 0, width: 50, height: 50 }
  });
  assert.equal(result.ok, true);
  assert.equal(result.data?.actionEligible, false);
});

test("automation.step previews a guarded point target in one bounded loop", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    goal: "unit preview",
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" }
  });
  assert.equal(result.ok, true);
  assert.equal(result.data?.goal, "unit preview");
  const resolvedTarget = result.data?.resolvedTarget as { targetId?: string; route?: string; actionEligible?: boolean };
  assert.equal(resolvedTarget.route, "guarded-point");
  assert.equal(resolvedTarget.actionEligible, false);
  const actionResult = result.data?.actionResult as { type?: string; provider?: string };
  assert.equal(actionResult.type, "preview");
  assert.equal(actionResult.provider, "point-guard");
  const stepResults = result.data?.stepResults as Array<{ tool: string; ok: boolean; errorCode: string | null }>;
  assert.deepEqual(stepResults.map((step) => step.tool), ["target.resolve", "target.preview"]);
  assert.deepEqual(stepResults.map((step) => step.ok), [true, true]);
  assert.equal(result.data?.auditRequired, false);
  const auditSummary = result.data?.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string };
  assert.equal(auditSummary.state, "not-required");
  assert.equal(auditSummary.required, false);
  assert.equal(auditSummary.willWrite, false);
  assert.equal(auditSummary.written, false);
  assert.equal(auditSummary.reason, "not-required");
  assert.equal(auditSummary.outcome, "success");
  const recoverySummary = result.data?.recoverySummary as { status?: string; action?: string; nextTool?: string | null; nextEvidenceLevel?: string; retryable?: boolean; reason?: string | null; nextPlanRequired?: boolean };
  assert.equal(recoverySummary.status, "not-needed");
  assert.equal(recoverySummary.action, "none");
  assert.equal(recoverySummary.nextTool, null);
  assert.equal(recoverySummary.nextEvidenceLevel, "summary");
  assert.equal(recoverySummary.retryable, false);
  assert.equal(recoverySummary.reason, null);
  assert.equal(recoverySummary.nextPlanRequired, false);
  const executionSummary = result.data?.executionSummary as { state?: string; serial?: boolean; plannedSteps?: number; plannedScreenshots?: number; stepsRun?: number; stoppedAt?: number | null; lastStep?: string };
  assert.equal(executionSummary.state, "completed");
  assert.equal(executionSummary.serial, true);
  assert.equal(executionSummary.plannedSteps, 2);
  assert.equal(executionSummary.plannedScreenshots, 0);
  assert.equal(executionSummary.stepsRun, 2);
  assert.equal(executionSummary.stoppedAt, null);
  assert.equal(executionSummary.lastStep, "target.preview");
  const planSummary = result.data?.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string };
  assert.equal(planSummary.status, "ready");
  assert.equal(planSummary.readyToRun, true);
  assert.equal(planSummary.willExecute, true);
  assert.equal(planSummary.blockedReason, null);
  assert.equal(planSummary.recommendedAction, "execute");
  const budget = result.data?.budget as { maxSteps?: number; plannedSteps?: number };
  assert.equal(budget.maxSteps, 4);
  assert.equal(budget.plannedSteps, 2);
  assert.equal(result.data?.plannedSteps, 2);
  assert.equal(result.data?.plannedScreenshots, 0);
  const policyClassification = result.data?.policyClassification as { level?: string; auditRequired?: boolean; verificationRequired?: boolean };
  assert.equal(policyClassification.level, "observe-only");
  assert.equal(policyClassification.auditRequired, false);
  assert.equal(policyClassification.verificationRequired, false);
  assert.equal(result.evidence.auditPath, undefined);
});

test("automation.step enforces maxSteps budget before running planned verification", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "click" },
    verify: { preview: true },
    budget: { maxSteps: 2 }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "budget_exceeded");
  assert.equal(result.evidence.plannedSteps, 3);
  const planSummary = result.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string; plannedTools?: string[]; auditRequired?: boolean; verificationRequired?: boolean };
  assert.equal(planSummary.status, "budget-blocked");
  assert.equal(planSummary.readyToRun, false);
  assert.equal(planSummary.willExecute, false);
  assert.equal(planSummary.blockedReason, "maxSteps");
  assert.equal(planSummary.recommendedAction, "adjust-budget");
  assert.deepEqual(planSummary.plannedTools, ["target.resolve", "action.click", "target.preview"]);
  assert.equal(planSummary.auditRequired, true);
  assert.equal(planSummary.verificationRequired, true);
  const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-budget");
  assert.equal(auditSummary.required, true);
  assert.equal(auditSummary.willWrite, false);
  assert.equal(auditSummary.written, false);
  assert.equal(auditSummary.reason, "maxSteps");
  const recoverySummary = result.evidence.recoverySummary as { status?: string; action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: number; nextInputFeasible?: boolean; retryable?: boolean; reason?: string; failedStep?: string; nextPlanRequired?: boolean };
  assert.equal(recoverySummary.status, "recommended");
  assert.equal(recoverySummary.action, "adjust-budget");
  assert.equal(recoverySummary.recoveryState, "adjust-step-budget");
  assert.equal(recoverySummary.nextTool, "automation.step");
  assert.equal(recoverySummary.nextEvidenceLevel, "summary");
  assert.equal(recoverySummary.nextInputPath, "budget.maxSteps");
  assert.equal(recoverySummary.nextInputValue, 3);
  assert.equal(recoverySummary.nextInputFeasible, true);
  assert.equal(recoverySummary.retryable, true);
  assert.equal(recoverySummary.reason, "maxSteps");
  assert.equal(recoverySummary.failedStep, "budget");
  assert.equal(recoverySummary.nextPlanRequired, true);
  const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string; stoppedAt?: number | null };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.failedStep, "budget");
  assert.equal(executionSummary.errorCode, "budget_exceeded");
  assert.equal(executionSummary.stoppedAt, null);
  const budget = result.evidence.budget as { maxSteps?: number; plannedSteps?: number };
  assert.equal(budget.maxSteps, 2);
  assert.equal(budget.plannedSteps, 3);
  assert.equal(result.evidence.auditPath, undefined);
  assert.equal(result.evidence.stepResults, undefined);
});

test("automation.step enforces screenshot budget before running verification", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" },
    verify: { screenshot: true },
    budget: { maxScreenshots: 0 }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "budget_exceeded");
  assert.equal(result.evidence.plannedSteps, 3);
  assert.equal(result.evidence.plannedScreenshots, 1);
  const budget = result.evidence.budget as { maxScreenshots?: number; plannedScreenshots?: number; screenshotAllowed?: boolean };
  assert.equal(budget.maxScreenshots, 0);
  assert.equal(budget.plannedScreenshots, 1);
  assert.equal(budget.screenshotAllowed, false);
  const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputValue?: number; nextInputFeasible?: boolean };
  assert.equal(recoverySummary.action, "adjust-budget");
  assert.equal(recoverySummary.recoveryState, "adjust-screenshot-budget");
  assert.equal(recoverySummary.reason, "maxScreenshots");
  assert.equal(recoverySummary.failedStep, "budget");
  assert.equal(recoverySummary.nextPlanRequired, true);
  assert.equal(recoverySummary.nextInputPath, "budget.maxScreenshots");
  assert.equal(recoverySummary.nextInputValue, 1);
  assert.equal(recoverySummary.nextInputFeasible, true);
  const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string; stoppedAt?: number | null };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.failedStep, "budget");
  assert.equal(executionSummary.errorCode, "budget_exceeded");
  assert.equal(executionSummary.stoppedAt, null);
  assert.equal(result.evidence.auditPath, undefined);
  assert.equal(result.evidence.stepResults, undefined);
});

test("screenshot.capture requires an explicit capture target", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("screenshot.capture", {});
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "validation_failed");
  assert.equal(result.evidence.captureReliable, false);
  assert.equal(result.evidence.fallbackRequired, true);
  assert.equal(result.evidence.captureMethod, "none");
  assert.equal(result.evidence.targetRequired, true);
});

test("DOM target resolution requires a unique page when multiple CDP pages exist", async () => {
  await withMockCdp(() => [
    { id: "page-1", title: "First Page", url: "https://example.test/first" },
    { id: "page-2", title: "Second Page", url: "https://example.test/second" }
  ], async (endpoint) => {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER: "1",
      WINDOWS_CONTROL_MCP_CDP_ENDPOINT: endpoint
    });

    const ambiguous = await runtime.runTool("target.resolve", {
      kind: "dom",
      query: { selector: "#save", text: "Save" }
    });
    assert.equal(ambiguous.ok, false);
    assert.equal(ambiguous.error?.code, "validation_failed");
    assert.equal(ambiguous.evidence.pageCount, 2);

    const resolved = await runtime.runTool("target.resolve", {
      kind: "dom",
      query: { selector: "#save", text: "Save", pageId: "page-2" }
    });
    assert.equal(resolved.ok, true, JSON.stringify(resolved.error ?? resolved.evidence));
    const dom = resolved.data?.dom as { page?: { id?: string } };
    assert.equal(dom.page?.id, "page-2");
  });
});

test("DOM screenshot rejects stale page targets instead of falling back to another tab", async () => {
  let stale = false;
  await withMockCdp(() => stale
    ? [{ id: "page-2", title: "Second Page", url: "https://example.test/second" }]
    : [{ id: "page-1", title: "First Page", url: "https://example.test/first" }]
  , async (endpoint) => {
    const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-dom-stale-"));
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
      WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER: "1",
      WINDOWS_CONTROL_MCP_CDP_ENDPOINT: endpoint
    });
    try {
      const resolved = await runtime.runTool("target.resolve", {
        kind: "dom",
        query: { selector: "#save", text: "Save", pageId: "page-1" }
      });
      assert.equal(resolved.ok, true, JSON.stringify(resolved.error ?? resolved.evidence));
      stale = true;

      const capture = await runtime.runTool("screenshot.capture", { targetId: resolved.data?.targetId });
      assert.equal(capture.ok, false);
      assert.equal(capture.error?.code, "stale_target");
      assert.equal(capture.evidence.captureReliable, false);
      assert.equal(capture.evidence.fallbackRequired, true);
      assert.equal(capture.evidence.pageMatches, 0);
    } finally {
      await rm(runtimeDir, { recursive: true, force: true });
    }
  });
});

test("optional semantic DOM actions set values and selections without pointer fallback", async () => {
  await withMockCdp(() => [
    { id: "page-1", title: "Form Page", url: "https://example.test/form" }
  ], async (endpoint) => {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER: "1",
      WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS: "1",
      WINDOWS_CONTROL_MCP_CDP_ENDPOINT: endpoint
    });
    const resolved = await runtime.runTool("target.resolve", {
      kind: "dom",
      query: { selector: "#save", pageId: "page-1" }
    });
    assert.equal(resolved.ok, true, JSON.stringify(resolved.error ?? resolved.evidence));

    const setValue = await runtime.runTool("action.setValue", {
      targetId: resolved.data?.targetId,
      value: "alpha"
    });
    assert.equal(setValue.ok, true, JSON.stringify(setValue.error ?? setValue.evidence));
    assert.equal(setValue.provider, "dom");
    assert.equal(setValue.data?.route, "dom");
    assert.equal(setValue.data?.valueLength, 5);
    assert.equal(setValue.evidence.pointerMoved, false);
    assert.equal(setValue.evidence.foregroundChanged, false);

    const select = await runtime.runTool("action.select", {
      targetId: resolved.data?.targetId,
      value: "beta"
    });
    assert.equal(select.ok, true, JSON.stringify(select.error ?? select.evidence));
    assert.equal(select.provider, "dom");
    assert.equal(select.data?.route, "dom");
    assert.equal(select.data?.valueLength, 4);
    assert.equal(select.evidence.pointerMoved, false);
    assert.equal(select.evidence.foregroundChanged, false);
  });
});

test("target.preview rejects includeScreenshot without returning an empty artifact reference", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("target.preview", {
    targetId: "point:10:20:unit",
    includeScreenshot: true
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "validation_failed");
  assert.equal(result.evidence.includeScreenshot, true);
  assert.equal(result.evidence.screenshotArtifactRef, null);
});

test("clipboard.get defaults to metadata-only output", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    clipboardGet: (tool: unknown, startedAt: number, args: Record<string, unknown>) => Promise<unknown>;
  };
  let seenIncludeText: unknown = null;
  runtimeHooks.clipboardGet = async (tool, startedAt, args) => {
    const includeText = args.includeText === true;
    seenIncludeText = includeText;
    return {
      ok: true,
      capability: "clipboard.read",
      provider: "unit",
      durationMs: 1,
      traceId: "trace-clipboard-unit",
      stalenessMs: 0,
      warnings: [],
      evidence: { includeText, textLogged: false },
      data: {
        clipboard: {
          type: "text",
          length: 6,
          ...(includeText ? { text: "secret" } : {})
        }
      }
    };
  };

  const metadataOnly = await runtime.runTool("clipboard.get", {});
  assert.equal(metadataOnly.ok, true);
  assert.equal(seenIncludeText, false);
  assert.equal("text" in (metadataOnly.data?.clipboard as Record<string, unknown>), false);
  assert.equal(metadataOnly.evidence.includeText, false);

  const withText = await runtime.runTool("clipboard.get", { includeText: true });
  assert.equal(withText.ok, true);
  assert.equal(seenIncludeText, true);
  assert.equal((withText.data?.clipboard as { text?: string }).text, "secret");
  assert.equal(withText.evidence.includeText, true);
});

test("UIA targets without a window scope do not claim reliable capture evidence", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    rememberTarget: (target: Record<string, unknown>) => void;
    normalizeUiaTarget: (target: Record<string, unknown>, query: Record<string, unknown>) => Record<string, unknown>;
  };
  const unscopedTarget = runtimeHooks.normalizeUiaTarget({
    targetId: "uia:unscoped",
    runtimeIdHash: "unscoped",
    name: "Save",
    supportedPatterns: ["Invoke"]
  }, { name: "Save" });
  assert.equal(unscopedTarget.captureReliable, false);
  assert.equal(unscopedTarget.targetScope, "foreground-or-root");
  runtimeHooks.rememberTarget(unscopedTarget);

  const preview = await runtime.runTool("target.preview", { targetId: "uia:unscoped" });
  assert.equal(preview.ok, true);
  assert.equal((preview.data?.providerEvidence as { captureReliable?: boolean }).captureReliable, false);
  assert.equal((preview.data?.providerEvidence as { targetScope?: string }).targetScope, "foreground-or-root");

  const scopedTarget = runtimeHooks.normalizeUiaTarget({
    targetId: "uia:scoped",
    runtimeIdHash: "scoped",
    name: "Save",
    supportedPatterns: ["Invoke"]
  }, { name: "Save", windowHandleHash: "window-hash" });
  assert.equal(scopedTarget.captureReliable, true);
  assert.equal(scopedTarget.targetScope, "window");
});

test("automation.step passes resolved window target into screenshot capture", async () => {
  const runtime = new WindowsControlRuntime({});
  const seenArgs: Array<Record<string, unknown>> = [];
  const runtimeHooks = runtime as unknown as {
    rememberTarget: (target: Record<string, unknown>) => void;
    targetResolve: (...args: unknown[]) => unknown;
    screenshotCapture: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
  };
  runtimeHooks.targetResolve = () => {
    const target = {
      targetId: "uia:window-capture-target",
      route: "uia",
      bounds: { left: 10, top: 20, width: 80, height: 24 },
      confidence: 0.9,
      stalenessMs: 0,
      actionEligible: true,
      windowHandleHash: "window-hash-unit"
    };
    runtimeHooks.rememberTarget(target);
    return {
      ok: true,
      capability: "target.resolve",
      provider: "windows-host",
      durationMs: 1,
      traceId: "trace-window-capture-target",
      stalenessMs: 0,
      warnings: [],
      evidence: {},
      data: target
    };
  };
  runtimeHooks.screenshotCapture = (_tool, _startedAt, args) => {
    seenArgs.push(args);
    return {
      ok: true,
      capability: "screenshot.capture",
      provider: "windows-host",
      durationMs: 1,
      traceId: "trace-window-capture",
      stalenessMs: 0,
      warnings: [],
      evidence: {
        captureReliable: false,
        fallbackRequired: true,
        captureMethod: "desktop-copy-from-screen-target-visible"
      },
      data: {
        artifactRef: "wcm-artifact://unit-window",
        bytes: 1,
        captureReliable: false,
        fallbackRequired: true
      }
    };
  };

  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "uia",
      query: { name: "Save", controlType: "Button" }
    },
    action: { type: "preview" },
    verify: { screenshot: true }
  });
  assert.equal(result.ok, true);
  assert.equal(seenArgs.length, 1);
  assert.equal(seenArgs[0].targetId, "uia:window-capture-target");
  assert.equal(seenArgs[0].windowHandleHash, "window-hash-unit");
});

test("automation.step exposes retry hints for screenshot throttle failures", async () => {
  const runtime = new WindowsControlRuntime({});
  let screenshotCalls = 0;
  const runtimeHooks = runtime as unknown as {
    screenshotCapture: (...args: unknown[]) => unknown;
  };
  runtimeHooks.screenshotCapture = () => {
    screenshotCalls += 1;
    if (screenshotCalls === 1) {
      return {
        ok: true,
        capability: "screenshot.capture",
        provider: "capture-router",
        durationMs: 1,
        traceId: "trace-screenshot-ok",
        stalenessMs: 0,
        warnings: [],
        evidence: {},
        data: {
          artifactRef: "wcm-artifact://unit",
          bytes: 1,
          captureReliable: true,
          fallbackRequired: false
        }
      };
    }
    return {
      ok: false,
      capability: "screenshot.capture",
      provider: "capture-router",
      durationMs: 1,
      traceId: "trace-screenshot-throttle",
      stalenessMs: null,
      warnings: [],
      evidence: {
        minIntervalMs: 1000,
        elapsedMs: 250
      },
      error: {
        code: "budget_exceeded",
        message: "Screenshot capture is throttled.",
        capability: "screenshot.capture",
        provider: "capture-router",
        recoverable: true,
        nextAction: "Wait before retrying."
      }
    };
  };
  const first = await runtime.runTool("automation.step", {
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" },
    verify: { screenshot: true }
  });
  assert.equal(first.ok, true);
  assert.equal(screenshotCalls, 1);

  const throttled = await runtime.runTool("automation.step", {
    resolve: {
      kind: "point",
      query: { x: 11, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" },
    verify: { screenshot: true }
  });
  assert.equal(throttled.ok, false);
  assert.equal(screenshotCalls, 2);
  assert.equal(throttled.error?.code, "budget_exceeded");
  const recoverySummary = throttled.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPaths?: string[]; nextRetryClass?: string; retryDelayMs?: number | null; retryBudgetHint?: string | null };
  assert.equal(recoverySummary.action, "wait-and-retry");
  assert.equal(recoverySummary.recoveryState, "wait-for-screenshot-throttle");
  assert.equal(recoverySummary.reason, "budget_exceeded");
  assert.equal(recoverySummary.failedStep, "screenshot.capture");
  assert.equal(recoverySummary.nextPlanRequired, false);
  assert.deepEqual(recoverySummary.nextInputPaths, ["budget.maxScreenshots"]);
  assert.equal(recoverySummary.nextRetryClass, "wait");
  assert.equal(recoverySummary.retryDelayMs, 750);
  assert.equal(recoverySummary.retryBudgetHint, "screenshot.throttle");
  const summary = applyEvidenceLevel(throttled, "summary");
  const summaryRecovery = summary.evidence.recoverySummary as { recoveryState?: string; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[]; nextRetryClass?: string; retryDelayMs?: number | null; retryBudgetHint?: string };
  assert.equal(summaryRecovery.recoveryState, "wait-for-screenshot-throttle");
  assert.equal(summaryRecovery.nextInputPaths, undefined);
  assert.equal(summaryRecovery.nextInputPathCount, 1);
  assert.deepEqual(summaryRecovery.nextInputPathsPreview, ["budget.maxScreenshots"]);
  assert.equal(summaryRecovery.nextRetryClass, "wait");
  assert.equal(summaryRecovery.retryDelayMs, recoverySummary.retryDelayMs);
  assert.equal(summaryRecovery.retryBudgetHint, "screenshot.throttle");
});

test("automation.step exposes provider-health retry hints for provider failures", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    targetResolve: (...args: unknown[]) => unknown;
  };
  runtimeHooks.targetResolve = () => ({
    ok: false,
    capability: "target.resolve",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-provider-recovery",
    stalenessMs: 0,
    warnings: [],
    evidence: { provider: "windows-host" },
    error: {
      code: "provider_unavailable",
      message: "provider unavailable",
      capability: "target.resolve",
      provider: "windows-host",
      recoverable: true,
      nextAction: "Check provider.health."
    }
  });
  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "uia",
      query: { name: "Save" }
    },
    action: { type: "click" }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "provider_unavailable");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextEvidenceLevel?: string; nextInputPath?: string | null; nextInputPaths?: string[]; nextRetryClass?: string; retryDelayMs?: number | null; retryBudgetHint?: string | null; nextDiagnosticTool?: string | null; nextDiagnosticEvidenceLevel?: string; nextDiagnosticInputPath?: string | null; nextDiagnosticInputValue?: string | null; nextDiagnosticInputFeasible?: boolean; nextDiagnosticProviders?: string[] };
  assert.equal(recoverySummary.action, "inspect-step-results");
  assert.equal(recoverySummary.recoveryState, "provider-health");
  assert.equal(recoverySummary.nextEvidenceLevel, "standard");
  assert.equal(recoverySummary.reason, "provider_unavailable");
  assert.equal(recoverySummary.failedStep, "target.resolve");
  assert.equal(recoverySummary.nextInputPath, null);
  assert.deepEqual(recoverySummary.nextInputPaths, ["resolve.kind", "resolve.query", "action.type"]);
  assert.equal(recoverySummary.nextRetryClass, "provider-health");
  assert.equal(recoverySummary.retryDelayMs, null);
  assert.equal(recoverySummary.retryBudgetHint, null);
  assert.equal(recoverySummary.nextDiagnosticTool, "provider.health");
  assert.equal(recoverySummary.nextDiagnosticEvidenceLevel, "summary");
  assert.equal(recoverySummary.nextDiagnosticInputPath, "providers");
  assert.equal(recoverySummary.nextDiagnosticInputValue, "windows-host");
  assert.equal(recoverySummary.nextDiagnosticInputFeasible, true);
  assert.deepEqual(recoverySummary.nextDiagnosticProviders, ["windows-host"]);
  const summary = applyEvidenceLevel(result, "summary");
  const summaryRecovery = summary.evidence.recoverySummary as { recoveryState?: string; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[]; nextRetryClass?: string; nextDiagnosticTool?: string; nextDiagnosticEvidenceLevel?: string; nextDiagnosticInputPath?: string; nextDiagnosticInputValue?: string; nextDiagnosticInputFeasible?: boolean; nextDiagnosticProviders?: string[]; nextDiagnosticProviderCount?: number; nextDiagnosticProvidersPreview?: string[] };
  assert.equal(summaryRecovery.recoveryState, "provider-health");
  assert.equal(summaryRecovery.nextInputPaths, undefined);
  assert.equal(summaryRecovery.nextInputPathCount, 3);
  assert.deepEqual(summaryRecovery.nextInputPathsPreview, ["resolve.kind", "resolve.query", "action.type"]);
  assert.equal(summaryRecovery.nextRetryClass, "provider-health");
  assert.equal(summaryRecovery.nextDiagnosticTool, "provider.health");
  assert.equal(summaryRecovery.nextDiagnosticEvidenceLevel, "summary");
  assert.equal(summaryRecovery.nextDiagnosticInputPath, "providers");
  assert.equal(summaryRecovery.nextDiagnosticInputValue, "windows-host");
  assert.equal(summaryRecovery.nextDiagnosticInputFeasible, true);
  assert.equal(summaryRecovery.nextDiagnosticProviders, undefined);
  assert.equal(summaryRecovery.nextDiagnosticProviderCount, 1);
  assert.deepEqual(summaryRecovery.nextDiagnosticProvidersPreview, ["windows-host"]);
});

test("automation.step exposes kind-specific target refinement paths for missing targets", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    targetResolve: (...args: unknown[]) => unknown;
  };
  runtimeHooks.targetResolve = () => ({
    ok: false,
    capability: "target.resolve",
    provider: "dom",
    durationMs: 1,
    traceId: "trace-target-refinement",
    stalenessMs: 0,
    warnings: [],
    evidence: { provider: "dom" },
    error: {
      code: "target_not_found",
      message: "DOM target was not found",
      capability: "target.resolve",
      provider: "dom",
      recoverable: true,
      nextAction: "Refine selector/text/role."
    }
  });
  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "dom",
      query: { selector: "#missing", text: "Save" }
    },
    action: { type: "preview" }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "target_not_found");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextInputPath?: string | null; nextInputPaths?: string[]; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "refine-target");
  assert.equal(recoverySummary.recoveryState, "refine-target-input");
  assert.equal(recoverySummary.reason, "target_not_found");
  assert.equal(recoverySummary.failedStep, "target.resolve");
  assert.equal(recoverySummary.nextInputPath, "resolve.query");
  assert.deepEqual(recoverySummary.nextInputPaths, ["resolve.kind", "resolve.query.selector", "resolve.query.text", "resolve.query.role", "action.type"]);
  assert.equal(recoverySummary.nextRetryClass, "input-refinement");

  const summary = applyEvidenceLevel(result, "summary");
  const summaryRecovery = summary.evidence.recoverySummary as { recoveryState?: string; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[] };
  assert.equal(summaryRecovery.recoveryState, "refine-target-input");
  assert.equal(summaryRecovery.nextInputPaths, undefined);
  assert.equal(summaryRecovery.nextInputPathCount, 5);
  assert.deepEqual(summaryRecovery.nextInputPathsPreview, ["resolve.kind", "resolve.query.selector", "resolve.query.text", "resolve.query.role", "action.type"]);
});

test("automation.step exposes kind-specific target refinement paths for stale targets", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    targetResolve: (...args: unknown[]) => unknown;
  };
  runtimeHooks.targetResolve = () => ({
    ok: true,
    capability: "target.resolve",
    provider: "windows-host",
    durationMs: 1,
    traceId: "trace-stale-target-resolve",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      targetId: "uia:unit-stale-target",
      route: "uia",
      bounds: null,
      confidence: 0.9,
      stalenessMs: 0,
      actionEligible: true
    }
  });
  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "uia",
      query: { name: "Save" }
    },
    action: { type: "preview" }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "stale_target");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextInputPath?: string | null; nextInputPaths?: string[]; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "refine-target");
  assert.equal(recoverySummary.recoveryState, "refine-target-input");
  assert.equal(recoverySummary.reason, "stale_target");
  assert.equal(recoverySummary.failedStep, "target.preview");
  assert.equal(recoverySummary.nextInputPath, "resolve.query");
  assert.deepEqual(recoverySummary.nextInputPaths, ["resolve.kind", "resolve.query.name", "resolve.query.automationId", "resolve.query.controlType", "resolve.query.className", "action.type"]);
  assert.equal(recoverySummary.nextRetryClass, "input-refinement");
});

test("automation.step dryRun returns a bounded plan without resolving or auditing", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    dryRun: true,
    goal: "plan click",
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "click" },
    verify: { preview: true },
    budget: { maxSteps: 3, maxScreenshots: 0 }
  });
  assert.equal(result.ok, true);
  assert.equal(result.data?.dryRun, true);
  assert.equal(typeof result.data?.planId, "string");
  assert.equal(result.data?.planAccepted, true);
  assert.equal(result.data?.expectedPlanId, null);
  assert.equal(result.data?.plannedSteps, 3);
  assert.equal(result.data?.plannedScreenshots, 0);
  const dataPlanDiff = result.data?.planDiff as { status?: string; changed?: boolean; currentPlanId?: string; expectedPlanId?: null; submitPlanRequired?: boolean; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgsExcluded?: string[]; planInputFields?: string[]; plannedTools?: string[]; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean };
  assert.equal(dataPlanDiff.status, "baseline");
  assert.equal(dataPlanDiff.changed, false);
  assert.equal(dataPlanDiff.currentPlanId, result.data?.planId);
  assert.equal(dataPlanDiff.expectedPlanId, null);
  assert.equal(dataPlanDiff.submitPlanRequired, true);
  assert.equal(dataPlanDiff.expectedPlanRefreshRequired, false);
  assert.equal(dataPlanDiff.idempotencyBindingAffected, false);
  assert.deepEqual(dataPlanDiff.responseControlArgsExcluded, ["evidenceLevel", "maxOutputTokens"]);
  assert.deepEqual(dataPlanDiff.planInputFields, ["resolve", "action", "verify", "budget", "policyClassification", "plannedStepResults"]);
  assert.deepEqual(dataPlanDiff.plannedTools, ["target.resolve", "action.click", "target.preview"]);
  assert.equal(dataPlanDiff.nextInputPath, "expectedPlanId");
  assert.equal(dataPlanDiff.nextInputValue, result.data?.planId);
  assert.equal(dataPlanDiff.nextInputFeasible, true);
  const planSummary = result.data?.planSummary as {
    serial?: boolean;
    actionType?: string;
    policyLevel?: string;
    auditRequired?: boolean;
    verificationRequired?: boolean;
    expectedVerificationRequired?: boolean;
    expectedCheckCount?: number;
    expectedCheckNames?: string[];
    screenshotRequested?: boolean;
    plannedTools?: string[];
    sideEffects?: string[];
    status?: string;
    readyToRun?: boolean;
    willExecute?: boolean;
    blockedReason?: string | null;
    recommendedAction?: string;
  };
  assert.equal(planSummary.status, "ready");
  assert.equal(planSummary.readyToRun, true);
  assert.equal(planSummary.willExecute, false);
  assert.equal(planSummary.blockedReason, null);
  assert.equal(planSummary.recommendedAction, "submit-plan");
  assert.equal(planSummary.serial, true);
  assert.equal(planSummary.actionType, "click");
  assert.equal(planSummary.policyLevel, "low-impact-action");
  assert.equal(planSummary.auditRequired, true);
  assert.equal(planSummary.verificationRequired, true);
  assert.equal(planSummary.expectedVerificationRequired, false);
  assert.equal(planSummary.expectedCheckCount, 0);
  assert.deepEqual(planSummary.expectedCheckNames, []);
  assert.equal(planSummary.screenshotRequested, false);
  assert.deepEqual(planSummary.plannedTools, ["target.resolve", "action.click", "target.preview"]);
  assert.deepEqual(planSummary.sideEffects, ["semanticClick"]);
  assert.deepEqual(result.data?.stepResults, []);
  const plannedStepResults = result.data?.plannedStepResults as Array<{ tool: string; planned: boolean }>;
  assert.deepEqual(plannedStepResults.map((step) => step.tool), ["target.resolve", "action.click", "target.preview"]);
  assert.deepEqual(plannedStepResults.map((step) => step.planned), [true, true, true]);
  const policy = result.data?.policyClassification as { level?: string; auditRequired?: boolean; verificationRequired?: boolean };
  assert.equal(policy.level, "low-impact-action");
  assert.equal(policy.auditRequired, true);
  assert.equal(policy.verificationRequired, true);
  const auditSummary = result.data?.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(auditSummary.state, "skipped-dry-run");
  assert.equal(auditSummary.required, true);
  assert.equal(auditSummary.willWrite, false);
  assert.equal(auditSummary.written, false);
  assert.equal(auditSummary.reason, "dryRun");
  const recoverySummary = result.data?.recoverySummary as { status?: string; action?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; retryable?: boolean; reason?: string; nextPlanRequired?: boolean };
  assert.equal(recoverySummary.status, "recommended");
  assert.equal(recoverySummary.action, "submit-plan");
  assert.equal(recoverySummary.nextInputPath, "expectedPlanId");
  assert.equal(recoverySummary.nextInputValue, result.data?.planId);
  assert.equal(recoverySummary.nextInputFeasible, true);
  assert.equal(recoverySummary.retryable, true);
  assert.equal(recoverySummary.reason, "dryRun");
  assert.equal(recoverySummary.nextPlanRequired, false);
  const executionSummary = result.data?.executionSummary as { state?: string; stepsRun?: number; plannedSteps?: number; stoppedAt?: number | null };
  assert.equal(executionSummary.state, "dry-run");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.plannedSteps, 3);
  assert.equal(executionSummary.stoppedAt, null);
  assert.equal(result.evidence.auditPath, undefined);
  assert.equal(result.evidence.dryRun, true);
  assert.equal(result.evidence.planId, result.data?.planId);
  assert.deepEqual(result.evidence.planSummary, result.data?.planSummary);

  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.data, undefined);
  assert.equal(summary.evidence.auditPath, undefined);
  assert.equal(summary.evidence.auditPathPresent, undefined);
  assert.equal(summary.evidence.dryRun, true);
  assert.equal(summary.evidence.planId, result.data?.planId);
  assert.equal(summary.evidence.planAccepted, true);
  const summaryPlanDiff = summary.evidence.planDiff as { status?: string; changed?: boolean; currentPlanId?: string; submitPlanRequired?: boolean; responseControlArgExcludedCount?: number; responseControlArgsExcludedPreview?: string[]; planInputFieldCount?: number; planInputFieldsPreview?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(summaryPlanDiff.status, "baseline");
  assert.equal(summaryPlanDiff.changed, false);
  assert.equal(summaryPlanDiff.currentPlanId, result.data?.planId);
  assert.equal(summaryPlanDiff.submitPlanRequired, true);
  assert.equal(summaryPlanDiff.responseControlArgExcludedCount, 2);
  assert.deepEqual(summaryPlanDiff.responseControlArgsExcludedPreview, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(summaryPlanDiff.planInputFieldCount, 6);
  assert.deepEqual(summaryPlanDiff.planInputFieldsPreview, ["resolve", "action", "verify", "budget", "policyClassification", "plannedStepResults"]);
  assert.equal(summaryPlanDiff.plannedToolCount, 3);
  assert.deepEqual(summaryPlanDiff.plannedToolsPreview, ["target.resolve", "action.click", "target.preview"]);
  const summaryPlan = summary.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; recommendedAction?: string; actionType?: string; policyLevel?: string; auditRequired?: boolean; verificationRequired?: boolean; plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(summaryPlan.status, "ready");
  assert.equal(summaryPlan.readyToRun, true);
  assert.equal(summaryPlan.willExecute, false);
  assert.equal(summaryPlan.recommendedAction, "submit-plan");
  assert.equal(summaryPlan.actionType, "click");
  assert.equal(summaryPlan.policyLevel, "low-impact-action");
  assert.equal(summaryPlan.auditRequired, true);
  assert.equal(summaryPlan.verificationRequired, true);
  assert.equal(summaryPlan.plannedTools, undefined);
  assert.equal(summaryPlan.plannedToolCount, 3);
  assert.deepEqual(summaryPlan.plannedToolsPreview, ["target.resolve", "action.click", "target.preview"]);
  const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(summaryAudit.state, "skipped-dry-run");
  assert.equal(summaryAudit.required, true);
  assert.equal(summaryAudit.willWrite, false);
  assert.equal(summaryAudit.written, false);
  assert.equal(summaryAudit.reason, "dryRun");
  const summaryRecovery = summary.evidence.recoverySummary as { status?: string; action?: string; nextTool?: string; nextEvidenceLevel?: string; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; retryable?: boolean; reason?: string; nextPlanRequired?: boolean; nextRetryClass?: string };
  assert.equal(summaryRecovery.status, "recommended");
  assert.equal(summaryRecovery.action, "submit-plan");
  assert.equal(summaryRecovery.nextTool, "automation.step");
  assert.equal(summaryRecovery.nextEvidenceLevel, "summary");
  assert.equal(summaryRecovery.nextInputPath, "expectedPlanId");
  assert.equal(summaryRecovery.nextInputValue, result.data?.planId);
  assert.equal(summaryRecovery.nextInputFeasible, true);
  assert.equal(summaryRecovery.retryable, true);
  assert.equal(summaryRecovery.reason, "dryRun");
  assert.equal(summaryRecovery.nextPlanRequired, false);
  assert.equal(summaryRecovery.nextRetryClass, "plan-refresh");
  const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; plannedSteps?: number; stoppedAt?: number | null };
  assert.equal(summaryExecution.state, "dry-run");
  assert.equal(summaryExecution.stepsRun, 0);
  assert.equal(summaryExecution.plannedSteps, 3);
  assert.equal(summaryExecution.stoppedAt, null);
  const summarySteps = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[] };
  assert.equal(summarySteps.plannedCount, 3);
  assert.equal(summarySteps.runCount, 0);
  assert.equal(summarySteps.failedCount, 0);
  assert.deepEqual(summarySteps.plannedTools, ["target.resolve", "action.click", "target.preview"]);
});

test("automation.step ignores response control args for plan identity", async () => {
  const runtime = new WindowsControlRuntime({});
  const baseArgs = {
    dryRun: true,
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" }
  };
  const planned = await runtime.runTool("automation.step", baseArgs);
  const controlled = await runtime.runTool("automation.step", {
    ...baseArgs,
    evidenceLevel: "debug",
    maxOutputTokens: 1
  });
  assert.equal(planned.ok, true);
  assert.equal(controlled.ok, true);
  assert.equal(controlled.data?.planId, planned.data?.planId);

  const accepted = await runtime.runTool("automation.step", {
    ...baseArgs,
    expectedPlanId: planned.data?.planId,
    evidenceLevel: "standard",
    maxOutputTokens: 2
  });
  assert.equal(accepted.ok, true);
  assert.equal(accepted.data?.planAccepted, true);
  assert.equal(accepted.data?.planId, planned.data?.planId);
});

test("automation.step dryRun marks expected verification as audit-required", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    dryRun: true,
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" },
    verify: { expected: { route: "guarded-point", previewCaptureReliable: false } }
  });
  assert.equal(result.ok, true);
  assert.equal(result.data?.auditRequired, true);
  assert.equal(result.data?.verificationStatus, "not-run");
  assert.deepEqual(result.data?.verificationChecks, []);
  assert.equal(result.data?.plannedSteps, 3);
  const planSummary = result.data?.planSummary as { expectedVerificationRequired?: boolean; expectedCheckCount?: number; expectedCheckNames?: string[] };
  assert.equal(planSummary.expectedVerificationRequired, true);
  assert.equal(planSummary.expectedCheckCount, 2);
  assert.deepEqual(planSummary.expectedCheckNames, ["route", "previewCaptureReliable"]);
  const plannedStepResults = result.data?.plannedStepResults as Array<{ tool: string; planned: boolean }>;
  assert.deepEqual(plannedStepResults.map((step) => step.tool), ["target.resolve", "target.preview", "automation.verify"]);
  const policy = result.data?.policyClassification as { level?: string; auditRequired?: boolean; verificationRequired?: boolean };
  assert.equal(policy.level, "observe-only");
  assert.equal(policy.auditRequired, true);
  assert.equal(policy.verificationRequired, true);
});

test("automation.step passes expected preview verification", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-step-verify-pass-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const result = await runtime.runTool("automation.step", {
      reason: "unit expected preview pass",
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" },
      verify: { expected: { route: "guarded-point", actionEligible: false, minConfidence: 1, maxStalenessMs: 0, previewCaptureReliable: false, actionType: "preview", actionProvider: "point-guard" } }
    });
    assert.equal(result.ok, true);
    assert.equal(result.data?.auditRequired, true);
    const auditSummary = result.data?.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(auditSummary.state, "written");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, true);
    assert.equal(auditSummary.written, true);
    assert.equal(auditSummary.reason, "success");
    assert.equal(auditSummary.outcome, "success");
    const recoverySummary = result.data?.recoverySummary as { status?: string; action?: string; retryable?: boolean; nextPlanRequired?: boolean };
    assert.equal(recoverySummary.status, "not-needed");
    assert.equal(recoverySummary.action, "none");
    assert.equal(recoverySummary.retryable, false);
    assert.equal(recoverySummary.nextPlanRequired, false);
    const executionSummary = result.data?.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null; lastStep?: string };
    assert.equal(executionSummary.state, "completed");
    assert.equal(executionSummary.stepsRun, 3);
    assert.equal(executionSummary.stoppedAt, null);
    assert.equal(executionSummary.lastStep, "automation.verify");
    assert.equal(result.data?.verificationStatus, "passed");
    assert.equal(result.data?.plannedSteps, 3);
    const stepResults = result.data?.stepResults as Array<{ tool: string; ok: boolean; errorCode: string | null }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["target.resolve", "target.preview", "automation.verify"]);
    assert.deepEqual(stepResults.map((step) => step.ok), [true, true, true]);
    const checks = result.data?.verificationChecks as Array<{ name: string; passed: boolean }>;
    assert.deepEqual(checks.map((check) => check.name), ["route", "actionEligible", "minConfidence", "maxStalenessMs", "previewCaptureReliable", "actionType", "actionProvider"]);
    assert.deepEqual(checks.map((check) => check.passed), [true, true, true, true, true, true, true]);
    const verification = result.data?.verification as { status?: string; checks?: unknown[] };
    assert.equal(verification.status, "passed");
    assert.equal(Array.isArray(verification.checks), true);
    assert.equal(typeof result.evidence.auditPath, "string");
    assert.equal((result.evidence.auditSummary as { auditId?: string }).auditId, result.data?.auditId);

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.summary?.stepResults, undefined);
    assert.equal(summary.summary?.plannedStepResults, undefined);
    assert.equal(summary.summary?.resolvedTarget, undefined);
    assert.equal(summary.summary?.actionResult, undefined);
    const targetSummary = summary.summary?.targetSummary as { route?: string; actionEligible?: boolean; confidence?: number; bounds?: { left?: number; top?: number; width?: number; height?: number } };
    assert.equal(targetSummary.route, "guarded-point");
    assert.equal(targetSummary.actionEligible, false);
    assert.equal(targetSummary.confidence, 1);
    assert.equal(targetSummary.bounds?.left, 10);
    assert.equal(targetSummary.bounds?.top, 20);
    assert.equal(targetSummary.bounds?.width, 1);
    assert.equal(targetSummary.bounds?.height, 1);
    const actionSummary = summary.summary?.actionSummary as { type?: string; provider?: string; captureReliable?: boolean };
    assert.equal(actionSummary.type, "preview");
    assert.equal(actionSummary.provider, "point-guard");
    assert.equal(actionSummary.captureReliable, false);
    const planSummary = summary.summary?.planSummary as { plannedTools?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[]; expectedCheckNames?: string[]; expectedCheckNameCount?: number; expectedCheckNamesPreview?: string[] };
    assert.equal(planSummary.plannedTools, undefined);
    assert.equal(planSummary.plannedToolCount, 3);
    assert.deepEqual(planSummary.plannedToolsPreview, ["target.resolve", "target.preview", "automation.verify"]);
    assert.equal(planSummary.expectedCheckNames, undefined);
    assert.equal(planSummary.expectedCheckNameCount, 7);
    assert.deepEqual(planSummary.expectedCheckNamesPreview, ["route", "actionEligible", "minConfidence", "maxStalenessMs", "previewCaptureReliable", "actionType", "actionProvider"]);
    const stepSummary = summary.summary?.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[]; runTools?: string[]; lastTool?: string };
    assert.equal(stepSummary.plannedCount, 3);
    assert.equal(stepSummary.runCount, 3);
    assert.equal(stepSummary.failedCount, 0);
    assert.deepEqual(stepSummary.plannedTools, ["target.resolve", "target.preview", "automation.verify"]);
    assert.deepEqual(stepSummary.runTools, ["target.resolve", "target.preview", "automation.verify"]);
    assert.equal(stepSummary.lastTool, "automation.verify");
    const evidenceStepSummary = summary.evidence.stepSummary as { plannedCount?: number; runCount?: number; failedCount?: number; plannedTools?: string[]; runTools?: string[]; lastTool?: string };
    assert.equal(evidenceStepSummary.plannedCount, 3);
    assert.equal(evidenceStepSummary.runCount, 3);
    assert.equal(evidenceStepSummary.failedCount, 0);
    assert.deepEqual(evidenceStepSummary.plannedTools, ["target.resolve", "target.preview", "automation.verify"]);
    assert.deepEqual(evidenceStepSummary.runTools, ["automation.verify"]);
    assert.equal(evidenceStepSummary.lastTool, "automation.verify");
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.plannedStepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(summaryAudit.state, "written");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, true);
    assert.equal(summaryAudit.written, true);
    assert.equal(summaryAudit.reason, "success");
    assert.equal(summaryAudit.outcome, "success");
    assert.equal(summaryAudit.auditId, auditSummary.auditId);
    const summaryRecovery = summary.evidence.recoverySummary as { status?: string; action?: string; recoveryState?: string; retryable?: boolean; nextPlanRequired?: boolean; nextRetryClass?: string };
    assert.equal(summaryRecovery.status, "not-needed");
    assert.equal(summaryRecovery.action, "none");
    assert.equal(summaryRecovery.recoveryState, "not-needed");
    assert.equal(summaryRecovery.retryable, false);
    assert.equal(summaryRecovery.nextPlanRequired, false);
    assert.equal(summaryRecovery.nextRetryClass, "none");
    const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null; lastStep?: string };
    assert.equal(summaryExecution.state, "completed");
    assert.equal(summaryExecution.stepsRun, 3);
    assert.equal(summaryExecution.stoppedAt, null);
    assert.equal(summaryExecution.lastStep, "automation.verify");

    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.equal(written.summary.outcome, "success");
    assert.deepEqual(written.summary.auditSummary, result.data?.auditSummary);
    assert.deepEqual(written.summary.recoverySummary, result.data?.recoverySummary);
    assert.deepEqual(written.summary.executionSummary, result.data?.executionSummary);
    assert.equal(written.summary.verificationStatus, "passed");
    assert.equal(written.summary.verificationCheckCount, 7);
    assert.equal(written.summary.verificationFailedCount, 0);
    assert.deepEqual(written.summary.verificationFailedCheckNames, []);
    assert.equal(written.summary.verificationChecks.length, 7);
    assert.deepEqual(written.summary.stepResults.map((step: { tool: string }) => step.tool), ["target.resolve", "target.preview", "automation.verify"]);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("automation.step fails expected verification before caching idempotencyKey", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-step-verify-fail-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const args = {
      idempotencyKey: "unit-verify-fail",
      reason: "unit expected preview failure",
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" },
      verify: { expected: { route: "dom", minConfidence: 1.1, previewCaptureReliable: true } }
    };
    const failed = await runtime.runTool("automation.step", args);
    assert.equal(failed.ok, false);
    assert.equal(failed.error?.code, "verification_failed");
    assert.equal(failed.evidence.verificationStatus, "failed");
    assert.equal(failed.evidence.verificationCheckCount, 3);
    assert.equal(failed.evidence.verificationFailedCount, 3);
    assert.deepEqual(failed.evidence.verificationFailedCheckNames, ["route", "minConfidence", "previewCaptureReliable"]);
    const failedChecks = failed.evidence.verificationChecks as Array<{ name: string; expected: unknown; actual: unknown; passed: boolean }>;
    assert.deepEqual(failedChecks.map((check) => check.name), ["route", "minConfidence", "previewCaptureReliable"]);
    assert.deepEqual(failedChecks.map((check) => check.passed), [false, false, false]);
    assert.equal(failed.evidence.auditRequired, true);
    const auditSummary = failed.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(auditSummary.state, "written");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, true);
    assert.equal(auditSummary.written, true);
    assert.equal(auditSummary.reason, "failure");
    assert.equal(auditSummary.outcome, "failure");
    assert.equal(typeof failed.evidence.auditPath, "string");
    assert.equal(typeof auditSummary.auditId, "string");
    const recoverySummary = failed.evidence.recoverySummary as { status?: string; action?: string; recoveryState?: string; retryable?: boolean; reason?: string; failedStep?: string; failedCheckNames?: string[]; nextPlanRequired?: boolean; nextInputPath?: string; nextInputPaths?: string[]; nextInputFeasible?: boolean };
    assert.equal(recoverySummary.status, "recommended");
    assert.equal(recoverySummary.action, "refine-verification");
    assert.equal(recoverySummary.recoveryState, "refine-verification-input");
    assert.equal(recoverySummary.retryable, true);
    assert.equal(recoverySummary.reason, "verification_failed");
    assert.equal(recoverySummary.failedStep, "automation.verify");
    assert.deepEqual(recoverySummary.failedCheckNames, ["route", "minConfidence", "previewCaptureReliable"]);
    assert.equal(recoverySummary.nextPlanRequired, false);
    assert.equal(recoverySummary.nextInputPath, "verify.expected");
    assert.deepEqual(recoverySummary.nextInputPaths, ["verify.expected.route", "verify.expected.minConfidence", "verify.expected.previewCaptureReliable"]);
    assert.equal(recoverySummary.nextInputFeasible, false);
    const executionSummary = failed.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string; lastStep?: string };
    assert.equal(executionSummary.state, "stopped");
    assert.equal(executionSummary.stepsRun, 3);
    assert.equal(executionSummary.stoppedAt, 2);
    assert.equal(executionSummary.failedStep, "automation.verify");
    assert.equal(executionSummary.errorCode, "verification_failed");
    assert.equal(executionSummary.lastStep, "automation.verify");
    assert.equal(failed.evidence.stoppedAt, 2);
    const stepResults = failed.evidence.stepResults as Array<{ tool: string; ok: boolean; errorCode: string | null }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["target.resolve", "target.preview", "automation.verify"]);
    assert.deepEqual(stepResults.map((step) => step.ok), [true, true, false]);
    assert.equal(stepResults[2].errorCode, "verification_failed");

    const written = JSON.parse(await readFile(failed.evidence.auditPath as string, "utf8"));
    assert.equal(written.summary.outcome, "failure");
    assert.deepEqual(written.summary.auditSummary, failed.evidence.auditSummary);
    assert.deepEqual(written.summary.recoverySummary, failed.evidence.recoverySummary);
    assert.deepEqual(written.summary.executionSummary, failed.evidence.executionSummary);
    assert.equal(written.summary.errorCode, "verification_failed");
    assert.equal(written.summary.verificationStatus, "failed");
    assert.equal(written.summary.verificationCheckCount, 3);
    assert.equal(written.summary.verificationFailedCount, 3);
    assert.deepEqual(written.summary.verificationFailedCheckNames, ["route", "minConfidence", "previewCaptureReliable"]);
    assert.equal(written.summary.verificationChecks.length, 3);
    assert.equal(written.summary.stoppedAt, 2);

    const summary = applyEvidenceLevel(failed, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(summaryAudit.state, "written");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, true);
    assert.equal(summaryAudit.written, true);
    assert.equal(summaryAudit.reason, "failure");
    assert.equal(summaryAudit.outcome, "failure");
    assert.equal(summaryAudit.auditId, auditSummary.auditId);
    assert.equal(summary.evidence.verificationFailedCheckNames, undefined);
    assert.equal(summary.evidence.verificationFailedCheckNameCount, 3);
    assert.deepEqual(summary.evidence.verificationFailedCheckNamesPreview, ["route", "minConfidence", "previewCaptureReliable"]);
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; failedStep?: string; failedCheckNames?: string[]; failedCheckNameCount?: number; failedCheckNamesPreview?: string[]; nextInputPath?: string; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[]; nextInputFeasible?: boolean };
    assert.equal(summaryRecovery.action, "refine-verification");
    assert.equal(summaryRecovery.recoveryState, "refine-verification-input");
    assert.equal(summaryRecovery.failedStep, "automation.verify");
    assert.equal(summaryRecovery.failedCheckNames, undefined);
    assert.equal(summaryRecovery.failedCheckNameCount, 3);
    assert.deepEqual(summaryRecovery.failedCheckNamesPreview, ["route", "minConfidence", "previewCaptureReliable"]);
    assert.equal(summaryRecovery.nextInputPath, "verify.expected");
    assert.equal(summaryRecovery.nextInputPaths, undefined);
    assert.equal(summaryRecovery.nextInputPathCount, 3);
    assert.deepEqual(summaryRecovery.nextInputPathsPreview, ["verify.expected.route", "verify.expected.minConfidence", "verify.expected.previewCaptureReliable"]);
    assert.equal(summaryRecovery.nextInputFeasible, false);
    const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string; lastStep?: string };
    assert.equal(summaryExecution.state, "stopped");
    assert.equal(summaryExecution.stepsRun, 3);
    assert.equal(summaryExecution.stoppedAt, 2);
    assert.equal(summaryExecution.failedStep, "automation.verify");
    assert.equal(summaryExecution.errorCode, "verification_failed");
    assert.equal(summaryExecution.lastStep, "automation.verify");

    const repeated = await runtime.runTool("automation.step", args);
    assert.equal(repeated.ok, false);
    assert.equal(repeated.error?.code, "verification_failed");
    assert.equal(repeated.evidence.replay, undefined);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("automation.step verifies low-impact action side-effect evidence", async () => {
  const runtime = new WindowsControlRuntime({});
  const runtimeHooks = runtime as unknown as {
    targetResolve: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    actionClick: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
  };
  runtimeHooks.targetResolve = (tool, startedAt) => ({
    ok: true,
    capability: "target.resolve",
    provider: "resolver",
    durationMs: 1,
    traceId: "trace-resolve-side-effect",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      targetId: "dom:unit:side-effect",
      route: "dom",
      bounds: { left: 1, top: 2, width: 3, height: 4 },
      confidence: 1,
      stalenessMs: 0,
      actionEligible: true
    }
  });
  runtimeHooks.actionClick = () => ({
    ok: true,
    capability: "action.click",
    provider: "dom",
    durationMs: 1,
    traceId: "trace-click-side-effect",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      targetId: "dom:unit:side-effect",
      pointerMoved: false,
      pointerClicked: true,
      foregroundChanged: false
    },
    data: {
      route: "dom",
      targetId: "dom:unit:side-effect",
      action: { ok: true, action: "click", pointerClicked: true }
    }
  });

  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "dom",
      query: { selector: "#save" }
    },
    action: { type: "click" },
    verify: {
      expected: {
        route: "dom",
        actionType: "click",
        actionProvider: "dom",
        pointerMoved: false,
        pointerClicked: true,
        foregroundChanged: false
      }
    }
  });
  assert.equal(result.ok, true);
  const actionResult = result.data?.actionResult as { pointerMoved?: boolean; pointerClicked?: boolean; foregroundChanged?: boolean };
  assert.equal(actionResult.pointerMoved, false);
  assert.equal(actionResult.pointerClicked, true);
  assert.equal(actionResult.foregroundChanged, false);
  const checks = result.data?.verificationChecks as Array<{ name: string; passed: boolean }>;
  assert.deepEqual(checks.map((check) => check.name), ["route", "actionType", "actionProvider", "pointerMoved", "pointerClicked", "foregroundChanged"]);
  assert.deepEqual(checks.map((check) => check.passed), [true, true, true, true, true, true]);
});

test("automation.step runs optional semantic setValue with profile gate and compact summaries", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-step-set-value-"));
  try {
    const runtime = new WindowsControlRuntime({
      WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto",
      WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir
    });
    const runtimeHooks = runtime as unknown as {
      targetResolve: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
      actionSetValue: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    };
    runtimeHooks.targetResolve = () => ({
      ok: true,
      capability: "target.resolve",
      provider: "resolver",
      durationMs: 1,
      traceId: "trace-resolve-set-value",
      stalenessMs: 0,
      warnings: [],
      evidence: {},
      data: {
        targetId: "dom:unit:set-value",
        route: "dom",
        bounds: { left: 1, top: 2, width: 3, height: 4 },
        confidence: 1,
        stalenessMs: 0,
        actionEligible: true
      }
    });
    runtimeHooks.actionSetValue = (_tool, _startedAt, args) => ({
      ok: true,
      capability: "action.semantic.optional",
      provider: "dom",
      durationMs: 1,
      traceId: "trace-action-set-value",
      stalenessMs: 0,
      warnings: [],
      evidence: {
        targetId: args.targetId,
        valueLength: typeof args.value === "string" ? args.value.length : 0,
        pointerMoved: false,
        foregroundChanged: false
      },
      data: {
        route: "dom",
        targetId: args.targetId,
        valueLength: typeof args.value === "string" ? args.value.length : 0,
        action: {
          ok: true,
          action: "setValue",
          bounds: { left: 1, top: 2, width: 3, height: 4 }
        }
      }
    });

    const result = await runtime.runTool("automation.step", {
      reason: "unit semantic set value",
      resolve: {
        kind: "dom",
        query: { selector: "#name" }
      },
      action: { type: "setValue", value: "alpha" },
      verify: {
        expected: {
          route: "dom",
          actionType: "setValue",
          actionProvider: "dom",
          pointerMoved: false,
          foregroundChanged: false,
          valueLength: 5
        }
      }
    });
    assert.equal(result.ok, true, JSON.stringify(result.error ?? result.evidence));
    assert.equal(result.evidence.auditRequired, true);
    assert.equal(result.evidence.automationProfile, "desktop-auto");
    const planSummary = result.evidence.planSummary as { actionType?: string; plannedTools?: string[] };
    assert.equal(planSummary.actionType, "setValue");
    assert.deepEqual(planSummary.plannedTools, ["target.resolve", "action.setValue", "automation.verify"]);
    assert.deepEqual(result.data?.sideEffects, ["semanticSetValue"]);
    const actionResult = result.data?.actionResult as { type?: string; provider?: string; valueLength?: number; pointerMoved?: boolean; foregroundChanged?: boolean };
    assert.equal(actionResult.type, "setValue");
    assert.equal(actionResult.provider, "dom");
    assert.equal(actionResult.valueLength, 5);
    assert.equal(actionResult.pointerMoved, false);
    assert.equal(actionResult.foregroundChanged, false);
    const checks = result.data?.verificationChecks as Array<{ name?: string; passed?: boolean }>;
    assert.deepEqual(checks.map((check) => check.name), ["route", "actionType", "actionProvider", "pointerMoved", "foregroundChanged", "valueLength"]);
    assert.deepEqual(checks.map((check) => check.passed), [true, true, true, true, true, true]);
    const stepResults = result.data?.stepResults as Array<{ tool?: string; ok?: boolean }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["target.resolve", "action.setValue", "automation.verify"]);
    assert.deepEqual(stepResults.map((step) => step.ok), [true, true, true]);
    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    const summaryPlan = summary.evidence.planSummary as { actionType?: string; plannedToolCount?: number; plannedToolsPreview?: string[]; sideEffectCount?: number; sideEffectsPreview?: string[] };
    assert.equal(summaryPlan.actionType, "setValue");
    assert.equal(summaryPlan.plannedToolCount, 3);
    assert.deepEqual(summaryPlan.plannedToolsPreview, ["target.resolve", "action.setValue", "automation.verify"]);
    assert.equal(summaryPlan.sideEffectCount, 1);
    assert.deepEqual(summaryPlan.sideEffectsPreview, ["semanticSetValue"]);
    const summaryAction = summary.summary?.actionSummary as { type?: string; provider?: string; valueLength?: number; pointerMoved?: boolean; foregroundChanged?: boolean; bounds?: { left?: number; top?: number; width?: number; height?: number } };
    assert.equal(summaryAction.type, "setValue");
    assert.equal(summaryAction.provider, "dom");
    assert.equal(summaryAction.valueLength, 5);
    assert.equal(summaryAction.pointerMoved, false);
    assert.equal(summaryAction.foregroundChanged, false);
    assert.deepEqual(summaryAction.bounds, { left: 1, top: 2, width: 3, height: 4 });
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.equal(written.summary.actionType, "setValue");
    assert.deepEqual(written.summary.sideEffects, ["semanticSetValue"]);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("automation.step fails semantic valueLength verification with actionable recovery", async () => {
  const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_PROFILE: "desktop-auto" });
  const runtimeHooks = runtime as unknown as {
    targetResolve: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
    actionSetValue: (tool: unknown, startedAt: number, args: Record<string, unknown>) => unknown;
  };
  runtimeHooks.targetResolve = () => ({
    ok: true,
    capability: "target.resolve",
    provider: "resolver",
    durationMs: 1,
    traceId: "trace-resolve-value-length-fail",
    stalenessMs: 0,
    warnings: [],
    evidence: {},
    data: {
      targetId: "dom:unit:value-length-fail",
      route: "dom",
      bounds: { left: 1, top: 2, width: 3, height: 4 },
      confidence: 1,
      stalenessMs: 0,
      actionEligible: true
    }
  });
  runtimeHooks.actionSetValue = (_tool, _startedAt, args) => ({
    ok: true,
    capability: "action.semantic.optional",
    provider: "dom",
    durationMs: 1,
    traceId: "trace-action-value-length-fail",
    stalenessMs: 0,
    warnings: [],
    evidence: {
      targetId: args.targetId,
      valueLength: typeof args.value === "string" ? args.value.length : 0,
      pointerMoved: false,
      foregroundChanged: false
    },
    data: {
      route: "dom",
      targetId: args.targetId,
      valueLength: typeof args.value === "string" ? args.value.length : 0,
      action: { ok: true, action: "setValue" }
    }
  });

  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "dom",
      query: { selector: "#name" }
    },
    action: { type: "setValue", value: "alpha" },
    verify: {
      expected: {
        actionType: "setValue",
        valueLength: 4
      }
    }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "verification_failed");
  const checks = result.evidence.verificationChecks as Array<{ name?: string; passed?: boolean; expected?: unknown; actual?: unknown }>;
  assert.deepEqual(checks.map((check) => check.name), ["actionType", "valueLength"]);
  assert.deepEqual(checks.map((check) => check.passed), [true, false]);
  assert.equal(checks[1]?.expected, 4);
  assert.equal(checks[1]?.actual, 5);
  const recoverySummary = result.evidence.recoverySummary as { action?: string; nextInputPath?: string; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "refine-verification");
  assert.equal(recoverySummary.nextInputPath, "verify.expected.valueLength");
  assert.equal(recoverySummary.nextRetryClass, "input-refinement");
});

test("automation.step preserves optional semantic action gate", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "setValue", value: "alpha" }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "capability_disabled");
  assert.equal(result.evidence.enableEnv, "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS");
  assert.equal(result.evidence.profileGateable, true);
  assert.deepEqual(result.evidence.profileGateProfiles, ["desktop-auto", "input-auto", "system-auto", "dev-auto"]);
  const planSummary = result.evidence.planSummary as { status?: string; blockedReason?: string; plannedTools?: string[] };
  assert.equal(planSummary.status, "plan-blocked");
  assert.equal(planSummary.blockedReason, "capability");
  assert.deepEqual(planSummary.plannedTools, ["target.resolve", "action.setValue"]);
  const recoverySummary = result.evidence.recoverySummary as { action?: string; nextInputPath?: string; profileGateProfiles?: string[] };
  assert.equal(recoverySummary.action, "refresh-plan");
  assert.equal(recoverySummary.nextInputPath, "env.WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS");
  assert.deepEqual(recoverySummary.profileGateProfiles, ["desktop-auto", "input-auto", "system-auto", "dev-auto"]);
  const summary = applyEvidenceLevel(result, "summary");
  const summaryRecovery = summary.evidence.recoverySummary as { profileGateProfiles?: string[]; profileGateProfileCount?: number; profileGateProfilesPreview?: string[] };
  assert.equal(summaryRecovery.profileGateProfiles, undefined);
  assert.equal(summaryRecovery.profileGateProfileCount, 4);
  assert.deepEqual(summaryRecovery.profileGateProfilesPreview, ["desktop-auto", "input-auto", "system-auto", "dev-auto"]);
});

test("automation.step preflights action eligibility before low-impact action execution", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-step-preflight-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const result = await runtime.runTool("automation.step", {
      goal: "unit action preflight",
      reason: "unit test action preflight",
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "click" }
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "intrusive_fallback_required");
    assert.equal(result.evidence.auditRequired, true);
    assert.equal(result.evidence.actionEligible, false);
    assert.equal(result.evidence.actionPreflight, "actionEligibility");
    assert.equal(result.evidence.stoppedAt, 1);
    assert.equal(result.evidence.route, "guarded-point");
    assert.equal(typeof result.evidence.auditPath, "string");
    const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputPaths?: string[]; nextInputFeasible?: boolean };
    assert.equal(recoverySummary.action, "refine-target");
    assert.equal(recoverySummary.recoveryState, "refine-action-target");
    assert.equal(recoverySummary.reason, "intrusive_fallback_required");
    assert.equal(recoverySummary.failedStep, "action.click");
    assert.equal(recoverySummary.nextPlanRequired, false);
    assert.equal(recoverySummary.nextInputPath, "resolve.query");
    assert.deepEqual(recoverySummary.nextInputPaths, ["resolve.kind", "resolve.query", "action.type"]);
    assert.equal(recoverySummary.nextInputFeasible, false);
    const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string; lastStep?: string };
    assert.equal(executionSummary.state, "stopped");
    assert.equal(executionSummary.stepsRun, 2);
    assert.equal(executionSummary.stoppedAt, 1);
    assert.equal(executionSummary.failedStep, "action.click");
    assert.equal(executionSummary.errorCode, "intrusive_fallback_required");
    assert.equal(executionSummary.lastStep, "action.click");
    const stepResults = result.evidence.stepResults as Array<{ tool: string; ok: boolean; errorCode: string | null }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["target.resolve", "action.click"]);
    assert.deepEqual(stepResults.map((step) => step.ok), [true, false]);
    assert.equal(stepResults[1].errorCode, "intrusive_fallback_required");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    assert.equal(summary.evidence.route, "guarded-point");
    assert.equal(summary.evidence.actionEligible, false);
    assert.equal(summary.evidence.actionPreflight, "actionEligibility");
    const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(summaryAudit.state, "written");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, true);
    assert.equal(summaryAudit.written, true);
    assert.equal(summaryAudit.reason, "failure");
    assert.equal(summaryAudit.outcome, "failure");
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[]; nextInputFeasible?: boolean };
    assert.equal(summaryRecovery.action, "refine-target");
    assert.equal(summaryRecovery.recoveryState, "refine-action-target");
    assert.equal(summaryRecovery.reason, "intrusive_fallback_required");
    assert.equal(summaryRecovery.failedStep, "action.click");
    assert.equal(summaryRecovery.nextPlanRequired, false);
    assert.equal(summaryRecovery.nextInputPath, "resolve.query");
    assert.equal(summaryRecovery.nextInputPaths, undefined);
    assert.equal(summaryRecovery.nextInputPathCount, 3);
    assert.deepEqual(summaryRecovery.nextInputPathsPreview, ["resolve.kind", "resolve.query", "action.type"]);
    assert.equal(summaryRecovery.nextInputFeasible, false);
    const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string; lastStep?: string };
    assert.equal(summaryExecution.state, "stopped");
    assert.equal(summaryExecution.stepsRun, 2);
    assert.equal(summaryExecution.stoppedAt, 1);
    assert.equal(summaryExecution.failedStep, "action.click");
    assert.equal(summaryExecution.errorCode, "intrusive_fallback_required");
    assert.equal(summaryExecution.lastStep, "action.click");

    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.equal(written.summary.outcome, "failure");
    assert.equal(written.summary.route, "guarded-point");
    assert.equal(written.summary.actionEligible, false);
    assert.equal(written.summary.actionPreflight, "actionEligibility");
    assert.deepEqual(written.summary.recoverySummary, result.evidence.recoverySummary);
    assert.deepEqual(written.summary.executionSummary, result.evidence.executionSummary);
    assert.equal(written.summary.errorCode, "intrusive_fallback_required");
    assert.equal(written.summary.stoppedAt, 1);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("automation.step rejects mismatched expectedPlanId before running steps", async () => {
  const runtime = new WindowsControlRuntime({});
  const result = await runtime.runTool("automation.step", {
    expectedPlanId: "plan_mismatch",
    idempotencyKey: "unit-step-plan-diff-mismatch",
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" }
  });
  assert.equal(result.ok, false);
  assert.equal(result.error?.code, "validation_failed");
  assert.equal(typeof result.evidence.planId, "string");
  assert.equal(result.evidence.expectedPlanId, "plan_mismatch");
  assert.equal(result.evidence.planAccepted, false);
  const planDiff = result.evidence.planDiff as { status?: string; comparison?: string; changed?: boolean; currentPlanId?: string; expectedPlanId?: string; previousPlanId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlExcluded?: boolean; responseControlArgsExcluded?: string[]; planInputFields?: string[]; plannedTools?: string[]; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean };
  assert.equal(planDiff.status, "changed");
  assert.equal(planDiff.comparison, "expectedPlanId");
  assert.equal(planDiff.changed, true);
  assert.equal(planDiff.currentPlanId, result.evidence.planId);
  assert.equal(planDiff.expectedPlanId, "plan_mismatch");
  assert.equal(planDiff.previousPlanId, "plan_mismatch");
  assert.equal(planDiff.expectedPlanRefreshRequired, true);
  assert.equal(planDiff.idempotencyBindingAffected, true);
  assert.equal(planDiff.responseControlExcluded, true);
  assert.deepEqual(planDiff.responseControlArgsExcluded, ["evidenceLevel", "maxOutputTokens"]);
  assert.deepEqual(planDiff.planInputFields, ["resolve", "action", "verify", "budget", "policyClassification", "plannedStepResults"]);
  assert.deepEqual(planDiff.plannedTools, ["target.resolve", "target.preview"]);
  assert.equal(planDiff.nextInputPath, "expectedPlanId");
  assert.equal(planDiff.nextInputValue, result.evidence.planId);
  assert.equal(planDiff.nextInputFeasible, true);
  const planSummary = result.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string };
  assert.equal(planSummary.status, "plan-blocked");
  assert.equal(planSummary.readyToRun, false);
  assert.equal(planSummary.willExecute, false);
  assert.equal(planSummary.blockedReason, "expectedPlanId");
  assert.equal(planSummary.recommendedAction, "refresh-plan");
  const recoverySummary = result.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
  assert.equal(recoverySummary.action, "refresh-plan");
  assert.equal(recoverySummary.recoveryState, "refresh-plan-id");
  assert.equal(recoverySummary.reason, "expectedPlanId");
  assert.equal(recoverySummary.failedStep, "plan");
  assert.equal(recoverySummary.nextPlanRequired, true);
  assert.equal(recoverySummary.nextInputPath, "expectedPlanId");
  assert.equal(recoverySummary.nextInputValue, result.evidence.planId);
  assert.equal(recoverySummary.nextInputFeasible, true);
  assert.equal(recoverySummary.nextRetryClass, "plan-refresh");
  const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(executionSummary.state, "blocked");
  assert.equal(executionSummary.stepsRun, 0);
  assert.equal(executionSummary.failedStep, "plan");
  assert.equal(executionSummary.errorCode, "validation_failed");
  assert.equal(result.evidence.stepResults, undefined);
  assert.equal(result.evidence.auditPath, undefined);

  const summary = applyEvidenceLevel(result, "summary");
  assert.equal(summary.data, undefined);
  assert.equal(summary.evidence.planId, result.evidence.planId);
  assert.equal(summary.evidence.expectedPlanId, "plan_mismatch");
  assert.equal(summary.evidence.planAccepted, false);
  assert.equal(summary.evidence.auditPath, undefined);
  assert.equal(summary.evidence.auditPathPresent, undefined);
  const summaryPlanDiff = summary.evidence.planDiff as { status?: string; changed?: boolean; currentPlanId?: string; previousPlanId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgExcludedCount?: number; responseControlArgsExcludedPreview?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[] };
  assert.equal(summaryPlanDiff.status, "changed");
  assert.equal(summaryPlanDiff.changed, true);
  assert.equal(summaryPlanDiff.currentPlanId, result.evidence.planId);
  assert.equal(summaryPlanDiff.previousPlanId, "plan_mismatch");
  assert.equal(summaryPlanDiff.expectedPlanRefreshRequired, true);
  assert.equal(summaryPlanDiff.idempotencyBindingAffected, true);
  assert.equal(summaryPlanDiff.responseControlArgExcludedCount, 2);
  assert.deepEqual(summaryPlanDiff.responseControlArgsExcludedPreview, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(summaryPlanDiff.plannedToolCount, 2);
  assert.deepEqual(summaryPlanDiff.plannedToolsPreview, ["target.resolve", "target.preview"]);
  const summaryPlan = summary.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string };
  assert.equal(summaryPlan.status, "plan-blocked");
  assert.equal(summaryPlan.readyToRun, false);
  assert.equal(summaryPlan.willExecute, false);
  assert.equal(summaryPlan.blockedReason, "expectedPlanId");
  assert.equal(summaryPlan.recommendedAction, "refresh-plan");
  const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(summaryAudit.state, "not-required");
  assert.equal(summaryAudit.required, false);
  assert.equal(summaryAudit.willWrite, false);
  assert.equal(summaryAudit.written, false);
  assert.equal(summaryAudit.reason, "expectedPlanId");
  const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextEvidenceLevel?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputValue?: string; nextInputFeasible?: boolean; nextRetryClass?: string };
  assert.equal(summaryRecovery.action, "refresh-plan");
  assert.equal(summaryRecovery.recoveryState, "refresh-plan-id");
  assert.equal(summaryRecovery.nextTool, "automation.step");
  assert.equal(summaryRecovery.nextEvidenceLevel, "summary");
  assert.equal(summaryRecovery.reason, "expectedPlanId");
  assert.equal(summaryRecovery.failedStep, "plan");
  assert.equal(summaryRecovery.nextPlanRequired, true);
  assert.equal(summaryRecovery.nextInputPath, "expectedPlanId");
  assert.equal(summaryRecovery.nextInputValue, result.evidence.planId);
  assert.equal(summaryRecovery.nextInputFeasible, true);
  assert.equal(summaryRecovery.nextRetryClass, "plan-refresh");
  const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(summaryExecution.state, "blocked");
  assert.equal(summaryExecution.stepsRun, 0);
  assert.equal(summaryExecution.failedStep, "plan");
  assert.equal(summaryExecution.errorCode, "validation_failed");
});

test("automation.step replays completed idempotencyKey without rerunning steps", async () => {
  const runtime = new WindowsControlRuntime({});
  const args = {
    idempotencyKey: "unit-replay-preview",
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" }
  };
  const first = await runtime.runTool("automation.step", args);
  assert.equal(first.ok, true);
  assert.equal(first.data?.replay, undefined);
  assert.equal(first.data?.idempotencyKey, "unit-replay-preview");
  assert.equal(first.data?.auditId, undefined);
  const firstTarget = (first.data?.resolvedTarget as { targetId?: string }).targetId;

  const replay = await runtime.runTool("automation.step", args);
  assert.equal(replay.ok, true);
  assert.equal(replay.data?.replay, true);
  assert.equal(replay.data?.sourceAuditId, undefined);
  assert.equal(replay.evidence.replay, true);
  assert.equal(replay.evidence.sourceAuditId, undefined);
  const replayPlanSummary = replay.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string };
  assert.equal(replayPlanSummary.status, "replay");
  assert.equal(replayPlanSummary.readyToRun, true);
  assert.equal(replayPlanSummary.willExecute, false);
  assert.equal(replayPlanSummary.blockedReason, null);
  assert.equal(replayPlanSummary.recommendedAction, "use-replay");
  assert.equal(replay.evidence.auditRequired, false);
  const replayAuditSummary = replay.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(replayAuditSummary.state, "replay-not-written");
  assert.equal(replayAuditSummary.required, false);
  assert.equal(replayAuditSummary.willWrite, false);
  assert.equal(replayAuditSummary.written, false);
  assert.equal(replayAuditSummary.reason, "idempotency-replay");
  const replayRecoverySummary = replay.evidence.recoverySummary as { status?: string; action?: string; recoveryState?: string; retryable?: boolean; reason?: string; nextPlanRequired?: boolean; nextRetryClass?: string };
  assert.equal(replayRecoverySummary.status, "not-needed");
  assert.equal(replayRecoverySummary.action, "use-replay");
  assert.equal(replayRecoverySummary.recoveryState, "use-replay");
  assert.equal(replayRecoverySummary.retryable, false);
  assert.equal(replayRecoverySummary.reason, "idempotency-replay");
  assert.equal(replayRecoverySummary.nextPlanRequired, false);
  assert.equal(replayRecoverySummary.nextRetryClass, "none");
  const replayExecutionSummary = replay.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number | null };
  assert.equal(replayExecutionSummary.state, "replay");
  assert.equal(replayExecutionSummary.stepsRun, 0);
  assert.equal(replayExecutionSummary.stoppedAt, null);
  assert.equal(replay.evidence.auditPath, undefined);
  assert.equal((replay.data?.resolvedTarget as { targetId?: string }).targetId, firstTarget);
});

test("automation.step replay exposes sourceAuditId for audited completions", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-step-replay-audit-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const args = {
      idempotencyKey: "unit-replay-audited-preview",
      reason: "unit replay audited preview",
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "preview" },
      verify: { expected: { route: "guarded-point" } }
    };
    const first = await runtime.runTool("automation.step", args);
    assert.equal(first.ok, true);
    assert.equal(typeof first.data?.auditId, "string");
    assert.equal(typeof first.evidence.auditPath, "string");

    const replay = await runtime.runTool("automation.step", args);
    assert.equal(replay.ok, true);
    assert.equal(replay.data?.replay, true);
    assert.equal(replay.data?.sourceAuditId, first.data?.auditId);
    assert.equal(replay.evidence.sourceAuditId, first.data?.auditId);
    assert.equal(replay.evidence.auditPath, undefined);
    const summary = applyEvidenceLevel(replay, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.summary?.sourceAuditId, first.data?.auditId);
    assert.equal(summary.evidence.replay, true);
    assert.equal(summary.evidence.sourceAuditId, first.data?.auditId);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, undefined);
    const summaryAudit = summary.evidence.auditSummary as { state?: string };
    assert.equal(summaryAudit.state, "replay-not-written");
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextRetryClass?: string };
    assert.equal(summaryRecovery.action, "use-replay");
    assert.equal(summaryRecovery.recoveryState, "use-replay");
    assert.equal(summaryRecovery.nextRetryClass, "none");
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});

test("automation.step rejects idempotencyKey reuse for a changed plan", async () => {
  const runtime = new WindowsControlRuntime({});
  const first = await runtime.runTool("automation.step", {
    idempotencyKey: "unit-replay-plan-binding",
    reason: "unit replay plan binding first",
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" },
    verify: { expected: { route: "guarded-point" } }
  });
  assert.equal(first.ok, true);
  assert.equal(typeof first.data?.planId, "string");
  assert.equal(typeof first.data?.auditId, "string");

  const changed = await runtime.runTool("automation.step", {
    idempotencyKey: "unit-replay-plan-binding",
    reason: "unit replay plan binding second",
    resolve: {
      kind: "point",
      query: { x: 11, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" },
    verify: { expected: { route: "guarded-point" } }
  });
  assert.equal(changed.ok, false);
  assert.equal(changed.error?.code, "validation_failed");
  assert.equal(changed.evidence.replay, false);
  assert.equal(changed.evidence.idempotencyKey, "unit-replay-plan-binding");
  assert.notEqual(changed.evidence.planId, first.data?.planId);
  assert.equal(changed.evidence.previousPlanId, first.data?.planId);
  assert.equal(changed.evidence.sourceAuditId, first.data?.auditId);
  const planDiff = changed.evidence.planDiff as { status?: string; comparison?: string; reason?: string; changed?: boolean; currentPlanId?: string; previousPlanId?: string; expectedPlanId?: string | null; idempotencyKey?: string; sourceAuditId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgsExcluded?: string[]; planInputFields?: string[]; plannedTools?: string[]; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean };
  assert.equal(planDiff.status, "changed");
  assert.equal(planDiff.comparison, "idempotencyKey");
  assert.equal(planDiff.reason, "idempotencyKey");
  assert.equal(planDiff.changed, true);
  assert.equal(planDiff.currentPlanId, changed.evidence.planId);
  assert.equal(planDiff.previousPlanId, first.data?.planId);
  assert.equal(planDiff.expectedPlanId, null);
  assert.equal(planDiff.idempotencyKey, "unit-replay-plan-binding");
  assert.equal(planDiff.sourceAuditId, first.data?.auditId);
  assert.equal(planDiff.expectedPlanRefreshRequired, false);
  assert.equal(planDiff.idempotencyBindingAffected, true);
  assert.deepEqual(planDiff.responseControlArgsExcluded, ["evidenceLevel", "maxOutputTokens"]);
  assert.deepEqual(planDiff.planInputFields, ["resolve", "action", "verify", "budget", "policyClassification", "plannedStepResults"]);
  assert.deepEqual(planDiff.plannedTools, ["target.resolve", "target.preview", "automation.verify"]);
  assert.equal(planDiff.nextInputPath, "idempotencyKey");
  assert.equal(planDiff.nextInputValue, null);
  assert.equal(planDiff.nextInputFeasible, false);
  const changedPlanSummary = changed.evidence.planSummary as { status?: string; readyToRun?: boolean; willExecute?: boolean; blockedReason?: string | null; recommendedAction?: string };
  assert.equal(changedPlanSummary.status, "plan-blocked");
  assert.equal(changedPlanSummary.readyToRun, false);
  assert.equal(changedPlanSummary.willExecute, false);
  assert.equal(changedPlanSummary.blockedReason, "idempotencyKey");
  assert.equal(changedPlanSummary.recommendedAction, "change-idempotency-key");
  assert.equal(changed.evidence.stepResults, undefined);
  const changedAuditSummary = changed.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string };
  assert.equal(changedAuditSummary.state, "not-required");
  assert.equal(changedAuditSummary.required, false);
  assert.equal(changedAuditSummary.willWrite, false);
  assert.equal(changedAuditSummary.written, false);
  assert.equal(changedAuditSummary.reason, "idempotencyKey");
  const changedRecoverySummary = changed.evidence.recoverySummary as { action?: string; recoveryState?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean };
  assert.equal(changedRecoverySummary.action, "change-idempotency-key");
  assert.equal(changedRecoverySummary.recoveryState, "idempotency-conflict");
  assert.equal(changedRecoverySummary.reason, "idempotencyKey");
  assert.equal(changedRecoverySummary.failedStep, "plan");
  assert.equal(changedRecoverySummary.nextPlanRequired, true);
  assert.equal(changedRecoverySummary.nextInputPath, "idempotencyKey");
  assert.equal(changedRecoverySummary.nextInputValue, null);
  assert.equal(changedRecoverySummary.nextInputFeasible, false);
  const changedExecutionSummary = changed.evidence.executionSummary as { state?: string; stepsRun?: number; failedStep?: string; errorCode?: string };
  assert.equal(changedExecutionSummary.state, "blocked");
  assert.equal(changedExecutionSummary.stepsRun, 0);
  assert.equal(changedExecutionSummary.failedStep, "plan");
  assert.equal(changedExecutionSummary.errorCode, "validation_failed");
  assert.equal(changed.evidence.auditPath, undefined);
  const summary = applyEvidenceLevel(changed, "summary");
  assert.equal(summary.data, undefined);
  assert.equal(summary.evidence.replay, false);
  assert.equal(summary.evidence.previousPlanId, first.data?.planId);
  assert.equal(summary.evidence.sourceAuditId, first.data?.auditId);
  assert.equal(summary.evidence.auditPath, undefined);
  assert.equal(summary.evidence.auditPathPresent, undefined);
  const summaryPlanDiff = summary.evidence.planDiff as { status?: string; comparison?: string; reason?: string; currentPlanId?: string; previousPlanId?: string; idempotencyKey?: string; sourceAuditId?: string; expectedPlanRefreshRequired?: boolean; idempotencyBindingAffected?: boolean; responseControlArgExcludedCount?: number; responseControlArgsExcludedPreview?: string[]; plannedToolCount?: number; plannedToolsPreview?: string[]; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean };
  assert.equal(summaryPlanDiff.status, "changed");
  assert.equal(summaryPlanDiff.comparison, "idempotencyKey");
  assert.equal(summaryPlanDiff.reason, "idempotencyKey");
  assert.equal(summaryPlanDiff.currentPlanId, changed.evidence.planId);
  assert.equal(summaryPlanDiff.previousPlanId, first.data?.planId);
  assert.equal(summaryPlanDiff.idempotencyKey, "unit-replay-plan-binding");
  assert.equal(summaryPlanDiff.sourceAuditId, first.data?.auditId);
  assert.equal(summaryPlanDiff.expectedPlanRefreshRequired, false);
  assert.equal(summaryPlanDiff.idempotencyBindingAffected, true);
  assert.equal(summaryPlanDiff.responseControlArgExcludedCount, 2);
  assert.deepEqual(summaryPlanDiff.responseControlArgsExcludedPreview, ["evidenceLevel", "maxOutputTokens"]);
  assert.equal(summaryPlanDiff.plannedToolCount, 3);
  assert.deepEqual(summaryPlanDiff.plannedToolsPreview, ["target.resolve", "target.preview", "automation.verify"]);
  assert.equal(summaryPlanDiff.nextInputPath, "idempotencyKey");
  assert.equal(summaryPlanDiff.nextInputValue, null);
  assert.equal(summaryPlanDiff.nextInputFeasible, false);
  const summaryPlan = summary.evidence.planSummary as { status?: string; blockedReason?: string | null; recommendedAction?: string };
  assert.equal(summaryPlan.status, "plan-blocked");
  assert.equal(summaryPlan.blockedReason, "idempotencyKey");
  assert.equal(summaryPlan.recommendedAction, "change-idempotency-key");
  const summaryAudit = summary.evidence.auditSummary as { state?: string };
  assert.equal(summaryAudit.state, "not-required");
  const summaryRecovery = summary.evidence.recoverySummary as { action?: string; recoveryState?: string; nextTool?: string; nextInputPath?: string; nextInputValue?: null; nextInputFeasible?: boolean; nextRetryClass?: string; failedStep?: string };
  assert.equal(summaryRecovery.action, "change-idempotency-key");
  assert.equal(summaryRecovery.recoveryState, "idempotency-conflict");
  assert.equal(summaryRecovery.nextTool, "automation.step");
  assert.equal(summaryRecovery.nextInputPath, "idempotencyKey");
  assert.equal(summaryRecovery.nextInputValue, null);
  assert.equal(summaryRecovery.nextInputFeasible, false);
  assert.equal(summaryRecovery.nextRetryClass, "idempotency-refresh");
  assert.equal(summaryRecovery.failedStep, "plan");
});

test("automation.step evicts the oldest completed idempotencyKey after the replay cache limit", async () => {
  const runtime = new WindowsControlRuntime({});
  const firstArgs = {
    idempotencyKey: "unit-replay-evict-0",
    resolve: {
      kind: "point",
      query: { x: 10, y: 20 },
      guardBounds: { left: 0, top: 0, width: 50, height: 50 }
    },
    action: { type: "preview" }
  };
  const first = await runtime.runTool("automation.step", firstArgs);
  assert.equal(first.ok, true);

  for (let index = 1; index <= 100; index += 1) {
    const result = await runtime.runTool("automation.step", {
      idempotencyKey: `unit-replay-evict-${index}`,
      resolve: {
        kind: "point",
        query: { x: 10 + index, y: 20 },
        guardBounds: { left: 0, top: 0, width: 200, height: 50 }
      },
      action: { type: "preview" }
    });
    assert.equal(result.ok, true);
  }

  const rerun = await runtime.runTool("automation.step", firstArgs);
  assert.equal(rerun.ok, true);
  assert.equal(rerun.data?.replay, undefined);
});

test("automation.step writes compact failure audit when an action is attempted", async () => {
  const runtimeDir = await mkdtemp(join(tmpdir(), "wcm-step-audit-"));
  try {
    const runtime = new WindowsControlRuntime({ WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir });
    const planned = await runtime.runTool("automation.step", {
      dryRun: true,
      goal: "unit click",
      reason: "unit test action audit",
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "click" }
    });
    assert.equal(planned.ok, true);
    assert.equal(typeof planned.data?.planId, "string");

    const result = await runtime.runTool("automation.step", {
      goal: "unit click",
      reason: "unit test action audit",
      expectedPlanId: planned.data?.planId,
      resolve: {
        kind: "point",
        query: { x: 10, y: 20 },
        guardBounds: { left: 0, top: 0, width: 50, height: 50 }
      },
      action: { type: "click" }
    });
    assert.equal(result.ok, false);
    assert.equal(result.error?.code, "intrusive_fallback_required");
    assert.equal(result.evidence.auditRequired, true);
    const auditSummary = result.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(auditSummary.state, "written");
    assert.equal(auditSummary.required, true);
    assert.equal(auditSummary.willWrite, true);
    assert.equal(auditSummary.written, true);
    assert.equal(auditSummary.reason, "failure");
    assert.equal(auditSummary.outcome, "failure");
    const recoverySummary = result.evidence.recoverySummary as { action?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPaths?: string[] };
    assert.equal(recoverySummary.action, "refine-target");
    assert.equal(recoverySummary.reason, "intrusive_fallback_required");
    assert.equal(recoverySummary.failedStep, "action.click");
    assert.equal(recoverySummary.nextPlanRequired, false);
    assert.deepEqual(recoverySummary.nextInputPaths, ["resolve.kind", "resolve.query", "action.type"]);
    const executionSummary = result.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string };
    assert.equal(executionSummary.state, "stopped");
    assert.equal(executionSummary.stepsRun, 2);
    assert.equal(executionSummary.stoppedAt, 1);
    assert.equal(executionSummary.failedStep, "action.click");
    assert.equal(executionSummary.errorCode, "intrusive_fallback_required");
    assert.equal(result.evidence.actionPreflight, "actionEligibility");
    assert.equal(result.evidence.actionEligible, false);
    assert.equal(result.evidence.planId, planned.data?.planId);
    assert.equal(result.evidence.expectedPlanId, planned.data?.planId);
    assert.equal(result.evidence.planAccepted, true);
    const evidencePolicy = result.evidence.policyClassification as { level?: string; actionType?: string; auditRequired?: boolean };
    assert.equal(evidencePolicy.level, "low-impact-action");
    assert.equal(evidencePolicy.actionType, "click");
    assert.equal(evidencePolicy.auditRequired, true);
    assert.equal(typeof result.evidence.auditPath, "string");
    assert.equal(typeof auditSummary.auditId, "string");
    assert.equal(result.evidence.stoppedAt, 1);
    const stepResults = result.evidence.stepResults as Array<{ tool: string; ok: boolean; errorCode: string | null }>;
    assert.deepEqual(stepResults.map((step) => step.tool), ["target.resolve", "action.click"]);
    assert.equal(stepResults[1].errorCode, "intrusive_fallback_required");

    const summary = applyEvidenceLevel(result, "summary");
    assert.equal(summary.data, undefined);
    assert.equal(summary.evidence.stepResults, undefined);
    assert.equal(summary.evidence.auditPath, undefined);
    assert.equal(summary.evidence.auditPathPresent, true);
    assert.equal(summary.evidence.planId, planned.data?.planId);
    assert.equal(summary.evidence.expectedPlanId, planned.data?.planId);
    assert.equal(summary.evidence.planAccepted, true);
    assert.equal(summary.evidence.actionPreflight, "actionEligibility");
    assert.equal(summary.evidence.actionEligible, false);
    const summaryAudit = summary.evidence.auditSummary as { state?: string; required?: boolean; willWrite?: boolean; written?: boolean; reason?: string; outcome?: string; auditId?: string };
    assert.equal(summaryAudit.state, "written");
    assert.equal(summaryAudit.required, true);
    assert.equal(summaryAudit.willWrite, true);
    assert.equal(summaryAudit.written, true);
    assert.equal(summaryAudit.reason, "failure");
    assert.equal(summaryAudit.outcome, "failure");
    assert.equal(summaryAudit.auditId, auditSummary.auditId);
    const summaryRecovery = summary.evidence.recoverySummary as { action?: string; reason?: string; failedStep?: string; nextPlanRequired?: boolean; nextInputPaths?: string[]; nextInputPathCount?: number; nextInputPathsPreview?: string[] };
    assert.equal(summaryRecovery.action, "refine-target");
    assert.equal(summaryRecovery.reason, "intrusive_fallback_required");
    assert.equal(summaryRecovery.failedStep, "action.click");
    assert.equal(summaryRecovery.nextPlanRequired, false);
    assert.equal(summaryRecovery.nextInputPaths, undefined);
    assert.equal(summaryRecovery.nextInputPathCount, 3);
    assert.deepEqual(summaryRecovery.nextInputPathsPreview, ["resolve.kind", "resolve.query", "action.type"]);
    const summaryExecution = summary.evidence.executionSummary as { state?: string; stepsRun?: number; stoppedAt?: number; failedStep?: string; errorCode?: string };
    assert.equal(summaryExecution.state, "stopped");
    assert.equal(summaryExecution.stepsRun, 2);
    assert.equal(summaryExecution.stoppedAt, 1);
    assert.equal(summaryExecution.failedStep, "action.click");
    assert.equal(summaryExecution.errorCode, "intrusive_fallback_required");

    const written = JSON.parse(await readFile(result.evidence.auditPath as string, "utf8"));
    assert.equal(written.action, "automation.step");
    assert.equal(written.reason, "unit test action audit");
    assert.equal(written.summary.outcome, "failure");
    assert.equal(written.summary.planId, planned.data?.planId);
    assert.equal(written.summary.expectedPlanId, planned.data?.planId);
    assert.equal(written.summary.planAccepted, true);
    assert.deepEqual(written.summary.auditSummary, result.evidence.auditSummary);
    assert.deepEqual(written.summary.recoverySummary, result.evidence.recoverySummary);
    assert.deepEqual(written.summary.executionSummary, result.evidence.executionSummary);
    assert.equal(written.summary.policyClassification.level, "low-impact-action");
    assert.equal(written.summary.policyClassification.auditRequired, true);
    assert.equal(written.summary.actionType, "click");
    assert.deepEqual(written.summary.sideEffects, ["semanticClick"]);
    assert.equal(written.summary.actionPreflight, "actionEligibility");
    assert.equal(written.summary.actionEligible, false);
    assert.equal(written.summary.errorCode, "intrusive_fallback_required");
    assert.equal(written.summary.stoppedAt, 1);
    assert.equal(Array.isArray(written.summary.stepResults), true);
    assert.equal("data" in written.summary, false);
  } finally {
    await rm(runtimeDir, { recursive: true, force: true });
  }
});
